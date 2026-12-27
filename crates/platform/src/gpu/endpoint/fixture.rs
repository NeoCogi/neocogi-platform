//! CPU fixtures use the same exclusive object, generated methods and resource
//! tables as native devices. Only the execution driver is replaced.
use super::*;
use crate::gpu::resource::{BufferVersion, SamplerVersion, PipelineVersion, ShaderVersion};
use crate::gpu::record::Block;
use neocogi_com_sdk::{ComExclusiveObject, ComMut};
use std::marker::PhantomData;

/// CPU fixtures cannot acquire, clear, present or allocate native targets.
struct Cpu<B: NativeResources> {
    /// Used only to verify storage and physical identity in backend tests.
    core: Rc<B::Core>,
    /// Inject one reservation failure after this many successful slots.
    #[cfg(test)]
    remaining_slots: Option<usize>,
    /// Simulate rejection after preparation and before the acceptance point.
    #[cfg(all(test, feature = "extended-rendering"))]
    reject_next: bool,
    /// One observation error before an otherwise ordinary readback.
    #[cfg(all(test, feature = "extended-rendering"))]
    fail_read_wait: bool,
}
/// Deterministic stand-in for a device that needs one maintenance pass before signalling.
#[cfg(feature = "extended-rendering")]
struct CpuFence {
    /// The second poll always succeeds.
    signaled: bool,
    /// For a readback, repeat the source X coordinate in every byte.
    pixels: Option<u8>,
    /// Return an error without establishing whether work has completed.
    #[cfg(test)]
    fail_wait: bool,
}
#[cfg(feature = "extended-rendering")]
impl crate::gpu::native::Fence for CpuFence {
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_wait) {
            return Err("fixture could not observe completion".into());
        }
        Ok(std::mem::replace(&mut self.signaled, true) || timeout_ns != 0)
    }
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        assert!(self.signaled);
        bytes.fill(self.pixels.take().expect("resolve once per read"));
        Ok(())
    }
    fn wait_gpu(&self) -> Result<(), String> {
        Ok(())
    }
}
impl<B: NativeResources> Driver<B> for Cpu<B> {
    type Prepared = ();
    #[cfg(feature = "extended-rendering")]
    type Fence = CpuFence;
    #[cfg(feature = "extended-rendering")]
    const COPY_WAIT_NS: u64 = 0;
    #[cfg(feature = "extended-rendering")]
    fn read_pixels(&mut self, _: &Rc<B::Image>, read: crate::gpu::readback::PixelRead) -> Result<Self::Fence, String> {
        Ok(CpuFence {
            signaled: false,
            pixels: Some(read.rect.x as u8),
            #[cfg(test)]
            fail_wait: std::mem::take(&mut self.fail_read_wait),
        })
    }
    #[cfg(feature = "extended-rendering")]
    fn fence(&mut self) -> Result<CpuFence, String> {
        #[cfg(test)]
        if std::mem::take(&mut self.reject_next) {
            return Err("fixture rejected submission".into());
        }
        Ok(CpuFence {
            signaled: false,
            pixels: None,
            #[cfg(test)]
            fail_wait: false,
        })
    }
    fn core_ref(&self) -> &Rc<B::Core> {
        &self.core
    }
    fn select(&self) -> Result<(), String> {
        Ok(())
    }
    #[cfg(feature = "extended-rendering")]
    fn window_info(&self, _: Size) -> Result<GpuTargetInfo, NcStatus> {
        Err(RENDER_E_UNSUPPORTED)
    }
    /// This fixture has no native executor. Explicit test preparations
    /// may realize its snapshots on a separately supplied compatible backend.
    fn reserve_buffer(&mut self, _: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String> {
        #[cfg(test)]
        if let Some(remaining) = self.remaining_slots {
            self.remaining_slots = remaining.checked_sub(1);
            if remaining == 0 {
                return Err("fixture failed to reserve a native buffer".into());
            }
        }
        Ok(())
    }
    fn drain_released(&mut self) -> Result<bool, String> {
        Ok(false)
    }
    fn retire(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn upload_image(&mut self, _: Size, _: Option<&[u8]>) -> Result<Rc<B::Image>, String> {
        Err("CPU fixture".into())
    }
    #[cfg(feature = "extended-rendering")]
    fn prepare_buffer(&mut self, _: &crate::gpu::resource::BufferVersion<B>) -> Result<(), String> {
        B::storage_available(&self.core)
    }
    fn prepare_image(&mut self, texture: Rc<TextureVersion<B>>) -> Result<(), String> {
        if cfg!(feature = "extended-rendering") && texture.desc.update == GpuBufferUpdate::Device {
            return B::storage_available(&self.core);
        }
        Err("CPU fixture".into())
    }
    fn prepare(
        &mut self,
        _: FrameInfo,
        _: ValidatedBlocks<'_, B>,
        #[cfg(feature = "extended-rendering")] _: Option<PassInit<B::Image>>,
        #[cfg(feature = "extended-rendering")] _: Option<&mut query::Results>,
    ) -> Result<(), RenderError> {
        Err(RENDER_E_BACKEND.into())
    }
    #[cfg(feature = "extended-rendering")]
    fn prepared_images(_: &()) -> PassImages<B::Image> {
        Default::default()
    }
    fn execute(
        &mut self,
        _: (),
        #[cfg(feature = "extended-rendering")] _: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(feature = "glow")] _: &mut Vec<u8>,
    ) -> Result<Option<Rc<B::Image>>, RenderError> {
        Err(RENDER_E_BACKEND.into())
    }
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, _: &web_sys::HtmlCanvasElement) -> Result<(), String> {
        Ok(())
    }
}
#[com_object(persist = false, interfaces(IRenderExtent))]
/// Fixed metadata without a physical window.
struct TestExtent {
    /// Device token for projection checks.
    identity: DriverIdentity,
}
impl IRenderDriverBound for TestExtent {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderExtent for TestExtent {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(Size { width: 64, height: 64 })
    }
}

/// Non-cloneable typed test owner. Check the original allocation and its
/// lifetime at the concrete borrow, independently of the ABI wrapper layout.
pub struct TestDevice<B: NativeResources> {
    /// Address of the original Device<B,Cpu<B>> allocation.
    address: usize,
    /// Detect original destruction even if the allocator reused its address.
    alive: Weak<()>,
    /// Application-facing exclusive interface.
    owner: ComBox<IRenderDeviceAbi>,
    /// Compile-time family of immutable snapshots.
    family: PhantomData<B>,
}
impl<B: NativeResources> std::ops::Deref for TestDevice<B> {
    type Target = IRenderDeviceWrapper;
    fn deref(&self) -> &Self::Target {
        &self.owner
    }
}
impl<B: NativeResources> std::ops::DerefMut for TestDevice<B> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.owner
    }
}
impl<B: NativeResources> TestDevice<B> {
    /// Create a CPU-only fixture for a backend's own internal tests.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn new(core: Rc<B::Core>) -> Result<Self, NcStatus> {
        let compiler = ComArc::try_new(crate::render::compiler::CompilerObject::new(B::shader_target(&core))?)?;
        Ok(Self::with_compiler(core, compiler))
    }

    /// Fault injection is confined to test builds and this non-executing driver.
    pub(crate) fn with_compiler(core: Rc<B::Core>, compiler: ComArc<ShaderCompilerAbi>) -> Self {
        let identity = new_driver_identity();
        let extent = ComArc::new(TestExtent { identity: identity.clone() });
        #[cfg(feature = "extended-rendering")]
        let [max_render_width, max_render_height] = B::render_extent(&core).map(|n| n.min(16384));
        #[cfg(feature = "extended-rendering")]
        let [min_line_width, max_line_width] = B::line_widths(&core);
        #[cfg(feature = "extended-rendering")]
        let [min_point_size, max_point_size] = B::point_sizes(&core);
        #[cfg(feature = "extended-rendering")]
        let [max_cube, max_3d, max_layers] = B::texture_limits(&core);
        let bindings = B::binding_limits(&core);
        let sampled_formats = capabilities::SampledFormats::probe::<B>(&core);
        let device = Device::<B, Cpu<B>> {
            limits: GpuLimits {
                #[cfg(feature = "extended-rendering")]
                max_samples: sampled_formats.max_samples(),
                #[cfg(feature = "extended-rendering")]
                max_color_targets: B::color_targets(&core).min(4),
                #[cfg(feature = "extended-rendering")]
                max_color_attachment_bytes_per_sample: B::color_byte_limit(&core),
                #[cfg(feature = "extended-rendering")]
                max_render_width,
                #[cfg(feature = "extended-rendering")]
                max_render_height,
                #[cfg(feature = "extended-rendering")]
                min_line_width,
                #[cfg(feature = "extended-rendering")]
                max_line_width,
                #[cfg(feature = "extended-rendering")]
                min_point_size,
                #[cfg(feature = "extended-rendering")]
                max_cube,
                #[cfg(feature = "extended-rendering")]
                max_3d,
                #[cfg(feature = "extended-rendering")]
                max_layers,
                #[cfg(feature = "extended-rendering")]
                max_point_size,
                textures_per_stage: bindings.textures,
                uniform_blocks_per_stage: bindings.uniforms,
                total_bindings: 2 * bindings.total(),
                ..capabilities::limits(16_384)
            },
            #[cfg(feature = "extended-rendering")]
            work: completion::Queue::new(),
            #[cfg(feature = "extended-rendering")]
            staging: None,
            #[cfg(feature = "extended-rendering")]
            export: None,
            alive: Rc::new(()),
            sampled_formats,
            driver: Cpu {
                core,
                #[cfg(all(test, feature = "extended-rendering"))]
                reject_next: false,
                #[cfg(test)]
                remaining_slots: None,
                #[cfg(all(test, feature = "extended-rendering"))]
                fail_read_wait: false,
            },
            compiler,
            extent,
            identity,
            resources: ResourceManager::new(),
            render: RenderState::new(),
            success: operation_result(Ok(())),
            #[cfg(feature = "glow")]
            last_pixels: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            canvas: None,
        };
        let alive = Rc::downgrade(&device.alive);
        let owner: ComBox<IRenderDeviceAbi> = ComBox::new(device);
        Self {
            address: owner.as_raw().object as usize,
            alive,
            owner,
            family: PhantomData,
        }
    }

    /// Fail once, while constructing a multi-slot buffer or index allocation.
    #[cfg(test)]
    pub(crate) fn fail_buffer_reservation_after(&mut self, count: usize) {
        self.local().unwrap().driver.remaining_slots = Some(count);
    }

    /// Lend the real generated encoder, including to independently generated callers.
    pub fn encoder(&mut self) -> ComMut<'_, IRenderEncoderAbi> {
        self.owner.query_mut().unwrap()
    }
    /// Fail the next native issue after all logical preflight checks have succeeded.
    #[cfg(all(test, feature = "extended-rendering"))]
    pub(crate) fn reject_next_submission(&mut self) {
        self.local().unwrap().driver.reject_next = true;
    }
    /// Simulate a wait failure that cannot prove retirement.
    #[cfg(all(test, feature = "extended-rendering"))]
    pub(crate) fn fail_next_read_wait(&mut self) {
        self.local().unwrap().driver.fail_read_wait = true;
    }
    /// Test target setup through the same exclusive COM projection as a host.
    #[cfg(all(test, feature = "extended-rendering"))]
    pub(crate) fn targets(&mut self) -> ComMut<'_, IRenderTargetsAbi> {
        self.owner.query_mut().unwrap()
    }
    /// The test host borrows exactly the production transfer interface.
    #[cfg(all(test, feature = "extended-rendering"))]
    pub(crate) fn transfer(&mut self) -> ComMut<'_, IRenderTransferAbi> {
        self.owner.query_mut().unwrap()
    }
    /// Observe work through the same optional projection as a native caller.
    #[cfg(all(test, feature = "extended-rendering"))]
    pub(crate) fn completion(&mut self) -> ComMut<'_, IRenderCompletionAbi> {
        self.owner.query_mut().unwrap()
    }
    /// Test-only access to the exact object we allocated. There is no cast
    /// of an incoming interface and the saved address is never dereferenced.
    fn local(&mut self) -> Result<&mut Device<B, Cpu<B>>, NcStatus> {
        let object = std::ptr::NonNull::new(self.owner.as_com_mut().as_raw().object).unwrap();
        if self.alive.strong_count() == 0 || self.address != object.as_ptr() as usize {
            return Err(RENDER_E_OWNER);
        }
        // SAFETY: with_compiler established the exact type, the original allocation
        // is still live and the exclusive owner still has that same address.
        // The exclusive borrow of self outlives this SDK reborrow and precludes ABI calls.
        unsafe { Device::<B, Cpu<B>>::borrow_abi_mut(object) }
    }

    /// Model the enabled limit of a smaller native device.
    #[cfg(test)]
    pub(crate) fn set_stream_limit(&mut self, streams: u32) {
        assert!((1..=16).contains(&streams));
        self.local().unwrap().limits.streams = streams;
    }

    /// Force the next generated buffer creation through the allocation
    /// failure path after all data and quota checks have succeeded.
    #[cfg(test)]
    pub(crate) fn fail_next_buffer_registration(&mut self) {
        self.local().unwrap().resources.buffers.fail_next_reservation = true;
    }
    /// Fail the second reservation of a vertex allocation before either entry is installed.
    #[cfg(test)]
    pub(crate) fn fail_next_vertex_registration(&mut self) {
        self.local().unwrap().resources.fail_next_vertex_registration();
    }
    /// Force rollback after validating all initial index values and range metadata.
    #[cfg(test)]
    pub(crate) fn fail_next_geometry_registration(&mut self) {
        self.local().unwrap().resources.geometries.fail_next_reservation = true;
    }
    /// Transfer a real buffer registration into a recycled slot for a recorder test.
    /// The replacement owner may only be dropped after this point.
    #[cfg(test)]
    pub(crate) fn reuse_buffer_address(&mut self, expired: usize, replacement: ComRef<'_, IGpuBufferAbi>) {
        let device = self.local().unwrap();
        device.collect();
        device.resources.buffers.reuse_address(expired, replacement);
    }
    /// Read attempted work after cancellation, before aborting a CPU test frame.
    #[cfg(test)]
    pub(crate) fn render_state(&mut self) -> &RenderState<B> {
        &self.local().unwrap().render
    }
    /// Observe registrations only after releasing all unreachable owners.
    #[cfg(test)]
    pub(crate) fn tables(&mut self) -> &ResourceManager<B> {
        let device = self.local().unwrap();
        device.collect();
        &device.resources
    }
    /// Weak observation of the exclusive owner, independent of retained native storage.
    #[cfg(test)]
    pub(crate) fn lifetime(&mut self) -> std::rc::Weak<()> {
        self.alive.clone()
    }
    /// Observe device-free quota accounting after reclaiming dropped handles.
    pub fn live_bytes(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<u64, NcStatus> {
        Ok(self.domain(resources)?.account.live_bytes())
    }
    /// Query the CPU recording's retained bytes and independent view count.
    pub fn recording_usage(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<(u64, u32), NcStatus> {
        let group = self.domain(resources)?;
        Ok((group.account.pending_bytes(), group.account.live_views()))
    }
    /// Reclaim unused entries before inspecting quota counters.
    pub(crate) fn domain(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<Rc<ResourceGroup<B>>, NcStatus> {
        let device = self.local()?;
        device.collect();
        device.resources.resource_group(resources)
    }
    /// Construct an ordinary framebuffer group through the same host interface.
    pub fn group(&mut self, limits: RenderGroupLimits, permissions: RenderGroupPermissions) -> Result<ComBox<IRenderResourceGroupAbi>, NcStatus> {
        let surface = self.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        self.create_group(limits, surface.as_com_ref(), permissions).into_result()
    }
    /// Inspect the exact block the driver would prepare.
    pub fn block_snapshot(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<B>>, NcStatus> {
        let snapshot = self.local()?.resources.block_snapshot(block)?;
        // Direct native tests prepare this snapshot without passing through
        // the production stream. Do the same CPU linking before driver use.
        #[cfg(feature = "extended-rendering")]
        snapshot.prepare_links().map_err(|error| error.status)?;
        Ok(snapshot)
    }
    /// For internal backend validation, use the physical owner of this test driver.
    #[cfg(test)]
    pub(crate) fn core(&mut self) -> Rc<B::Core> {
        self.local().unwrap().driver.core.clone()
    }
    /// Exercise the production image import path with a preallocated native image.
    #[cfg(test)]
    pub(crate) fn import_native(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, image: Rc<B::Image>) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
        let device = self.local()?;
        if !Rc::ptr_eq(&device.driver.core, B::image_core(&image)) {
            return Err(RENDER_E_OWNER);
        }
        let image = device.resources.register_texture(device.identity.clone(), image)?;
        self.import_texture(resources, image.as_com_ref()).map_err(|e| e.status)
    }
    /// Capture the same immutable version used in command validation.
    pub fn buffer_snapshot(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, handle: ComRef<'_, IGpuBufferAbi>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.buffer_mut(handle)?;
        same_domain(&group, &value.domain)?;
        value.linear().cloned()
    }
    /// Capture the same immutable version used in command validation.
    pub fn texture_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuTextureAbi>,
    ) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.gpu_textures.get(handle)?;
        same_domain(&group, &value.domain)?;
        value.texture().cloned()
    }
    /// Exercise the same selected-range admission used by a recorded draw.
    #[cfg(all(test, feature = "extended-rendering", feature = "wgpu"))]
    pub(crate) fn selected_texture_snapshot(&mut self, texture: ComRef<'_, IGpuTextureAbi>, view: GpuTextureView) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let handle = self.tables().gpu_textures.binding(texture)?;
        self.local()?.resources.select_mips(&handle, view)
    }

    /// Capture the same immutable version used in command validation.
    pub fn sampler_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<Rc<SamplerVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.samplers.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn shader_snapshot(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, handle: ComRef<'_, IGpuShaderAbi>) -> Result<Rc<ShaderVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.shaders.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn pipeline_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuPipelineAbi>,
    ) -> Result<Rc<PipelineVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.pipelines.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
}

