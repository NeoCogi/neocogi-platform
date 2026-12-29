// The same rendering loop drives the plugin and the native graphics fixtures.
use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
use camera::{Camera, FrameCamera};
use environment::Environment;
use material::{AtlasLayout, Tile};
use neocogi_com_sdk::{ComResult, ComMut, ComBox, ComArc, NcCopyFromBufferOffset, NcStatus, com_object};
use neocogi_platform_contracts::render::{abi::*, platform::*};
use neocogi_platform_contracts::render::source::{Bytes, PipelineDesc};
use neocogi_platform_contracts::render::geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData};

use scene::{MAX_JOINTS, Scene, VERTEX_STRIDE, floats, matrix_bytes};
use std::{
    cell::Cell,
    rc::Rc,
    time::{Duration, Instant},
};

/// Initial physical viewport. Subsequent frames always query the current drawable extent.
const SIZE: Size = Size { width: 960, height: 720 };
#[com_object(persist = false, interfaces(IRenderStream))]
/// One immutable owned block, retained through synchronous render and captured GPU work.
struct Stream {
    /// Exclusive public block owner; renderer borrows it from this stream.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Stream {
    /// Return a reference to the stream's only sealed block at index zero.
    fn view(&self, _: u64, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if index == 0 {
            ComResult::Ok(self.block.as_com_ref())
        } else {
            ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG)
        }
    }
}

#[com_object(persist = false, interfaces(IInputSink))]
/// Synchronous platform callback adapter; it never mutates the camera or renders reentrantly.
struct InputSink {
    /// One callback per synchronous poll. The shared COM receiver must
    /// publish without borrowing the camera or the window across dispatch.
    event: Rc<Cell<Option<UiInput>>>,
}
impl IInputSink for InputSink {
    /// Validate before publishing even when the viewer will ignore the text payload.
    fn input(&self, event: UiInput, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        if let Err(status) = event.validate(text) {
            return ComResult::Err(status);
        }
        if self.event.get().is_some() {
            return ComResult::Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        }
        self.event.set(Some(event));
        ComResult::Ok(())
    }
}

/// Empty the callback slot even when polling fails. An oversized text
/// event is consumed without a callback, just like a non-input transition.
fn finish_poll(slot: &Cell<Option<UiInput>>, result: ComResult<PollStatus, NcStatus>) -> Result<(PollStatus, Option<UiInput>), NcStatus> {
    let event = slot.take();
    let status = match result {
        ComResult::Err(PLATFORM_E_INPUT_LIMIT) if event.is_none() => PollStatus::Event,
        other => other.into_result()?,
    };
    Ok((status, event))
}

/// Exclusive GPU owners for a primitive; geometry remains immutable during animation.
struct Mesh {
    /// Matches this mesh to its immutable material and sampled transform count.
    material: usize,
    /// Zero denotes a rigid instance with one world matrix.
    joints: usize,
    /// Shares the vertex stream and owns the immutable U32 triangle list.
    geometry: ComBox<IGpuGeometryAbi>,
}

/// Background display is independent of the environment used for material lighting.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Background {
    /// Clear to a solid color while retaining image-based material illumination.
    Hidden,
    /// Draw the HDR environment at infinity with the camera's current orientation.
    Environment,
}

/// Application-owned environment and view settings, shared by mesh and skybox programs.
struct Lighting {
    /// Uniform rectangles survive the single texture upload. No pixels are retained here.
    regions: [environment::Region; environment::REGION_COUNT],
    /// Linear exposure multiplier; one matches the reference viewer's default.
    exposure: f32,
    /// HDR radiance multiplier; one matches the reference viewer's default.
    intensity: f32,
    /// Optional skybox visibility, independent of the material illumination.
    background: Background,
}

