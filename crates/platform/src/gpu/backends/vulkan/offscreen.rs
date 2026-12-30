//! Color-only image output shares the common executor and owns its submission lifetime.
use super::*;

/// Only completed command storage may be reused; uncertainty is terminal until native teardown.
#[derive(Clone, Copy)]
enum Submission {
    /// No submission references this session's command buffer.
    Ready,
    /// Submitted work has not yet produced an observed completion fence.
    Submitted,
    /// Submit/wait failure keeps every pending owner and forbids reuse.
    Failed,
}

/// Independent host output execution, with no UI pipeline, atlas or vertex representation.
pub(super) struct Offscreen {
    /// Cache-free native device ownership outlives all commands and attachment handles.
    core: Rc<generic::Core>,
    /// RGBA8 attachment contract is compatible with generic color-only pipelines.
    pub(super) render_pass: vk::RenderPass,
    /// Resettable command storage is independent of all presentation frame slots.
    command_pool: vk::CommandPool,
    /// Only Ready permits resetting this command buffer.
    command_buffer: vk::CommandBuffer,
    /// Completion observation precedes reuse and pending resource retirement.
    fence: vk::Fence,
    /// Legal transitions: Ready -> Submitted -> Ready; any submit/wait error -> Failed.
    submission: Submission,
    /// Native descriptor/backing/accounting owners survive a failed completion observation.
    pending: Vec<PreparedBlock>,
    /// All explicit passes, including clear-only destinations.
    batch: Option<crate::gpu::endpoint::batch::ChargedList<crate::gpu::endpoint::execute::Prepared>>,
    /// Exact attachment aggregate survives uncertain use, including an empty clear-only frame.
    attachment: Option<Rc<OutputState>>,
}
impl Offscreen {
    /// Construct all output submission handles transactionally, without creating UI shader state.
    pub(super) fn new(core: &Rc<generic::Core>) -> Result<Self> {
        let device = &core.device;
        let render_pass = ResourceGuard::new(
            pass::create(
                device,
                generic::Signature::single(vk::Format::R8G8B8A8_UNORM, None),
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                None,
            )?,
            // SAFETY: This unpublished pass has no submitted users and belongs to this device.
            |pass| unsafe { device.destroy_render_pass(pass, None) },
        );
        let pool_info = vk::CommandPoolCreateInfo::default()
            .queue_family_index(core.family)
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
        let command_pool = ResourceGuard::new(
            // SAFETY: The live Core owns this device and its selected graphics queue family.
            unsafe { device.create_command_pool(&pool_info, None) }.map_err(|e| format!("offscreen command pool: {e:?}"))?,
            // SAFETY: Construction has not submitted any command allocated from this pool.
            |pool| unsafe { device.destroy_command_pool(pool, None) },
        );
        let allocation = vk::CommandBufferAllocateInfo::default()
            .command_pool(*command_pool.get())
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: The pool is live on this device and the initialized request allocates one buffer.
        let command_buffer = unsafe { device.allocate_command_buffers(&allocation) }.map_err(|e| format!("offscreen command buffer: {e:?}"))?[0];
        let fence = ResourceGuard::new(
            // SAFETY: The Core owns a live device; the initialized default creates an unsignaled fence.
            unsafe { device.create_fence(&vk::FenceCreateInfo::default(), None) }.map_err(|e| format!("offscreen fence: {e:?}"))?,
            // SAFETY: This construction guard never submitted work referencing the fence.
            |fence| unsafe { device.destroy_fence(fence, None) },
        );
        Ok(Self {
            core: core.clone(),
            render_pass: render_pass.into_inner(),
            command_pool: command_pool.into_inner(),
            command_buffer,
            fence: fence.into_inner(),
            submission: Submission::Ready,
            pending: Vec::new(),
            batch: None,
            attachment: None,
        })
    }

    /// Consume only after the execution owner's final wait. A standalone
    /// session still has its own drop guard if it has uncertain work.
    pub(super) fn release_after_idle(mut self) {
        self.submission = Submission::Ready;
    }