/// A small physical limit must constrain texture buffers, host uploads, image
/// creation and resize through the real COM methods, including suspended images.
#[test]
fn reduced_texture_limit_is_enforced_and_independent_of_device_lifetime() {
    use crate::gpu::testing;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    device.local().unwrap().limits = capabilities::limits(4);
    let report = device.encoder().capabilities().into_result().unwrap();
    let limits = report.limits().into_result().unwrap();
    assert_eq!(limits.max_2d, 4);
    let allowed = Size { width: 4, height: 3 };
    let image = device.create_surface(RenderSurfaceDesc::Image(allowed)).into_result().unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let desc = |size| GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static);
    let _accepted = device
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc {
                update: GpuBufferUpdate::Dynamic,
                ..desc(allowed)
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    for size in [Size { width: 5, height: 1 }, Size { width: 1, height: 5 }] {
        assert!(matches!(
            device.create_texture(
                resources.as_com_ref(),
                GpuTextureDesc {
                    update: GpuBufferUpdate::Dynamic,
                    ..desc(size)
                },
                neocogi_com_sdk::ComOption::None
            ),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        ));
        assert!(matches!(
            device.create_surface(RenderSurfaceDesc::Image(size)),
            ComResult::Err(NC_E_OUT_OF_RANGE)
        ));
        assert_eq!(device.create_image(size, ComOption::None).unwrap_err().status, NC_E_OUT_OF_RANGE);
        assert_eq!(device.resize(image.as_com_ref(), size), ComResult::Err(NC_E_OUT_OF_RANGE));
    }
    assert_eq!(
        device.resize(image.as_com_ref(), Size { width: 5, height: 0 }),
        ComResult::Err(NC_E_OUT_OF_RANGE)
    );
    // This request exceeds both the RGBA byte budget and the smaller physical limit.
    // Portable descriptor errors have the same precedence on creation and resize.
    let oversized = Size { width: 8193, height: 2048 };
    assert!(matches!(
        device.create_surface(RenderSurfaceDesc::Image(oversized)),
        ComResult::Err(NC_E_INVALID_ARG)
    ));
    assert_eq!(device.resize(image.as_com_ref(), oversized), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(device.surface_size(image.as_com_ref()).into_result().unwrap(), allowed);
    drop(device);
    assert_eq!(report.limits().into_result().unwrap().max_2d, 4);
}

/// Every known but omitted operation has an explicit answer. Unknown raw
/// fixed-width tags exercise the generated ABI's rejection path.
#[test]
fn initial_capabilities_distinguish_unsupported_operations_from_invalid_tags() {
    let report = capabilities::export(
        capabilities::limits(2048),
        capabilities::SampledFormats::new(false, false, |_, _| Some([u32::MAX; 4])),
    )
    .unwrap();
    let limits = report.limits().into_result().unwrap();
    assert_eq!((limits.attributes, limits.streams, limits.max_stride), (16, 16, crate::gpu::vertex::MAX_STRIDE));
    assert_eq!(limits.total_bindings, 2 * (limits.textures_per_stage + limits.uniform_blocks_per_stage));
    let sampling = (limits.max_lod_bias, limits.min_texel_offset, limits.max_texel_offset);
    assert_eq!(sampling, if cfg!(feature = "extended-rendering") { (2.0, -8, 7) } else { (0.0, 0, 0) });
    for i in 0..=GpuFeature::BufferMapping.0 {
        let expected = if cfg!(feature = "extended-rendering") && i == GpuFeature::Divisor.0 {
            if crate::gpu::vertex::DIRECT_INSTANCE {
                GpuSupport::Native
            } else {
                GpuSupport::Emulated
            }
        } else if cfg!(feature = "extended-rendering")
            && (i == GpuFeature::BufferMapping.0
                || (cfg!(feature = "wgpu") && i == GpuFeature::RasterizerDiscard.0)
                || i == GpuFeature::Blit.0
                || i == GpuFeature::PrimitiveQuery.0
                || i == GpuFeature::BufferCopy.0
                || i == GpuFeature::TextureCopy.0
                || i == GpuFeature::PrimitiveRestart.0
                || i == GpuFeature::SamplerArray.0
                || (!cfg!(feature = "vulkan") && i == GpuFeature::TextureSwizzle.0))
        {
            GpuSupport::Emulated
        } else if cfg!(feature = "extended-rendering")
            && (i == GpuFeature::Fence.0
                || (cfg!(feature = "vulkan") && i == GpuFeature::TextureSwizzle.0)
                || i == GpuFeature::Occlusion.0
                || i == GpuFeature::ConservativeOcclusion.0
                || i == GpuFeature::PixelReadback.0
                || (cfg!(any(feature = "glow", feature = "webgl")) && i == GpuFeature::Dither.0)
                || (!cfg!(feature = "wgpu") && (i == GpuFeature::IntegerTextureSampling.0 || i == GpuFeature::RasterizerDiscard.0))
                || i == GpuFeature::BlendConstant.0
                || i == GpuFeature::MixedAttachmentBlend.0
                || i == GpuFeature::SeparateStencil.0
                || (crate::gpu::pipeline::SEPARATE_STENCIL_VALUES && i == GpuFeature::SeparateStencilReferenceAndMasks.0)
                || i == GpuFeature::Discard.0
                || i == GpuFeature::FragmentDepth.0
                || i == GpuFeature::DepthRange.0
                || i == GpuFeature::DepthBias.0
                || (crate::gpu::pipeline::MIXED_CONSTANT_RGB && i == GpuFeature::MixedConstantRgbFactors.0)
                || (crate::gpu::pipeline::REVERSED_DEPTH && i == GpuFeature::ReversedDepthRange.0))
        {
            GpuSupport::Native
        } else {
            GpuSupport::Unsupported
        };
        assert_eq!(report.feature(GpuFeature(i)).into_result(), Ok(expected));
    }
    for i in 0..=GpuPrimitiveTopology::TriangleFan.0 {
        let mode = GpuPrimitiveTopology(i);
        let expected = if mode == GpuPrimitiveTopology::Triangles
            || cfg!(feature = "extended-rendering") && matches!(mode, GpuPrimitiveTopology::Points | GpuPrimitiveTopology::Lines)
        {
            GpuSupport::Native
        } else if cfg!(feature = "extended-rendering") {
            GpuSupport::Emulated
        } else {
            GpuSupport::Unsupported
        };
        assert_eq!(report.topology(mode).into_result(), Ok(expected));
    }
    assert_eq!(report.feature(GpuFeature(255)).into_result(), Err(neocogi_com_sdk::NC_E_INVALID_TAG));
    assert_eq!(report.topology(GpuPrimitiveTopology(255)).into_result(), Err(neocogi_com_sdk::NC_E_INVALID_TAG));
}

/// Query all component widths and conversion rules through the generated
/// vtable. Integer fetch preserves the source signedness.
#[test]
fn vertex_format_capabilities_cover_every_encoding_and_conversion() {
    use GpuVertexConversion as C;
    use GpuVertexFormat as F;
    let report = capabilities::export(
        capabilities::limits(512),
        capabilities::SampledFormats::new(false, false, |_, _| Some([u32::MAX; 4])),
    )
    .unwrap();
    let emulated = if cfg!(feature = "extended-rendering") {
        GpuSupport::Emulated
    } else {
        GpuSupport::Unsupported
    };
    for (format, width, integer, packed) in [
        (F::Float32, 4, false, false),
        (F::Float16, 2, false, false),
        (F::Fixed16x16, 4, false, false),
        (F::Uint8, 1, true, false),
        (F::Sint8, 1, true, false),
        (F::Uint16, 2, true, false),
        (F::Sint16, 2, true, false),
        (F::Uint32, 4, true, false),
        (F::Sint32, 4, true, false),
        (F::Uint2101010Rev, 1, true, true),
        (F::Sint2101010Rev, 1, true, true),
    ] {
        for n in 0..=5 {
            let valid = (1..=4).contains(&n) && (!packed || n == 4);
            assert_eq!(format.packed_stride(n), if valid { Ok(u32::from(n) * width) } else { Err(NC_E_INVALID_ARG) });
            for conversion in [C::Integer, C::Normalized, C::Float] {
                let expected = if !valid || (!integer && conversion != C::Float) || (packed && conversion == C::Integer) {
                    Err(NC_E_INVALID_ARG)
                } else if format == F::Float32
                    || (matches!(format, F::Uint32 | F::Sint32) && conversion == C::Integer)
                    || (format == F::Uint8 && n == 4 && conversion == C::Normalized)
                {
                    Ok(GpuSupport::Native)
                } else {
                    Ok(emulated)
                };
                assert_eq!(
                    report.vertex_format(format, n, conversion).into_result(),
                    expected,
                    "format {format:?} n={n} conversion {conversion:?}"
                );
            }
        }
    }
    for (format, conversion) in [(F(255), C::Float), (F::Float32, C(255))] {
        assert_eq!(
            report.vertex_format(format, 4, conversion).into_result(),
            Err(neocogi_com_sdk::NC_E_INVALID_TAG)
        );
    }
}

/// Descriptor checks stay usable after the device closes. Verify
/// normalized support rows and malformed arguments through generated COM.
#[test]
fn resource_capabilities_are_detached_and_bound_to_the_active_profile() {
    use crate::gpu::testing;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    device.local().unwrap().limits = capabilities::limits(4);
    let report = device.encoder().capabilities().into_result().unwrap();
    drop(device);
    assert_eq!(report.limits().into_result().unwrap().max_2d, 4);
    use GpuTextureDimension as D;
    use GpuTextureFormat as F;
    let invalid = neocogi_com_sdk::NC_E_INVALID_TAG;
    assert_eq!(report.format(F(255), D::D2, 1).into_result().err(), Some(invalid));
    assert_eq!(report.format(F::Rgba8Unorm, D(255), 1).into_result().err(), Some(invalid));
    assert_eq!(report.format(F::Rgba8Unorm, D::D2, 0).into_result().err(), Some(NC_E_INVALID_ARG));
    for format in (0..=F::Stencil8.0).map(F) {
        for dimension in [D::D2, D::D3, D::Cube, D::D2Array] {
            for samples in [1, 2, 4, u32::MAX] {
                let row = report.format(format, dimension, samples).into_result().unwrap();
                let info = format.info().unwrap();
                let integer = cfg!(feature = "extended-rendering")
                    && matches!(info.class, GpuTextureClass::Uint | GpuTextureClass::Sint)
                    && (cfg!(target_endian = "little") || (info.bytes == info.components && format != F::Rgb10A2Uint));
                let depth = matches!(info.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil);
                let yes = ((cfg!(feature = "extended-rendering") && info.compressed())
                    || (cfg!(all(feature = "extended-rendering", target_endian = "little")) && depth && dimension != D::D3)
                    || (integer && info.components != 3)
                    || matches!(format, F::Rgba8Unorm | F::Rgba8Srgb)
                    || cfg!(feature = "extended-rendering") && matches!(format, F::R8Unorm | F::Rg8Unorm | F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm)
                    || cfg!(all(feature = "extended-rendering", target_endian = "little"))
                        && matches!(
                            format,
                            F::R16Float
                                | F::Rg16Float
                                | F::Rgba16Float
                                | F::R32Float
                                | F::Rg32Float
                                | F::Rgba32Float
                                | F::Rgb565Unorm
                                | F::Rgba4Unorm
                                | F::Rgb5A1Unorm
                                | F::Rgb10A2Unorm
                                | F::R11G11B10Float
                                | F::Rgb9E5Float
                        ))
                    && (dimension == D::D2 || cfg!(feature = "extended-rendering") && !(dimension == D::D3 && info.compressed()))
                    && samples == 1;
                let expanded = cfg!(feature = "extended-rendering")
                    && samples == 1
                    && ((integer && info.components == 3)
                        || matches!(format, F::Rgb8Unorm | F::Rgb8Srgb | F::Rgb8Snorm)
                        || cfg!(target_endian = "little") && matches!(format, F::Rgb16Float | F::Rgb32Float));
                assert_eq!(
                    row.sampled,
                    if yes {
                        GpuSupport::Native
                    } else if expanded {
                        GpuSupport::Emulated
                    } else {
                        GpuSupport::Unsupported
                    }
                );
                assert_eq!(
                    row.linear_filter,
                    if format.info().unwrap().filterable {
                        row.sampled
                    } else {
                        GpuSupport::Unsupported
                    }
                );
                assert_eq!(row.comparison, if depth { row.sampled } else { GpuSupport::Unsupported });
                assert_eq!((row.color_bytes_per_sample, row.color_alignment), (0, 1));
                let copy = if cfg!(feature = "extended-rendering") && row.sampled != GpuSupport::Unsupported {
                    GpuSupport::Emulated
                } else {
                    GpuSupport::Unsupported
                };
                assert_eq!([row.copy_src, row.copy_dst, row.readback], [copy; 3]);
                assert_eq!(
                    row.mip_generation,
                    if info.filterable && (info.color_renderable || format == F::Rgb8Srgb) {
                        copy
                    } else {
                        GpuSupport::Unsupported
                    }
                );
                let color = cfg!(feature = "extended-rendering") && info.color_renderable && samples == 1 && (yes || expanded);
                let supported = |active| {
                    if !active {
                        GpuSupport::Unsupported
                    } else if dimension == D::D2 {
                        GpuSupport::Native
                    } else {
                        GpuSupport::Emulated
                    }
                };
                let depth_target = cfg!(feature = "extended-rendering") && dimension == D::D2 && depth && yes;
                let stencil_target = cfg!(feature = "extended-rendering") && dimension == D::D2 && samples == 1 && info.class == GpuTextureClass::Stencil;
                assert_eq!(
                    row.attachment,
                    if stencil_target {
                        GpuSupport::Emulated
                    } else {
                        supported(color || depth_target)
                    }
                );
                let blit = if color || stencil_target {
                    GpuSupport::Emulated
                } else {
                    supported(depth_target)
                };
                assert_eq!([row.blit_src, row.blit_dst], [blit; 2]);
                assert_eq!(row.blend, supported(color && !integer));
            }
        }
    }
    let d = GpuTextureDesc::sampled_2d(Size { width: 4, height: 2 }, F::Rgba8Srgb, GpuBufferUpdate::Dynamic);
    assert_eq!(report.texture_support(d, 1).into_result(), Ok(GpuSupport::Native));
    let chain = GpuTextureDesc { mip_count: 3, ..d };
    let expected = if cfg!(feature = "extended-rendering") {
        GpuSupport::Native
    } else {
        GpuSupport::Unsupported
    };
    assert_eq!(report.texture_support(chain, 1).into_result(), Ok(expected));
    assert_eq!(report.texture_support(d, 2).into_result(), Ok(GpuSupport::Unsupported));
    assert_eq!(report.texture_support(d, 0).into_result(), Err(NC_E_INVALID_ARG));
    assert_eq!(
        report.texture_support(GpuTextureDesc { width: 5, ..d }, 1).into_result(),
        Ok(GpuSupport::Unsupported)
    );
    assert_eq!(report.texture_support(GpuTextureDesc { width: 0, ..d }, 1).into_result(), Err(NC_E_INVALID_ARG));
}

/// Every usage/update pair is either malformed, disabled or creatable.
/// Compare the report with actual allocation through the same device.
#[test]
fn resource_capabilities_match_all_group_usage_masks() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let report = device.encoder().capabilities().into_result().unwrap();
    let data = crate::gpu::source::Bytes::source(vec![0; 4]);
    let compare = |reported: Result<GpuSupport, NcStatus>, actual: Result<(), NcStatus>| match reported {
        Ok(GpuSupport::Native | GpuSupport::Emulated) => assert_eq!(actual, Ok(())),
        Ok(GpuSupport::Unsupported) => assert_eq!(actual, Err(RENDER_E_UNSUPPORTED)),
        Ok(_) => panic!("unknown support tag"),
        Err(status) => assert_eq!(actual, Err(status)),
    };
    for update in [
        GpuBufferUpdate::Static,
        GpuBufferUpdate::Dynamic,
        GpuBufferUpdate::Streamed,
        GpuBufferUpdate::Device,
    ] {
        let initial = if update == GpuBufferUpdate::Static {
            ComOption::Some(data.as_com_ref())
        } else {
            ComOption::None
        };
        for bits in 0..=32 {
            let desc = GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage { bits },
                update,
            };
            compare(
                report.buffer_support(desc).into_result(),
                device.create_buffer(resources.as_com_ref(), desc, initial).into_result().map(drop),
            );
        }
        for bits in 0..=16 {
            let desc = GpuTextureDesc {
                usage: GpuTextureUsage { bits },
                ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, update)
            };
            let group = device.create_texture(resources.as_com_ref(), desc, initial).into_result().map(drop);
            #[cfg(feature = "extended-rendering")]
            if desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
                assert_eq!(group, Err(NC_E_INVALID_ARG));
                let host = device
                    .targets()
                    .create_attachment(GpuAttachmentDesc { texture: desc, samples: 1 })
                    .into_result()
                    .map(drop);
                compare(report.texture_support(desc, 1).into_result(), host);
                continue;
            }
            compare(report.texture_support(desc, 1).into_result(), group);
        }
    }
}