impl Lighting {
    /// Separate the frame settings from the validated atlas's unique upload.
    /// The checked cache and bake dimensions fit the drawable size type.
    fn prepare(environment: Environment, exposure: f32, intensity: f32, background: Background) -> (Self, Size, Vec<u8>) {
        let Environment { width, height, pixels, regions } = environment;
        let size = Size {
            width: width as i32,
            height: height as i32,
        };
        (Self { regions, exposure, intensity, background }, size, pixels)
    }
}

/// Immutable texture and region metadata for one imported material.
struct GpuMaterial {
    /// Scene factors retained independently of the decoded source images.
    description: scene::Material,
    /// Exclusive owner of four tiles, including AO packed at metallic/roughness size when present.
    texture: ComBox<IGpuTextureAbi>,
    /// Explicit pixel rectangles, copied into this material's parameter record.
    tiles: [Tile; 4],
    /// One parameter version per selected material and frame, shared by its draws.
    parameters: Uniform,
}

/// Rendering state separate from imported scene semantics and camera interaction.
struct Graphics {
    /// Append all palettes for this recording to as few pages as the device allows.
    palettes: Palettes,
    /// Animation is the only plugin state retained after GPU upload.
    pose: scene::Sampler,
    /// Ordinary winding for rigid and skinned geometry.
    mesh_ccw: ComBox<IGpuPipelineAbi>,
    /// Reverses the front-face definition for a mirrored rigid draw.
    mesh_cw: ComBox<IGpuPipelineAbi>,
    /// Keeps both faces with ordinary winding.
    mesh_two_sided_ccw: ComBox<IGpuPipelineAbi>,
    /// Keeps both faces while preserving a mirrored mesh's authored front face.
    mesh_two_sided_cw: ComBox<IGpuPipelineAbi>,
    /// Procedural full-screen triangle; never writes depth or translates the environment.
    sky_pipeline: ComBox<IGpuPipelineAbi>,
    /// Immutable buffers in the same order as Scene::primitives.
    meshes: Vec<Mesh>,
    /// One exclusive atlas per material used by a mesh, in dense slot order.
    materials: Vec<GpuMaterial>,
    /// RGBE radiance tiles and the linear BRDF lookup share a single sampled image.
    environment: ComBox<IGpuTextureAbi>,
    /// Nearest sampling is required before shader-side decode and bilinear interpolation.
    sampler: ComBox<IGpuSamplerAbi>,
    /// Camera and environment values retain independent bounded upload slots.
    camera: Uniform,
    /// Background has a different camera matrix and therefore its own storage.
    sky: Uniform,
    /// Shared by all material draws and the optional background.
    lighting: Uniform,
}

/// Validate all selected materials without allocating packed pixels or opening the window.
fn prepare_materials(scene: &Scene) -> scene::Result<Vec<AtlasLayout<'_>>> {
    scene.materials.iter().map(|material| AtlasLayout::prepare(material, &scene.images)).collect()
}

/// Every draw binds all 64 matrices, including the identity tail. One
/// complete record is already a multiple of the uniform offset alignment.
const PALETTE_BYTES: usize = MAX_JOINTS * 64;

