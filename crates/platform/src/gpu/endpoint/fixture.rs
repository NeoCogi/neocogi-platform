//! CPU fixtures use the same exclusive object, generated methods and resource
//! tables as native devices. Only the execution driver is replaced.
use super::*;
use crate::gpu::resource::{BufferVersion, SamplerVersion, PipelineVersion, ShaderVersion};
use crate::gpu::record::Block;
use neocogi_com_sdk::{ComExclusiveObject, ComMut};
use std::marker::PhantomData;

#[cfg(all(test, feature = "glow", target_os = "linux"))]
impl NativeDevice {
    /// Forward through the actual compiler while observing the report and temporary export.
    pub(crate) fn observe_compiler(&mut self) -> Rc<crate::gpu::resource::compiler_tests::Publication> {
        crate::gpu::resource::compiler_tests::observe_publication(&mut self.compiler)
    }
    /// Fail publication after the receiving copy but before any shader handle escapes.
    pub(crate) fn fail_shader_registration(&mut self) {
        self.resources.shaders.fail_next_reservation();
    }
}

/// CPU fixtures cannot acquire, clear, present or allocate native targets.
struct Cpu<B: NativeResources> {
    /// Used only to verify storage and physical identity in backend tests.
    core: Rc<B::Core>,
    /// Inject one reservation failure after this many successful slots.
    #[cfg(test)]
    remaining_slots: Option<usize>,
    /// Count explicit retirements independently of ordinary handle reclamation.
    #[cfg(test)]
    retirements: usize,
    /// Simulate rejection after preparation and before the acceptance point.
    #[cfg(test)]
    reject_next: bool,
    /// Fail one wait after accepting an ordered transfer.
    #[cfg(test)]
    fail_transfer_wait: bool,
    /// Inject an error either before or after the first native read.
    #[cfg(test)]
    read_error: Option<(usize, bool)>,
    /// Keep the next read pending through an additional poll.
    #[cfg(test)]
    delay_read: bool,
    /// One observation error before an otherwise ordinary readback.
    #[cfg(test)]
    fail_read_wait: bool,
}
/// Deterministic stand-in for a device that needs one maintenance pass before signalling.
struct CpuFence {
    /// Consume an extra timeout before normal progress.
    #[cfg(test)]
    delay: bool,
    /// The second ordinary poll always succeeds.
    signaled: bool,
    /// For a readback, repeat the source X coordinate in every byte.
    pixels: Option<u8>,
    /// Return an error without establishing whether work has completed.
    #[cfg(test)]
    fail_wait: bool,
}
impl crate::gpu::native::Fence for CpuFence {
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_wait) {
            return Err("fixture could not observe completion".into());
        }
        #[cfg(test)]
        if std::mem::take(&mut self.delay) {
            return Ok(false);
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
    type Fence = CpuFence;
    const COPY_WAIT_NS: u64 = 0;
    fn read_pixels(&mut self, state: &mut IssueState, _: &Rc<B::Image>, read: crate::gpu::readback::PixelRead) -> Result<Self::Fence, String> {
        #[cfg(test)]
        if let Some((remaining, attempted)) = &mut self.read_error {
            if *remaining != 0 {
                *remaining -= 1;
            } else {
                let attempted = *attempted;
                self.read_error = None;
                if attempted {
                    state.begin();
                }
                return Err("fixture pixel read failure".into());
            }
        }
        state.begin();
        Ok(CpuFence {
            signaled: false,
            pixels: Some(read.rect.x as u8),
            #[cfg(test)]
            delay: std::mem::take(&mut self.delay_read),
            #[cfg(test)]
            fail_wait: std::mem::take(&mut self.fail_read_wait),
        })
    }
    fn fence(&mut self, state: &mut IssueState) -> Result<CpuFence, String> {
        #[cfg(test)]
        if std::mem::take(&mut self.reject_next) {
            return Err("fixture rejected submission".into());
        }
        state.begin();
        Ok(CpuFence {
            signaled: false,
            pixels: None,
            #[cfg(test)]
            delay: false,
            #[cfg(test)]
            fail_wait: std::mem::take(&mut self.fail_transfer_wait),
        })
    }
    fn core_ref(&self) -> &Rc<B::Core> {
        &self.core
    }
    fn select(&self) -> Result<(), String> {
        Ok(())
    }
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
    fn retire(&mut self) -> Result<(), String> {
        #[cfg(test)]
        {
            self.retirements += 1;
        }
        Ok(())
    }
    fn upload_image(&mut self, _: &Rc<Account>, _: Size, _: Option<&[u8]>) -> Result<Rc<B::Image>, RenderError> {
        Err(failure("CPU fixture".into()))
    }
    fn prepare_buffer(&mut self, state: &mut IssueState, _: &crate::gpu::resource::BufferVersion<B>) -> Result<(), RenderError> {
        crate::gpu::native::physical::Device::storage_available(&*self.core).map_err(failure)?;
        state.begin();
        Ok(())
    }
    fn prepare_image(&mut self, state: &mut IssueState, texture: Rc<TextureVersion<B>>) -> Result<(), RenderError> {
        if texture.desc.update == GpuTextureUpdate::Device {
            crate::gpu::native::physical::Device::storage_available(&*self.core).map_err(failure)?;
            state.begin();
            return Ok(());
        }
        Err(failure("CPU fixture".into()))
    }
    fn prepare(&mut self, _: FrameInfo, _: ValidatedBlocks<B>, _: Option<PassInit<B::Image>>, _: Option<&mut query::Results>) -> Result<(), RenderError> {
        Err(RENDER_E_BACKEND.into())
    }
    fn prepared_images(_: &()) -> PassImages<B::Image> {
        Default::default()
    }
    fn issue_batch(
        &mut self,
        #[cfg(feature = "vulkan")] _delivery: crate::gpu::backends::vulkan::Delivery,
        _passes: batch::ChargedList<Self::Prepared>,
        _outputs: &[PassImages<B::Image>],
        _capture: Option<&mut WindowCapture<Self::Fence>>,
        #[cfg(all(feature = "glow", any(test, feature = "test-support")))] _pixels: &mut Vec<u8>,
    ) -> batch::Issue<Self::Fence> {
        batch::Issue::Rejected(RENDER_E_BACKEND.into())
    }

    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, _: &web_sys::HtmlCanvasElement) -> Result<(), String> {
        Ok(())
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

    /// Separate test devices exercise pressure without changing an active budget.
    #[cfg(test)]
    pub(crate) fn with_budget(core: Rc<B::Core>, budget: RenderBudget) -> Result<Self, NcStatus> {
        Account::validate(budget)?;
        let compiler = ComArc::try_new(crate::render::compiler::CompilerObject::new(B::shader_target(&core))?)?;
        Ok(Self::with_compiler_and_budget(core, compiler, budget))
    }

    /// Fault injection is confined to test builds and this non-executing driver.
    pub(crate) fn with_compiler(core: Rc<B::Core>, compiler: ComArc<ShaderCompilerAbi>) -> Self {
        Self::with_compiler_and_budget(core, compiler, RenderBudget::default())
    }

    /// The production constructor validates these bounds before publishing a device.
    pub(crate) fn with_compiler_and_budget(core: Rc<B::Core>, compiler: ComArc<ShaderCompilerAbi>, budget: RenderBudget) -> Self {
        let identity = new_driver_identity();
        let source = Rc::new(execute::ExtentSource::Fixed(Size { width: 64, height: 64 }));
        let extent = source.observer(identity.clone()).unwrap();
        let [max_render_width, max_render_height] = B::render_extent(&core).map(|n| n.min(16384));
        let [min_line_width, max_line_width] = B::line_widths(&core);
        let [min_point_size, max_point_size] = B::point_sizes(&core);
        let [max_cube, max_3d, max_layers] = B::texture_limits(&core);
        let bindings = B::binding_limits(&core);
        let sampled_formats = capabilities::SampledFormats::probe::<B>(&core);
        let device = Device::<B, Cpu<B>> {
            account: Account::new(budget).unwrap(),
            blit_account: Account::blits(),
            limits: GpuLimits {
                max_samples: sampled_formats.max_samples(),
                max_color_targets: B::color_targets(&core).min(4),
                max_color_attachment_bytes_per_sample: B::color_byte_limit(&core),
                max_render_width,
                max_render_height,
                min_line_width,
                max_line_width,
                min_point_size,
                max_cube,
                max_3d,
                max_layers,
                max_point_size,
                textures_per_stage: bindings.textures,
                uniform_blocks_per_stage: bindings.uniforms,
                total_bindings: 2 * bindings.total(),
                ..capabilities::limits(16_384)
            },
            work: completion::Queue::new(),
            staging: None,
            export: None,
            alive: Rc::new(()),
            #[cfg(all(test, feature = "glow", target_os = "linux"))]
            next_reservation: None,
            sampled_formats,
            driver: Cpu {
                core,
                #[cfg(test)]
                retirements: 0,
                #[cfg(test)]
                reject_next: false,
                #[cfg(test)]
                remaining_slots: None,
                #[cfg(test)]
                fail_read_wait: false,
                #[cfg(test)]
                read_error: None,
                #[cfg(test)]
                delay_read: false,
                #[cfg(test)]
                fail_transfer_wait: false,
            },
            compiler,
            extent,
            extent_source: Some(source),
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
    /// Total retirement attempts through the virtual driver.
    #[cfg(test)]
    pub(crate) fn retirements(&mut self) -> usize {
        self.local().unwrap().driver.retirements
    }
    /// Fail the next native issue after all logical preflight checks have succeeded.
    #[cfg(test)]
    pub(crate) fn reject_next_submission(&mut self) {
        self.local().unwrap().driver.reject_next = true;
    }
    /// Simulate a wait failure that cannot prove retirement.
    #[cfg(test)]
    pub(crate) fn fail_next_transfer_wait(&mut self) {
        self.local().unwrap().driver.fail_transfer_wait = true;
    }
    /// Keep the native source pending when the caller changes rectangles.
    #[cfg(test)]
    pub(crate) fn delay_read(&mut self) {
        self.local().unwrap().driver.delay_read = true;
    }
    /// Fail one native read before or after issue.
    #[cfg(test)]
    pub(crate) fn fail_read_issue(&mut self, attempted: bool) {
        self.local().unwrap().driver.read_error = Some((0, attempted));
    }
    /// Fail one private readback wait.
    #[cfg(test)]
    pub(crate) fn fail_next_read_wait(&mut self) {
        self.local().unwrap().driver.fail_read_wait = true;
    }
    /// Test target setup through the same exclusive COM projection as a host.
    #[cfg(test)]
    pub(crate) fn targets(&mut self) -> ComMut<'_, IRenderTargetsAbi> {
        self.owner.query_mut().unwrap()
    }
    /// The test host borrows exactly the production transfer interface.
    #[cfg(test)]
    pub(crate) fn transfer(&mut self) -> ComMut<'_, IRenderTransferAbi> {
        self.owner.query_mut().unwrap()
    }
    /// Observe work through the same optional projection as a native caller.
    #[cfg(test)]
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

    /// Force the next generated buffer creation through the allocation
    /// failure path after all data and quota checks have succeeded.
    #[cfg(test)]
    pub(crate) fn fail_next_buffer_registration(&mut self) {
        self.local().unwrap().resources.buffers.fail_next_reservation();
    }
    /// Force rollback after validating all initial index values and range metadata.
    #[cfg(test)]
    pub(crate) fn fail_next_geometry_registration(&mut self) {
        self.local().unwrap().resources.geometries.fail_next_reservation();
    }
    /// Transfer a real buffer registration into a recycled slot for a recorder test.
    /// The replacement owner may only be dropped after this point.
    #[cfg(test)]
    pub(crate) fn reuse_page_address(&mut self, expired: usize, replacement: ComRef<'_, IGpuBufferPageAbi>) {
        let device = self.local().unwrap();
        device.collect();
        device.resources.pages.reuse_address(expired, replacement);
    }
    /// Read attempted work after cancellation, before aborting a CPU test frame.
    #[cfg(test)]
    pub(crate) fn render_state(&mut self) -> &RenderState<B> {
        &self.local().unwrap().render
    }
    /// Observe registrations only after releasing all unreachable owners.
    #[cfg(test)]
    pub(crate) fn tables(&mut self) -> &mut ResourceManager<B> {
        let device = self.local().unwrap();
        device.collect();
        &mut device.resources
    }
    /// Weak observation of the exclusive owner, independent of retained native storage.
    #[cfg(test)]
    pub(crate) fn lifetime(&mut self) -> std::rc::Weak<()> {
        self.alive.clone()
    }
    /// Observe application reservations after reclaiming dropped handles.
    pub fn linear_backing_bytes(&mut self) -> Result<u64, NcStatus> {
        Ok(self.account()?.linear_bytes())
    }
    /// Logical storage, independently limited from physical linear requests.
    pub fn live_bytes(&mut self) -> Result<u64, NcStatus> {
        Ok(self.account()?.live_bytes())
    }
    /// Query the CPU recording's retained bytes and independent view count.
    pub fn recording_usage(&mut self) -> Result<(u64, u32), NcStatus> {
        let account = self.account()?;
        Ok((account.pending_bytes(), account.live_views()))
    }
    /// Observe the same account after the device or resources drop.
    pub(crate) fn account(&mut self) -> Result<Rc<Account>, NcStatus> {
        let device = self.local()?;
        device.collect();
        Ok(device.account.clone())
    }
    /// Register a test view of this device's window.
    pub fn framebuffer(&mut self) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        self.create_surface(RenderSurfaceDesc::Framebuffer).into_result()
    }
    /// Report a scalar without exporting the authenticated replay owner.
    pub fn block_command_count(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<usize, NcStatus> {
        Ok(self.block_snapshot(block)?.commands().len())
    }

    /// Give a recording fixture the identity of one specific unpublished output.
    #[cfg(any(test, feature = "webgl"))]
    pub(crate) fn output_surface(&mut self, target: &Rc<crate::gpu::target::SurfaceTarget<B>>, size: Size) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
        let device = self.local()?;
        if target.kind() != RenderSurfaceKind::Image || !Rc::ptr_eq(&target.core, &device.driver.core) {
            return Err(RENDER_E_OWNER);
        }
        device.resources.register_surface(device.identity.clone(), target.clone(), Some(size))
    }

    /// Inspect the exact block the driver would prepare.
    pub(crate) fn block_snapshot(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<B>>, NcStatus> {
        let snapshot = self.local()?.resources.block_snapshot(block)?;
        snapshot.seal_pages();
        // Direct native tests prepare this snapshot without passing through
        // the production stream. Do the same CPU linking before driver use.
        snapshot.prepare_links(&self.local()?.account).map_err(|error| error.status)?;
        Ok(snapshot)
    }
    /// For internal backend validation, use the physical owner of this test driver.
    #[cfg(test)]
    pub(crate) fn core(&mut self) -> Rc<B::Core> {
        self.local().unwrap().driver.core.clone()
    }
    /// Exercise the production image import path with a preallocated native image.
    #[cfg(test)]
    pub(crate) fn import_native(&mut self, image: Rc<B::Image>) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
        let image = self.export_native(image)?;
        self.import_texture(image.as_com_ref()).map_err(|e| e.status)
    }
    /// Register a preallocated image with its normal shared COM owner.
    #[cfg(test)]
    pub(crate) fn export_native(&mut self, image: Rc<B::Image>) -> Result<ComArc<ITextureAbi>, NcStatus> {
        let device = self.local()?;
        if !crate::gpu::native::physical::Image::belongs_to(&*image, &device.driver.core) {
            return Err(RENDER_E_OWNER);
        }
        device.finish_export(Ok(TextureRecord::output(image))).map_err(|error| error.status)
    }
    /// Capture the same immutable version used in command validation.
    pub fn page_snapshot(&mut self, handle: ComRef<'_, IGpuBufferPageAbi>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let resources = &mut self.local()?.resources;
        let value = resources.pages.get(handle)?.version.clone();
        value.seal();
        Ok(value)
    }
    /// Inspect a fixed device destination.
    pub fn buffer_snapshot(&mut self, handle: ComRef<'_, IGpuBufferAbi>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let value = self.local()?.resources.buffer_mut(handle)?;
        value.linear().cloned()
    }
    /// Capture the same immutable version used in command validation.
    pub fn texture_snapshot(&mut self, handle: ComRef<'_, IGpuTextureAbi>) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let value = self.local()?.resources.gpu_textures.get(handle)?;
        value.texture().cloned()
    }
    /// Exercise the same selected-range admission used by a recorded draw.
    #[cfg(all(test, feature = "wgpu"))]
    pub(crate) fn selected_texture_snapshot(&mut self, texture: ComRef<'_, IGpuTextureAbi>, view: GpuTextureView) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let handle = self.tables().gpu_textures.observe(texture)?;
        self.local()?.resources.select_mips(&handle, view)
    }

    /// Capture the same immutable version used in command validation.
    pub fn sampler_snapshot(&mut self, handle: ComRef<'_, IGpuSamplerAbi>) -> Result<Rc<SamplerVersion<B>>, NcStatus> {
        let value = self.local()?.resources.samplers.get(handle)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn shader_snapshot(&mut self, handle: ComRef<'_, IGpuShaderAbi>) -> Result<Rc<ShaderVersion<B>>, NcStatus> {
        let value = self.local()?.resources.shaders.get(handle)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn pipeline_snapshot(&mut self, handle: ComRef<'_, IGpuPipelineAbi>) -> Result<Rc<PipelineVersion<B>>, NcStatus> {
        let value = self.local()?.resources.pipelines.get(handle)?;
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

    let desc = |size| GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
    let _accepted = device
        .create_texture(
            GpuTextureDesc {
                update: GpuTextureUpdate::Dynamic,
                ..desc(allowed)
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    for size in [Size { width: 5, height: 1 }, Size { width: 1, height: 5 }] {
        assert!(matches!(
            device.create_texture(
                GpuTextureDesc {
                    update: GpuTextureUpdate::Dynamic,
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

/// Layout validation has independent location and stream namespaces. The
/// last field may end at the stride but cannot straddle two records.
#[test]
fn direct_layout_boundaries_and_exact_storage_constraints() {
    use crate::gpu::vertex::Input;
    use crate::render::shader::{IoLocation, IoShape};
    use neocogi_com_sdk::NC_E_INVALID_TAG;
    let limits = capabilities::limits(2048);
    let layout = GpuVertexBufferLayout {
        slot: 7,
        stride: 252,
        step: GpuStepMode::Instance,
    };
    let field = GpuVertexAttribute::stream(15, 7, 248, GpuVertexFormat::Snorm8x4);
    let input = IoLocation {
        location: 15,
        first_location: 15,
        columns: 1,
        elements: 1,
        qualifier: ShaderQualifier::Flat,
        shape: IoShape {
            kind: ShaderScalar::Float32,
            components: 4,
        },
        vertex_format: Some(field.format),
    };
    let check = |layout, field, input| Input::new(vec![layout], vec![field], &[input], &limits).map(drop);
    assert_eq!(check(layout, field, input), Ok(()));
    for stride in [0, 2, 4, 252, 255, 256] {
        let valid = matches!(stride, 4 | 252);
        assert_eq!(
            check(GpuVertexBufferLayout { stride, ..layout }, GpuVertexAttribute { offset: 0, ..field }, input).is_ok(),
            valid
        );
    }
    for offset in [1, 2, 249, 252, u32::MAX - 3] {
        assert_eq!(check(layout, GpuVertexAttribute { offset, ..field }, input), Err(NC_E_INVALID_ARG));
    }
    let unsigned = GpuVertexAttribute {
        format: GpuVertexFormat::Unorm8x4,
        ..field
    };
    assert_eq!(check(layout, unsigned, input), Err(NC_E_INVALID_ARG));
    for attr in [field, unsigned] {
        assert_eq!(check(layout, attr, IoLocation { vertex_format: None, ..input }), Ok(()));
    }
    assert_eq!(
        check(GpuVertexBufferLayout { step: GpuStepMode(255), ..layout }, field, input),
        Err(NC_E_INVALID_TAG)
    );
    assert_eq!(
        check(layout, GpuVertexAttribute { format: GpuVertexFormat(255), ..field }, input),
        Err(NC_E_INVALID_TAG)
    );
    assert_eq!(
        check(GpuVertexBufferLayout { slot: 8, ..layout }, GpuVertexAttribute { slot: 8, ..field }, input),
        Err(NC_E_INVALID_ARG)
    );
    assert_eq!(
        check(layout, GpuVertexAttribute { location: 16, ..field }, IoLocation { location: 16, ..input }),
        Err(NC_E_INVALID_ARG)
    );
    for layouts in [vec![], vec![layout, layout], vec![layout, GpuVertexBufferLayout { slot: 0, ..layout }]] {
        assert_eq!(Input::new(layouts, vec![field], &[input], &limits).err(), Some(NC_E_INVALID_ARG));
    }
    assert_eq!(
        Input::new(vec![layout], vec![field, field], &[input, input], &limits).err(),
        Some(NC_E_INVALID_ARG)
    );
}

/// A bound page must contain all declared records including trailing padding.
/// Oversized device grants cannot relax the portable alignment and byte limit.
#[test]
fn direct_stream_checks_whole_records_and_overflow() {
    let buffer = GpuBufferDesc {
        usage: GpuBufferUsage::VERTEX,
        memory: GpuMemory::Device,
        byte_len: 508,
    };
    let span = GpuVertexStreamInfo { offset: 4, stride: 252, element_count: 2 };
    assert_eq!(span.checked_end(buffer, u32::MAX), Ok(508));
    for offset in [1, 2, 3, 8, u64::MAX - 3] {
        assert!(GpuVertexStreamInfo { offset, ..span }.checked_end(buffer, u32::MAX).is_err());
    }
    for stride in [0, 2, 255, 256] {
        assert!(GpuVertexStreamInfo { stride, element_count: 1, ..span }.checked_end(buffer, u32::MAX).is_err());
    }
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
    assert_eq!((limits.attributes, limits.streams, limits.max_stride), (16, 8, 252));
    assert_eq!(limits.total_bindings, 2 * (limits.textures_per_stage + limits.uniform_blocks_per_stage));
    let sampling = (limits.max_lod_bias, limits.min_texel_offset, limits.max_texel_offset);
    assert_eq!(sampling, (2.0, -8, 7));
    for i in 0..=GpuFeature::BufferAppend.0 {
        let expected = if (i == GpuFeature::BufferAppend.0 && cfg!(any(feature = "wgpu", feature = "webgl")))
            || (cfg!(feature = "wgpu") && i == GpuFeature::RasterizerDiscard.0)
            || i == GpuFeature::Blit.0
            || i == GpuFeature::PrimitiveQuery.0
            || i == GpuFeature::BufferCopy.0
            || i == GpuFeature::TextureCopy.0
            || i == GpuFeature::PrimitiveRestart.0
            || i == GpuFeature::SamplerArray.0
            || (!cfg!(feature = "vulkan") && i == GpuFeature::TextureSwizzle.0)
        {
            GpuSupport::Emulated
        } else if i == GpuFeature::Fence.0
            || i == GpuFeature::BufferAppend.0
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
            || (crate::gpu::pipeline::REVERSED_DEPTH && i == GpuFeature::ReversedDepthRange.0)
        {
            GpuSupport::Native
        } else {
            GpuSupport::Unsupported
        };
        assert_eq!(report.feature(GpuFeature(i)).into_result(), Ok(expected));
    }
    for i in 0..=GpuPrimitiveTopology::TriangleFan.0 {
        let mode = GpuPrimitiveTopology(i);
        let expected = if mode == GpuPrimitiveTopology::Triangles || matches!(mode, GpuPrimitiveTopology::Points | GpuPrimitiveTopology::Lines) {
            GpuSupport::Native
        } else {
            GpuSupport::Emulated
        };
        assert_eq!(report.topology(mode).into_result(), Ok(expected));
    }
    assert_eq!(report.feature(GpuFeature(255)).into_result(), Err(neocogi_com_sdk::NC_E_INVALID_TAG));
    assert_eq!(report.topology(GpuPrimitiveTopology(255)).into_result(), Err(neocogi_com_sdk::NC_E_INVALID_TAG));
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
                let integer = matches!(info.class, GpuTextureClass::Uint | GpuTextureClass::Sint)
                    && (cfg!(target_endian = "little") || (info.bytes == info.components && format != F::Rgb10A2Uint));
                let depth = matches!(info.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil);
                let yes = ((info.compressed())
                    || (cfg!(target_endian = "little") && depth && dimension != D::D3)
                    || (integer && info.components != 3)
                    || matches!(format, F::Rgba8Unorm | F::Rgba8Srgb)
                    || matches!(format, F::R8Unorm | F::Rg8Unorm | F::R8Snorm | F::Rg8Snorm | F::Rgba8Snorm)
                    || cfg!(target_endian = "little")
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
                    && (dimension == D::D2 || !(dimension == D::D3 && info.compressed()))
                    && samples == 1;
                let expanded = samples == 1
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
                let copy = if row.sampled != GpuSupport::Unsupported {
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
                let color = info.color_renderable && samples == 1 && (yes || expanded);
                let supported = |active: bool| {
                    if !active {
                        GpuSupport::Unsupported
                    } else if dimension == D::D2 {
                        GpuSupport::Native
                    } else {
                        GpuSupport::Emulated
                    }
                };
                let depth_target = dimension == D::D2 && depth && yes;
                let stencil_target = dimension == D::D2 && samples == 1 && info.class == GpuTextureClass::Stencil;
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
    let d = GpuTextureDesc::sampled_2d(Size { width: 4, height: 2 }, F::Rgba8Srgb, GpuTextureUpdate::Dynamic);
    assert_eq!(report.texture_support(d, 1).into_result(), Ok(GpuSupport::Native));
    let chain = GpuTextureDesc { mip_count: 3, ..d };
    let expected = GpuSupport::Native;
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
fn resource_capabilities_match_all_device_usage_masks() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();

    let report = device.encoder().capabilities().into_result().unwrap();
    let data = crate::gpu::source::Bytes::source(vec![0; 4]);
    let compare = |reported: Result<GpuSupport, NcStatus>, actual: Result<(), NcStatus>| match reported {
        Ok(GpuSupport::Native | GpuSupport::Emulated) => assert_eq!(actual, Ok(())),
        Ok(GpuSupport::Unsupported) => assert_eq!(actual, Err(RENDER_E_UNSUPPORTED)),
        Ok(_) => panic!("unknown support tag"),
        Err(status) => assert_eq!(actual, Err(status)),
    };
    for memory in [GpuMemory::Device, GpuMemory::Readback, GpuMemory::Upload] {
        for bits in 0..=32 {
            let usage = GpuBufferUsage { bits };
            let desc = GpuBufferDesc { memory, usage, byte_len: 4 };
            let immutable = memory == GpuMemory::Device && !usage.contains(GpuBufferUsage::COPY_DST) && !usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK);
            compare(
                report.buffer_support(desc).into_result(),
                device.create_buffer(desc, immutable.then(|| data.as_com_ref()).into()).into_result().map(drop),
            );
        }
    }
    for update in [
        GpuTextureUpdate::Static,
        GpuTextureUpdate::Dynamic,
        GpuTextureUpdate::Streamed,
        GpuTextureUpdate::Device,
    ] {
        let initial = if update == GpuTextureUpdate::Static {
            ComOption::Some(data.as_com_ref())
        } else {
            ComOption::None
        };
        for bits in 0..=16 {
            let desc = GpuTextureDesc {
                usage: GpuTextureUsage { bits },
                ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, update)
            };
            let created = device.create_texture(desc, initial).into_result().map(drop);
            if desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
                assert_eq!(created, Err(NC_E_INVALID_ARG));
                let host = device
                    .targets()
                    .create_attachment(GpuAttachmentDesc { texture: desc, samples: 1 })
                    .into_result()
                    .map(drop);
                compare(report.texture_support(desc, 1).into_result(), host);
                continue;
            }
            compare(report.texture_support(desc, 1).into_result(), created);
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

    let report = device.encoder().capabilities().into_result().unwrap();
    let d = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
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
    ] {
        let expected = if error == RENDER_E_UNSUPPORTED {
            Ok(GpuSupport::Unsupported)
        } else {
            Err(error)
        };
        assert_eq!(report.texture_support(desc, 1).into_result(), expected);
        assert_eq!(device.create_texture(desc, ComOption::None).into_result().err(), Some(error));
    }
}

/// The chain is one charged allocation. Validate exact constructor
/// length even if the provided prefix covers the entire first mip.
#[test]
fn static_texture_data_covers_exactly_the_declared_levels() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();

    for format in [GpuTextureFormat::Rgba8Unorm, GpuTextureFormat::Rgba8Srgb] {
        for (mip_count, len) in [(1, 60), (2, 68), (3, 72)] {
            let desc = GpuTextureDesc {
                mip_count,
                ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, format, GpuTextureUpdate::Static)
            };
            for n in [59, 60, 67, 68, 71, 72, 73] {
                let data = crate::gpu::source::Bytes::source(vec![5; n]);
                let result = device.create_texture(desc, ComOption::Some(data.as_com_ref())).into_result();
                if n != len {
                    assert_eq!(result.err(), Some(NC_E_INVALID_ARG));
                } else {
                    let texture = result.unwrap();
                    assert_eq!(device.live_bytes().unwrap(), len as u64);
                    let image = device.texture_snapshot(texture.as_com_ref()).unwrap();
                    assert_eq!(image.pixels().unwrap(), vec![5; n]);
                }
            }
        }
    }
}

/// A capture shares its source's CPU payload. Matching selections use
/// one charged native backing. Updates publish a distinct version.
#[test]
fn mip_captures_share_live_views_and_survive_replacement() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();

    let desc = GpuTextureDesc {
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic)
    };
    let source = crate::gpu::source::Bytes::source((0..72).collect());
    let mut texture = device.create_texture(desc, ComOption::Some(source.as_com_ref())).into_result().unwrap();
    let handle = device.tables().gpu_textures.observe(texture.as_com_ref()).unwrap();
    let view = GpuTextureView {
        base_mip: 1,
        mip_count: 2,
        ..Default::default()
    };
    let original = device.texture_snapshot(texture.as_com_ref()).unwrap();
    let full = GpuTextureView {
        mip_count: desc.mip_count,
        ..Default::default()
    };
    let complete = device.local().unwrap().resources.select_mips(&handle, full).unwrap();
    assert!(Rc::ptr_eq(&complete, &original));
    drop(complete);
    let a = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    assert_eq!(a.key.storage, original.key.storage + 1);
    let b = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    assert!(Rc::ptr_eq(&a, &b));
    assert_eq!(a.desc().size(), Size { width: 2, height: 1 });
    assert_eq!(a.desc().mip_count, 2);
    assert_eq!(a.pixels().unwrap().as_ptr(), original.pixels().unwrap()[60..].as_ptr());
    assert_eq!(device.live_bytes().unwrap(), 72 + 12);
    testing::write_mip(&mut device, texture.as_com_mut(), 2, Rect { x: 0, y: 0, width: 1, height: 1 }, &[255; 4]).unwrap();
    let c = device.local().unwrap().resources.select_mips(&handle, view).unwrap();
    assert!(!Rc::ptr_eq(&a, &c));
    // Neither the complete view nor the second lookup consumed a key.
    assert_eq!(c.key.storage, a.key.storage + 1);
    assert_eq!(&a.pixels().unwrap()[8..], &[68, 69, 70, 71]);
    assert_eq!(&c.pixels().unwrap()[8..], &[255; 4]);
    assert_eq!(device.live_bytes().unwrap(), 2 * (72 + 12));
    drop((texture, original));
    assert!(matches!(
        device.local().unwrap().resources.select_mips(&handle, view),
        Err(neocogi_com_sdk::NC_E_DROPPED)
    ));
    assert_eq!(device.live_bytes().unwrap(), 2 * (72 + 12));
    drop((a, b, c));
    assert_eq!(device.live_bytes().unwrap(), 0);
}

/// A failed selection consumes no storage. The cache cannot keep an
/// expired view charged or suppress reuse of an idle source slot.
#[test]
fn mip_view_admission_is_bounded_by_live_bytes() {
    use crate::gpu::testing;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::with_budget(
        testing::Core::new(),
        RenderBudget {
            live_bytes: 80,
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        },
    )
    .unwrap();
    let desc = GpuTextureDesc {
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic)
    };
    let mut texture = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let handle = device.tables().gpu_textures.observe(texture.as_com_ref()).unwrap();
    let a = device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(2)).unwrap();
    let first = a.key;
    assert!(matches!(
        device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(1)),
        Err(NC_E_OUT_OF_RANGE)
    ));
    assert_eq!(device.live_bytes().unwrap(), 76);
    drop(a);
    let b = device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(1)).unwrap();
    assert_eq!(b.key.storage, first.storage + 1);
    assert_eq!(device.live_bytes().unwrap(), 80);
    drop(b);
    assert_eq!(device.live_bytes().unwrap(), 72);
    // No room for a second 72-byte slot. An expired lookup cannot
    // suppress in-place edits, even after selecting the same range again.
    let (_, counts) = testing::derived::measure(|| {
        for value in 1..=4 {
            let view = device.local().unwrap().resources.select_mips(&handle, GpuTextureView::level(2)).unwrap();
            assert_ne!(first, view.key);
            assert_eq!(view.pixels().unwrap(), [value - 1; 4]);
            let expired = Rc::downgrade(&view);
            drop(view);
            assert!(expired.upgrade().is_none());
            testing::write_mip(&mut device, texture.as_com_mut(), 2, Rect { x: 0, y: 0, width: 1, height: 1 }, &[value; 4]).unwrap();
            assert_eq!(device.live_bytes().unwrap(), 72);
        }
    });
    assert_eq!((counts.mip_selections, counts.mip_hits), (4, 0));
    drop(texture);
    assert_eq!(device.live_bytes().unwrap(), 0);
}

/// The detached report and the allocator apply identical per-format
/// limits, even when the general texture side would allow a larger image.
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
    let owner = device.framebuffer().unwrap();
    let resources = owner.clone();
    let base = GpuTextureDesc {
        mip_count: 2,
        ..GpuTextureDesc::sampled_2d(Size { width: 8, height: 4 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Dynamic)
    };
    // RGB8 uses the RGBA8 probe even with no native RGB8 support.
    let rgb = GpuTextureDesc {
        format: GpuTextureFormat::Rgb8Unorm,
        ..base
    };
    assert_eq!(report.texture_support(rgb, 1).into_result(), Ok(GpuSupport::Emulated));
    device.create_texture(rgb, ComOption::None).into_result().unwrap();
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
        let result = device.create_texture(desc, ComOption::None).into_result();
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
#[test]
fn texture_extent_checks_each_target_before_allocation() {
    use crate::gpu::testing;
    use GpuTextureDimension as D;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let limits = &mut device.local().unwrap().limits;
    [limits.max_2d, limits.max_cube, limits.max_3d, limits.max_layers] = [5, 7, 3, 11];
    let owner = device.framebuffer().unwrap();
    let resources = owner.clone();
    let caps = device.encoder().capabilities().into_result().unwrap();
    let base = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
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
            device.create_texture(desc, ComOption::None).into_result().err(),
            (!valid).then_some(NC_E_OUT_OF_RANGE)
        );
    }
    drop((resources, owner, device));
    let limits = caps.limits().into_result().unwrap();
    assert_eq!([limits.max_2d, limits.max_cube, limits.max_3d, limits.max_layers], [5, 7, 3, 11]);
}

/// Include every selectable mip in the wgpu GL target check. A
/// rectangular root can become square after spatial dimensions shrink.
#[test]
fn array_mip_selection_cannot_change_an_inferred_gl_target() {
    use crate::gpu::testing;
    use neocogi_com_sdk::ComOption;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    device.local().unwrap().sampled_formats = capabilities::SampledFormats::new(true, true, |_, _| Some([16, 16, 12, 5]));
    let caps = device.encoder().capabilities().into_result().unwrap();

    let base = GpuTextureDesc::sampled_2d(Size { width: 8, height: 4 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic);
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
            device.create_texture(desc, ComOption::None).into_result().err(),
            (!valid).then_some(RENDER_E_UNSUPPORTED)
        );
    }
}

