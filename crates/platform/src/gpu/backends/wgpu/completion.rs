//! Queue indices identify individual submissions even when later frames are in flight.
use crate::gpu::native::IssueState;
use super::{Core, Image};
use crate::gpu::readback::PixelRead;
use std::{
    cell::{Cell, RefCell},
    sync::{Arc, OnceLock},
};

/// One mapping generation. The callback can only publish into its own flag,
/// never into a subsequently allocated use of the same buffer.
#[derive(Default)]
pub(super) struct ReadMap {
    /// Set only after an actual queue call, never by an abandoned encoder.
    scheduled: Cell<bool>,
    /// No queue, device, driver, buffer or receipt escapes to a worker thread.
    result: Arc<OnceLock<Result<(), wgpu::BufferAsyncError>>>,
    /// A successful read map must be unmapped exactly once.
    unmapped: Cell<bool>,
}

impl ReadMap {
    /// A query pool can occur in several blocks of the same pass.
    pub(super) fn start(&self, buffer: &wgpu::Buffer) {
        if !self.scheduled.replace(true) {
            let result = self.result.clone();
            buffer.map_async(wgpu::MapMode::Read, .., move |outcome| {
                let _ = result.set(outcome);
            });
        }
    }

    /// Only an armed, unfinished mapping prevents submission retirement.
    pub(super) fn pending(&self) -> bool {
        self.scheduled.get() && self.result.get().is_none()
    }

    /// A failed mapping is terminal independently of queue completion.
    pub(super) fn ready(&self) -> Result<bool, String> {
        match self.result.get() {
            Some(Err(error)) => Err(error.to_string()),
            Some(Ok(())) => Ok(!self.unmapped.get()),
            None => Ok(false),
        }
    }

    /// Drop also reaches this path for an abandoned or unread receipt.
    pub(super) fn unmap(&self, buffer: &wgpu::Buffer) {
        if matches!(self.result.get(), Some(Ok(()))) && !self.unmapped.replace(true) {
            buffer.unmap();
        }
    }
}

/// The owner is empty while a read is in progress. After a failed map
/// discard that buffer and replace it on the next use under the same charge.
pub(super) struct ReadPage(Cell<Option<wgpu::Buffer>>);
impl ReadPage {
    /// Called under device validation and allocation scopes.
    fn allocate(core: &Core, size: u64) -> wgpu::Buffer {
        core.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("neocogi.readback.page"),
            size,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        })
    }

    /// Reserve the dedicated readback at page creation.
    pub(super) fn new(core: &Core, size: u64) -> Rc<Self> {
        Rc::new(Self(Cell::new(Some(Self::allocate(core, size)))))
    }

    /// No overlapping use of any interval of one mapped buffer.
    pub(super) fn acquire(self: &Rc<Self>, core: &Core, size: u64, offset: usize) -> Result<Option<Staging>, String> {
        if Rc::strong_count(self) != 1 {
            return Ok(None);
        }
        let buffer = match self.0.take() {
            Some(buffer) => buffer,
            None => core.scoped(|| Ok(Self::allocate(core, size)))?,
        };
        Ok(Some(Staging::from_buffer(buffer, Layout::Bytes(offset, self.clone()))))
    }
}

/// Both the submission and its receipt retain this exact mapping use.
struct Readback {
    /// Layout used only after a successful mapping callback.
    layout: Layout,
    /// Taken only on successful return of a dedicated read page.
    buffer: Option<wgpu::Buffer>,
    /// Progress remains observable when the public receipt is abandoned.
    map: ReadMap,
}
impl Readback {
    /// Only an unconsumed mapping owns its native buffer.
    fn buffer(&self) -> &wgpu::Buffer {
        self.buffer.as_ref().expect("live readback")
    }
}
impl Drop for Readback {
    fn drop(&mut self) {
        self.map.unmap(self.buffer());
        if let Layout::Bytes(_, page) = &self.layout
            && (!self.map.scheduled.get() || self.map.unmapped.get())
        {
            page.0.set(self.buffer.take());
        }
    }
}

/// Convert the padded native transfer into the exact receipt payload.
enum Layout {
    /// Rows may require orientation and channel conversion.
    Pixels(PixelRead, usize),
    /// Whole page copied, requested interval may start between words.
    Bytes(usize, Rc<ReadPage>),
}
use crate::gpu::native::Fence;
use std::{rc::Rc, time::Duration};