/// Consecutive primitives share one upload page. Only very large scenes
/// require multiple buffers. The last buffer reserves just its own records.
struct Palettes {
    /// Each allocation holds at most this many complete shader blocks.
    per_buffer: usize,
    /// One page per buffer for the current frame. Draws pin earlier ranges.
    blocks: Vec<Uniform>,
}
impl Palettes {
    /// Size each allocation in 4 KiB records, never individual uniform bytes.
    fn new(mut encoder: ComMut<'_, IRenderEncoderAbi>, count: usize) -> Result<Self, NcStatus> {
        let limit = encoder.capabilities().into_result()?.limits().into_result()?.max_buffer_bytes;
        let per_buffer = usize::try_from(limit / (PALETTE_BYTES as u64)).unwrap_or(usize::MAX);
        if per_buffer == 0 {
            return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        }
        let mut blocks = Vec::new();
        blocks
            .try_reserve_exact(count.div_ceil(per_buffer))
            .map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
        for start in (0..count).step_by(per_buffer) {
            let bytes = (count - start).min(per_buffer) as u64 * PALETTE_BYTES as u64;
            blocks.push(Uniform::new(encoder.as_com_mut(), bytes)?);
        }
        Ok(Self { per_buffer, blocks })
    }
    /// The caller visits consecutive mesh ordinals starting at zero each
    /// frame. Starting a group also discards any partial previous recording.
    fn bind(&mut self, index: usize, mut encoder: ComMut<'_, IRenderEncoderAbi>, view: ComMut<'_, IRenderViewAbi>, data: &[u8]) -> Result<(), NcStatus> {
        let uniform = &mut self.blocks[index / self.per_buffer];
        if index.is_multiple_of(self.per_buffer) {
            uniform.upload(encoder.as_com_mut(), data)?;
        } else {
            let (page, range) = uniform.current.as_mut().ok_or(RENDER_E_STATE)?;
            *range = encoder.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, data)).into_result()?;
        }
        uniform.bind(encoder, view, GpuShaderStage::Vertex, 1)
    }
}

/// One selected shader block per binding. The byte count is the complete block
/// size, including the entire skin palette, not the number of separate binds.
struct Uniform {
    /// Fixed capacity shared by three generations.
    buffer: ComBox<IGpuBufferAbi>,
    /// Reusable by every draw and pass referencing this block.
    current: Option<(ComBox<IGpuBufferPageAbi>, GpuBufferRange)>,
}
impl Uniform {
    /// Storage is reserved at scene load.
    fn new(mut encoder: ComMut<'_, IRenderEncoderAbi>, byte_len: u64) -> Result<Self, NcStatus> {
        let desc = GpuBufferDesc {
            byte_len,
            usage: GpuBufferUsage::UNIFORM,
            memory: GpuMemory::Upload,
        };
        let buffer = encoder.create_buffer(desc, neocogi_com_sdk::ComOption::None).into_result()?;
        Ok(Self { buffer, current: None })
    }
    /// Acquire a free page and retain its exact returned range.
    fn upload(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, bytes: &[u8]) -> Result<(), NcStatus> {
        let mut page = encoder.acquire_upload_page(self.buffer.as_com_mut()).into_result()?;
        let range = encoder.append_buffer(page.as_com_mut(), NcCopyFromBufferOffset::new(0, bytes)).into_result()?;
        self.current = Some((page, range));
        Ok(())
    }
    /// Draw recording retains a separate strong reference.
    fn bind(&self, mut encoder: ComMut<'_, IRenderEncoderAbi>, view: ComMut<'_, IRenderViewAbi>, stage: GpuShaderStage, slot: u32) -> Result<(), NcStatus> {
        let (page, range) = self.current.as_ref().ok_or(RENDER_E_STATE)?;
        encoder.bind_uniform_buffer(view, stage, slot, page.as_com_ref(), *range).into_result()
    }
}

/// Pack and upload one atlas at a time. On failure the partial vector drops
/// all previously created texture owners.
fn upload_materials(mut encoder: ComMut<'_, IRenderEncoderAbi>, layouts: Vec<AtlasLayout<'_>>) -> Result<Vec<GpuMaterial>, NcStatus> {
    let mut materials = Vec::new();
    materials.try_reserve_exact(layouts.len()).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
    for layout in layouts {
        let atlas = layout.pack()?;
        let size = Size {
            width: atlas.width as i32,
            height: atlas.height as i32,
        };
        materials.push(GpuMaterial {
            description: atlas.description,
            texture: texture(encoder.as_com_mut(), size, atlas.pixels)?,
            tiles: atlas.tiles,
            parameters: Uniform::new(encoder.as_com_mut(), u64::from(material::UNIFORM_BYTES))?,
        });
    }
    Ok(materials)
}