/// A sampled texture may fit even when the framebuffer or full viewport does not.
#[cfg(test)]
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
        let sample = GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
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
#[cfg(test)]
#[test]
fn pending_layer_exports_recheck_the_revision_and_keep_failed_proofs() {
    use crate::gpu::{
        testing::{Backend, Core, Image},
        resource::attachment::{Heads, Selection},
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

    // If the second strip may have issued, both referenced mips survive
    // invalidation. Only the first has a proof and can retire normally.
    let first = write(&mut gpu, &other, 0);
    let last = write(&mut gpu, &other, 1);
    gpu.local().unwrap().driver.read_error = Some((1, true));
    gpu.reject_next_submission();
    assert_eq!(
        gpu.targets().completed_attachment(other.as_com_ref()).into_result().err(),
        Some(RENDER_E_BACKEND)
    );
    write(&mut gpu, &other, 0);
    write(&mut gpu, &other, 1);
    assert_eq!((first.strong_count(), last.strong_count()), (1, 1));
    for _ in 0..3 {
        gpu.local().unwrap().collect();
    }
    assert_eq!((first.strong_count(), last.strong_count()), (0, 1));
    drop(gpu);
    assert_eq!(last.strong_count(), 0);
}

/// Export-only workloads reclaim stale entries on the next export. A live
/// registration cannot retain the physical allocation beyond device teardown.
#[test]
fn completed_texture_metadata_does_not_retain_native_storage() {
    use crate::gpu::testing::{Backend, Core, Image};
    let size = Size { width: 7, height: 3 };
    let mut device = TestDevice::<Backend>::new(Core::new()).unwrap();
    let core = Rc::downgrade(&device.core());
    let driver = device.driver_identity().into_result().unwrap();
    let mut previous = Weak::<Image>::new();
    let mut last = None;
    for index in 0..64 {
        let image = Image::ordinary(device.core(), size, index);
        let current = Rc::downgrade(&image);
        let handle = device.local().unwrap().finish_export(Ok(TextureRecord::output(image))).unwrap();
        assert!(previous.upgrade().is_none());
        assert!(current.upgrade().is_some());
        previous = current;
        if index == 63 {
            last = Some(handle);
        }
    }
    let handle = last.unwrap();
    drop(device);
    assert!(core.upgrade().is_none() && previous.upgrade().is_none());
    assert_eq!(handle.size().into_result().unwrap(), size);
    assert_eq!(handle.driver_identity().into_result().unwrap().as_raw().object, driver.as_raw().object);
}

/// A failed table insertion must drop provisional image ownership and leave
/// an already sealed contribution committed for exactly one successful retry.
#[test]
fn registration_failure_releases_image_and_preserves_pending_block() {
    use crate::gpu::testing::{Backend, Core, Image};
    let mut device = TestDevice::<Backend>::new(Core::new()).unwrap();
    let image = Image::ordinary(device.core(), Size { width: 1, height: 1 }, 0);
    let alive = Rc::downgrade(&image);
    let local = device.local().unwrap();
    local.resources.textures.fail_next_reservation();
    assert_eq!(local.finish_export(Ok(TextureRecord::output(image))).err().unwrap().status, NC_E_OUT_OF_MEMORY);
    assert!(alive.upgrade().is_none());
    let r = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let rect = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = device
        .begin_view(frame.as_com_mut(), r.as_com_ref(), RenderViewRoot { local: rect, target: rect })
        .into_result()
        .unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    device.local().unwrap().resources.blocks.fail_next_reservation();
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().err(), Some(NC_E_OUT_OF_MEMORY));
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(device.take_block(frame.as_com_mut()).into_result().err(), Some(RENDER_E_STATE));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop((view, block));
    assert_eq!(device.recording_usage().unwrap(), (0, 0));
}