/// Invalid shapes have the same errors on every profile. Only a
/// well-formed chain can be rejected for lack of implementation.
#[test]
fn texture_capabilities_reject_malformed_storage_before_profile_checks() {
    use crate::gpu::testing;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let report = device.encoder().capabilities().into_result().unwrap();
    let d = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    for (desc, error) in [
        (GpuTextureDesc { depth_or_layers: 2, ..d }, NC_E_INVALID_ARG),
        (
            GpuTextureDesc {
                dimension: GpuTextureDimension::Cube,
                depth_or_layers: 6,
                height: 2,
                ..d
            },
            NC_E_INVALID_ARG,
        ),
        (GpuTextureDesc { format: GpuTextureFormat::Stencil8, ..d }, NC_E_INVALID_ARG),
        (GpuTextureDesc { mip_count: 2, ..d }, NC_E_OUT_OF_RANGE),
        #[cfg(not(feature = "extended-rendering"))]
        (
            GpuTextureDesc {
                width: 2,
                mip_count: 2,
                dimension: GpuTextureDimension::D2Array,
                ..d
            },
            RENDER_E_UNSUPPORTED,
        ),
    ] {
        let expected = if error == RENDER_E_UNSUPPORTED {
            Ok(GpuSupport::Unsupported)
        } else {
            Err(error)
        };
        assert_eq!(report.texture_support(desc, 1).into_result(), expected);
        assert_eq!(
            device.create_texture(resources.as_com_ref(), desc, ComOption::None).into_result().err(),
            Some(error)
        );
    }
}