/// Pack one selected material with this frame's common eye into the shader layout.
fn pack_parameters(gpu: &GpuMaterial, eye: [f32; 3]) -> Vec<u8> {
    let material = &gpu.description;
    let mut parameters = Vec::with_capacity(material::UNIFORM_BYTES as usize);
    floats(&mut parameters, material.base);
    floats(&mut parameters, material.emissive.into_iter().chain([0.]));
    floats(
        &mut parameters,
        [
            material.metal_rough[0],
            material.metal_rough[1],
            if matches!(material.images[2], scene::ImageSlot::Image(_)) {
                material.normal_scale
            } else {
                0.
            },
            if material.double_sided { 1.0 } else { 0. },
        ],
    );
    floats(&mut parameters, eye.into_iter().chain([0.]));
    for tile in gpu.tiles {
        floats(&mut parameters, [tile.x as f32, tile.y as f32, tile.width as f32, tile.height as f32]);
    }
    parameters
}

impl Graphics {
    /// Uploads all immutable scene data once and validates the shader's exact byte contract.
    fn new(
        mut encoder: ComMut<'_, IRenderEncoderAbi>,
        scene: &Scene,
        materials: Vec<AtlasLayout<'_>>,
        atlas_size: Size,
        pixels: Vec<u8>,
        surface: &ComArc<IRenderSurfaceAbi>,
    ) -> Result<Self, RenderError> {
        if materials.len() != scene.materials.len() {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into());
        }
        let code = Bytes::source(shaders::mesh().into_bytes());
        let vs = encoder.create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
        let fs = encoder.create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
        let mut bindings = vec![
            GpuShaderBinding {
                stage: GpuShaderStage::Vertex,
                slot: 0,
                kind: GpuBindingKind::Uniform(64),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Vertex,
                slot: 1,
                kind: GpuBindingKind::Uniform((MAX_JOINTS * 64) as u32),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(material::UNIFORM_BYTES),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 1,
                kind: GpuBindingKind::Uniform(environment::UNIFORM_BYTES),
            },
        ];
        bindings.extend((0..2).map(|slot| GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        }));
        let mut pipeline = |front_face, cull| -> Result<ComBox<IGpuPipelineAbi>, RenderError> {
            let descriptor = PipelineDesc {
                feedback_varyings: Vec::new(),
                state: GpuPipelineInfo {
                    depth: GpuDepthState {
                        write: true,
                        compare: GpuCompare::Less,
                        ..Default::default()
                    },
                    rasterization: GpuRasterizationState { cull, front_face, ..Default::default() },
                    ..GpuPipelineInfo::default()
                },
                vertex_buffers: vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: VERTEX_STRIDE,
                    step: GpuStepMode::Vertex,
                }],
                attributes: [
                    (GpuVertexFormat::Float32, 3, GpuVertexConversion::Float, 0),
                    (GpuVertexFormat::Float32, 3, GpuVertexConversion::Float, 12),
                    (GpuVertexFormat::Float32, 2, GpuVertexConversion::Float, 24),
                    (GpuVertexFormat::Uint32, 4, GpuVertexConversion::Integer, 32),
                    (GpuVertexFormat::Float32, 4, GpuVertexConversion::Float, 48),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (format, components, conversion, offset))| GpuVertexAttribute::stream(i as u32, 0, offset, format, components, conversion))
                .collect(),
                bindings: bindings.clone(),
            }
            .source()?;
            Ok(encoder
                .create_pipeline(surface.as_com_ref(), descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()?)
        };
        let mesh_ccw = pipeline(GpuFrontFace::Ccw, GpuCullMode::Back)?;
        let mesh_cw = pipeline(GpuFrontFace::Cw, GpuCullMode::Back)?;
        let mesh_two_sided_ccw = pipeline(GpuFrontFace::Ccw, GpuCullMode::None)?;
        let mesh_two_sided_cw = pipeline(GpuFrontFace::Cw, GpuCullMode::None)?;
        let uniform = Uniform::new;
        let mut meshes = Vec::new();
        for primitive in &scene.primitives {
            let mut vertices = Vec::with_capacity(primitive.vertices.len() * VERTEX_STRIDE as usize);
            primitive.vertices.iter().for_each(|v| scene::encode_vertex(v, &mut vertices));
            let element_count = primitive.vertices.len().try_into().map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_RANGE)?;
            let shape = GpuBufferDesc {
                byte_len: vertices.len() as u64,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            };
            let vertices = buffer(encoder.as_com_mut(), shape, vertices)?;
            let vertices = encoder.current_buffer_page(vertices.as_com_ref()).into_result()?;
            let streams = [Some(GpuVertexStream {
                page: vertices.as_com_ref(),
                offset: 0,
                stride: VERTEX_STRIDE,
                element_count,
            })];
            let count = primitive.indices.len().try_into().map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_RANGE)?;
            let geometry = create_geometry(
                &mut encoder.as_com_mut(),
                GpuGeometryDesc {
                    primitive: Default::default(),
                    streams: &streams,
                    indices: Some(GpuIndexDesc {
                        data: GpuIndexData::U32(&primitive.indices),
                        sets_per_page: 0,
                    }),
                    ranges: &[GpuDrawRange { first: 0, count }],
                },
            )?;
            meshes.push(Mesh {
                material: primitive.material,
                joints: primitive.joints,
                geometry,
            });
        }
        let gpu_materials = upload_materials(encoder.as_com_mut(), materials)?;
        let environment_texture = texture(encoder.as_com_mut(), atlas_size, pixels)?;
        let sampler = encoder.create_sampler(GpuSamplerDesc::default()).into_result()?;
        let sky_code = Bytes::source(shaders::skybox().into_bytes());
        let sky_vs = encoder.create_shader(GpuShaderStage::Vertex, sky_code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
        let sky_fs = encoder.create_shader(GpuShaderStage::Fragment, sky_code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
        let sky_description = PipelineDesc {
            bindings: vec![
                GpuShaderBinding {
                    stage: GpuShaderStage::Vertex,
                    slot: 0,
                    kind: GpuBindingKind::Uniform(64),
                },
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 1,
                    kind: GpuBindingKind::Uniform(environment::UNIFORM_BYTES),
                },
                GpuShaderBinding {
                    stage: GpuShaderStage::Fragment,
                    slot: 1,
                    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
                },
            ],
            ..PipelineDesc::default()
        }
        .source()?;
        let sky_pipeline = encoder
            .create_pipeline(surface.as_com_ref(), sky_description.as_com_ref(), sky_vs.as_com_ref(), sky_fs.as_com_ref())
            .into_result()?;
        Ok(Self {
            pose: scene.sampler()?,
            palettes: Palettes::new(encoder.as_com_mut(), meshes.len())?,
            camera: uniform(encoder.as_com_mut(), 64)?,
            sky: uniform(encoder.as_com_mut(), 64)?,
            lighting: uniform(encoder.as_com_mut(), u64::from(environment::UNIFORM_BYTES))?,
            mesh_ccw,
            mesh_cw,
            mesh_two_sided_ccw,
            mesh_two_sided_cw,
            sky_pipeline,
            meshes,
            materials: gpu_materials,
            environment: environment_texture,
            sampler,
        })
    }

    /// Copies this frame's camera/material/palette uniforms and records indexed depth-tested draws.
    fn record(
        &mut self,
        mut encoder: ComMut<'_, IRenderEncoderAbi>,
        camera: &FrameCamera,
        seconds: f32,
        lighting: &Lighting,
        mut view: ComMut<'_, IRenderViewAbi>,
    ) -> Result<(), NcStatus> {
        self.lighting.upload(
            encoder.as_com_mut(),
            &Environment::uniforms(&lighting.regions, lighting.exposure, lighting.intensity),
        )?;
        if lighting.background == Background::Environment {
            self.record_sky(encoder.as_com_mut(), camera, view.as_com_mut())?;
        }
        self.pose.sample(seconds)?;
        self.bind_environment(encoder.as_com_mut(), view.as_com_mut())?;
        let mut frame = Vec::with_capacity(64);
        matrix_bytes(&mut frame, camera.view_projection());
        self.camera.upload(encoder.as_com_mut(), &frame)?;
        self.camera.bind(encoder.as_com_mut(), view.as_com_mut(), GpuShaderStage::Vertex, 0)?;
        let eye = camera.eye();
        // Upload all selected materials before recording draws. The renderer captures
        // uniform versions at each draw, so shared slots cannot change mid-recording.
        for material in &mut self.materials {
            material.parameters.upload(encoder.as_com_mut(), &pack_parameters(material, eye))?;
        }
        let mut skin = Vec::with_capacity(PALETTE_BYTES);
        for (index, mesh) in self.meshes.iter().enumerate() {
            let mut palette = self.pose.palette(index, mesh.joints)?.peekable();
            let mirrored = mesh.joints == 0 && palette.peek().is_some_and(mirrored_basis);
            let gpu_material = &self.materials[mesh.material];
            let material = &gpu_material.description;
            let pipeline = match (mirrored, material.double_sided) {
                (false, false) => &self.mesh_ccw,
                (true, false) => &self.mesh_cw,
                (false, true) => &self.mesh_two_sided_ccw,
                (true, true) => &self.mesh_two_sided_cw,
            };
            encoder.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result()?;
            skin.clear();
            for _ in 0..MAX_JOINTS {
                matrix_bytes(&mut skin, palette.next().unwrap_or_else(rs_math3d::Mat4f::identity));
            }
            self.palettes.bind(index, encoder.as_com_mut(), view.as_com_mut(), &skin)?;
            gpu_material
                .parameters
                .bind(encoder.as_com_mut(), view.as_com_mut(), GpuShaderStage::Fragment, 0)?;
            encoder
                .bind_texture(
                    view.as_com_mut(),
                    GpuShaderStage::Fragment,
                    0,
                    gpu_material.texture.as_com_ref(),
                    Default::default(),
                    self.sampler.as_com_ref(),
                )
                .into_result()?;
            encoder.draw_geometry(view.as_com_mut(), mesh.geometry.as_com_ref(), 0, 1).into_result()?;
        }
        Ok(())
    }
}