/// A point on the device's single ordered queue.
pub(crate) struct CompletionFence {
    /// Device that issued the submission index.
    core: Rc<Core>,
    /// Staging lives until both the submission and its mapping are observed.
    pixels: Option<Staging>,
    /// Submission following all earlier commands and buffered queue writes.
    index: wgpu::SubmissionIndex,
    /// True only after observing both the exact queue index and any map result.
    complete: bool,
}
impl CompletionFence {
    /// Observe the render submission itself, without submitting a marker.
    pub(super) fn submitted(core: Rc<Core>, index: wgpu::SubmissionIndex) -> Self {
        Self {
            core,
            index,
            pixels: None,
            complete: false,
        }
    }
    /// A failed submit can also consume pending uploads. Invalidate the physical owner.
    fn insert(queue: &wgpu::Queue, core: Rc<Core>, state: &mut IssueState) -> Result<Self, String> {
        let index = core
            .scoped(|| {
                #[cfg(feature = "test-support")]
                crate::gpu::testing::submitting();
                state.begin();
                Ok(queue.submit([]))
            })
            .inspect_err(|_| core.fail_submission())?;
        Ok(Self::submitted(core, index))
    }

    /// The test must not keep either the executor record or the buffer alive.
    #[cfg(test)]
    pub(super) fn readback_witness(&self) -> impl Fn() -> bool + use<> {
        let weak = Rc::downgrade(&self.pixels.as_ref().expect("read submission").0);
        move || weak.upgrade().is_some_and(|slot| slot.borrow().is_some())
    }
}
impl Drop for CompletionFence {
    fn drop(&mut self) {
        // A failed result or earlier query can skip the actual pixel copy.
        // Leave unproven work installed until the executor observes it.
        if self.complete
            && let Some(staging) = self.pixels.take()
        {
            drop(staging.0.take());
        }
    }
}

/// A capture borrows just the receipt's fence slot during frame execution.
pub(crate) struct Capture<'a> {
    /// Allocated and validated before frame acquisition.
    pub(super) staging: Staging,
    /// Receives the proof of the single queue submission containing the copy.
    pub(super) output: &'a mut Option<CompletionFence>,
}

impl super::WgpuRenderer {
    /// The renderer owns the only submission queue. Fences can observe its progress.
    pub(crate) fn issue_fence(&mut self, state: &mut IssueState) -> Result<CompletionFence, String> {
        CompletionFence::insert(&self.generic.queue, self.core.clone(), state)
    }
    /// Copy from the selected snapshot on the same ordered queue as rendering.
    pub(crate) fn issue_read_pixels(&mut self, state: &mut IssueState, image: &Rc<Image>, read: PixelRead) -> Result<CompletionFence, String> {
        self.generic.collect()?;
        let core = self.core.clone();
        let staging = Staging::new(&core, read)?;
        let command = core.scoped(|| {
            let mut encoder = core.device.create_command_encoder(&Default::default());
            staging.record(&mut encoder, &image._texture);
            Ok(encoder.finish())
        })?;
        let mut attachments = Vec::new();
        attachments.try_reserve_exact(1).map_err(|e| e.to_string())?;
        attachments.push(image.clone());
        self.generic.reserve_submission()?;
        self.generic.hold_read(&staging)?;
        self.generic.upload_state = IssueState::default();
        let issued = self.generic.submit(Some(command), Vec::new(), attachments, Vec::new());
        if std::mem::take(&mut self.generic.upload_state).attempted() {
            state.begin();
        }
        Ok(staging.map(core, issued?))
    }
    /// Configure native channel order and allocate padded storage before acquisition.
    pub(crate) fn prepare_capture<'a>(&self, capture: &'a mut crate::gpu::readback::WindowCapture<CompletionFence>) -> Result<Capture<'a>, String> {
        use wgpu::TextureFormat::*;
        let config = self.presentation.config();
        // Emulated capture reads the private RGBA image.
        let read = if !super::direct_capture(config.format, config.usage) {
            capture.read
        } else {
            match config.format {
                Bgra8Unorm | Bgra8UnormSrgb => capture.read.blue_first(),
                Rgba8Unorm | Rgba8UnormSrgb => capture.read,
                _ => return Err("unsupported presentation read format".into()),
            }
        };
        Ok(Capture {
            staging: Staging::new(&self.core, read)?,
            output: &mut capture.fence,
        })
    }
}