/// Compact encoders reject all operations before consulting a token.
/// A legal foreign COM object makes each method independently testable.
#[cfg(not(feature = "extended-rendering"))]
#[test]
fn compact_encoder_reports_mapping_unsupported_without_side_effects() {
    use neocogi_com_sdk::{ComResult, NcCopyFromBufferOffset, NcOutputBuffer};
    #[com_object(persist = false, interfaces(IGpuMapping), ownership = exclusive)]
    /// No real map can originate on this profile.
    struct ForeignMap;
    impl IRenderDriverBound for ForeignMap {
        fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
            ComResult::Err(RENDER_E_OWNER)
        }
    }
    impl IGpuMapping for ForeignMap {}
    let mut device = TestDevice::<crate::gpu::testing::Backend>::new(crate::gpu::testing::Core::new()).unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let mut encoder = device.encoder();
    let mut buffer = encoder
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let info = GpuMapInfo {
        offset: 0,
        byte_len: 4,
        mode: GpuMapMode::Write,
        invalidate: GpuInvalidate::Preserve,
        explicit_flush: false,
        unsynchronized: false,
    };
    assert_eq!(encoder.begin_map(buffer.as_com_mut(), info).into_result().err(), Some(RENDER_E_UNSUPPORTED));
    let mut token: ComBox<IGpuMappingAbi> = ComBox::new(ForeignMap);
    let mut output = NcOutputBuffer::new();
    let input = NcCopyFromBufferOffset::new(0, &[1, 2, 3, 4]);
    let disabled = ComResult::Err(RENDER_E_UNSUPPORTED);
    assert_eq!(encoder.read_map(token.as_com_ref(), output.output(0, 4)), disabled);
    assert_eq!(encoder.write_map(token.as_com_mut(), input), disabled);
    assert_eq!(encoder.flush_map(token.as_com_mut(), 0, 4), disabled);
    assert_eq!(encoder.end_map(token.as_com_mut()), disabled);
    assert_eq!(encoder.cancel_map(token.as_com_mut()), disabled);
    encoder
        .upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &[4; 4]))
        .into_result()
        .unwrap();
}