    /// Uncertain native completion permanently disables this output session.
    pub(super) fn unusable(&self) -> bool {
        !matches!(self.submission, Submission::Ready)
    }

    /// Validate and record only realized blocks, then retain native owners before queue submission.
    pub(super) fn render(
        &mut self,
        executor: &generic::Executor,
        output: &Rc<OutputState>,
        clear: vk::ClearValue,
        width: u32,
        height: u32,
        blocks: &[PreparedBlock],
    ) -> Result<()> {
        if self.unusable() || executor.unusable() {
            return Err("offscreen Vulkan submission is unavailable after an unfinished frame".into());
        }
        let mut pending = Vec::new();
        pending.try_reserve_exact(blocks.len()).map_err(|error| error.to_string())?;
        pending.extend(blocks.iter().cloned());
        self.begin()?;
        Self::record(
            &self.core.device,
            self.render_pass,
            self.command_buffer,
            executor,
            output,
            clear,
            width,
            height,
            blocks,
        )?;
        self.pending = pending;
        self.attachment = Some(output.clone());
        self.submit(executor.queue)
    }

    /// Record offscreen-only batches into the existing synchronous command
    /// session. Retain every intermediate owner across an uncertain submit.
    pub(super) fn render_batch(
        &mut self,
        executor: &generic::Executor,
        passes: crate::gpu::endpoint::batch::ChargedList<crate::gpu::endpoint::execute::Prepared>,
    ) -> Result<()> {
        if executor.unusable() {
            return Err("closed Vulkan executor".into());
        }
        self.begin()?;
        Self::record_batch(&self.core.device, self.render_pass, self.command_buffer, executor, &passes.items)?;
        self.batch = Some(passes);
        self.submit(executor.queue)
    }