/// The receipt and executor protect the same mapping generation. Once the
/// receipt observes completion it may take the payload before the next
/// maintenance pass, leaving an empty marker for the executor. No callback
/// borrows the cell. Mapping progress has its own detached flag.
#[derive(Clone)]
pub(super) struct Staging(Rc<RefCell<Option<Readback>>>);
impl PixelRead {
    /// PixelRead bounds the active row at 64 MiB. Align every native
    /// row, including the last, to match the mapped buffer allocation.
    fn staging_stride(self) -> u32 {
        (self.row as u32).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
    }

    /// Both quota admission and allocation use the same padded size.
    pub(crate) fn staging_bytes(self) -> Result<usize, neocogi_com_sdk::NcStatus> {
        (self.staging_stride() as usize)
            .checked_mul(self.rect.height as usize)
            .ok_or(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
    }
}

impl Staging {
    /// Both stored and presentation textures use the same error-scoped allocation.
    fn new(core: &Core, read: PixelRead) -> Result<Self, String> {
        let stride = read.staging_stride();
        let size = read.staging_bytes().map_err(|_| "pixel staging size overflow")? as u64;
        if size > core.device.limits().max_buffer_size {
            return Err("pixel staging exceeds adapter buffer limit".into());
        }
        let buffer = core.scoped(|| {
            Ok(core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pixel readback"),
                size,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            }))
        })?;
        Ok(Self::from_buffer(buffer, Layout::Pixels(read, stride as usize)))
    }

    /// Place the copy after the render pass and before ownership returns to the surface.
    pub(super) fn record(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
        let owner = self.0.borrow();
        let record = owner.as_ref().expect("unissued pixel readback");
        let Layout::Pixels(read, stride) = record.layout else {
            unreachable!("pixel staging")
        };
        let rect = read.rect;
        let stride = stride as u32;
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: rect.x as u32, y: rect.y as u32, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: record.buffer(),
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            wgpu::Extent3d {
                width: rect.width as u32,
                height: rect.height as u32,
                depth_or_array_layers: 1,
            },
        );
    }

    /// One generation starts unscheduled. Dropping it cannot wait for an unarmed callback.
    fn from_buffer(buffer: wgpu::Buffer, layout: Layout) -> Self {
        Self(Rc::new(RefCell::new(Some(Readback {
            layout,
            buffer: Some(buffer),
            map: ReadMap::default(),
        }))))
    }

    /// A dedicated readback page always receives the entire aligned primary.
    pub(super) fn record_linear(&self, encoder: &mut wgpu::CommandEncoder, source: &wgpu::Buffer) {
        let owner = self.0.borrow();
        let record = owner.as_ref().expect("unissued linear readback");
        encoder.copy_buffer_to_buffer(source, 0, record.buffer(), 0, source.size());
    }

    /// Only the issuing executor can schedule this read.
    pub(super) fn start(&self) {
        let owner = self.0.borrow();
        let record = owner.as_ref().expect("submitted readback");
        record.map.start(record.buffer());
    }

    /// A separate executor reference protects even abandoned, scheduled uses.
    pub(super) fn pending(&self) -> bool {
        self.0.borrow().as_ref().is_some_and(|read| read.map.pending())
    }

    /// Transfer the receipt's reference to its queue proof.
    pub(super) fn map(self, core: Rc<Core>, index: wgpu::SubmissionIndex) -> CompletionFence {
        debug_assert!(self.0.borrow().as_ref().is_some_and(|read| read.map.scheduled.get()));
        CompletionFence {
            core,
            index,
            pixels: Some(self),
            complete: false,
        }
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        if !self.complete {
            return Err("pixel staging still in use".into());
        }
        // Consume once, including on failed mapping, validation or packing.
        // The local owner unmaps a successful read after the view drops.
        let pixels = self.pixels.take().and_then(|staging| staging.0.take()).ok_or("missing pixel transfer")?;
        if !pixels.map.ready()? {
            return Err("missing readback mapping".into());
        }
        let mapped = pixels.buffer().slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let result = match pixels.layout {
            Layout::Pixels(read, stride) => read.pack(&mapped, stride, bytes),
            Layout::Bytes(start, _) => {
                let end = start.checked_add(bytes.len()).ok_or("readback overflow")?;
                bytes.copy_from_slice(mapped.get(start..end).ok_or("readback range")?);
                Ok(())
            }
        };
        drop(mapped);
        result
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.core.check()?;
        // Even after the queue index is proven, later caller waits must
        // still dispatch mapping callbacks for sibling query pools.
        let result = self.core.device.poll(wgpu::PollType::Wait {
            submission_index: Some(self.index.clone()),
            timeout: Some(Duration::from_nanos(timeout_ns)),
        });
        // Poll dispatches callbacks, including asynchronous device loss.
        self.core.check()?;
        match result {
            Ok(status) if status.wait_finished() => {
                self.complete = !self.pixels.as_ref().is_some_and(Staging::pending);
                Ok(self.complete)
            }
            Ok(_) => Ok(false),
            Err(wgpu::PollError::Timeout) => Ok(false),
            Err(error) => Err(error.to_string()),
        }
    }
    fn wait_gpu(&self) -> Result<(), String> {
        // wgpu orders resource use and transitions on this single queue.
        self.core.check()
    }
}

