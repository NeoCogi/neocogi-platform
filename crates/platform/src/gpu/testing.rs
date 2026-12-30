//! Explicit opt-in CPU probe family for common ownership/code-generation tests, never a renderer fallback.
pub mod derived;
pub use crate::gpu::endpoint::fixture::TestDevice;
use crate::gpu::{
    native::NativeResources,
    resource::{BackingCharge, BufferVersion, TextureVersion, SamplerVersion, PipelineVersion},
    abi::*,
};
use std::{cell::Cell, rc::Rc};

#[cfg(test)]
thread_local! {
    /// Fail one reservation on this thread after the indicated successes.
    pub(crate) static FAIL_AFTER: Cell<Option<usize>> = const { Cell::new(None) };
}

/// A deterministic failure after precharge and before a fallible allocation.
/// Do not hook the process allocator or objects created by the test harness.
#[cfg(test)]
pub(crate) fn reservation() -> Result<(), neocogi_com_sdk::NcStatus> {
    match FAIL_AFTER.take() {
        Some(0) => Err(neocogi_com_sdk::NC_E_OUT_OF_MEMORY),
        remaining => {
            FAIL_AFTER.set(remaining.map(|n| n - 1));
            Ok(())
        }
    }
}

thread_local! {
    /// Generated calls from a staged client enter the linked driver on the
    /// recording thread. Keep no borrow or client callback across that boundary.
    static VERTICES: Cell<Option<Vec<VertexEvent>>> = const { Cell::new(None) };
    static UNIFORM_UPLOADS: Cell<Option<Vec<usize>>> = const { Cell::new(None) };
}

/// Successful device operations in recording order. Storage identities only
/// have meaning within one device and the probe never owns a resource.
#[derive(Debug, PartialEq, Eq)]
pub enum VertexEvent {
    /// A static vertex buffer was registered after reserving its native slots.
    Buffer {
        /// Logical identity on the issuing device.
        storage: u64,
        /// Size of each complete vertex payload, excluding driver padding.
        bytes: usize,
        /// Number of independently backed versions reserved at creation.
        slots: usize,
    },
    /// A geometry was registered, including geometry with multiple streams.
    Geometry,
    /// One static vertex stream captured in a nonempty draw.
    Draw {
        /// Logical identity on the issuing device.
        storage: u64,
        /// Exact contents retained by the recorded draw.
        revision: u64,
        /// Whether the target is the window or an offscreen pass.
        window: bool,
    },
}

/// Scope observations to the innermost test on the recording thread. A
/// generated call can reenter the client, so never borrow across the call.
fn trace<E: 'static, T>(key: &'static std::thread::LocalKey<Cell<Option<Vec<E>>>>, run: impl FnOnce() -> T) -> (T, Vec<E>) {
    /// Restore any enclosing trace when the client returns or unwinds.
    struct Restore<E: 'static>(&'static std::thread::LocalKey<Cell<Option<Vec<E>>>>, Option<Vec<E>>);
    impl<E> Drop for Restore<E> {
        fn drop(&mut self) {
            self.0.set(self.1.take());
        }
    }
    let _restore = Restore(key, key.replace(Some(Vec::new())));
    let result = run();
    (result, key.take().unwrap())
}

#[cfg(all(feature = "test-support", any(feature = "wgpu", feature = "vulkan"), not(target_arch = "wasm32")))]
thread_local! {
    /// The shared trace helper uses zero-sized entries to count calls
    /// without allocating or borrowing the provider across COM dispatch.
    static SUBMISSIONS: Cell<Option<Vec<()>>> = const { Cell::new(None) };
}

/// Count explicit calls to vkQueueSubmit or wgpu Queue::submit on this
/// thread, including standalone copies and fences. Presentation is separate.
#[cfg(all(feature = "test-support", any(feature = "wgpu", feature = "vulkan"), not(target_arch = "wasm32")))]
pub fn count_submissions<T>(run: impl FnOnce() -> T) -> (T, usize) {
    let (result, calls) = trace(&SUBMISSIONS, run);
    (result, calls.len())
}

/// Record a queue call even when the driver subsequently reports an error.
#[cfg(all(feature = "test-support", any(feature = "wgpu", feature = "vulkan"), not(target_arch = "wasm32")))]
pub(crate) fn submitting() {
    if let Some(mut calls) = SUBMISSIONS.take() {
        calls.push(());
        SUBMISSIONS.set(Some(calls));
    }
}

/// Observe successful static vertex allocations, geometry creation and draw captures.
pub fn trace_vertices<T>(run: impl FnOnce() -> T) -> (T, Vec<VertexEvent>) {
    trace(&VERTICES, run)
}

