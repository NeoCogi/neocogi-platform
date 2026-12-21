//! Example glTF importer. Only scene contracts cross the plugin boundary.
#![deny(missing_docs)]

mod scene;

use neocogi_com_sdk::{
    ComArc, ComBox, ComInlineValue, ComOption, ComRef, ComResult, INcStringAbi, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE, NcCopyFromBufferOffset, NcOutputWriter,
    NcStatus, NcString, RuntimeHandle, com_object,
};
use neocogi_scene_contracts::abi::*;
use scene::{Binding, Rig, Scene};
use std::{path::Path, rc::Rc};

/// Acquire a stateless loader in the calling application's runtime.
#[neocogi_com_sdk::plugin(name = "neocogi.examples.gltf")]
fn acquire_root(_runtime: RuntimeHandle) -> Result<ComArc<ISceneLoaderAbi>, NcStatus> {
    ComArc::try_new(Loader)
}

#[com_object(persist = false, interfaces(ISceneLoader))]
/// The loader retains no path, scene or shared error state between calls.
struct Loader;

impl ISceneLoader for Loader {
    fn load(&self, path: NcCopyFromBufferOffset<'_, u8>) -> ComResult<ComBox<ISceneLoadAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if path.offset() != 0 || path.as_slice().is_empty() || path.as_slice().contains(&0) {
                return Err(NC_E_INVALID_ARG);
            }
            let path = std::str::from_utf8(path.as_slice()).map_err(|_| NC_E_INVALID_ARG)?;
            let result = match Scene::load(Path::new(path)) {
                Ok(scene) => Ok(LoadedScene::publish(scene)?),
                Err(reason) => Err(reason),
            };
            ComBox::try_new(Load { result })
        })
    }
}

#[com_object(persist = false, interfaces(ISceneLoad), ownership = exclusive)]
/// A single load either retains a complete scene or owns its file diagnostic.
struct Load {
    /// A transport or allocation failure never publishes a partial outcome.
    result: Result<ComArc<ISceneAbi>, String>,
}

impl ISceneLoad for Load {
    fn scene(&self) -> ComResult<ComOption<ComArc<ISceneAbi>>, NcStatus> {
        ComResult::Ok(self.result.as_ref().ok().cloned().into())
    }
    fn diagnostic(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::Ok(NcString::from_utf8_str(self.result.as_ref().err().map_or("", String::as_str)))
    }
}

/// Narrow only after checking the full native count fits its wire field.
fn count(value: usize) -> Result<u32, NcStatus> {
    value.try_into().map_err(|_| NC_E_OUT_OF_RANGE)
}

/// Reject an invalid window before writing any elements, including on 32-bit targets.
fn window(offset: u64, capacity: usize, len: usize) -> Result<std::ops::Range<usize>, NcStatus> {
    let start = usize::try_from(offset).map_err(|_| NC_E_OUT_OF_RANGE)?;
    let end = start.checked_add(capacity).filter(|&end| end <= len).ok_or(NC_E_OUT_OF_RANGE)?;
    Ok(start..end)
}

/// Copy into caller storage. The output's offset and capacity count elements.
fn copy<T: ComInlineValue>(source: &[T], mut output: NcOutputWriter<'_, T>) -> Result<(), NcStatus> {
    let range = window(output.offset(), output.capacity(), source.len())?;
    output.extend_from_slice(&source[range])
}

#[com_object(persist = false, interfaces(IMesh), ownership = exclusive)]
/// One instance owns the imported buffers until its parent scene is released.
struct Mesh {
    /// Sizes and references checked at publication.
    info: MeshInfo,
    /// Normalized mesh-local vertices.
    vertices: Vec<Vertex>,
    /// Triangle-list indices into vertices.
    indices: Vec<u32>,
}

impl IMesh for Mesh {
    fn info(&self) -> ComResult<MeshInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    fn vertices(&self, output: NcOutputWriter<'_, Vertex>) -> ComResult<(), NcStatus> {
        copy(&self.vertices, output).into()
    }
    fn indices(&self, output: NcOutputWriter<'_, u32>) -> ComResult<(), NcStatus> {
        copy(&self.indices, output).into()
    }
}

#[com_object(persist = false, interfaces(IMaterial), ownership = exclusive)]
/// An immutable description whose indices refer to the same scene's images.
struct Surface {
    /// Authored factors and image references.
    material: Material,
}

impl IMaterial for Surface {
    fn description(&self) -> ComResult<Material, NcStatus> {
        ComResult::Ok(self.material)
    }
}

#[com_object(persist = false, interfaces(IImage), ownership = exclusive)]
/// CPU pixels retained once per source image.
struct DecodedImage {
    /// Row-major RGBA8 image owned by the plugin.
    image: scene::Image,
}

impl IImage for DecodedImage {
    fn size(&self) -> ComResult<ImageSize, NcStatus> {
        ComResult::Ok(ImageSize {
            width: self.image.width,
            height: self.image.height,
        })
    }
    fn pixels(&self, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        copy(&self.image.pixels, output).into()
    }
}