/// Classifies the sampled rigid world transform, including inherited mirrors.
/// Wide arithmetic avoids underflow or overflow while classifying a finite f32 basis.
fn mirrored_basis(world: &rs_math3d::Mat4f) -> bool {
    let linear = rs_math3d::Mat3d {
        col: std::array::from_fn(|column| {
            let axis = world.col[column];
            rs_math3d::Vec3d::new(f64::from(axis.x), f64::from(axis.y), f64::from(axis.z))
        }),
    };
    let determinant = linear.determinant();
    determinant.is_finite() && determinant < 0.0
}

impl Graphics {
    /// Binds the same environment and uniform settings for mesh and background rendering.
    fn bind_environment(&self, mut encoder: ComMut<'_, IRenderEncoderAbi>, mut view: ComMut<'_, IRenderViewAbi>) -> Result<(), NcStatus> {
        self.lighting.bind(encoder.as_com_mut(), view.as_com_mut(), GpuShaderStage::Fragment, 1)?;
        encoder
            .bind_texture(
                view.as_com_mut(),
                GpuShaderStage::Fragment,
                1,
                self.environment.as_com_ref(),
                Default::default(),
                self.sampler.as_com_ref(),
            )
            .into_result()
    }

    /// Draws a depth-preserving full-screen environment at infinity, before mesh geometry.
    fn record_sky(&mut self, mut encoder: ComMut<'_, IRenderEncoderAbi>, camera: &FrameCamera, mut view: ComMut<'_, IRenderViewAbi>) -> Result<(), NcStatus> {
        let mut rays = Vec::with_capacity(64);
        matrix_bytes(&mut rays, camera.sky_basis());
        self.sky.upload(encoder.as_com_mut(), &rays)?;
        encoder.bind_pipeline(view.as_com_mut(), self.sky_pipeline.as_com_ref()).into_result()?;
        self.bind_environment(encoder.as_com_mut(), view.as_com_mut())?;
        self.sky.bind(encoder.as_com_mut(), view.as_com_mut(), GpuShaderStage::Vertex, 0)?;
        encoder.draw(view.as_com_mut(), 3, 1, 0).into_result()
    }
}

