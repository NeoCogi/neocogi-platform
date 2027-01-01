//! Whole-resource transfers on the graphics queue. Preserve the sampled layout
//! between uses and retain both resources for the full lifetime of the command.
use super::*;
use super::super::{CompletionFence, VulkanRenderer, completion::ReservedFence};
use crate::gpu::endpoint::{CopyStorage, DirectCopy};
use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};

/// No index storage, imported surface or subresource can enter these commands.
enum Storage {
    /// Public, word-aligned linear span.
    Buffer(Rc<Buffer>),
    /// Complete, single-sample RGBA8 image.
    Image(Rc<Texture>),
}

/// Owned by the independent fence before submission, including on failure.
pub(in crate::gpu::backends::vulkan) struct DeviceCopy {
    /// Private pool and ended command.
    recording: readback::Recording,
    /// Exact source allocation, including an earlier append backing.
    _src: Storage,
    /// Only preserved ranges need a dependency on the old destination.
    _previous: Option<Rc<Buffer>>,
    /// Private replacement, never the previous live version.
    _dst: Storage,
}

impl DeviceCopy {
    /// The existing standalone submission owns this command's synchronization.
    pub(in crate::gpu::backends::vulkan) fn command(&self) -> vk::CommandBuffer {
        self.recording.command
    }
}

impl VulkanRenderer {
    /// Order a private snapshot after every earlier writer on the graphics queue.
    pub(crate) fn read_linear(&mut self, source: &BufferVersion, offset: usize, len: usize) -> Result<CompletionFence, String> {
        self.ensure_usable()?;
        let executor = &mut self.generic;
        let source = source.native(&mut Preparation { executor, pass: vk::RenderPass::null() })?;
        let reservation = ReservedFence::new(executor)?;
        let staging = readback::Readback::linear(&executor.core, source, offset, len)?;
        let mut state = crate::gpu::native::IssueState::default();
        let result = reservation.issue(executor, Some(Rc::new(staging)), &mut state, Ok);
        executor.upload_state = state;
        result
    }

    /// A cold or dirty image uses the canonical edit to avoid forcing a
    /// synchronous source upload. Linear initialization flushes mapped bytes.
    pub(crate) fn direct_copy(&mut self, copy: DirectCopy<'_, Backend>) -> Result<Option<CompletionFence>, String> {
        self.ensure_usable()?;
        let executor = &mut self.generic;
        let src = match copy.src {
            CopyStorage::Buffer(buffer) => Storage::Buffer(buffer.native(&mut Preparation { executor, pass: vk::RenderPass::null() })?),
            CopyStorage::Image(texture) => {
                let (Some(image), false) = texture.plan_native()? else { return Ok(None) };
                if !image.native.transfer_src {
                    return Ok(None);
                }
                Storage::Image(image)
            }
        };
        let previous = copy.previous.map(|old| old.native(&mut Preparation { executor, pass: vk::RenderPass::null() })).transpose()?;
        let reservation = ReservedFence::new(executor)?;
        let core = &executor.core;
        let dst = match copy.dst {
            CopyStorage::Buffer(buffer) => Storage::Buffer(buffer.native.realize(|| {
                // Initialize native tail padding independently of the GPU write.
                let size = buffer.byte_len();
                let allocation = Allocation::reserve(core, size, Executor::buffer_usage(buffer))?;
                if size as u64 != allocation.size {
                    allocation.patch(size, &[], size)?;
                }
                Ok(Rc::new(Buffer { allocation }))
            })?),
            CopyStorage::Image(texture) => Storage::Image(texture.native.realize(|| {
                let image = Image::allocate(
                    core,
                    texture.desc.size(),
                    vk::Format::R8G8B8A8_UNORM,
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                    vk::ImageAspectFlags::COLOR,
                )?;
                Ok(executor.own_image(image, texture.desc.size()))
            })?),
        };
        let recording = readback::Recording::new(core, |command| {
            if let (Some(old), Storage::Buffer(new)) = (&previous, &dst) {
                let end = copy.target + copy.len;
                let size = copy.previous.expect("preserved revision").byte_len();
                for range in [0..copy.target, end..size] {
                    if !range.is_empty() {
                        let span = vk::BufferCopy::default().src_offset(range.start as u64).dst_offset(range.start as u64).size(range.len() as u64);
                        // SAFETY: distinct pinned allocations, disjoint writes.
                        // The final transfer barrier covers all three regions.
                        unsafe { core.device.cmd_copy_buffer(command, old.allocation.raw, new.allocation.raw, &[span]) };
                    }
                }
            }
            encode(&core.device, command, &src, &dst, copy.offset as u64, copy.target as u64, copy.len as u64);
        })?;
        let command = DeviceCopy { recording, _src: src, _dst: dst, _previous: previous };
        let mut state = crate::gpu::native::IssueState::default();
        let result = reservation.copy(executor, command, &mut state);
        executor.upload_state = state;
        result.map(Some)
    }
}

