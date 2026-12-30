//! One copy per proof. The pool and mapping are private until the queue fence signals.
use super::*;
use crate::gpu::readback::PixelRead;
use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};

/// The completion fence waits before dropping the pool or mapped allocation.
/// The submission independently pins the exact source image.
pub(in crate::gpu::backends::vulkan) struct Readback {
    /// Checked layout of both the copy region and the user result.
    read: PixelRead,
    /// Host-visible, dedicated mapped transfer destination.
    buffer: Allocation,
    /// Only an offscreen copy owns its command pool. Window copies are
    /// recorded inline in the context's existing graphics command buffer.
    recording: Option<(vk::CommandPool, vk::CommandBuffer)>,
}
impl Readback {
    /// Called before the window is acquired or any command is recorded.
    pub(in crate::gpu::backends::vulkan) fn new(core: &Rc<Core>, read: PixelRead) -> Result<Self, String> {
        core.check()?;
        let buffer = Allocation::new(core, read.packed_len(), None, vk::BufferUsageFlags::TRANSFER_DST)?;
        Ok(Self { read, buffer, recording: None })
    }

    /// The standalone transfer proof submits this command exactly once.
    pub(in crate::gpu::backends::vulkan) fn command(&self) -> Option<vk::CommandBuffer> {
        self.recording.map(|(_, command)| command)
    }

    /// Append the copy and restore the image layout expected by the
    /// next consumer. The caller holds both native owners until retirement.
    pub(in crate::gpu::backends::vulkan) fn encode(&self, command: vk::CommandBuffer, image: vk::Image, window: bool) {
        let device = &self.buffer.core().device;
        let rect = self.read.rect;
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
            (Layout::SHADER_READ_ONLY_OPTIMAL, shaders, shaders, Access::SHADER_READ)
        };
        // SAFETY: both sources have one color aspect, one mip, and one
        // layer. The checked rectangle fits the preallocated staging range.
        // The host barrier covers the copy, including non-coherent memory.
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                previous | Stage::COLOR_ATTACHMENT_OUTPUT,
                Stage::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    layout,
                    Layout::TRANSFER_SRC_OPTIMAL,
                    access | Access::COLOR_ATTACHMENT_WRITE,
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
        let device = &core.device;
        // SAFETY: the authenticated image is a stored RGBA8 color subresource
        // on this queue. Its validated area exactly fits the tight destination.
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
                    .map_err(|e| core.failure("create pixel copy pool", e))?,
                |p| device.destroy_command_pool(p, None),
            );
            let command = device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(*pool.get())
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .map_err(|e| core.failure("allocate pixel copy command", e))?[0];
            device
                .begin_command_buffer(
                    command,
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| core.failure("begin pixel copy", e))?;
            pixels.encode(command, image.native.raw, false);
            device.end_command_buffer(command).map_err(|e| core.failure("end pixel copy", e))?;
            pixels.recording = Some((pool.into_inner(), command));
            Ok(pixels)
        }
    }

    /// Copy only initialized pixels after host visibility and completion.
    pub(in crate::gpu::backends::vulkan) fn resolve(&self, dst: &mut [u8]) -> Result<(), String> {
        let core = self.buffer.core();
        let memory = &self.buffer.memory;
        // SAFETY: the fence completed the transfer and host barrier. The
        // entire allocation is mapped and dedicated to this read. Invalidate
        // whole memory for atom alignment and expose only the copied bytes.
        unsafe {
            if !self.buffer.coherent {
                core.device
                    .invalidate_mapped_memory_ranges(&[vk::MappedMemoryRange::default().memory(memory.memory.raw).size(vk::WHOLE_SIZE)])
                    .map_err(|e| core.failure("invalidate pixel copy", e))?;
            }
            let bytes = std::slice::from_raw_parts(memory.pointer.as_ptr(), self.read.packed_len());
            self.read.pack(bytes, self.read.row, dst)
        }
    }
}
impl Drop for Readback {
    fn drop(&mut self) {
        // SAFETY: unsubmitted, signalled or drained by the owning completion fence.
        if let Some((pool, _)) = self.recording {
            unsafe { self.buffer.core().device.destroy_command_pool(pool, None) };
        }
    }
}