/// Copy only scalar metadata at the point the device commits the operation.
pub(crate) fn vertex_event(event: VertexEvent) {
    if let Some(mut events) = VERTICES.take() {
        events.push(event);
        VERTICES.set(Some(events));
    }
}

/// Collect byte counts of successful, nonempty uniform uploads in call order.
/// Only the innermost scope on this thread receives writes. No buffers are retained.
pub fn trace_uniform_uploads<T>(run: impl FnOnce() -> T) -> (T, Vec<usize>) {
    trace(&UNIFORM_UPLOADS, run)
}

/// Record only committed writes. The caller still has exclusive buffer access.
pub(crate) fn uniform_uploaded(len: usize) {
    if let Some(mut trace) = UNIFORM_UPLOADS.take() {
        trace.push(len);
        UNIFORM_UPLOADS.set(Some(trace));
    }
}

/// Counter/fault state only: no resource owners, submissions, channel endpoints or UI authority.
pub struct Core {
    /// Explicit immutable format for compiler transfer regressions.
    target: crate::render::shader::ShaderTarget,
    /// Number of successfully constructed virtual native allocations.
    created: Cell<usize>,
    /// Number of last-owner native destruction observations.
    destroyed: Cell<usize>,
    /// One recoverable constructor failure leaves the immutable source retryable.
    fail_next: Cell<bool>,
    /// Authoritative terminal device-loss observation for Ready reuse tests.
    available: Cell<bool>,
}

/// Append one complete fixture payload to a fresh upload page.
pub fn upload_page(
    gpu: &mut IRenderDeviceWrapper,
    buffer: neocogi_com_sdk::ComMut<'_, IGpuBufferAbi>,
    bytes: &[u8],
) -> Result<neocogi_com_sdk::ComBox<IGpuBufferPageAbi>, neocogi_com_sdk::NcStatus> {
    let mut page = gpu.acquire_upload_page(buffer).into_result()?;
    gpu.append_buffer(page.as_com_mut(), neocogi_com_sdk::NcCopyFromBufferOffset::new(0, bytes))
        .into_result()?;
    Ok(page)
}

/// Copy a tightly packed rectangle through the production texture upload path.
pub fn write_pixels(
    gpu: &mut IRenderDeviceWrapper,
    texture: neocogi_com_sdk::ComMut<'_, IGpuTextureAbi>,
    rect: Rect,
    bytes: &[u8],
) -> Result<(), neocogi_com_sdk::NcStatus> {
    write_mip(gpu, texture, 0, rect, bytes)
}

/// Write a tight RGBA rectangle into the chosen canonical level through COM.
pub fn write_mip(
    gpu: &mut IRenderDeviceWrapper,
    texture: neocogi_com_sdk::ComMut<'_, IGpuTextureAbi>,
    mip: u32,
    rect: Rect,
    bytes: &[u8],
) -> Result<(), neocogi_com_sdk::NcStatus> {
    let region = GpuTextureRegion {
        mip,
        x: rect.x as u32,
        y: rect.y as u32,
        z: 0,
        width: rect.width as u32,
        height: rect.height as u32,
        depth: 1,
    };
    let layout = GpuImageLayout::tightly_packed(u64::from(region.width) * 4, region.height)?;
    let source = neocogi_platform::render::source::Bytes::source(bytes.to_vec());
    gpu.upload_texture(texture, region, layout, source.as_com_ref()).into_result()
}

