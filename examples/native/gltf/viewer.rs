//! Native viewer using the example scene contract and public Platform graphics interfaces.
//! The application owns its resource group and every GPU resource until the loop ends.

#[path = "camera.rs"]
mod camera;
#[path = "environment.rs"]
mod environment;
#[path = "material.rs"]
mod material;
#[path = "scene.rs"]
mod scene;

use camera::{Camera, FrameCamera};
use environment::Environment;
use material::{MaterialAtlas, Tile};
use neocogi_com_sdk::{ComResult, ComBox, ComArc, NcCopyFromBufferOffset, NcStatus, com_object};
use neocogi_platform_examples::sdk::render::{abi::*, platform::*};
use neocogi_platform_examples::sdk::render::source::{Bytes, PipelineDesc};
use neocogi_platform_examples::sdk::render::buffer::{TypedGpuBuffer, TypedGpuBufferDesc, TypedGpuBufferFactory};
use scene::{MAX_JOINTS, Scene, VERTEX_STRIDE, floats, matrix_bytes};
use std::{
    cell::RefCell,
    path::PathBuf,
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
    /// Lends the block for the stream borrow after checking the contribution index.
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
    /// Interior mutability is required by IInputSink::input(&self). The application drains
    /// these owned events only after window.poll returns, with no borrow across COM calls.
    events: Rc<RefCell<Vec<UiInput>>>,
}
impl IInputSink for InputSink {
    /// Copies normalized nontext input; this viewer has no text-editing state.
    fn input(&self, event: UiInput, _: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        self.events.borrow_mut().push(event);
        ComResult::Ok(())
    }
}

/// Exclusive GPU owners for a primitive; geometry remains immutable during animation.
struct Mesh {
    /// Matches this mesh to its immutable material and sampled transform count.
    material: usize,
    /// Zero denotes a rigid instance with one world matrix.
    joints: usize,
    /// Packed 64-byte mesh-local vertex stream.
    vertices: ComBox<IGpuBufferAbi>,
    /// Explicit little-endian U32 triangle list.
    indices: ComBox<IGpuBufferAbi>,
    /// Checked count submitted for each indexed draw.
    count: u32,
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
    /// Validated CPU atlas and its authoritative region/uniform layout.
    environment: Environment,
    /// Linear exposure multiplier; one matches the reference viewer's default.
    exposure: f32,
    /// HDR radiance multiplier; one matches the reference viewer's default.
    intensity: f32,
    /// Optional skybox visibility, independent of the material illumination.
    background: Background,
}

/// Immutable texture and region metadata for one imported material.
struct GpuMaterial {
    /// Scene factors retained independently of the decoded source images.
    description: scene::Material,
    /// Exclusive owner of its four full-resolution map tiles (including packed AO).
    texture: ComBox<IGpuBufferAbi>,
    /// Explicit pixel rectangles, copied with each primitive's material parameters.
    tiles: [Tile; 4],
}

/// Rendering state separate from imported scene semantics and camera interaction.
struct Graphics {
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
    /// One exclusive atlas per imported material, including the default material.
    materials: Vec<GpuMaterial>,
    /// RGBE radiance tiles and the linear BRDF lookup share a single sampled image.
    environment: ComBox<IGpuBufferAbi>,
    /// Nearest sampling is required before shader-side decode and bilinear interpolation.
    sampler: ComBox<IGpuSamplerAbi>,
    /// Camera and environment values retain independent bounded upload slots.
    camera: TypedGpuBuffer<u8>,
    /// Background has a different camera matrix and therefore its own storage.
    sky: TypedGpuBuffer<u8>,
    /// Shared by all material draws and the optional background.
    lighting: TypedGpuBuffer<u8>,
    /// Each primitive is updated once per frame, never between its own captures.
    skins: Vec<TypedGpuBuffer<u8>>,
    /// Per-primitive material/camera packing, independent of the backend driver.
    parameters: Vec<TypedGpuBuffer<u8>>,
}

/// Resolves all scene material references before entering native resource creation.
fn prepare_materials(scene: &Scene) -> scene::Result<Vec<MaterialAtlas>> {
    scene.materials.iter().map(|material| MaterialAtlas::prepare(material, &scene.images)).collect()
}

