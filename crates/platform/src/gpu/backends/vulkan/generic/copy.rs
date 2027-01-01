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
    _previous: Option<Storage>,
    /// A cold source is initialized in this same queue submission.
    _initial: Option<Allocation>,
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
    /// The exact combination must support sampling and both transfer roles.
    pub(crate) fn supports_rgba_transfer(&self, desc: GpuTextureDesc) -> bool {
        let core = &self.generic.core;
        let format = vk::Format::R8G8B8A8_UNORM;
        let usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST | vk::ImageUsageFlags::TRANSFER_SRC;
        core.copy_source(format) && core.image_levels(format, ImageShape::from_desc(desc), usage).is_ok_and(|levels| levels != 0)
    }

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

    /// Initialize cold inputs before recording this immutable revision.
    /// Keep issue tracking across all synchronous source preparations.
    pub(crate) fn direct_copy(&mut self, copy: DirectCopy<'_, Backend>) -> Result<CompletionFence, String> {
        self.ensure_usable()?;
        let executor = &mut self.generic;
        let mut initial = None;
        let mut preparation = Preparation { executor, pass: vk::RenderPass::null() };
        let src = match copy.src {
            CopyStorage::Buffer(buffer) => Storage::Buffer(buffer.native(&mut preparation)?),
            CopyStorage::Image(texture) => {
                let image = match texture.plan_native()? {
                    (Some(image), false) => image,
                    (None, false) => {
                        // Keep this image private until the copy submission
                        // succeeds. No separate upload fence or CPU wait.
                        let executor = &mut preparation.executor;
                        let core = &executor.core;
                        let size = texture.desc.size();
                        let len = rgba_bytes(size).map_err(|e| e.to_string())?;
                        let data = if texture.zero_image() { None } else { Some(texture.upload_pixels()?.1) };
                        let staging = Allocation::new(core, len, data.as_deref(), vk::BufferUsageFlags::TRANSFER_SRC)?;
                        let upload = uploads::ImageCopy::new(texture.desc, false, len)?;
                        let image = executor.own_image(Image::allocate(
                            core, size, vk::Format::R8G8B8A8_UNORM,
                            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST, vk::ImageAspectFlags::COLOR,
                        )?, size);
                        initial = Some((texture, image.clone(), upload, staging));
                        image
                    }
                    _ => return Err("dirty mutable image in fixed transfer".into()),
                };
                if !image.native.transfer_src {
                    return Err("image missing transfer source usage".into());
                }
                Storage::Image(image)
            }
        };
        let previous = match (copy.previous, copy.previous_image) {
            (Some(old), None) => Some(Storage::Buffer(old.native(&mut preparation)?)),
            (None, Some(old)) if old.zero_image() => None,
            (None, Some(old)) => Some(Storage::Image(old.physical()?)),
            (None, None) => None,
            _ => unreachable!("one preserved destination"),
        };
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
            if let Some((_, image, upload, staging)) = &initial {
                // SAFETY: fresh image, flushed dedicated allocation, checked
                // color footprint. Both objects are owned by the copy proof.
                unsafe { upload.record(command, staging, &image.native) };
            }
            if copy.area.is_none() && let (Some(Storage::Buffer(old)), Storage::Buffer(new)) = (&previous, &dst) {
                let end = copy.target + copy.len;
                let size = copy.previous.expect("preserved revision").byte_len();
                for range in [0..copy.target, end..size] {
                    if !range.is_empty() {
                        // SAFETY: distinct pinned allocations, disjoint writes.
                        // The final transfer barrier covers every region.
                        unsafe { copy_bytes(&core.device, command, &old.allocation, &new.allocation, range.start, range.start, range.len()) };
                    }
                }
            }
            encode(&core.device, command, &src, &dst, previous.as_ref(), &copy);
        })?;
        let (publish, staging) = match initial {
            Some((version, image, _, staging)) => (Some((version, image)), Some(staging)),
            None => (None, None),
        };
        let command = DeviceCopy { recording, _src: src, _dst: dst, _previous: previous, _initial: staging };
        let mut state = std::mem::take(&mut executor.upload_state);
        let result = reservation.copy(executor, command, &mut state);
        executor.upload_state = state;
        if result.is_ok() && let Some((version, image)) = publish {
            version.commit_planned(&image);
        }
        result
    }
}

/// Record one checked copy without expanding any logical interval.
/// SAFETY: the command buffer must be recording on the owning device,
/// both spans must fit distinct live transfer stores, and the caller
/// must order all dependencies and keep both owners through completion.
pub(super) unsafe fn copy_bytes(
    device: &ash::Device, cmd: vk::CommandBuffer, src: &Allocation, dst: &Allocation,
    offset: usize, target: usize, len: usize,
) {
    for (from, to, count) in crate::gpu::backends::copy_spans(offset, target, len) {
        let span = vk::BufferCopy::default().src_offset(from as u64).dst_offset(to as u64).size(count as u64);
        // SAFETY: splitting preserves the bounds and disjointness above.
        unsafe { device.cmd_copy_buffer(cmd, src.raw, dst.raw, &[span]) };
    }
}