/// The chain is one charged allocation. Validate exact constructor
/// length even if the provided prefix covers the entire first mip.
#[test]
fn static_texture_data_covers_exactly_the_declared_levels() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let group = owner.resources().into_result().unwrap();
    for format in [GpuTextureFormat::Rgba8Unorm, GpuTextureFormat::Rgba8Srgb] {
        for (mip_count, len) in [(1, 60), (2, 68), (3, 72)] {
            let desc = GpuTextureDesc {
                mip_count,
                ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, format, GpuBufferUpdate::Static)
            };
            let enabled = cfg!(feature = "extended-rendering") || mip_count == 1;
            for n in [59, 60, 67, 68, 71, 72, 73] {
                let data = crate::gpu::source::Bytes::source(vec![5; n]);
                let result = device
                    .create_texture(group.as_com_ref(), desc, ComOption::Some(data.as_com_ref()))
                    .into_result();
                if !enabled {
                    assert_eq!(result.err(), Some(RENDER_E_UNSUPPORTED));
                } else if n != len {
                    assert_eq!(result.err(), Some(NC_E_INVALID_ARG));
                } else {
                    let texture = result.unwrap();
                    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), len as u64);
                    let image = device.texture_snapshot(group.as_com_ref(), texture.as_com_ref()).unwrap();
                    assert_eq!(image.pixels().unwrap(), vec![5; n]);
                }
            }
        }
    }
}

