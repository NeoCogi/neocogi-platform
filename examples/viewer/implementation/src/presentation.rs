// The same rendering loop drives the plugin and the native graphics fixtures.
use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
use camera::{Camera, FrameCamera};
use environment::Environment;
use material::{AtlasLayout, Tile};
use neocogi_com_sdk::{ComResult, ComBox, ComArc, NcCopyFromBufferOffset, NcStatus, com_object};
use neocogi_platform_contracts::render::{abi::*, platform::*};
use neocogi_platform_contracts::render::source::{Bytes, PipelineDesc};
use neocogi_platform_contracts::render::buffer::{TypedGpuBuffer, TypedGpuBufferDesc, TypedGpuBufferFactory};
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
    /// One callback per synchronous poll. The shared COM receiver must
    /// publish without borrowing the camera or the window across dispatch.
    event: Rc<Cell<Option<UiInput>>>,
}
impl IInputSink for InputSink {
    /// Copies normalized nontext input; this viewer has no text-editing state.
    fn input(&self, event: UiInput, _: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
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
    /// This instance's sampled palette is captured by its own draw.
    skin: TypedGpuBuffer<u8>,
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
    /// Exclusive owner of its four full-resolution map tiles (including packed AO).
    texture: ComBox<IGpuBufferAbi>,
    /// Explicit pixel rectangles, copied into this material's parameter record.
    tiles: [Tile; 4],
    /// One parameter version per selected material and frame, shared by its draws.
    parameters: TypedGpuBuffer<u8>,
}

/// Test-only counts after successful uploads against real driver-owned buffers.
#[cfg(test)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct UploadCounts {
    /// Material parameter versions uploaded this frame.
    materials: usize,
    /// Mesh palette versions uploaded this frame.
    skins: usize,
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
    /// One exclusive atlas per material used by a mesh, in dense slot order.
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
    /// Successful upload calls observed after each test recording.
    #[cfg(test)]
    upload_counts: UploadCounts,
}

/// Validate all selected materials without allocating packed pixels or opening the window.
fn prepare_materials(scene: &Scene) -> scene::Result<Vec<AtlasLayout<'_>>> {
    scene.materials.iter().map(|material| AtlasLayout::prepare(material, &scene.images)).collect()
}