/// Publishes complete initialized buffer bytes; the caller retains the returned exclusive owner.
fn buffer(mut encoder: ComMut<'_, IRenderEncoderAbi>, desc: GpuBufferDesc, bytes: Vec<u8>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
    encoder
        .create_buffer(desc, neocogi_com_sdk::ComOption::Some(Bytes::source(bytes).as_com_ref()))
        .into_result()
}

/// Uploads one tightly packed UNORM image. Color conversion belongs to the example shader.
fn texture(mut encoder: ComMut<'_, IRenderEncoderAbi>, size: Size, pixels: Vec<u8>) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
    encoder
        .create_texture(
            GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
            neocogi_com_sdk::ComOption::Some(Bytes::source(pixels).as_com_ref()),
        )
        .into_result()
}

/// The window and its registered framebuffer target.
struct Target {
    /// Owns input and the only rendering device for this session.
    window: ComBox<IPlatformWindowAbi>,
    /// Identifies the exact destination of recorded views.
    surface: ComArc<IRenderSurfaceAbi>,
}
impl Target {
    /// Select the framebuffer once for this session.
    fn new(mut window: ComBox<IPlatformWindowAbi>) -> Result<Self, NcStatus> {
        let mut device = window.device().into_result()?;
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        Ok(Self { window, surface })
    }