    /// The same recording works as the prefix of a swapchain command buffer.
    pub(super) fn record_batch(
        device: &ash::Device,
        default_pass: vk::RenderPass,
        command: vk::CommandBuffer,
        executor: &generic::Executor,
        passes: &[crate::gpu::endpoint::execute::Prepared],
    ) -> Result<()> {
        for pass in passes {
            let output = pass.target.as_ref().ok_or("misplaced window pass")?;
            let size = pass.frame_info.dimensions();
            Self::record(
                device,
                default_pass,
                command,
                executor,
                &output.state,
                VulkanRenderer::color_to_vk_clear(pass.frame_info.clear()),
                size.width as u32,
                size.height as u32,
                &pass.blocks,
            )?;
        }
        Ok(())
    }
    /// Source image transitions, render and query resolution form one unit.
    #[allow(clippy::too_many_arguments)]
    fn record(
        device: &ash::Device,
        default_pass: vk::RenderPass,
        command: vk::CommandBuffer,
        executor: &generic::Executor,
        output: &Rc<OutputState>,
        clear: vk::ClearValue,
        width: u32,
        height: u32,
        blocks: &[PreparedBlock],
    ) -> Result<()> {
        let signature = generic::Signature::single(vk::Format::R8G8B8A8_UNORM, None);
        let signature = output.colors.as_ref().map_or(signature, generic::Signature::colors);
        let mut clears = [clear; 5];
        if let Some(colors) = &output.colors {
            // Clear values are indexed by dense framebuffer attachment, not
            // by fragment location. Load slots still occupy one entry each.
            for (value, init) in clears.iter_mut().zip(colors.init.iter().flatten()) {
                use crate::gpu::abi::GpuClearColor as C;
                value.color = match init.clear {
                    C::Float(float32) => vk::ClearColorValue { float32 },
                    C::Sint(int32) => vk::ClearColorValue { int32 },
                    C::Uint(uint32) => vk::ClearColorValue { uint32 },
                };
            }
            if let Some(depth) = &colors.depth {
                clears[signature.mask.count_ones() as usize].depth_stencil = vk::ClearDepthStencilValue {
                    depth: depth.init.clear,
                    stencil: u32::from(depth.init.stencil),
                };
            }
        }
        for block in blocks {
            executor.admit(block, signature)?;
        }
        let blit = output
            .colors
            .as_ref()
            .and_then(|set| set.depth.as_ref())
            .and_then(|depth| depth.init.region.as_ref().map(|transfer| (depth, transfer)))
            .map(|(depth, transfer)| depth_regions(depth, transfer).map(|regions| (depth, transfer, regions)))
            .transpose()?;
        let framebuffer = output.framebuffer();
        let size = <Backend as crate::gpu::native::NativeResources>::image_size(&output.image);
        let extent = vk::Extent2D {
            width: size.width as u32,
            height: size.height as u32,
        };
        // SAFETY: the caller is recording outside a render pass and
        // retains all attachment and block owners through command completion.
        unsafe {
            let pass = default_pass;
            let pass = if let Some(colors) = &output.colors {
                for (image, init) in colors.images.iter().zip(&colors.init) {
                    if let (Some(image), Some(init)) = (image, init)
                        && let Some(previous) = &init.previous
                    {
                        initialize(device, command, image, previous, extent, vk::ImageAspectFlags::COLOR);
                    }
                }
                if let Some(depth) = &colors.depth
                    && let Some(previous) = &depth.init.previous
                {
                    // Vulkan 1.1 keeps both aspects of packed storage in the
                    // same layout. The render pass overwrites every non-loaded
                    // aspect before it can be observed.
                    let mut aspects = vk::ImageAspectFlags::DEPTH;
                    if depth.init.format.info().is_ok_and(|i| i.class != crate::gpu::abi::GpuTextureClass::Depth) {
                        aspects |= vk::ImageAspectFlags::STENCIL;
                    }
                    initialize(device, command, &depth.image, previous, extent, aspects);
                }
                output.color_pass()?
            } else {
                pass
            };
            if let Some(pool) = blocks.iter().find_map(PreparedBlock::query_pool) {
                pool.reset(command);
            }
            device.cmd_begin_render_pass(
                command,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D { x: 0, y: 0 },
                        extent,
                    })
                    .clear_values(&clears[..signature.mask.count_ones() as usize + usize::from(signature.depth.is_some())]),
                vk::SubpassContents::INLINE,
            );
        }
        for block in blocks {
            executor.record(
                command,
                block,
                crate::gpu::abi::Size {
                    width: width as i32,
                    height: height as i32,
                },
                crate::gpu::abi::Size {
                    width: extent.width as i32,
                    height: extent.height as i32,
                },
                signature,
            )?;
        }
        // SAFETY: Recording began above and every admitted block left this render pass active.
        unsafe {
            device.cmd_end_render_pass(command);
            if let Some(pool) = blocks.iter().find_map(PreparedBlock::query_pool) {
                pool.feedback.finish(command);
            }
            if let Some((depth, transfer, regions)) = blit {
                blit_depth(device, command, depth, transfer, &regions);
            }
        }
        Ok(())
    }
    /// No caller can reuse outstanding offscreen command storage.
    fn begin(&self) -> Result<()> {
        if self.unusable() {
            return Err("unfinished offscreen submission".into());
        }
        let device = &self.core.device;
        // SAFETY: Ready proves no GPU access to this command storage. All handles belong to
        // the retained Core; output/framebuffer and realized blocks outlive recording/submission.
        unsafe {
            device
                .reset_command_buffer(self.command_buffer, vk::CommandBufferResetFlags::empty())
                .map_err(|e| format!("reset offscreen commands: {e:?}"))?;
            device
                .begin_command_buffer(
                    self.command_buffer,
                    &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT),
                )
                .map_err(|e| format!("begin offscreen commands: {e:?}"))?;
        }
        Ok(())
    }
    /// End a fully recorded list. Failed submit or wait keeps the owners.
    fn submit(&mut self, queue: vk::Queue) -> Result<()> {
        let device = &self.core.device;
        // SAFETY: begin succeeded and all passes were closed.
        unsafe {
            device
                .end_command_buffer(self.command_buffer)
                .map_err(|e| format!("end offscreen commands: {e:?}"))?;
            device.reset_fences(&[self.fence]).map_err(|e| format!("reset offscreen fence: {e:?}"))?;
        }
        let command_buffers = [self.command_buffer];
        let submit = vk::SubmitInfo::default().command_buffers(&command_buffers);
        #[cfg(feature = "test-support")]
        crate::gpu::testing::submitting();
        // Ownership is installed before submit: even a failed native call cannot release resources
        // whose execution status is uncertain. Failed sessions can retire only after idle or loss.
        // SAFETY: Command recording ended successfully; the reset fence and all referenced
        // native allocations are retained by this session before submission begins.
        match unsafe { device.queue_submit(queue, &[submit], self.fence) } {
            Ok(()) => self.submission = Submission::Submitted,
            Err(e) => {
                self.submission = Submission::Failed;
                return Err(self.core.failure("submit offscreen commands", e));
            }
        }
        // SAFETY: The live owned fence is attached to the successful submission above.
        match unsafe { device.wait_for_fences(&[self.fence], true, u64::MAX) } {
            Ok(()) => {
                self.submission = Submission::Ready;
                self.pending.clear();
                self.batch.take();
                self.attachment.take();
                Ok(())
            }
            Err(e) => {
                self.submission = Submission::Failed;
                Err(self.core.failure("wait offscreen commands", e))
            }
        }
    }
}
impl Drop for Offscreen {
    /// Uncertain work must complete (or lose the device) before releasing command references.
    fn drop(&mut self) {
        if self.unusable() {
            self.core.wait_idle();
        }
        self.pending.clear();
        self.batch.take();
        self.attachment.take();
        // SAFETY: Successful completion or idle/device loss ends all pending use; Core remains
        // alive until after these handles are destroyed and owns their exact native device.
        unsafe {
            self.core.device.destroy_fence(self.fence, None);
            self.core.device.destroy_command_pool(self.command_pool, None);
            self.core.device.destroy_render_pass(self.render_pass, None);
        }
    }
}