/// Order preceding writes before the copy, then expose the replacement to
/// vertex, uniform, sampling and further transfer reads on this same queue.
fn encode(device: &ash::Device, cmd: vk::CommandBuffer, src: &Storage, dst: &Storage, previous: Option<&Storage>, copy: &DirectCopy<'_, Backend>) {
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
    let position = |[x, y]: [u32; 2]| vk::Offset3D { x: x as i32, y: y as i32, z: 0 };
    let extent = |size: Size| vk::Extent3D { width: size.width as u32, height: size.height as u32, depth: 1 };
    let buffer_image = |unpack: bool| {
        let area = copy.area.expect("image rectangle");
        vk::BufferImageCopy::default()
            .buffer_offset(if unpack { copy.offset } else { copy.target } as u64)
            .buffer_row_length(area.pitch / 4)
            .image_offset(position(if unpack { area.dst } else { area.src }))
            .image_subresource(layers)
            .image_extent(extent(area.size))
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
    transition(dst, Layout::UNDEFINED, write, Access::empty(), Access::TRANSFER_WRITE);
    if copy.previous_image.is_some_and(|old| old.zero_image()) && let Storage::Image(image) = dst {
        // SAFETY: RGBA8 zero bits are exactly transparent black. The clear
        // initializes every untouched texel before the patch writes its box.
        unsafe {
            let level = vk::ImageSubresourceRange::default().aspect_mask(vk::ImageAspectFlags::COLOR).level_count(1).layer_count(1);
            device.cmd_clear_color_image(cmd, image.native.raw, write, &vk::ClearColorValue::default(), &[level]);
            let barrier = vk::MemoryBarrier::default().src_access_mask(Access::TRANSFER_WRITE).dst_access_mask(Access::TRANSFER_WRITE);
            device.cmd_pipeline_barrier(cmd, Stage::TRANSFER, Stage::TRANSFER, vk::DependencyFlags::empty(), &[barrier], &[], &[]);
        }
    }
    if copy.area.is_some() && let Some(old) = previous {
        transition(old, sampled, read, Access::MEMORY_WRITE | Access::MEMORY_READ, Access::TRANSFER_READ);
        // SAFETY: both allocations have the same checked descriptor. The
        // patch follows a write dependency and never aliases the old head.
        unsafe {
            match (old, dst) {
                (Storage::Buffer(a), Storage::Buffer(b)) => {
                    let len = copy.previous.expect("linear extent").byte_len();
                    copy_bytes(device, cmd, &a.allocation, &b.allocation, 0, 0, len);
                }
                (Storage::Image(a), Storage::Image(b)) => {
                    let whole = vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers).extent(extent(a.size));
                    device.cmd_copy_image(cmd, a.native.raw, read, b.native.raw, write, &[whole]);
                }
                _ => unreachable!("preservation never changes type"),
            }
            let barrier = vk::MemoryBarrier::default().src_access_mask(Access::TRANSFER_WRITE).dst_access_mask(Access::TRANSFER_WRITE);
            device.cmd_pipeline_barrier(cmd, Stage::TRANSFER, Stage::TRANSFER, vk::DependencyFlags::empty(), &[barrier], &[], &[]);
        }
        transition(old, read, sampled, Access::TRANSFER_READ, Access::MEMORY_READ);
    }
    transition(src, sampled, read, Access::MEMORY_WRITE | Access::MEMORY_READ, Access::TRANSFER_READ);
    // SAFETY: the checked source includes offset and len. Both allocations
    // have transfer usage, never alias and remain pinned by the submission.
    // Queue submission makes flushed host writes available. A previous copy
    // has already established visibility to subsequent device reads.
    unsafe {
        match (src, dst) {
            (Storage::Buffer(a), Storage::Buffer(b)) => copy_bytes(device, cmd, &a.allocation, &b.allocation, copy.offset, copy.target, copy.len),
            (Storage::Buffer(a), Storage::Image(b)) => device.cmd_copy_buffer_to_image(cmd, a.allocation.raw, b.native.raw, write, &[buffer_image(true)]),
            (Storage::Image(a), Storage::Buffer(b)) => device.cmd_copy_image_to_buffer(cmd, a.native.raw, read, b.allocation.raw, &[buffer_image(false)]),
            (Storage::Image(a), Storage::Image(b)) => device.cmd_copy_image(
                cmd,
                a.native.raw,
                read,
                b.native.raw,
                write,
                &[{
                    let area = copy.area.expect("image rectangle");
                    vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers)
                        .src_offset(position(area.src)).dst_offset(position(area.dst)).extent(extent(area.size))
                }],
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