    /// Validate the camera before maintenance, recording or upload.
    fn render(&mut self, graphics: &mut Graphics, camera: &Camera, seconds: f32, lighting: &Lighting, invocation: u64) -> Result<(), RenderError> {
        let camera = camera.frame()?;
        self.submit(camera.drawable_size(), invocation, |encoder, view| {
            graphics.record(encoder, &camera, seconds, lighting, view)
        })
    }

    /// Owns the complete recording/sealing boundary for either a scene or a sky-only probe.
    fn submit(
        &mut self,
        size: Size,
        invocation: u64,
        record: impl FnOnce(ComMut<'_, IRenderEncoderAbi>, ComMut<'_, IRenderViewAbi>) -> Result<(), NcStatus>,
    ) -> Result<(), RenderError> {
        let mut device = self.window.device().into_result()?;
        device.maintain()?;
        let mut frame = device.begin_frame().into_result()?;
        let mut encoder = self.window.encoder().into_result()?;
        let bounds = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let mut view = encoder
            .begin_view(frame.as_com_mut(), self.surface.as_com_ref(), RenderViewRoot { local: bounds, target: bounds })
            .into_result()?;
        encoder.clear_depth(view.as_com_mut(), 1.0).into_result()?;
        record(encoder.as_com_mut(), view.as_com_mut())?;
        encoder.end_view(view.as_com_mut()).into_result()?;
        let stream: ComArc<IRenderStreamAbi> = ComArc::try_new(Stream {
            block: encoder.take_block(frame.as_com_mut()).into_result()?,
        })?;
        encoder.end_frame(frame.as_com_mut()).into_result()?;
        self.window.device().into_result()?.render_window(
            RenderInfo {
                size,
                clear: 0xff202631,
                invocation,
                block_count: 1,
            },
            stream.as_com_ref(),
        )
    }
}