/// Preserve the last stored image for Load, then restore it for sampling.
///
/// # Safety
/// These images must belong to the recording command buffer's device.
/// The destination is unpublished. All inputs are in shader-read layout
/// and retained by the submitted OutputState. Bounds were checked at issue.
unsafe fn initialize(device: &ash::Device, command: vk::CommandBuffer, image: &Image, previous: &Image, size: vk::Extent2D, aspect: vk::ImageAspectFlags) {
    use vk::{PipelineStageFlags as Stage, AccessFlags as Access, ImageLayout as Layout};
    let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(1);
    let transition = |image, old, new, before, after| {
        vk::ImageMemoryBarrier::default()
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range)
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(before)
            .dst_access_mask(after)
    };
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(aspect).layer_count(1);
    let copy = vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers).extent(vk::Extent3D {
        width: size.width,
        height: size.height,
        depth: 1,
    });
    let (target, tests, writes, reads) = if aspect.contains(vk::ImageAspectFlags::DEPTH) {
        (
            Layout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL,
            Stage::EARLY_FRAGMENT_TESTS | Stage::LATE_FRAGMENT_TESTS,
            Access::DEPTH_STENCIL_ATTACHMENT_WRITE,
            Access::DEPTH_STENCIL_ATTACHMENT_READ,
        )
    } else {
        (
            Layout::COLOR_ATTACHMENT_OPTIMAL,
            Stage::COLOR_ATTACHMENT_OUTPUT,
            Access::COLOR_ATTACHMENT_WRITE,
            Access::COLOR_ATTACHMENT_READ,
        )
    };
    let stages = Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER | tests | Stage::TRANSFER;
    let dst = image.native.raw;
    let src = previous.native.raw;
    let read = Layout::SHADER_READ_ONLY_OPTIMAL;
    let from = Layout::TRANSFER_SRC_OPTIMAL;
    let to = Layout::TRANSFER_DST_OPTIMAL;
    let before = [
        transition(dst, Layout::UNDEFINED, to, Access::empty(), Access::TRANSFER_WRITE),
        transition(src, read, from, Access::SHADER_READ | Access::TRANSFER_WRITE | writes, Access::TRANSFER_READ),
    ];
    let after = [
        transition(dst, to, target, Access::TRANSFER_WRITE, reads | writes),
        transition(src, from, read, Access::TRANSFER_READ, Access::SHADER_READ),
    ];
    // SAFETY: All operations use one queue. The matching images are
    // distinct, retained by OutputState and cover the same full extent.
    unsafe {
        device.cmd_pipeline_barrier(command, stages, Stage::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &before);
        device.cmd_copy_image(command, src, from, dst, to, &[copy]);
        device.cmd_pipeline_barrier(command, Stage::TRANSFER, stages, vk::DependencyFlags::empty(), &[], &[], &after);
    }
}

