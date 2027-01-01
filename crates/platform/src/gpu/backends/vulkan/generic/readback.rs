//! One copy per proof. The pool and mapping are private until the queue fence signals.
use super::*;
use crate::gpu::readback::PixelRead;
use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};

/// The initialized portion of the staging allocation and its interpretation.
enum Payload {
    /// Pixel rows, possibly requiring conversion to the caller's layout.
    Pixels(PixelRead),
    /// Unformatted bytes. Keep the exact source alive through uncertain issue.
    Linear { _source: Rc<Buffer>, len: usize },
}

/// The completion fence waits before dropping the pool or mapped allocation.
/// The submission independently pins the exact source image.
pub(in crate::gpu::backends::vulkan) struct Readback {
    /// Checked layout of both the copy region and the user result.
    payload: Payload,
    /// Host-visible, dedicated mapped transfer destination.
    buffer: Allocation,
    /// Only an offscreen copy owns its command pool. Window copies are
    /// recorded inline in the context's existing graphics command buffer.
    recording: Option<Recording>,
}
impl Readback {
    /// Called before the window is acquired or any command is recorded.
    pub(in crate::gpu::backends::vulkan) fn new(core: &Rc<Core>, read: PixelRead) -> Result<Self, String> {
        core.check()?;
        // The image copy fills every exposed byte before resolution.
        let buffer = Allocation::reserve(core, read.packed_len(), vk::BufferUsageFlags::TRANSFER_DST)?;
        Ok(Self { payload: Payload::Pixels(read), buffer, recording: None })
    }

    /// The standalone transfer proof submits this command exactly once.
    pub(in crate::gpu::backends::vulkan) fn command(&self) -> Option<vk::CommandBuffer> {
        self.recording.as_ref().map(|r| r.command)
    }