/// A capture shares its source's CPU payload. Matching selections use
/// one charged native backing. Updates publish a distinct version.
#[cfg(feature = "extended-rendering")]
#[test]
fn mip_captures_share_live_views_and_survive_replacement() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let group = owner.resources().into_result().unwrap();
    let desc = GpuTextureDesc {
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic)
    };
    let source = crate::gpu::source::Bytes::source((0..72).collect());
    let mut texture = device
        .create_texture(group.as_com_ref(), desc, ComOption::Some(source.as_com_ref()))
        .into_result()
        .unwrap();
    let handle = device.tables().gpu_textures.binding(texture.as_com_ref()).unwrap();
    let view = GpuTextureView {
        base_mip: 1,
        mip_count: 2,
        ..Default::default()
    };
    let original = device.texture_snapshot(group.as_com_ref(), texture.as_com_ref()).unwrap();
    let a = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    let b = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    assert!(Rc::ptr_eq(&a, &b));
    assert_eq!(a.desc().size(), Size { width: 2, height: 1 });
    assert_eq!(a.desc().mip_count, 2);
    assert_eq!(a.pixels().unwrap().as_ptr(), original.pixels().unwrap()[60..].as_ptr());
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 72 + 12);
    testing::write_mip(&mut device, texture.as_com_mut(), 2, Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4]).unwrap();
    let c = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    assert!(!Rc::ptr_eq(&a, &c));
    assert_ne!(a.key, c.key);
    assert_eq!(&a.pixels().unwrap()[8..], &[68, 69, 70, 71]);
    assert_eq!(&c.pixels().unwrap()[8..], &[255; 4]);
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 2 * (72 + 12));
    drop((texture, original));
    assert!(matches!(
        device.local().unwrap().resources.select_mips(&handle, view),
        Err(neocogi_com_sdk::NC_E_DROPPED)
    ));
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 2 * (72 + 12));
    drop((a, b, c));
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 0);
}

