//! Queue indices identify individual submissions even when later frames are in flight.
use crate::gpu::native::IssueState;
use super::{Core, Image};
use crate::gpu::readback::PixelRead;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// The mapping callback may run later than the queue submission signal.
struct Readback {
    /// Layout used only after a successful mapping callback.
    layout: Layout,
    /// The last reference outside the page prevents premature map reuse.
    buffer: Rc<wgpu::Buffer>,
    /// A single callback. No blocking receive on the device thread.
    ready: Receiver<Result<(), wgpu::BufferAsyncError>>,
    /// Record a failed map independently of a successful queue wait.
    mapped: Option<Result<(), wgpu::BufferAsyncError>>,
}
/// Convert the padded native transfer into the exact receipt payload.
enum Layout {
    /// Rows may require orientation and channel conversion.
    Pixels(PixelRead, usize),
    /// Whole page copied, requested interval may start between words.
    Bytes(usize),
}
use crate::gpu::native::Fence;
use std::{rc::Rc, time::Duration};

/// A point on the device's single ordered queue.
pub(crate) struct CompletionFence {
    /// Device that issued the submission index.
    core: Rc<Core>,
    /// Staging lives until both the submission and its mapping are observed.
    pixels: Option<Readback>,
    /// Submission following all earlier commands and buffered queue writes.
    index: wgpu::SubmissionIndex,
}
impl Drop for CompletionFence {
    fn drop(&mut self) {
        if let Some(read) = &self.pixels {
            if matches!(read.mapped, Some(Ok(()))) {
                read.buffer.unmap();
            } else if matches!(read.layout, Layout::Bytes(_)) {
                // A failed or unobserved callback can leave the reusable
                // buffer in wgpu's mapped state. Unmap is legal only after a
                // successful callback. Quarantine before releasing our lease.
                self.core.fail_submission();
            }
        }
    }
}
impl CompletionFence {
    /// Observe the render submission itself, without submitting a marker.
    pub(super) fn submitted(core: Rc<Core>, index: wgpu::SubmissionIndex) -> Self {
        Self { core, index, pixels: None }
    }
    /// A failed submit can also consume pending uploads. Invalidate the physical owner.
    pub(crate) fn insert(core: Rc<Core>, state: &mut IssueState) -> Result<Self, String> {
        let index = core
            .scoped(|| {
                #[cfg(feature = "test-support")]
                crate::gpu::testing::submitting();
                state.begin();
                Ok(core.queue.submit([]))
            })
            .inspect_err(|_| core.fail_submission())?;
        Ok(Self { core, index, pixels: None })
    }
    /// Start mapping only after the executor has registered both native
    /// buffers and submitted their aligned copy to the ordered queue.
    pub(super) fn read_linear(core: Rc<Core>, index: wgpu::SubmissionIndex, buffer: Rc<wgpu::Buffer>, offset: usize) -> Self {
        Readback::map(core, index, buffer, Layout::Bytes(offset))
    }
    /// Encode one checked rectangle, then request a read mapping. Device
    /// polling drives the callback even when the application stops drawing.
    pub(crate) fn read_pixels(core: Rc<Core>, image: &Image, read: PixelRead, state: &mut IssueState) -> Result<Self, String> {
        let staging = Staging::new(&core, read)?;
        let command = core.scoped(|| {
            let mut encoder = core.device.create_command_encoder(&Default::default());
            staging.record(&mut encoder, &image._texture);
            Ok(encoder.finish())
        })?;
        let index = core
            .scoped(|| {
                #[cfg(feature = "test-support")]
                crate::gpu::testing::submitting();
                state.begin();
                Ok(core.queue.submit([command]))
            })
            .inspect_err(|_| core.fail_submission())?;
        Ok(staging.map(core, index))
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

/// The buffer remains unmapped while the command encoder writes to it.
pub(super) struct Staging {
    /// Validated region and canonical result layout.
    read: PixelRead,
    /// Native row pitch, including copy alignment.
    stride: u32,
    /// Private, dedicated transfer destination.
    buffer: wgpu::Buffer,
}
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
        Ok(Self { read, stride, buffer })
    }

    /// Place the copy after the render pass and before ownership returns to the surface.
    pub(super) fn record(&self, encoder: &mut wgpu::CommandEncoder, texture: &wgpu::Texture) {
        let rect = self.read.rect;
        let stride = self.stride;
        encoder.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: rect.x as u32, y: rect.y as u32, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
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

    /// Mapping follows queue submission. The completion object owns its callback.
    pub(super) fn map(self, core: Rc<Core>, index: wgpu::SubmissionIndex) -> CompletionFence {
        let Self { read, stride, buffer } = self;
        Readback::map(core, index, Rc::new(buffer), Layout::Pixels(read, stride as usize))
    }
}
impl Readback {
    /// The owner thread drives all callbacks through queue polling.
    fn map(core: Rc<Core>, index: wgpu::SubmissionIndex, buffer: Rc<wgpu::Buffer>, layout: Layout) -> CompletionFence {
        let (send, ready) = mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            // Teardown may drop the receiving proof before wgpu delivers this callback.
            let _ = send.send(result);
        });
        CompletionFence {
            core,
            index,
            pixels: Some(Readback { layout, buffer, ready, mapped: None }),
        }
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        let pixels = self.pixels.as_mut().ok_or("missing pixel transfer")?;
        pixels.mapped.as_ref().ok_or("missing readback mapping")?.as_ref().map_err(|e| e.to_string())?;
        let mapped = pixels.buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        match pixels.layout {
            Layout::Pixels(read, stride) => read.pack(&mapped, stride, bytes),
            Layout::Bytes(start) => {
                let end = start.checked_add(bytes.len()).ok_or("readback overflow")?;
                bytes.copy_from_slice(mapped.get(start..end).ok_or("readback range")?);
                Ok(())
            }
        }
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.core.check()?;
        let result = self.core.device.poll(wgpu::PollType::Wait {
            submission_index: Some(self.index.clone()),
            timeout: Some(Duration::from_nanos(timeout_ns)),
        });
        // Poll dispatches callbacks, including asynchronous device loss.
        self.core.check()?;
        match result {
            Ok(status) if status.wait_finished() => {
                if let Some(pixels) = &mut self.pixels
                    && pixels.mapped.is_none()
                {
                    match pixels.ready.try_recv() {
                        Ok(result) => pixels.mapped = Some(result),
                        Err(TryRecvError::Empty) => return Ok(false),
                        Err(TryRecvError::Disconnected) => return Err("pixel mapping callback lost".into()),
                    }
                }
                Ok(true)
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