/// Keeps the public uniform owner explicit until the consuming fixture draw captures it.
pub fn bind_uniform(
    gpu: &mut IRenderDeviceWrapper,
    view: &mut neocogi_com_sdk::ComBox<IRenderViewAbi>,
    stage: GpuShaderStage,
    slot: u32,
    bytes: &[u8],
) -> Result<neocogi_com_sdk::ComBox<IGpuBufferPageAbi>, neocogi_com_sdk::NcStatus> {
    let source = neocogi_platform::render::source::Bytes::source(bytes.to_vec());
    let buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: bytes.len() as u64,
                usage: GpuBufferUsage::UNIFORM,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()?;
    let buffer = gpu.current_buffer_page(buffer.as_com_ref()).into_result()?;
    gpu.bind_uniform_buffer(
        view.as_com_mut(),
        stage,
        slot,
        buffer.as_com_ref(),
        GpuBufferRange { offset: 0, byte_len: bytes.len() as u64 },
    )
    .into_result()?;
    Ok(buffer)
}
impl Core {
    /// Creates a distinct explicitly selected virtual driver with no native resources.
    pub fn new() -> Rc<Self> {
        Self::with_target(crate::render::shader::ShaderTarget::Wgsl)
    }
    /// Creates a virtual core for exactly one requested shader artifact family.
    pub fn with_target(target: crate::render::shader::ShaderTarget) -> Rc<Self> {
        Rc::new(Self {
            target,
            created: Cell::new(0),
            destroyed: Cell::new(0),
            fail_next: Cell::new(false),
            available: Cell::new(true),
        })
    }
    /// Successful native constructor count across this virtual device.
    pub fn created(&self) -> usize {
        self.created.get()
    }
    /// Actual last-owner destruction count, independent of public COM release.
    pub fn destroyed(&self) -> usize {
        self.destroyed.get()
    }
    /// Rejects the next new candidate without publishing a native slot.
    pub fn fail_next(&self) {
        self.fail_next.set(true);
    }
    /// Permanently rejects later preparation, including a previously Ready slot.
    pub fn lose(&self) {
        self.available.set(false);
    }
    /// Constructor admission is separate from source validation and slot publication.
    fn allocate(&self) -> Result<(), String> {
        if self.fail_next.replace(false) {
            return Err("injected native construction failure".into());
        }
        self.created.set(self.created.get() + 1);
        Ok(())
    }
}
/// Virtual backend type remains binary-local and is never transported through COM.
pub struct Backend;
/// Observe one fixed-size virtual allocation without retaining a native owner.
/// The mirror changes only for the intervals a successful refresh actually copies.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct RefreshProbe {
    /// One-shot refusal after admission but before copying any bytes.
    pub(crate) fail_next: bool,
    /// Attempted byte spans, including failed uploads.
    pub(crate) attempts: Vec<std::ops::Range<usize>>,
    /// Native contents after the latest successful upload.
    pub(crate) bytes: Vec<u8>,
}

/// Explicit preparation capability for this virtual driver; no hidden fallback selection.
pub struct Preparation<'a> {
    /// Narrow native identity/lifetime selected for this transaction.
    core: &'a Rc<Core>,
    /// Borrowed for this attempt only, so no new owner delays storage reuse.
    #[cfg(test)]
    probe: Option<&'a mut RefreshProbe>,
}
impl<'a> Preparation<'a> {
    /// Establishes the concrete virtual preparation instance for an ownership test.
    pub fn new(core: &'a Rc<Core>) -> Self {
        Self {
            core,
            #[cfg(test)]
            probe: None,
        }
    }

    /// Attach an upload probe to a single buffer preparation on this driver.
    #[cfg(test)]
    pub(crate) fn with_probe(core: &'a Rc<Core>, probe: &'a mut RefreshProbe) -> Self {
        Self { core, probe: Some(probe) }
    }
}
/// Virtual native storage used for buffer/sampler/uniform ownership, without source back-references.
pub struct Storage {
    /// Native device lifetime stays independent of its logical source.
    core: Rc<Core>,
    /// Opaque reservation follows the actual virtual allocation.
    _receipt: BackingCharge,
}
impl Drop for Storage {
    fn drop(&mut self) {
        self.core.destroyed.set(self.core.destroyed.get() + 1);
    }
}
/// Immutable native image stand-in; dimensions and core come from this actual allocation.
pub struct Image {
    /// Simulate terminal selection failure while releasing a displaced image.
    #[cfg(test)]
    pub(crate) lose_on_release: bool,
    /// Native lifetime only, never a logical factory or a public image COM owner.
    core: Rc<Core>,
    /// Admitted immutable logical image dimensions.
    size: Size,
    /// Optional test observation of the original ordinary-image capability identity.
    origin: Option<usize>,
    /// Private imports have their own separate use receipts rather than changing this field.
    _receipt: Option<BackingCharge>,
}
impl Image {
    /// Explicit trusted fixture ordinary image; this does not authenticate an application capability.
    pub fn ordinary(core: Rc<Core>, size: Size, origin: usize) -> Rc<Self> {
        core.allocate().expect("fixture ordinary image creation is not fault-injected");
        Rc::new(Self {
            core,
            size,
            origin: Some(origin),
            #[cfg(test)]
            lose_on_release: false,
            _receipt: None,
        })
    }
    /// Headless observations never re-query a captured public COM capability.
    pub fn origin(&self) -> Option<usize> {
        self.origin
    }
}
impl Drop for Image {
    fn drop(&mut self) {
        #[cfg(test)]
        if self.lose_on_release {
            self.core.lose();
        }
        self.core.destroyed.set(self.core.destroyed.get() + 1);
    }
}
/// Virtual target variant retains only actual native lifetime and opaque dependency receipts.
pub struct Pipeline {
    /// No path leads back to a logical pipeline version or driver facade.
    core: Rc<Core>,
    /// Definition and both shader reservations share one final refund per source.
    _receipts: [BackingCharge; 3],
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        self.core.destroyed.set(self.core.destroyed.get() + 1);
    }
}
impl crate::gpu::native::physical::Device for Core {
    fn storage_available(&self) -> Result<(), String> {
        if self.available.get() {
            Ok(())
        } else {
            Err("virtual graphics core is unavailable".into())
        }
    }
}
impl crate::gpu::native::physical::Image<Core> for Image {
    fn belongs_to(&self, core: &Rc<Core>) -> bool {
        Rc::ptr_eq(&self.core, core)
    }
}