impl Graphics {
    /// Uploads all immutable scene data once and validates the shader's exact byte contract.
    fn new(scene: &Scene, materials: Vec<MaterialAtlas>, environment: &Environment, resources: &ComArc<IRenderResourcesAbi>) -> Result<Self, RenderError> {
        if materials.len() != scene.materials.len() {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into());
        }
        let code = Bytes::source(neocogi_platform_examples::shaders::mesh().into_bytes());
        let vs = resources.create_shader(GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
        let fs = resources.create_shader(GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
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
            kind: GpuBindingKind::SampledTexture,
        }));
        let pipeline = |front_face, cull| -> Result<ComBox<IGpuPipelineAbi>, RenderError> {
            let descriptor = PipelineDesc {
                state: GpuPipelineInfo {
                    depth_write: true,
                    depth_compare: GpuCompare::Less,
                    cull,
                    front_face,
                    ..GpuPipelineInfo::default()
                },
                vertex_buffers: vec![GpuVertexBufferLayout {
                    slot: 0,
                    stride: VERTEX_STRIDE,
                    step: GpuStepMode::Vertex,
                }],
                attributes: [
                    (GpuVertexFormat::Float32x3, 0),
                    (GpuVertexFormat::Float32x3, 12),
                    (GpuVertexFormat::Float32x2, 24),
                    (GpuVertexFormat::Uint32x4, 32),
                    (GpuVertexFormat::Float32x4, 48),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (format, offset))| GpuVertexAttribute {
                    location: i as u32,
                    slot: 0,
                    format,
                    offset,
                })
                .collect(),
                bindings: bindings.clone(),
            }
            .source()?;
            Ok(resources
                .create_pipeline(descriptor.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()?)
        };
        let mesh_ccw = pipeline(GpuFrontFace::Ccw, GpuCullMode::Back)?;
        let mesh_cw = pipeline(GpuFrontFace::Cw, GpuCullMode::Back)?;
        let mesh_two_sided_ccw = pipeline(GpuFrontFace::Ccw, GpuCullMode::None)?;
        let mesh_two_sided_cw = pipeline(GpuFrontFace::Cw, GpuCullMode::None)?;
        let mut meshes = Vec::new();
        for primitive in &scene.primitives {
            let mut vertices = Vec::with_capacity(primitive.vertices.len() * VERTEX_STRIDE as usize);
            primitive.vertices.iter().for_each(|v| scene::encode_vertex(v, &mut vertices));
            let indices: Vec<_> = primitive.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            meshes.push(Mesh {
                material: primitive.material,
                joints: primitive.joints,
                vertices: buffer(resources, GpuBufferRole::Vertex, vertices)?,
                indices: buffer(resources, GpuBufferRole::Index, indices)?,
                count: primitive.indices.len().try_into().map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_RANGE)?,
            });
        }
        let mut gpu_materials = Vec::with_capacity(materials.len());
        for (atlas, &description) in materials.into_iter().zip(&scene.materials) {
            gpu_materials.push(GpuMaterial {
                description,
                texture: texture(
                    resources,
                    Size {
                        width: atlas.width as i32,
                        height: atlas.height as i32,
                    },
                    atlas.pixels,
                )?,
                tiles: atlas.tiles,
            });
        }
        let environment_texture = texture(
            resources,
            Size {
                width: environment.width as i32,
                height: environment.height as i32,
            },
            environment.pixels.clone(),
        )?;
        let sampler = resources.create_sampler(GpuSamplerDesc::default()).into_result()?;
        let sky_code = Bytes::source(neocogi_platform_examples::shaders::skybox().into_bytes());
        let sky_vs = resources.create_shader(GpuShaderStage::Vertex, sky_code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))?;
        let sky_fs = resources.create_shader(GpuShaderStage::Fragment, sky_code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))?;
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
                    kind: GpuBindingKind::SampledTexture,
                },
            ],
            ..PipelineDesc::default()
        }
        .source()?;
        let sky_pipeline = resources
            .create_pipeline(sky_description.as_com_ref(), sky_vs.as_com_ref(), sky_fs.as_com_ref())
            .into_result()?;
        let factory = TypedGpuBufferFactory::new(resources.clone());
        let uniform = |size| factory.create_streamed(TypedGpuBufferDesc::Uniform { element_count: size });
        let skins = (0..scene.primitives.len())
            .map(|_| uniform((MAX_JOINTS * 64) as u64))
            .collect::<Result<_, _>>()?;
        let parameters = (0..scene.primitives.len())
            .map(|_| uniform(u64::from(material::UNIFORM_BYTES)))
            .collect::<Result<_, _>>()?;
        Ok(Self {
            pose: scene.sampler()?,
            camera: uniform(64)?,
            sky: uniform(64)?,
            lighting: uniform(u64::from(environment::UNIFORM_BYTES))?,
            skins,
            parameters,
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
    fn record(&mut self, camera: &FrameCamera, seconds: f32, lighting: &Lighting, view: &mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus> {
        if lighting.background == Background::Environment {
            self.record_sky(camera, lighting, view)?;
        } else {
            self.lighting.upload(0, &lighting.environment.uniforms(lighting.exposure, lighting.intensity))?;
        }
        self.pose.sample(seconds)?;
        self.bind_environment(lighting, view)?;
        let mut frame = Vec::with_capacity(64);
        matrix_bytes(&mut frame, camera.view_projection());
        self.camera.upload(0, &frame)?;
        view.bind_uniform_buffer(GpuShaderStage::Vertex, 0, self.camera.as_gpu_buffer(), 0, 64)
            .into_result()?;
        let eye = camera.eye();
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
            view.bind_pipeline(pipeline.as_com_ref()).into_result()?;
            let mut skin = Vec::with_capacity(MAX_JOINTS * 64);
            for _ in 0..MAX_JOINTS {
                matrix_bytes(&mut skin, palette.next().unwrap_or_else(rs_math3d::Mat4f::identity));
            }
            self.skins[index].upload(0, &skin)?;
            view.bind_uniform_buffer(GpuShaderStage::Vertex, 1, self.skins[index].as_gpu_buffer(), 0, skin.len() as u64)
                .into_result()?;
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
                    if material.double_sided { 1.0 } else { 0.0 },
                ],
            );
            floats(&mut parameters, eye.into_iter().chain([0.]));
            for tile in gpu_material.tiles {
                floats(&mut parameters, [tile.x as f32, tile.y as f32, tile.width as f32, tile.height as f32]);
            }
            self.parameters[index].upload(0, &parameters)?;
            view.bind_uniform_buffer(GpuShaderStage::Fragment, 0, self.parameters[index].as_gpu_buffer(), 0, parameters.len() as u64)
                .into_result()?;
            view.bind_texture(GpuShaderStage::Fragment, 0, gpu_material.texture.as_com_ref(), self.sampler.as_com_ref())
                .into_result()?;
            view.bind_vertex_buffer(0, mesh.vertices.as_com_ref(), 0).into_result()?;
            view.bind_index_buffer(mesh.indices.as_com_ref(), GpuIndexFormat::U32, 0).into_result()?;
            view.draw_indexed(mesh.count, 1, 0).into_result()?;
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
    fn bind_environment(&self, _lighting: &Lighting, view: &mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus> {
        view.bind_uniform_buffer(
            GpuShaderStage::Fragment,
            1,
            self.lighting.as_gpu_buffer(),
            0,
            u64::from(environment::UNIFORM_BYTES),
        )
        .into_result()?;
        view.bind_texture(GpuShaderStage::Fragment, 1, self.environment.as_com_ref(), self.sampler.as_com_ref())
            .into_result()
    }

    /// Draws a depth-preserving full-screen environment at infinity, before mesh geometry.
    fn record_sky(&mut self, camera: &FrameCamera, lighting: &Lighting, view: &mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus> {
        self.lighting.upload(0, &lighting.environment.uniforms(lighting.exposure, lighting.intensity))?;
        let mut rays = Vec::with_capacity(64);
        matrix_bytes(&mut rays, camera.sky_basis());
        self.sky.upload(0, &rays)?;
        view.bind_pipeline(self.sky_pipeline.as_com_ref()).into_result()?;
        self.bind_environment(lighting, view)?;
        view.bind_uniform_buffer(GpuShaderStage::Vertex, 0, self.sky.as_gpu_buffer(), 0, 64)
            .into_result()?;
        view.draw(3, 1, 0).into_result()
    }
}

/// Publishes complete initialized buffer bytes; the caller retains the returned exclusive owner.
fn buffer(resources: &ComArc<IRenderResourcesAbi>, role: GpuBufferRole, bytes: Vec<u8>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
    resources
        .create_static_buffer(GpuBufferDesc::linear(role, bytes.len() as u64)?, Bytes::source(bytes).as_com_ref())
        .into_result()
}

/// Uploads one tightly packed UNORM image. Color conversion belongs to the example shader.
fn texture(resources: &ComArc<IRenderResourcesAbi>, size: Size, pixels: Vec<u8>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
    resources
        .create_static_buffer(
            GpuBufferDesc::Texture {
                size,
                format: GpuTextureFormat::Rgba8Unorm,
                mip_count: 1,
            },
            Bytes::source(pixels).as_com_ref(),
        )
        .into_result()
}

/// Host-owned native target and its resource-group admission controller, separate from scene resources.
struct Target {
    /// Native window/event lifetime and current drawable extent.
    window: ComArc<IPlatformWindowAbi>,
    /// Synchronous renderer for this exact window and device.
    renderer: ComArc<IRendererAbi>,
    /// Trusted maintenance and recording capability for this device.
    host: ComArc<IRenderHostAbi>,
    /// Restricted resource factory used by this example's geometry.
    resources: ComArc<IRenderResourcesAbi>,
    /// Retains domain admission for the entire loop; factory observers cannot own its authority.
    _domain: ComBox<IRenderResourceGroupAbi>,
}
impl Target {
    /// Selects a view of this window's existing framebuffer before creating the scene's resource group.
    /// Default permissions allow depth-tested 3D drawing and buffer updates for animation. The temporary
    /// surface capability can drop after construction: the group retains its immutable target metadata.
    fn new(window: ComArc<IPlatformWindowAbi>) -> Result<Self, NcStatus> {
        let groups: ComArc<IRenderResourceGroupFactoryAbi> = window.query()?;
        let surface = window
            .query::<IRenderSurfaceFactoryAbi>()?
            .create_surface(RenderSurfaceDesc::Framebuffer)
            .into_result()?;
        let domain = groups
            .create_group(RenderGroupLimits::default(), surface.as_com_ref(), RenderGroupPermissions::default())
            .into_result()?;
        Ok(Self {
            renderer: window.query()?,
            host: window.graphics_host().into_result()?,
            resources: domain.resources().into_result()?,
            _domain: domain,
            window,
        })
    }

    /// Validates one camera snapshot before the host, recorder or GPU receives any work.
    fn render(&self, graphics: &mut Graphics, camera: &Camera, seconds: f32, lighting: &Lighting, invocation: u64) -> Result<(), RenderError> {
        let camera = camera.frame()?;
        self.submit(camera.drawable_size(), invocation, |view| graphics.record(&camera, seconds, lighting, view))
    }

    /// Owns the complete recording/sealing boundary for either a scene or a sky-only probe.
    fn submit(&self, size: Size, invocation: u64, record: impl FnOnce(&mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus>) -> Result<(), RenderError> {
        self.host.maintain()?;
        let broker = self.host.recording_broker().into_result()?;
        let mut frame = broker.begin_frame().into_result()?;
        let bounds = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let mut session = frame
            .begin_view(RenderViewRoot { local: bounds, target: bounds }, self.resources.as_com_ref())
            .into_result()?;
        let mut view = session.view().into_result()?;
        record(&mut view)?;
        view.finish().into_result()?;
        let stream: ComArc<IRenderStreamAbi> = ComArc::try_new(Stream {
            block: session.take_block().into_result()?,
        })?;
        frame.finish().into_result()?;
        self.renderer.render(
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

/// CLI values are parsed before host/window creation, including help and error handling.
struct Options {
    /// Optional expected backend; absent accepts the deployed platform library's compiled backend.
    backend: Option<String>,
    /// Default pinned model path, or an explicitly supplied local compatible glTF/GLB.
    asset: PathBuf,
    /// External floating-point HDR panorama; these sample model files contain no environment.
    environment: PathBuf,
    /// Positive linear exposure multiplier, applied after summing HDR radiance.
    exposure: f32,
    /// Background visibility; hiding it leaves material lighting enabled.
    background: Background,
    /// Optional bounded run for acceptance; absent keeps the interactive viewer open.
    frames: Option<u64>,
    /// Explicit fixed animation sample for reproducible inspection; absent uses elapsed seconds.
    time: Option<f32>,
}
impl Options {
    /// Parses the small native-only command line; malformed options never start graphics.
    fn parse(model: &str, args: impl Iterator<Item = String>) -> scene::Result<Option<Self>> {
        let launch = neocogi_platform_examples::LaunchArguments::parse(args).map_err(|error| error.to_string())?;
        let assets = neocogi_platform_examples::assets_directory().map_err(|error| error.to_string())?;
        let mut options = Self {
            backend: launch.backend,
            asset: assets.join(format!("{model}.glb")),
            environment: assets.join("Cannon_Exterior.hdr"),
            exposure: 1.0,
            background: Background::Environment,
            frames: None,
            time: None,
        };
        let mut args = launch.arguments.into_iter();
        while let Some(option) = args.next() {
            if option == "--help" {
                println!(
                    "{model}: [--backend NAME] [--asset PATH] [--environment HDR] [--exposure MULTIPLIER] [--no-skybox] [--frames N] [--time SECONDS]\nLeft drag: arcball rotation. Right/middle drag: pan. Wheel: zoom. R: reset. B: skybox. Space: pause. Escape: close."
                );
                return Ok(None);
            }
            if option == "--no-skybox" {
                options.background = Background::Hidden;
                continue;
            }
            let value = args.next().ok_or_else(|| format!("missing value for {option}"))?;
            match option.as_str() {
                "--asset" => options.asset = PathBuf::from(value),
                "--environment" => options.environment = PathBuf::from(value),
                "--exposure" => {
                    options.exposure = value
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .ok_or("--exposure requires a positive finite multiplier")?
                }
                "--frames" => options.frames = Some(value.parse().ok().filter(|v| *v > 0).ok_or("--frames requires a positive integer")?),
                "--time" => {
                    options.time = Some(
                        value
                            .parse::<f32>()
                            .ok()
                            .filter(|v| v.is_finite() && *v >= 0.)
                            .ok_or("--time requires finite nonnegative seconds")?,
                    )
                }
                _ => return Err(format!("unknown option {option}")),
            }
        }
        Ok(Some(options))
    }
}

/// Starts either requested example; all application errors retain readable scene/GPU context.
pub fn run(model: &str) -> scene::Result<()> {
    let Some(options) = Options::parse(model, std::env::args().skip(1))? else {
        return Ok(());
    };
    // Resolve deployment before parsing models or baking HDR lighting. Help and
    // option errors above still need neither plugins nor a graphics device.
    let platform = neocogi_platform_examples::acquire_platform(options.backend.as_deref()).map_err(|error| format!("graphics setup: {error}"))?;
    let scene = Scene::load(&options.asset)?;
    let materials = prepare_materials(&scene)?;
    let mut lighting = Lighting {
        environment: Environment::load(&options.environment)?,
        exposure: options.exposure,
        intensity: 1.0,
        background: options.background,
    };
    let title = format!("NeoCogi glTF — {model}");
    let result = (|| -> Result<(), RenderError> {
        let window = platform.create_window(NcCopyFromBufferOffset::new(0, title.as_bytes()), SIZE)?;
        let target = Target::new(window)?;
        let window = &target.window;
        let mut graphics = Graphics::new(&scene, materials, &lighting.environment, &target.resources)?;
        let (center, radius) = scene.bounds();
        // Rendering retains only GPU resources, material factors and a live pose.
        drop(scene);
        let mut camera = Camera::new(center, radius, window.size().into_result()?);
        let events = Rc::new(RefCell::new(Vec::new()));
        let sink: ComArc<IInputSinkAbi> = ComArc::try_new(InputSink { events: events.clone() })?;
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
            camera.resize(window.size().into_result()?);
            loop {
                let status = match window.poll(sink.as_com_ref()) {
                    ComResult::Err(PLATFORM_E_INPUT_LIMIT) => continue,
                    result => result.into_result()?,
                };
                // End the callback's borrow before changing camera/application state.
                let batch = std::mem::take(&mut *events.borrow_mut());
                for event in batch {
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
                            KeyCode::Character(scalar) if scalar == u32::from('r') || scalar == u32::from('R') => camera.reset(),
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
            let size = window.size().into_result()?;
            camera.resize(size);
            if size.width > 0 && size.height > 0 {
                match target.render(&mut graphics, &camera, options.time.unwrap_or(seconds), &lighting, rendered + 1) {
                    Ok(()) => rendered += 1,
                    Err(error) if error.status == RENDER_E_WINDOW_RETRY => {}
                    Err(error) => return Err(error),
                }
                if options.frames.is_some_and(|limit| rendered >= limit) {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        println!("Rendered {rendered} {model} frames.");
        Ok(())
    })();
    result.map_err(|error| format!("{model}: {error}"))
}

#[cfg(test)]
#[path = "viewer_tests.rs"]
mod tests;