/// One failed pool cannot hide a delayed success from a sibling pool or capture.
/// A subsequently allocated use of the same page has a fresh callback target.
#[test]
fn abandoned_maps_keep_their_own_progress() {
    let [failed, later, capture] = std::array::from_fn(|_| ReadMap::default());
    assert!(!later.pending());
    for state in [&failed, &later, &capture] {
        state.scheduled.set(true);
        assert!(state.pending());
    }
    let progress = later.result.clone();
    failed.result.set(Err(wgpu::BufferAsyncError)).unwrap();
    assert!(failed.ready().is_err());
    assert!(later.pending() && capture.pending());
    capture.result.set(Ok(())).unwrap();
    assert!(capture.ready().unwrap());
    assert!(later.pending());
    let next = ReadMap::default();
    next.scheduled.set(true);
    progress.set(Ok(())).unwrap();
    assert!(later.ready().unwrap() && !later.pending());
    assert!(next.pending());
}

/// A consumed or failed import read releases staging ahead of maintenance.
/// An uncertain submission cannot be retired by its callback or an attempted fallback.
#[test]
#[ignore = "requires a native WGPU adapter"]
fn detached_pixel_readback_only_retires_after_its_own_proof() {
    use crate::gpu::abi::{Rect, Size};
    use super::generic::Executor;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
    let (native, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let scope = native.push_error_scope(wgpu::ErrorFilter::Validation);
    let core = Core::new(native.clone());
    let mut executor = Executor::new(core.clone(), queue);
    let size = Size { width: 2, height: 2 };
    let source = executor.image(size, wgpu::TextureFormat::Rgba8Unorm, Some(&[97; 16]), None, false).unwrap();
    let read = PixelRead::window(size, Rect { x: 0, y: 0, width: 2, height: 2 }).unwrap();
    for length in [16, 15, 0] {
        let staging = Staging::new(&core, read).unwrap();
        let witness = Rc::downgrade(&staging.0);
        let mut encoder = native.create_command_encoder(&Default::default());
        staging.record(&mut encoder, &source._texture);
        let command = encoder.finish();
        executor.reserve_submission().unwrap();
        executor.hold_read(&staging).unwrap();
        executor.submit_failure = length == 0;
        let result = executor.submit(Some(command), Vec::new(), vec![source.clone()], Vec::new());
        if length != 0 {
            let mut proof = staging.map(core.clone(), result.unwrap());
            assert!(proof.wait(5_000_000_000).unwrap());
            let mut bytes = [0; 16];
            let status = proof.resolve_pixels(&mut bytes[..length]);
            if length == bytes.len() {
                status.unwrap();
                assert_eq!(bytes, [97; 16]);
            } else {
                assert!(status.is_err());
            }
            drop(proof);
            // The executor still owns a marker but no buffer or page.
            assert!(witness.upgrade().unwrap().borrow().is_none());
            continue;
        }
        assert!(result.is_err());
        drop(staging);
        let mut fallback = IssueState::default();
        assert!(CompletionFence::insert(&executor.queue, core.clone(), &mut fallback).is_err());
        assert!(!fallback.attempted(), "uncertainty disabled further submission");
        native.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        assert!(executor.collect().is_err());
        assert!(witness.upgrade().unwrap().borrow().is_some());
        executor.shutdown();
        assert!(witness.upgrade().is_none());
    }
    assert!(pollster::block_on(scope.pop()).is_none());
}
