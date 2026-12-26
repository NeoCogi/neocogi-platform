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
    /// Destroying this pool also frees the one command buffer.
    pool: vk::CommandPool,
    /// First batch of the completion semaphore pair.
    pub(in crate::gpu::backends::vulkan) command: vk::CommandBuffer,
}
impl Readback {
    /// Record a copy without altering the image layout observed by future draws.
    pub(in crate::gpu::backends::vulkan) fn record(core: &Rc<Core>, image: &Texture, read: PixelRead) -> Result<Self, String> {
        core.check()?;
        let buffer = Allocation::new(core, read.packed_len(), None, vk::BufferUsageFlags::TRANSFER_DST)?;
        let device = &core.device;
        let rect = read.rect;
        let barrier = |old, new, src, dst| {
            vk::ImageMemoryBarrier::default()
                .image(image.native.raw)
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
            device.cmd_pipeline_barrier(
                command,
                shaders | Stage::COLOR_ATTACHMENT_OUTPUT,
                Stage::TRANSFER,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Layout::TRANSFER_SRC_OPTIMAL,
                    Access::SHADER_READ | Access::COLOR_ATTACHMENT_WRITE,
                    Access::TRANSFER_READ,
                )],
            );
            device.cmd_copy_image_to_buffer(command, image.native.raw, Layout::TRANSFER_SRC_OPTIMAL, buffer.raw, &[copy]);
            device.cmd_pipeline_barrier(
                command,
                Stage::TRANSFER,
                shaders | Stage::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(Access::TRANSFER_WRITE)
                    .dst_access_mask(Access::HOST_READ)],
                &[],
                &[barrier(
                    Layout::TRANSFER_SRC_OPTIMAL,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Access::TRANSFER_READ,
                    Access::SHADER_READ,
                )],
            );
            device.end_command_buffer(command).map_err(|e| core.failure("end pixel copy", e))?;
            Ok(Self {
                read,
                buffer,
                pool: pool.into_inner(),
                command,
            })
        }
    }

    /// Copy only initialized pixels after host visibility and completion.
    pub(in crate::gpu::backends::vulkan) fn resolve(&self, dst: &mut [u8]) -> Result<(), String> {
        let core = &self.buffer.core;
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
        unsafe { self.buffer.core.device.destroy_command_pool(self.pool, None) };
    }
}