/// A failed selection consumes no storage. The cache cannot keep an
/// expired view charged or suppress reuse of an idle source slot.
#[cfg(feature = "extended-rendering")]
#[test]
fn mip_view_admission_is_bounded_by_live_bytes() {
    use crate::gpu::testing;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let owner = device
        .group(RenderGroupLimits { live_bytes: 80, ..Default::default() }, Default::default())
        .unwrap();
    let group = owner.resources().into_result().unwrap();
    let desc = GpuTextureDesc {
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic)
    };
    let texture = device.create_texture(group.as_com_ref(), desc, ComOption::None).into_result().unwrap();
    let handle = device.tables().gpu_textures.binding(texture.as_com_ref()).unwrap();
    let a = device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(2)).unwrap();
    assert!(matches!(
        device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(1)),
        Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 76);
    drop(a);
    let b = device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(1)).unwrap();
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 80);
    drop(b);
    assert_eq!(device.live_bytes(group.as_com_ref()).unwrap(), 72);
}

/// The detached report and the allocator apply identical per-format
/// limits, even when the general texture side would allow a larger image.
#[cfg(feature = "extended-rendering")]
#[test]
fn sampled_format_probes_constrain_creation_and_detached_reports() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    device.local().unwrap().sampled_formats = capabilities::SampledFormats::new(false, false, |format, _| match format {
        GpuTextureFormat::R8Unorm => Some([8, 4, 1, 2]),
        GpuTextureFormat::Rg8Unorm => Some([4, 4, 1, 0]),
        GpuTextureFormat::Rgba8Unorm => Some([8, 4, 1, 2]),
        _ => None,
    });
    let report = device.encoder().capabilities().into_result().unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let base = GpuTextureDesc {
        mip_count: 2,
        ..GpuTextureDesc::sampled_2d(Size { width: 8, height: 4 }, GpuTextureFormat::R8Unorm, GpuBufferUpdate::Dynamic)
    };
    // RGB8 uses the RGBA8 probe even with no native RGB8 support.
    let rgb = GpuTextureDesc {
        format: GpuTextureFormat::Rgb8Unorm,
        ..base
    };
    assert_eq!(report.texture_support(rgb, 1).into_result(), Ok(GpuSupport::Emulated));
    device.create_texture(resources.as_com_ref(), rgb, ComOption::None).into_result().unwrap();
    for (desc, available) in [
        (base, true),
        (GpuTextureDesc { width: 9, ..rgb }, false),
        (
            GpuTextureDesc {
                format: GpuTextureFormat::Rgb8Srgb,
                ..base
            },
            false,
        ),
        (GpuTextureDesc { width: 9, ..base }, false),
        (GpuTextureDesc { height: 5, ..base }, false),
        (GpuTextureDesc { mip_count: 3, ..base }, false),
        (
            GpuTextureDesc {
                format: GpuTextureFormat::Rg8Unorm,
                width: 4,
                mip_count: 1,
                ..base
            },
            false,
        ),
        (
            GpuTextureDesc {
                format: GpuTextureFormat::Rgba8Srgb,
                ..base
            },
            false,
        ),
    ] {
        let support = report.texture_support(desc, 1).into_result().unwrap();
        assert_eq!(support, if available { GpuSupport::Native } else { GpuSupport::Unsupported });
        let result = device.create_texture(resources.as_com_ref(), desc, ComOption::None).into_result();
        assert_eq!(result.err(), (!available).then_some(RENDER_E_UNSUPPORTED));
    }
    drop((resources, owner, device));
    for format in [GpuTextureFormat::R8Unorm, GpuTextureFormat::Rg8Unorm, GpuTextureFormat::Rgba8Srgb] {
        let row = report.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        assert_eq!(row.sampled == GpuSupport::Native, format == base.format);
    }
}

/// Check public limits separately from format support. The four targets
/// deliberately have distinct ceilings so a common 2D check would fail.
#[cfg(feature = "extended-rendering")]
#[test]
fn texture_extent_checks_each_target_before_allocation() {
    use crate::gpu::testing;
    use GpuTextureDimension as D;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let limits = &mut device.local().unwrap().limits;
    [limits.max_2d, limits.max_cube, limits.max_3d, limits.max_layers] = [5, 7, 3, 11];
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let caps = device.encoder().capabilities().into_result().unwrap();
    let base = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    for (dimension, width, height, depth_or_layers, valid) in [
        (D::D2, 5, 5, 1, true),
        (D::D2, 6, 1, 1, false),
        (D::D2Array, 5, 5, 11, true),
        (D::D2Array, 5, 6, 1, false),
        (D::D2Array, 1, 1, 12, false),
        (D::Cube, 7, 7, 6, true),
        (D::Cube, 8, 8, 6, false),
        (D::D3, 3, 3, 3, true),
        (D::D3, 1, 1, 4, false),
        (D::D3, 1, 4, 1, false),
        (D::D3, 4, 1, 1, false),
    ] {
        let desc = GpuTextureDesc {
            dimension,
            width,
            height,
            depth_or_layers,
            ..base
        };
        assert_eq!(
            caps.texture_support(desc, 1).into_result(),
            Ok(if valid { GpuSupport::Native } else { GpuSupport::Unsupported })
        );
        assert_eq!(
            device.create_texture(resources.as_com_ref(), desc, ComOption::None).into_result().err(),
            (!valid).then_some(NC_E_OUT_OF_RANGE)
        );
    }
    drop((resources, owner, device));
    let limits = caps.limits().into_result().unwrap();
    assert_eq!([limits.max_2d, limits.max_cube, limits.max_3d, limits.max_layers], [5, 7, 3, 11]);
}