impl NativeResources for Backend {
    fn shader_target(core: &Core) -> crate::render::shader::ShaderTarget {
        core.target
    }
    type Core = Core;
    type Buffer = Storage;
    type Image = Image;
    type Sampler = Storage;
    type Pipeline = Pipeline;
    type PipelineKey = u8;
    type Preparation<'a> = Preparation<'a>;
    fn core<'a>(preparation: &'a Preparation<'_>) -> &'a Rc<Core> {
        preparation.core
    }
    fn check(preparation: &mut Preparation<'_>) -> Result<(), String> {
        if preparation.core.available.get() {
            Ok(())
        } else {
            Err("virtual native device is lost".into())
        }
    }
    fn image_size(image: &Image) -> Size {
        image.size
    }
    fn buffer(source: &BufferVersion<Self>, preparation: &mut Preparation<'_>) -> Result<Rc<Storage>, String> {
        preparation.core.allocate()?;
        Ok(Rc::new(Storage {
            core: preparation.core.clone(),
            _receipt: source.receipt(),
        }))
    }
    fn update_buffer(_source: &BufferVersion<Self>, _: &Rc<Storage>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        Self::check(preparation)?;
        #[cfg(test)]
        if let Some(probe) = preparation.probe.as_deref_mut() {
            let bytes = _source.bytes.as_slice();
            probe.bytes.resize(bytes.len(), 0);
            let span = _source.dirty_range();
            probe.attempts.push(span.clone());
            if std::mem::take(&mut probe.fail_next) {
                return Err("injected buffer refresh failure".into());
            }
            probe.bytes[span.clone()].copy_from_slice(&bytes[span]);
        }
        Ok(())
    }
    fn update_image(_: &TextureVersion<Self>, _: &Rc<Image>, preparation: &mut Preparation<'_>) -> Result<(), String> {
        Self::check(preparation)
    }
    fn sampler(source: &SamplerVersion<Self>, preparation: &mut Preparation<'_>) -> Result<Rc<Storage>, String> {
        preparation.core.allocate()?;
        Ok(Rc::new(Storage {
            core: preparation.core.clone(),
            _receipt: source.receipt(),
        }))
    }
    fn image(source: &TextureVersion<Self>, preparation: &mut Preparation<'_>) -> Result<Rc<Image>, String> {
        if let Some(image) = source.imported_image() {
            return Ok(image.clone());
        }
        preparation.core.allocate()?;
        Ok(Rc::new(Image {
            core: preparation.core.clone(),
            size: source.desc().size(),
            origin: None,
            #[cfg(test)]
            lose_on_release: false,
            _receipt: Some(source.receipt()),
        }))
    }
    fn pipeline(source: &PipelineVersion<Self>, _: &u8, preparation: &mut Preparation<'_>) -> Result<Rc<Pipeline>, String> {
        preparation.core.allocate()?;
        Ok(Rc::new(Pipeline {
            core: preparation.core.clone(),
            _receipts: source.receipts(),
        }))
    }
}
/// Explicit fixture constructor used by common CPU tests; production always supplies a real core.
pub fn device(compiler: neocogi_com_sdk::ComArc<neocogi_platform::render::abi::ShaderCompilerAbi>) -> TestDevice<Backend> {
    TestDevice::with_compiler(Core::new(), compiler)
}

/// Canonical derivative inputs and recorders shared by native and browser acceptance.
pub mod derivatives;
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) mod feedback;
/// Aggregate access, aliasing and helper-call semantics shared by every native backend.
pub mod optimization;
/// Real COM shader/image fixtures shared by native and browser acceptance.
pub mod sampled;
#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) mod transfers;
/// Exact logical uniform spans exercised through native GL and browser WebGL.
pub mod uniforms;

/// Explicit target fixture; it never selects a compiler fallback or native graphics backend.
pub fn device_with_target(
    compiler: neocogi_com_sdk::ComArc<crate::render::abi::ShaderCompilerAbi>,
    target: crate::render::shader::ShaderTarget,
    budget: RenderBudget,
) -> Result<TestDevice<Backend>, neocogi_com_sdk::NcStatus> {
    crate::gpu::budget::Account::validate(budget)?;
    Ok(TestDevice::with_compiler_and_budget(Core::with_target(target), compiler, budget))
}