/// The CPU provider follows the same teardown rule as a physical drawable.
#[test]
fn fixed_extent_expires_with_its_device() {
    use crate::gpu::testing;
    let device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let extent = device.extent().into_result().unwrap();
    let id = extent.driver_identity().into_result().unwrap();
    assert!(extent.size().into_result().is_ok());
    drop(device);
    assert_eq!(extent.size().into_result().err(), Some(neocogi_com_sdk::NC_E_DROPPED));
    assert_eq!(extent.driver_identity().into_result().unwrap().as_raw().object, id.as_raw().object);
}

/// Even malformed blits admitted with minimal pending quota cannot warm a
/// builder with unchecked spare storage.
#[test]
fn bad_blit_retains_no_list_allocation() {
    use crate::gpu::testing::{Backend, Core};
    let mut gpu = TestDevice::<Backend>::with_budget(Core::new(), RenderBudget { pending_bytes: 1, ..Default::default() }).unwrap();
    let mut builder = gpu.create_batch().into_result().unwrap();
    let invalid = gpu.framebuffer().unwrap();
    let rect = Rect { x: 0, y: 0, width: 1, height: 1 };
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: rect,
        dst_rect: rect,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    assert_eq!(
        gpu.add_blit(builder.as_com_mut(), invalid.as_com_ref(), invalid.as_com_ref(), region)
            .into_result(),
        Err(RENDER_E_UNSUPPORTED)
    );
    let list = gpu.local().unwrap().resources.batches.get(builder.as_com_ref()).unwrap().list.as_ref().unwrap();
    assert_eq!(list.items.capacity(), 0);
    assert_eq!(gpu.recording_usage().unwrap().0, 0);
}