/// Include every selectable mip in the wgpu GL target check. A
/// rectangular root can become square after spatial dimensions shrink.
#[cfg(feature = "extended-rendering")]
#[test]
fn array_mip_selection_cannot_change_an_inferred_gl_target() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    device.local().unwrap().sampled_formats = capabilities::SampledFormats::new(true, true, |_, _| Some([16, 16, 12, 5]));
    let caps = device.encoder().capabilities().into_result().unwrap();
    let owner = device.group(Default::default(), Default::default()).unwrap();
    let resources = owner.resources().into_result().unwrap();
    let base = GpuTextureDesc::sampled_2d(Size { width: 8, height: 4 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic);
    for (height, depth_or_layers, mip_count, valid) in [
        (8, 1, 1, false),
        (8, 6, 1, false),
        (8, 12, 1, false),
        (8, 5, 4, true),
        (4, 6, 3, true),
        (4, 6, 4, false),
        (4, 12, 4, false),
        (4, 13, 1, false),
    ] {
        let desc = GpuTextureDesc {
            dimension: GpuTextureDimension::D2Array,
            height,
            depth_or_layers,
            mip_count,
            ..base
        };
        assert_eq!(
            caps.texture_support(desc, 1).into_result(),
            Ok(if valid { GpuSupport::Native } else { GpuSupport::Unsupported })
        );
        assert_eq!(
            device.create_texture(resources.as_com_ref(), desc, ComOption::None).into_result().err(),
            (!valid).then_some(RENDER_E_UNSUPPORTED)
        );
    }
}

/// A sampled texture may fit even when the framebuffer or full viewport does not.
#[cfg(all(test, feature = "extended-rendering"))]
#[test]
fn render_target_dimensions_are_distinct_from_texture_limits() {
    use crate::gpu::testing;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let limits = &mut device.local().unwrap().limits;
    limits.max_render_width = 7;
    limits.max_render_height = 5;
    let caps = device.encoder().capabilities().into_result().unwrap();
    for (width, height, supported) in [(7, 5, true), (7, 6, false), (8, 1, false), (1, 7, false)] {
        let size = Size { width, height };
        let desc = GpuAttachmentDesc::color(size);
        let sample = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static);
        assert_eq!(caps.texture_support(sample, 1).into_result(), Ok(GpuSupport::Native));
        let expected = if supported { GpuSupport::Native } else { GpuSupport::Unsupported };
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(expected));
        let actual = device.targets().create_attachment(desc).into_result().map(drop);
        assert_eq!(actual, if supported { Ok(()) } else { Err(RENDER_E_UNSUPPORTED) });
    }
    device.local().unwrap().limits.max_render_width = 0;
    let reduced = device.encoder().capabilities().into_result().unwrap();
    let row = |report: &ComArc<IGpuCapabilitiesAbi>| {
        report
            .format(GpuTextureFormat::Rgba8Unorm, GpuTextureDimension::D2, 1)
            .into_result()
            .unwrap()
            .attachment
    };
    assert_eq!(row(&reduced), GpuSupport::Unsupported);
    assert_eq!(row(&caps), GpuSupport::Native);
}

/// A call on a nonblocking driver can span event-loop turns. An intervening
/// store changes the key, and a failed proof must never finish as a snapshot.
#[cfg(all(test, feature = "extended-rendering"))]
#[test]
fn pending_layer_exports_recheck_the_revision_and_keep_failed_proofs() {
    use crate::gpu::{
        testing::{Backend, Core, Image},
        resource::attachment::Selection,
    };
    let mut gpu = TestDevice::<Backend>::new(Core::new()).unwrap();
    let mut desc = GpuAttachmentDesc::color(Size { width: 2, height: 1 });
    desc.texture.mip_count = 2;
    let handle = gpu.targets().create_attachment(desc).into_result().unwrap();
    let write = |gpu: &mut TestDevice<Backend>, handle: &ComArc<IRenderAttachmentAbi>, plane: usize| {
        let d = gpu.local().unwrap();
        let storage = d.resources.attachments.get(handle.as_com_ref()).unwrap().clone();
        let size = d.resources.images.contents(&storage).unwrap().planes[plane].size;
        let image = Image::ordinary(d.driver.core.clone(), size, plane);
        let images = [Some(image.clone()), None, None, None];
        d.resources
            .images
            .blit_write(&Selection { storage, plane })
            .unwrap()
            .accept(&images, [GpuStore::Store; 4]);
        Rc::downgrade(&image)
    };
    let first = write(&mut gpu, &handle, 0);
    write(&mut gpu, &handle, 1);
    let export = |gpu: &mut TestDevice<Backend>| gpu.targets().completed_attachment(handle.as_com_ref()).into_result();
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BUSY));
    write(&mut gpu, &handle, 0);
    assert_eq!(first.strong_count(), 1);
    // Maintenance of the superseded mip must keep it while the poll
    // remains inconclusive. The new export can then start afresh.
    gpu.maintain_result().into_result().unwrap();
    assert_eq!(first.strong_count(), 1);
    gpu.maintain_result().into_result().unwrap();
    assert_eq!(first.strong_count(), 0);
    assert!(gpu.local().unwrap().export.is_none());
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BUSY));
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BUSY));
    let old = export(&mut gpu).unwrap();
    let repeated = export(&mut gpu).unwrap();
    let old_record = gpu.tables().texture_record(old.as_com_ref()).unwrap();
    let repeated_record = gpu.tables().texture_record(repeated.as_com_ref()).unwrap();
    let (TextureRecord::Packed(a), TextureRecord::Packed(b)) = (&*old_record, &*repeated_record) else {
        panic!("missing complete mip snapshot")
    };
    assert!(Rc::ptr_eq(a, b));
    assert_eq!(a.key.revision, 3);
    assert_eq!(a.bytes.len(), 12);

    // A cached result, an incomplete target and a second ready target
    // cannot cancel a pending read. The original finishes on schedule.
    let second = gpu.targets().create_attachment(desc).into_result().unwrap();
    let other = gpu.targets().create_attachment(desc).into_result().unwrap();
    write(&mut gpu, &second, 0);
    write(&mut gpu, &second, 1);
    let next = |gpu: &mut TestDevice<Backend>| gpu.targets().completed_attachment(second.as_com_ref()).into_result();
    assert_eq!(next(&mut gpu).err(), Some(RENDER_E_BUSY));
    export(&mut gpu).unwrap();
    assert_eq!(gpu.targets().completed_attachment(other.as_com_ref()).into_result().err(), Some(NC_E_NOT_FOUND));
    write(&mut gpu, &other, 0);
    write(&mut gpu, &other, 1);
    assert_eq!(gpu.targets().completed_attachment(other.as_com_ref()).into_result().err(), Some(RENDER_E_BUSY));
    assert_eq!(next(&mut gpu).err(), Some(RENDER_E_BUSY));
    next(&mut gpu).unwrap();

    write(&mut gpu, &handle, 0);
    gpu.fail_next_read_wait();
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BUSY));
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BACKEND));
    assert_eq!(export(&mut gpu).err(), Some(RENDER_E_BUSY));
    assert!(gpu.local().unwrap().export.is_some());
    drop(handle);
    gpu.local().unwrap().collect();
    assert!(gpu.local().unwrap().export.is_none());
}
