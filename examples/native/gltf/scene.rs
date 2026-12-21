//! Viewer-side scene snapshots. Scene loading and pose evaluation stay in the provider.
use neocogi_com_sdk::{
    ComArc, ComBox, ComInlineValue, ComResult, ComStringExt, NcCopyFromBufferOffset, NcOutput, NcOutputBuffer, NcStatus, NC_E_INVALID_ARG, NC_E_LOAD_FAILED,
    NC_E_OUT_OF_RANGE,
};
use neocogi_platform_examples::sdk::render::abi::RenderError;
pub use neocogi_scene_contracts::{
    MAX_JOINTS,
    abi::{ImageSlot, Material, Vertex},
};
use neocogi_scene_contracts::abi::{IAnimationAbi, ISceneLoaderAbi, ISceneAbi, IScenePoseAbi, Matrix, SceneInfo};
use rs_math3d::{Mat4f, Vec4f};
use std::path::Path;

/// Viewer errors retain the plugin's per-operation diagnostic.
pub type Result<T> = std::result::Result<T, String>;

/// Load the trusted, separately staged scene provider through the process COM host.
/// Only a scene viewer calls this. Triangle and --help require no scene plugin.
pub(super) fn acquire_scene_loader() -> std::result::Result<ComArc<ISceneLoaderAbi>, RenderError> {
    // Integration tests run in Cargo's hashed directory. Only those binaries
    // use the build-time staging root. Deployed applications always relocate.
    #[cfg(test)]
    let directory = Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR")).join("lib");
    #[cfg(not(test))]
    let directory = std::env::current_exe()
        .map_err(|_| NC_E_INVALID_ARG)?
        .parent()
        .ok_or(NC_E_INVALID_ARG)?
        .join("lib");
    let path = directory.join(neocogi_platform_examples::gltf_filename());
    if !path.is_file() || std::fs::File::open(&path).is_err() {
        return Err(RenderError::new(
            NC_E_LOAD_FAILED,
            format!(
                "Missing or unreadable scene plugin {}. Rebuild the native examples and deploy their lib directory.",
                path.display()
            ),
        ));
    }
    let runtime = neocogi_com_host::initialize_runtime();
    // SAFETY: the viewer deploys this exact trusted Cargo artifact. The host
    // validates its native descriptor and pins all callable code for process life.
    let plugin = unsafe { runtime.load_plugin_library(path) };
    if plugin.plugin_id() != neocogi_com_sdk::guid_from_qualified_name("neocogi.examples.gltf") {
        return Err(RenderError::new(NC_E_INVALID_ARG, "Expected the neocogi.examples.gltf scene plugin"));
    }
    plugin.acquire_root().map_err(Into::into)
}

/// GPU layout belongs to this viewer. No Rust memory layout crosses the shared library.
pub const VERTEX_STRIDE: u32 = 64;

/// Pack typed scene vertices into the mesh shader's little-endian stream.
pub fn encode_vertex(vertex: &Vertex, bytes: &mut Vec<u8>) {
    floats(bytes, vertex.position.into_iter().chain(vertex.normal).chain(vertex.uv));
    bytes.extend(vertex.joints.iter().flat_map(|value| value.to_le_bytes()));
    floats(bytes, vertex.weights);
}

/// Appends GPU f32 scalars without relying on Rust struct layout or unsafe casts.
pub fn floats(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = f32>) {
    bytes.extend(values.into_iter().flat_map(f32::to_le_bytes));
}

/// Serializes one std140-compatible column-major matrix (64 bytes).
pub fn matrix_bytes(bytes: &mut Vec<u8>, matrix: Mat4f) {
    floats(bytes, matrix.to_cols_array());
}

/// A mesh snapshot exists only until GPU upload succeeds or fails.
pub struct Primitive {
    /// Index in the same snapshot's materials.
    pub material: usize,
    /// A zero joint count selects one rigid transform.
    pub joints: usize,
    /// CPU vertices validated against this palette.
    pub vertices: Vec<Vertex>,
    /// Indexed triangles into the vertex array.
    pub indices: Vec<u32>,
}

/// One decoded image shared by all referring materials during atlas creation.
pub struct Image {
    /// Positive width in pixels.
    pub width: u32,
    /// Positive height in pixels.
    pub height: u32,
    /// Tightly packed, top-left-origin RGBA8 bytes.
    pub pixels: Vec<u8>,
}