/// Present an already imported scene. The caller owns the Platform and receives
/// the completed frame count or this operation's owned diagnostic.
fn present(
    scene: Scene,
    platform: neocogi_com_sdk::ComRef<'_, PlatformAbi>,
    title: &str,
    environment: &std::path::Path,
    options: ViewerOptions,
) -> scene::Result<u64> {
    let materials = prepare_materials(&scene)?;
    let (mut lighting, atlas_size, pixels) = Lighting::prepare(
        Environment::load(environment)?,
        options.exposure,
        1.0,
        if options.skybox { Background::Environment } else { Background::Hidden },
    );

    // Keep the scene alive through layout consumption. Only the independent pose,
    // GPU owners, material factors and bounds are needed for the render loop.
    let (mut target, mut graphics) = (|| -> Result<_, RenderError> {
        let window = platform.create_window(NcCopyFromBufferOffset::new(0, title.as_bytes()), SIZE)?;
        let mut target = Target::new(window)?;
        let graphics = Graphics::new(target.window.encoder().into_result()?, &scene, materials, atlas_size, pixels, &target.surface)?;
        Ok((target, graphics))
    })()
    .map_err(|error| error.to_string())?;
    let (center, radius) = scene.bounds();
    drop(scene);

    let result = (|| -> Result<u64, RenderError> {
        let mut camera = Camera::new(center, radius, target.window.device().into_result()?.synchronize_size().into_result()?);
        let slot = Rc::new(Cell::new(None));
        let sink: ComArc<IInputSinkAbi> = ComArc::try_new(InputSink { event: slot.clone() })?;
        let mut previous = Instant::now();
        let mut seconds = 0.;
        let mut paused = false;
        let mut rendered = 0;
        'frames: loop {
            let tick = Instant::now();
            if !paused {
                seconds += tick.duration_since(previous).as_secs_f32();
            }
            previous = tick;
            camera.resize(target.window.device().into_result()?.synchronize_size().into_result()?);
            loop {
                let (status, event) = finish_poll(&slot, target.window.poll(sink.as_com_ref()))?;
                if let Some(event) = event {
                    if let UiInput::Key(key) = &event
                        && matches!(key.action, KeyAction::Pressed { repeat: false })
                    {
                        match key.key {
                            KeyCode::Escape => break 'frames,
                            KeyCode::Space => paused = !paused,
                            KeyCode::Character(scalar) if scalar == u32::from('b') || scalar == u32::from('B') => {
                                lighting.background = match lighting.background {
                                    Background::Hidden => Background::Environment,
                                    Background::Environment => Background::Hidden,
                                }
                            }
                            KeyCode::Character(scalar) if scalar == u32::from('r') || scalar == u32::from('R') => {
                                // Polling may have changed the drawable since the start of the frame.
                                camera.resize(target.window.device().into_result()?.synchronize_size().into_result()?);
                                camera.reset();
                            }
                            _ => {}
                        }
                    }
                    camera.input(event);
                }
                if status == PollStatus::Close {
                    break 'frames;
                }
                if status == PollStatus::Idle {
                    break;
                }
            }
            let size = target.window.device().into_result()?.synchronize_size().into_result()?;
            camera.resize(size);
            if size.width > 0 && size.height > 0 {
                match target.render(
                    &mut graphics,
                    &camera,
                    match options.playback {
                        Playback::Live => seconds,
                        Playback::Fixed(time) => time,
                    },
                    &lighting,
                    rendered + 1,
                ) {
                    Ok(()) => {
                        rendered += 1;
                        if options.frames != 0 && rendered >= options.frames {
                            break;
                        }
                        if options.no_frame_cap {
                            continue;
                        }
                    }
                    Err(error) if error.status == RENDER_E_WINDOW_RETRY => {}
                    Err(error) => return Err(error),
                }
            }
            // Always back off on suspension or retry, even during an uncapped run.
            std::thread::sleep(Duration::from_millis(8));
        }
        Ok(rendered)
    })();
    result.map_err(|error| error.to_string())
}