/// Private presentation may enlarge the shared scratch stack. The next
/// application view must reapply its own depth, live view and byte limits.
#[test]
fn blit_scratch_keeps_private_and_public_limits_separate() {
    use crate::gpu::{
        blit::Blit,
        testing::{Backend, Core, Image},
    };
    use neocogi_com_sdk::NC_E_OUT_OF_RANGE;
    let mut gpu = TestDevice::<Backend>::with_budget(
        Core::new(),
        RenderBudget {
            stack_depth: 1,
            live_views: 1,
            ..Default::default()
        },
    )
    .unwrap();
    let private = gpu.local().unwrap().blit_account.clone();
    let public = gpu.account().unwrap();
    let surface = gpu.framebuffer().unwrap();
    let size = Size { width: 8, height: 8 };
    let rect = Rect { x: 0, y: 0, width: 8, height: 8 };
    let root = RenderViewRoot { local: rect, target: rect };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut first = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root).into_result().unwrap();
    let base = public.pending_bytes();
    gpu.cancel_view(first.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let full = public.pending(public.limits.pending_bytes as usize).unwrap();
    let cache = gpu.local().unwrap().blit_resources(None).unwrap();
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: rect,
        dst_rect: Rect { x: 1, y: 2, width: 4, height: 4 },
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    let blit = Blit {
        source: Image::ordinary(gpu.core(), size, 0),
        region,
    };
    let owner = gpu.local().unwrap().blit_block(blit, &cache, size).unwrap();
    let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(block.draw_at(0).unwrap().clip, region.dst_rect);
    assert_eq!(private.live_views(), 0);
    assert_eq!(private.pending_bytes(), block.replay_bytes() as u64);
    assert_eq!(gpu.recording_usage().unwrap(), (public.limits.pending_bytes, 1));
    drop((first, full));
    let mut next = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(next.as_com_mut(), surface.as_com_ref(), root).into_result().unwrap();
    assert_eq!(gpu.recording_usage().unwrap(), (base, 1));
    assert_eq!(gpu.push_clip(view.as_com_mut(), rect), ComResult::Err(NC_E_OUT_OF_RANGE));
    gpu.abort_frame(next.as_com_mut()).into_result().unwrap();
    assert_eq!(private.pending_bytes(), block.replay_bytes() as u64);
    drop((view, owner, block));
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    assert_eq!(private.pending_bytes(), 0);
}
