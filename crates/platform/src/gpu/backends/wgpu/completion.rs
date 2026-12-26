//! Queue indices identify individual submissions even when later frames are in flight.
use super::{Core, Image};
use crate::gpu::readback::PixelRead;
use std::sync::mpsc::{self, Receiver, TryRecvError};

/// The mapping callback may run later than the queue submission signal.
struct Readback {
    /// Region and output row layout.
    read: PixelRead,
    /// Native staging pitch aligned for copies.
    stride: usize,
    /// Private COPY_DST and MAP_READ allocation.
    buffer: wgpu::Buffer,
    /// A single callback. No blocking receive on the device thread.
    ready: Receiver<Result<(), wgpu::BufferAsyncError>>,
    /// Record a failed map independently of a successful queue wait.
    mapped: Option<Result<(), wgpu::BufferAsyncError>>,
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
impl CompletionFence {
    /// A failed submit can also consume pending uploads. Invalidate the physical owner.
    pub(crate) fn insert(core: Rc<Core>) -> Result<Self, String> {
        let index = core.scoped(|| Ok(core.queue.submit([]))).inspect_err(|_| core.fail_submission())?;
        Ok(Self { core, index, pixels: None })
    }
    /// Encode one checked rectangle, then request a read mapping. Device
    /// polling drives the callback even when the application stops drawing.
    pub(crate) fn read_pixels(core: Rc<Core>, image: &Image, read: PixelRead) -> Result<Self, String> {
        let rect = read.rect;
        let alignment = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let stride = (read.row as u32).div_ceil(alignment) * alignment;
        let (buffer, command) = core.scoped(|| {
            let buffer = core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("pixel readback"),
                size: u64::from(stride) * rect.height as u64,
                usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
                mapped_at_creation: false,
            });
            let mut encoder = core.device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
            encoder.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture: &image._texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d { x: rect.x as u32, y: rect.y as u32, z: 0 },
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &buffer,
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
            Ok((buffer, encoder.finish()))
        })?;
        let index = core.scoped(|| Ok(core.queue.submit([command]))).inspect_err(|_| core.fail_submission())?;
        let (send, ready) = mpsc::channel();
        buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| {
            // Teardown may drop the receiving proof before wgpu delivers this callback.
            let _ = send.send(result);
        });
        Ok(Self {
            core,
            index,
            pixels: Some(Readback {
                read,
                stride: stride as usize,
                buffer,
                ready,
                mapped: None,
            }),
        })
    }
}
impl Fence for CompletionFence {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        let pixels = self.pixels.as_mut().ok_or("missing pixel transfer")?;
        pixels.mapped.take().ok_or("pixel buffer not mapped")?.map_err(|e| e.to_string())?;
        let mapped = pixels.buffer.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        let result = pixels.read.pack(&mapped, pixels.stride, bytes);
        drop(mapped);
        pixels.buffer.unmap();
        result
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