/// The only data retained by a live sampler. Contains no geometry or texture bytes.
struct Clip {
    /// Immutable hierarchy, keyframes and inverse binds.
    rig: Rig,
    /// Maps an instance index to its node or skin.
    bindings: Vec<Binding>,
}

#[com_object(persist = false, interfaces(IAnimation))]
/// Shared factory for independent playback cursors.
struct Animation {
    /// Immutable, thread-local source also retained by every pose.
    clip: Rc<Clip>,
}

impl IAnimation for Animation {
    fn duration(&self) -> ComResult<f32, NcStatus> {
        ComResult::Ok(self.clip.rig.duration)
    }
    fn create_pose(&self) -> ComResult<ComBox<IScenePoseAbi>, NcStatus> {
        let mut sample = scene::Sample::default();
        self.clip.rig.sample(0., &mut sample);
        ComBox::try_new(Pose { clip: self.clip.clone(), sample }).into()
    }
}

#[com_object(persist = false, interfaces(IScenePose), ownership = exclusive)]
/// Time sampling requires an exclusive owner and never changes a sibling pose.
struct Pose {
    /// Shared source, valid even after the animation and scene interfaces drop.
    clip: Rc<Clip>,
    /// Reusable local transforms and sampled world matrices indexed by node.
    sample: scene::Sample,
}

impl IScenePose for Pose {
    fn sample(&mut self, seconds: f32) -> ComResult<(), NcStatus> {
        self.clip.rig.sample(seconds, &mut self.sample);
        ComResult::Ok(())
    }
    fn palette(&self, mesh: u32, mut output: NcOutputWriter<'_, Matrix>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let binding = *self.clip.bindings.get(mesh as usize).ok_or(NC_E_OUT_OF_RANGE)?;
            let count = self.clip.rig.joint_count(binding).max(1);
            for joint in window(output.offset(), output.capacity(), count)? {
                let transform = self.clip.rig.matrix(binding, &self.sample.world, joint);
                output.push(Matrix {
                    columns: transform.col.map(|column| column.to_array()),
                })?;
            }
            Ok(())
        })
    }
}

#[com_object(persist = false, interfaces(IScene))]
/// Immutable scene. Borrowed children cannot escape the owning scene.
struct LoadedScene {
    /// Frozen counts and camera bounds calculated before splitting the importer.
    info: SceneInfo,
    /// Exclusively owned child objects, ordered like the animation bindings.
    meshes: Vec<ComBox<IMeshAbi>>,
    /// Material table, including the fallback.
    materials: Vec<ComBox<IMaterialAbi>>,
    /// Images shared by material index.
    images: Vec<ComBox<IImageAbi>>,
    /// May outlive the scene when the viewer retains it.
    animation: ComArc<IAnimationAbi>,
}

impl LoadedScene {
    /// Move imported buffers into their final owners. Drop all intermediate
    /// owners if any object fails construction before the scene is published.
    fn publish(scene: Scene) -> Result<ComArc<ISceneAbi>, NcStatus> {
        let (center, radius) = scene.bounds();
        let info = SceneInfo {
            meshes: count(scene.primitives.len())?,
            materials: count(scene.materials.len())?,
            images: count(scene.images.len())?,
            center,
            radius,
        };
        let mut bindings = Vec::with_capacity(scene.primitives.len());
        let mut meshes = Vec::with_capacity(scene.primitives.len());
        for primitive in scene.primitives {
            let info = MeshInfo {
                vertices: count(primitive.vertices.len())?,
                indices: count(primitive.indices.len())?,
                material: count(primitive.material)?,
                joints: count(scene.rig.joint_count(primitive.binding))?,
            };
            bindings.push(primitive.binding);
            meshes.push(ComBox::try_new(Mesh {
                info,
                vertices: primitive.vertices,
                indices: primitive.indices,
            })?);
        }
        let materials = scene
            .materials
            .into_iter()
            .map(|material| ComBox::try_new(Surface { material }))
            .collect::<Result<_, _>>()?;
        let images = scene
            .images
            .into_iter()
            .map(|image| ComBox::try_new(DecodedImage { image }))
            .collect::<Result<_, _>>()?;
        let clip = Rc::new(Clip { rig: scene.rig, bindings });
        let animation = ComArc::try_new(Animation { clip })?;
        ComArc::try_new(Self {
            info,
            meshes,
            materials,
            images,
            animation,
        })
    }
}

impl IScene for LoadedScene {
    fn info(&self) -> ComResult<SceneInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    fn mesh(&self, index: u32) -> ComResult<ComRef<'_, IMeshAbi>, NcStatus> {
        self.meshes.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_OUT_OF_RANGE).into()
    }
    fn material(&self, index: u32) -> ComResult<ComRef<'_, IMaterialAbi>, NcStatus> {
        self.materials.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_OUT_OF_RANGE).into()
    }
    fn image(&self, index: u32) -> ComResult<ComRef<'_, IImageAbi>, NcStatus> {
        self.images.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_OUT_OF_RANGE).into()
    }
    fn animation(&self) -> ComResult<ComArc<IAnimationAbi>, NcStatus> {
        ComResult::Ok(self.animation.clone())
    }
}