/// Convert each bounded rectangle before beginning native recording.
/// Source endpoints encode both flips. All tiles refer to the same plane.
fn depth_regions(depth: &crate::gpu::blit::DepthTarget<Image>, transfer: &crate::gpu::blit::DepthBlit<Image>) -> Result<Vec<vk::ImageBlit>> {
    let mut result = Vec::new();
    let tiles = transfer.regions();
    result.try_reserve_exact(tiles.len()).map_err(|e| e.to_string())?;
    let aspect = if depth.init.format.info().is_ok_and(|i| i.class == crate::gpu::abi::GpuTextureClass::Depth) {
        vk::ImageAspectFlags::DEPTH
    } else {
        vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
    };
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(aspect).layer_count(1);
    let edges = |x: [i32; 2], y: [i32; 2]| [vk::Offset3D { x: x[0], y: y[0], z: 0 }, vk::Offset3D { x: x[1], y: y[1], z: 1 }];
    for (x, y) in tiles {
        result.push(
            vk::ImageBlit::default()
                .src_subresource(layers)
                .dst_subresource(layers)
                .src_offsets(edges(x.src, y.src))
                .dst_offsets(edges(x.dst, y.dst)),
        );
    }
    Ok(result)
}

/// Copy a checked depth or stencil region after the destination's load
/// and clear operations. Packed storage uses one transition for both aspects.
///
/// # Safety
/// The command buffer belongs to this device, outside a render pass.
/// Both images are distinct, format-compatible and retained by the
/// submitted output. Both are in shader-read layout on this queue.
unsafe fn blit_depth(
    device: &ash::Device,
    command: vk::CommandBuffer,
    depth: &crate::gpu::blit::DepthTarget<Image>,
    transfer: &crate::gpu::blit::DepthBlit<Image>,
    regions: &[vk::ImageBlit],
) {
    use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};
    let aspect = regions[0].src_subresource.aspect_mask;
    let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(1);
    let transition = |image, old, new, before, after| {
        vk::ImageMemoryBarrier::default()
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .image(image)
            .subresource_range(range)
            .old_layout(old)
            .new_layout(new)
            .src_access_mask(before)
            .dst_access_mask(after)
    };
    let dst = depth.image.native.raw;
    let src = transfer.source.native.raw;
    let read = Layout::SHADER_READ_ONLY_OPTIMAL;
    let from = Layout::TRANSFER_SRC_OPTIMAL;
    let to = Layout::TRANSFER_DST_OPTIMAL;
    let stages = Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER | Stage::EARLY_FRAGMENT_TESTS | Stage::LATE_FRAGMENT_TESTS | Stage::TRANSFER;
    let prior = Access::SHADER_READ | Access::TRANSFER_WRITE | Access::DEPTH_STENCIL_ATTACHMENT_WRITE;
    let before = [
        transition(src, read, from, prior, Access::TRANSFER_READ),
        transition(dst, read, to, prior, Access::TRANSFER_WRITE),
    ];
    let after = [
        transition(src, from, read, Access::TRANSFER_READ, Access::SHADER_READ),
        transition(dst, to, read, Access::TRANSFER_WRITE, Access::SHADER_READ),
    ];
    // SAFETY: the physical device supports BLIT_SRC and BLIT_DST for
    // this exact format, and both coordinate ranges were checked.
    unsafe {
        device.cmd_pipeline_barrier(command, stages, Stage::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &before);
        device.cmd_blit_image(command, src, from, dst, to, regions, vk::Filter::NEAREST);
        device.cmd_pipeline_barrier(command, Stage::TRANSFER, stages, vk::DependencyFlags::empty(), &[], &[], &after);
    }
}