    /// Append the copy and restore the image layout expected by the
    /// next consumer. The caller holds both native owners until retirement.
    pub(in crate::gpu::backends::vulkan) fn encode(&self, command: vk::CommandBuffer, image: vk::Image, window: bool) {
        let device = &self.buffer.core().device;
        let Payload::Pixels(read) = self.payload else { unreachable!("image recording requires pixels") };
        let rect = read.rect;
        let barrier = |old, new, src, dst| {
            vk::ImageMemoryBarrier::default()
                .image(image)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1),
                )
        };
        let copy = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_offset(vk::Offset3D { x: rect.x, y: rect.y, z: 0 })
            .image_extent(vk::Extent3D {
                width: rect.width as u32,
                height: rect.height as u32,
                depth: 1,
            });
        let shaders = Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER;
        let (layout, previous, next, access) = if window {
            (Layout::PRESENT_SRC_KHR, Stage::empty(), Stage::BOTTOM_OF_PIPE, Access::empty())
        } else {
            (
                Layout::SHADER_READ_ONLY_OPTIMAL,
                shaders,
                shaders | Stage::TRANSFER,
                Access::SHADER_READ | Access::TRANSFER_READ,
            )
        };
        // SAFETY: both sources have one color aspect, one mip, and one
        // layer. The checked rectangle fits the preallocated staging range.
        // The host barrier covers the copy, including non-coherent memory.
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                previous | Stage::COLOR_ATTACHMENT_OUTPUT | Stage::TRANSFER,
                Stage::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    layout,
                    Layout::TRANSFER_SRC_OPTIMAL,
                    access | Access::COLOR_ATTACHMENT_WRITE | Access::TRANSFER_WRITE,
                    Access::TRANSFER_READ,
                )],
            );
            device.cmd_copy_image_to_buffer(command, image, Layout::TRANSFER_SRC_OPTIMAL, self.buffer.raw, &[copy]);
            device.cmd_pipeline_barrier(
                command,
                Stage::TRANSFER,
                next | Stage::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(Access::TRANSFER_WRITE)
                    .dst_access_mask(Access::HOST_READ)],
                &[],
                &[barrier(Layout::TRANSFER_SRC_OPTIMAL, layout, Access::TRANSFER_READ, access)],
            );
        }
    }

    /// Record a copy without altering the image layout observed by future draws.
    pub(in crate::gpu::backends::vulkan) fn record(core: &Rc<Core>, image: &Texture, read: PixelRead) -> Result<Self, String> {
        let mut pixels = Self::new(core, read)?;
        pixels.recording = Some(Recording::new(core, |command| pixels.encode(command, image.native.raw, false))?);
        Ok(pixels)
    }

    /// Snapshot an arbitrary logical interval without exposing physical padding.
    /// The independent proof takes ownership before the queue can see the command.
    pub(super) fn linear(core: &Rc<Core>, source: Rc<Buffer>, offset: usize, len: usize) -> Result<Self, String> {
        core.check()?;
        if len == 0 || offset.checked_add(len).is_none_or(|end| end as u64 > source.allocation.size) {
            return Err("invalid linear readback range".into());
        }
        let buffer = Allocation::reserve(core, len, vk::BufferUsageFlags::TRANSFER_DST)?;
        let recording = Recording::new(core, |command| {
            let device = &core.device;
            let barrier = |from, to, written, visible| {
                // SAFETY: both dependencies belong to this graphics queue. The
                // first covers previous writes and the second precedes invalidation.
                unsafe {
                    device.cmd_pipeline_barrier(
                        command, from, to, vk::DependencyFlags::empty(),
                        &[vk::MemoryBarrier::default().src_access_mask(written).dst_access_mask(visible)], &[], &[],
                    );
                }
            };
            barrier(Stage::ALL_COMMANDS, Stage::TRANSFER, Access::MEMORY_WRITE, Access::TRANSFER_READ);
            let span = vk::BufferCopy::default().src_offset(offset as u64).size(len as u64);
            // SAFETY: separate transfer allocations cover the checked byte interval.
            unsafe { device.cmd_copy_buffer(command, source.allocation.raw, buffer.raw, &[span]) };
            barrier(Stage::TRANSFER, Stage::HOST, Access::TRANSFER_WRITE, Access::HOST_READ);
        })?;
        Ok(Self { payload: Payload::Linear { _source: source, len }, buffer, recording: Some(recording) })
    }

    /// Copy only initialized bytes after host visibility and completion.
    pub(in crate::gpu::backends::vulkan) fn resolve(&self, dst: &mut [u8]) -> Result<(), String> {
        let len = match self.payload {
            Payload::Pixels(read) => read.packed_len(),
            Payload::Linear { len, .. } => len,
        };
        self.buffer.invalidate("invalidate readback")?;
        let memory = &self.buffer.memory;
        // SAFETY: the fence completed the transfer and host barrier. The
        // entire allocation is mapped and dedicated to this read. Invalidate
        // whole memory for atom alignment and expose only the copied bytes.
        let bytes = unsafe { std::slice::from_raw_parts(memory.pointer.as_ptr(), len) };
        match self.payload {
            Payload::Pixels(read) => read.pack(bytes, read.row, dst),
            Payload::Linear { .. } if len != dst.len() => Err("invalid linear readback size".into()),
            Payload::Linear { .. } => {
                dst.copy_from_slice(bytes);
                Ok(())
            }
        }
    }
}

/// Private pool for one standalone transfer, owned by its completion proof.
pub(in crate::gpu::backends::vulkan) struct Recording {
    /// Physical owner outlives the pool.
    core: Rc<Core>,
    /// Destroying this pool also frees its command.
    pool: vk::CommandPool,
    /// Ended one-time primary command, submitted at most once.
    pub(super) command: vk::CommandBuffer,
}

impl Recording {
    /// Record before queue access so any error can release the private pool.
    pub(super) fn new(core: &Rc<Core>, encode: impl FnOnce(vk::CommandBuffer)) -> Result<Self, String> {
        let device = &core.device;
        // SAFETY: exactly one primary command, recorded on its owning queue.
        // The construction guard can only destroy unsubmitted commands here.
        unsafe {
            let pool = ResourceGuard::new(
                device
                    .create_command_pool(
                        &vk::CommandPoolCreateInfo::default()
                            .queue_family_index(core.family)
                            .flags(vk::CommandPoolCreateFlags::TRANSIENT),
                        None,
                    )
                    .map_err(|e| core.failure("create transfer pool", e))?,
                |p| device.destroy_command_pool(p, None),
            );
            let command = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(*pool.get())
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(|e| core.failure("allocate transfer command", e))?[0];
            device
                .begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| core.failure("begin transfer", e))?;
            encode(command);
            device.end_command_buffer(command).map_err(|e| core.failure("end transfer", e))?;
            Ok(Self { core: core.clone(), pool: pool.into_inner(), command })
        }
    }

}

impl Drop for Recording {
    fn drop(&mut self) {
        // SAFETY: unsubmitted, signalled or drained by the owning completion fence.
        unsafe { self.core.device.destroy_command_pool(self.pool, None) };
    }
}