/// Bound temporary wire storage and validate each completed range before appending.
fn read_bulk<T: ComInlineValue + Copy>(
    count: usize,
    mut read: impl FnMut(NcOutput<'_, T>) -> ComResult<(), NcStatus>,
) -> std::result::Result<Vec<T>, NcStatus> {
    let mut output = NcOutputBuffer::new();
    let mut values = Vec::new();
    let chunk = (256 * 1024 / std::mem::size_of::<T>()).max(1);
    while values.len() < count {
        let length = chunk.min(count - values.len());
        read(output.output(values.len() as u64, length)).into_result()?;
        if output.len() != length {
            return Err(NC_E_INVALID_ARG);
        }
        values.try_reserve(length).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
        values.extend_from_slice(output.as_slice());
    }
    Ok(values)
}

/// CPU staging data. The scene COM owner drops after import, and the independent
/// animation creates a pose that can outlive this entire snapshot.
pub struct Scene {
    /// Camera fit and original inventory.
    info: SceneInfo,
    /// Draw order matches the plugin's pose palette order.
    pub primitives: Vec<Primitive>,
    /// Opaque PBR factors and image references.
    pub materials: Vec<Material>,
    /// Decoded texels needed only during atlas construction.
    pub images: Vec<Image>,
    /// Source of independently owned animation samplers.
    pub animation: ComArc<IAnimationAbi>,
}

impl Scene {
    /// Load through the plugin and detach all render inputs from the import outcome.
    pub fn load(path: &Path) -> Result<Self> {
        let loader = acquire_scene_loader().map_err(|error| error.to_string())?;
        let path = path.to_str().ok_or("scene paths must be UTF-8")?;
        let report = loader
            .load(NcCopyFromBufferOffset::new(0, path.as_bytes()))
            .into_result()
            .map_err(|e| e.to_string())?;
        drop(loader);
        let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().map_err(|e| e.to_string())?.into();
        let Some(scene) = scene else {
            return Err(report
                .diagnostic()
                .into_result()
                .and_then(|s| s.to_string_bounded(16 * 1024))
                .unwrap_or_else(|e| format!("scene import failed ({e})")));
        };
        drop(report);
        Self::snapshot(scene).map_err(|e| format!("invalid scene data ({e})"))
    }

    /// Check every index used by CPU code and the GPU before publishing the snapshot.
    fn snapshot(scene: ComArc<ISceneAbi>) -> std::result::Result<Self, NcStatus> {
        let info = scene.info().into_result()?;
        if info.meshes == 0 || info.materials == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let mut primitives = Vec::new();
        for index in 0..info.meshes {
            let mesh = scene.mesh(index).into_result()?;
            let desc = mesh.info().into_result()?;
            if desc.material >= info.materials
                || desc.joints as usize > MAX_JOINTS
                || desc.vertices == 0
                || desc.indices == 0
                || !desc.indices.is_multiple_of(3)
            {
                return Err(NC_E_INVALID_ARG);
            }
            let vertices = read_bulk(desc.vertices as usize, |out| mesh.vertices(out))?;
            let indices = read_bulk(desc.indices as usize, |out| mesh.indices(out))?;
            if indices.iter().any(|&i| i >= desc.vertices) || vertices.iter().any(|v| v.joints.iter().any(|&j| j >= desc.joints.max(1))) {
                return Err(NC_E_OUT_OF_RANGE);
            }
            primitives.push(Primitive {
                vertices,
                indices,
                material: desc.material as usize,
                joints: desc.joints as usize,
            });
        }
        let mut materials = Vec::new();
        for index in 0..info.materials {
            let material = scene.material(index).into_result()?.description().into_result()?;
            if material
                .images
                .into_iter()
                .chain([material.occlusion])
                .any(|slot| matches!(slot, ImageSlot::Image(i) if i >= info.images))
            {
                return Err(NC_E_OUT_OF_RANGE);
            }
            materials.push(material);
        }
        let mut images = Vec::new();
        for index in 0..info.images {
            let image = scene.image(index).into_result()?;
            let size = image.size().into_result()?;
            let bytes = (size.width as usize)
                .checked_mul(size.height as usize)
                .and_then(|pixels| pixels.checked_mul(4))
                .filter(|&bytes| bytes > 0 && bytes <= neocogi_platform_examples::sdk::render::abi::MAX_IMAGE_BYTES)
                .ok_or(NC_E_OUT_OF_RANGE)?;
            images.push(Image {
                width: size.width,
                height: size.height,
                pixels: read_bulk(bytes, |out| image.pixels(out))?,
            });
        }
        Ok(Self {
            info,
            primitives,
            materials,
            images,
            animation: scene.animation().into_result()?,
        })
    }

    /// World-space bounds of the initial pose.
    pub fn bounds(&self) -> ([f32; 3], f32) {
        (self.info.center, self.info.radius)
    }

    /// Retain just the sampler and bounded palette scratch for the render loop.
    pub fn sampler(&self) -> std::result::Result<Sampler, NcStatus> {
        Ok(Sampler {
            pose: self.animation.create_pose().into_result()?,
            scratch: NcOutputBuffer::new(),
        })
    }
}

/// Exclusive animation state for one viewer, independent of the scene's upload data.
pub struct Sampler {
    /// Mutable COM state with no reference to the native renderer.
    pose: ComBox<IScenePoseAbi>,
    /// One reusable typed output for rigid and skinned palettes.
    scratch: NcOutputBuffer<Matrix>,
}

impl Sampler {
    /// Evaluate all transforms once before the frame's first mesh draw.
    pub fn sample(&mut self, seconds: f32) -> std::result::Result<(), NcStatus> {
        self.pose.sample(seconds).into_result()
    }

    /// Return exactly one rigid matrix or the requested number of skin joints.
    pub fn palette(&mut self, index: usize, joints: usize) -> std::result::Result<impl Iterator<Item = Mat4f> + '_, NcStatus> {
        let count = joints.max(1);
        self.pose
            .palette(index.try_into().map_err(|_| NC_E_OUT_OF_RANGE)?, self.scratch.output(0, count))
            .into_result()?;
        if self.scratch.len() != count {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(self.scratch.as_slice().iter().map(|matrix| Mat4f {
            col: matrix.columns.map(Vec4f::from_array),
        }))
    }
}