/// Pack and upload one atlas at a time. On failure the partial vector drops
/// all previously created texture owners before the caller closes the group.
fn upload_materials(layouts: Vec<AtlasLayout<'_>>, resources: &ComArc<IRenderResourcesAbi>) -> Result<Vec<GpuMaterial>, NcStatus> {
    let mut materials = Vec::new();
    materials.try_reserve_exact(layouts.len()).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
    let factory = TypedGpuBufferFactory::new(resources.clone());
    for layout in layouts {
        let atlas = layout.pack()?;
        let size = Size {
            width: atlas.width as i32,
            height: atlas.height as i32,
        };
        materials.push(GpuMaterial {
            description: atlas.description,
            texture: texture(resources, size, atlas.pixels)?,
            tiles: atlas.tiles,
            parameters: factory.create_streamed(TypedGpuBufferDesc::Uniform {
                element_count: u64::from(material::UNIFORM_BYTES),
            })?,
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
        scene: &Scene,
        materials: Vec<AtlasLayout<'_>>,
        atlas_size: Size,
        pixels: Vec<u8>,
        resources: &ComArc<IRenderResourcesAbi>,
    ) -> Result<Self, RenderError> {
        if materials.len() != scene.materials.len() {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into());
        }
        let code = Bytes::source(shaders::mesh().into_bytes());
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
        let factory = TypedGpuBufferFactory::new(resources.clone());
        let uniform = |size| factory.create_streamed(TypedGpuBufferDesc::Uniform { element_count: size });
        let mut meshes = Vec::new();
        for primitive in &scene.primitives {
            let mut vertices = Vec::with_capacity(primitive.vertices.len() * VERTEX_STRIDE as usize);
            primitive.vertices.iter().for_each(|v| scene::encode_vertex(v, &mut vertices));
            let indices: Vec<_> = primitive.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            meshes.push(Mesh {
                material: primitive.material,
                joints: primitive.joints,
                skin: uniform((MAX_JOINTS * 64) as u64)?,
                vertices: buffer(resources, GpuBufferRole::Vertex, vertices)?,
                indices: buffer(resources, GpuBufferRole::Index, indices)?,
                count: primitive.indices.len().try_into().map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_RANGE)?,
            });
        }
        let gpu_materials = upload_materials(materials, resources)?;
        let environment_texture = texture(resources, atlas_size, pixels)?;
        let sampler = resources.create_sampler(GpuSamplerDesc::default()).into_result()?;
        let sky_code = Bytes::source(shaders::skybox().into_bytes());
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
        Ok(Self {
            pose: scene.sampler()?,
            camera: uniform(64)?,
            sky: uniform(64)?,
            lighting: uniform(u64::from(environment::UNIFORM_BYTES))?,
            #[cfg(test)]
            upload_counts: UploadCounts::default(),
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
        self.lighting
            .upload(0, &Environment::uniforms(&lighting.regions, lighting.exposure, lighting.intensity))?;
        if lighting.background == Background::Environment {
            self.record_sky(camera, view)?;
        }
        self.pose.sample(seconds)?;
        self.bind_environment(view)?;
        let mut frame = Vec::with_capacity(64);
        matrix_bytes(&mut frame, camera.view_projection());
        self.camera.upload(0, &frame)?;
        view.bind_uniform_buffer(GpuShaderStage::Vertex, 0, self.camera.as_gpu_buffer(), 0, 64)
            .into_result()?;
        let eye = camera.eye();
        // Upload all selected materials before recording draws. The renderer captures
        // uniform versions at each draw, so shared slots cannot change mid-recording.
        for material in &mut self.materials {
            material.parameters.upload(0, &pack_parameters(material, eye))?;
            #[cfg(test)]
            {
                self.upload_counts.materials += 1;
            }
        }
        for (index, mesh) in self.meshes.iter_mut().enumerate() {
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
            mesh.skin.upload(0, &skin)?;
            #[cfg(test)]
            {
                self.upload_counts.skins += 1;
            }
            view.bind_uniform_buffer(GpuShaderStage::Vertex, 1, mesh.skin.as_gpu_buffer(), 0, skin.len() as u64)
                .into_result()?;
            view.bind_uniform_buffer(
                GpuShaderStage::Fragment,
                0,
                gpu_material.parameters.as_gpu_buffer(),
                0,
                u64::from(material::UNIFORM_BYTES),
            )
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
    fn bind_environment(&self, view: &mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus> {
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
    fn record_sky(&mut self, camera: &FrameCamera, view: &mut ComBox<IRenderViewAbi>) -> Result<(), NcStatus> {
        let mut rays = Vec::with_capacity(64);
        matrix_bytes(&mut rays, camera.sky_basis());
        self.sky.upload(0, &rays)?;
        view.bind_pipeline(self.sky_pipeline.as_com_ref()).into_result()?;
        self.bind_environment(view)?;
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
    let (target, mut graphics) = (|| -> Result<_, RenderError> {
        let window = platform.create_window(NcCopyFromBufferOffset::new(0, title.as_bytes()), SIZE)?;
        let target = Target::new(window)?;
        let graphics = Graphics::new(&scene, materials, atlas_size, pixels, &target.resources)?;
        Ok((target, graphics))
    })()
    .map_err(|error| error.to_string())?;
    let (center, radius) = scene.bounds();
    drop(scene);

    let result = (|| -> Result<u64, RenderError> {
        let window = &target.window;
        let mut camera = Camera::new(center, radius, window.size().into_result()?);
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
            camera.resize(window.size().into_result()?);
            loop {
                let (status, event) = finish_poll(&slot, window.poll(sink.as_com_ref()))?;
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
                                camera.resize(window.size().into_result()?);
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
            let size = window.size().into_result()?;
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
                    Ok(()) => rendered += 1,
                    Err(error) if error.status == RENDER_E_WINDOW_RETRY => {}
                    Err(error) => return Err(error),
                }
                if options.frames != 0 && rendered >= options.frames {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(8));
        }
        Ok(rendered)
    })();
    result.map_err(|error| error.to_string())
}