/// Order preceding writes before the copy, then expose the replacement to
/// vertex, uniform, sampling and further transfer reads on this same queue.
fn encode(device: &ash::Device, cmd: vk::CommandBuffer, src: &Storage, dst: &Storage, offset: u64, target: u64, len: u64) {
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
    let extent = |texture: &Texture| vk::Extent3D {
        width: texture.size.width as u32,
        height: texture.size.height as u32,
        depth: 1,
    };
    let buffer_image = |image| {
        vk::BufferImageCopy::default()
            .buffer_offset(offset)
            .image_subresource(layers)
            .image_extent(extent(image))
    };
    let transition = |storage: &Storage, old, new, from, to| {
        if let Storage::Image(image) = storage {
            let barrier = vk::ImageMemoryBarrier::default()
                .image(image.native.raw)
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(from)
                .dst_access_mask(to)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .subresource_range(
                    vk::ImageSubresourceRange::default()
                        .aspect_mask(vk::ImageAspectFlags::COLOR)
                        .level_count(1)
                        .layer_count(1),
                );
            // SAFETY: this queue owns both images. The range covers exactly their single color level.
            unsafe {
                device.cmd_pipeline_barrier(
                    cmd,
                    Stage::ALL_COMMANDS,
                    Stage::ALL_COMMANDS,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[barrier],
                )
            };
        }
    };
    let sampled = Layout::SHADER_READ_ONLY_OPTIMAL;
    let read = Layout::TRANSFER_SRC_OPTIMAL;
    let write = Layout::TRANSFER_DST_OPTIMAL;
    transition(src, sampled, read, Access::MEMORY_WRITE | Access::MEMORY_READ, Access::TRANSFER_READ);
    transition(dst, Layout::UNDEFINED, write, Access::empty(), Access::TRANSFER_WRITE);
    // SAFETY: the checked source includes offset and len. Both allocations
    // have transfer usage, never alias and remain pinned by the submission.
    // Queue submission makes flushed host writes available. A previous copy
    // has already established visibility to subsequent device reads.
    unsafe {
        match (src, dst) {
            (Storage::Buffer(a), Storage::Buffer(b)) => device.cmd_copy_buffer(
                cmd,
                a.allocation.raw,
                b.allocation.raw,
                &[vk::BufferCopy::default().src_offset(offset).dst_offset(target).size(len)],
            ),
            (Storage::Buffer(a), Storage::Image(b)) => device.cmd_copy_buffer_to_image(cmd, a.allocation.raw, b.native.raw, write, &[buffer_image(b)]),
            (Storage::Image(a), Storage::Buffer(b)) => device.cmd_copy_image_to_buffer(cmd, a.native.raw, read, b.allocation.raw, &[buffer_image(a)]),
            (Storage::Image(a), Storage::Image(b)) => device.cmd_copy_image(
                cmd,
                a.native.raw,
                read,
                b.native.raw,
                write,
                &[vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers).extent(extent(a))],
            ),
        }
        if matches!(dst, Storage::Buffer(_)) {
            let barrier = vk::MemoryBarrier::default()
                .src_access_mask(Access::TRANSFER_WRITE)
                .dst_access_mask(Access::MEMORY_READ);
            device.cmd_pipeline_barrier(cmd, Stage::TRANSFER, Stage::ALL_COMMANDS, vk::DependencyFlags::empty(), &[barrier], &[], &[]);
        }
    }
    transition(src, read, sampled, Access::TRANSFER_READ, Access::MEMORY_READ);
    transition(dst, write, sampled, Access::TRANSFER_WRITE, Access::MEMORY_READ);
}
