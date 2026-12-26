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
    /// Compatible pass used only after preserving the previous revision.
    #[cfg(feature = "extended-rendering")]
    load_pass: vk::RenderPass,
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
                generic::Signature {
                    mask: 1,
                    color: vk::Format::R8G8B8A8_UNORM,
                    depth: None,
                },
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                None,
            )?,
            // SAFETY: This unpublished pass has no submitted users and belongs to this device.
            |pass| unsafe { device.destroy_render_pass(pass, None) },
        );
        #[cfg(feature = "extended-rendering")]
        let load_pass = ResourceGuard::new(
            pass::with_color_load(
                device,
                generic::Signature {
                    mask: 1,
                    color: vk::Format::R8G8B8A8_UNORM,
                    depth: None,
                },
                vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
                None,
                1,
            )?,
            // SAFETY: construction has not published or submitted this pass.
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
            #[cfg(feature = "extended-rendering")]
            load_pass: load_pass.into_inner(),
            command_pool: command_pool.into_inner(),
            command_buffer,
            fence: fence.into_inner(),
            submission: Submission::Ready,
            pending: Vec::new(),
            attachment: None,
        })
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
        if self.unusable() {
            return Err("offscreen Vulkan submission is unavailable after an unfinished frame".into());
        }
        let signature = generic::Signature {
            mask: 1,
            color: vk::Format::R8G8B8A8_UNORM,
            depth: None,
        };
        #[cfg(feature = "extended-rendering")]
        let signature = output.colors.as_ref().map_or(signature, |colors| generic::Signature::colors(colors.mask()));
        #[cfg(not(feature = "extended-rendering"))]
        let clears = [clear];
        #[cfg(feature = "extended-rendering")]
        let mut clears = [clear; 4];
        #[cfg(feature = "extended-rendering")]
        if let Some(colors) = &output.colors {
            // Clear values are indexed by dense framebuffer attachment, not
            // by fragment location. Load slots still occupy one entry each.
            for (value, init) in clears.iter_mut().zip(colors.init.iter().flatten()) {
                value.color = vk::ClearColorValue { float32: init.clear };
            }
        }
        for block in blocks {
            executor.admit(block, signature)?;
        }
        let mut pending = Vec::new();
        pending.try_reserve_exact(blocks.len()).map_err(|error| error.to_string())?;
        pending.extend(blocks.iter().cloned());
        let framebuffer = output.framebuffer();
        let size = <Backend as crate::gpu::native::NativeResources>::image_size(&output.image);
        let extent = vk::Extent2D {
            width: size.width as u32,
            height: size.height as u32,
        };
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
            let pass = self.render_pass;
            #[cfg(feature = "extended-rendering")]
            let pass = if let Some(colors) = &output.colors {
                for (image, init) in colors.images.iter().zip(&colors.init) {
                    if let (Some(image), Some(init)) = (image, init)
                        && init.previous.is_some()
                    {
                        initialize(device, self.command_buffer, image, init.previous.as_deref(), None, extent);
                    }
                }
                output.color_pass()?
            } else if output.previous.is_some() || output.blit.is_some() {
                initialize(
                    device,
                    self.command_buffer,
                    &output.image,
                    output.previous.as_deref(),
                    output.blit.as_ref(),
                    extent,
                );
                self.load_pass
            } else {
                pass
            };
            device.cmd_begin_render_pass(
                self.command_buffer,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(pass)
                    .framebuffer(framebuffer)
                    .render_area(vk::Rect2D {
                        offset: vk::Offset2D { x: 0, y: 0 },
                        extent,
                    })
                    .clear_values(&clears[..signature.mask.count_ones() as usize]),
                vk::SubpassContents::INLINE,
            );
        }
        for block in blocks {
            executor.record(
                self.command_buffer,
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
            device.cmd_end_render_pass(self.command_buffer);
            device
                .end_command_buffer(self.command_buffer)
                .map_err(|e| format!("end offscreen commands: {e:?}"))?;
            device.reset_fences(&[self.fence]).map_err(|e| format!("reset offscreen fence: {e:?}"))?;
        }
        self.pending = pending;
        self.attachment = Some(output.clone());
        let command_buffers = [self.command_buffer];
        let submit = vk::SubmitInfo::default().command_buffers(&command_buffers);
        // Ownership is installed before submit: even a failed native call cannot release resources
        // whose execution status is uncertain. Failed sessions can retire only after idle or loss.
        // SAFETY: Command recording ended successfully; the reset fence and all referenced
        // native allocations are retained by this session before submission begins.
        match unsafe { device.queue_submit(self.core.queue, &[submit], self.fence) } {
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
        self.attachment.take();
        // SAFETY: Successful completion or idle/device loss ends all pending use; Core remains
        // alive until after these handles are destroyed and owns their exact native device.
        unsafe {
            self.core.device.destroy_fence(self.fence, None);
            self.core.device.destroy_command_pool(self.command_pool, None);
            #[cfg(feature = "extended-rendering")]
            self.core.device.destroy_render_pass(self.load_pass, None);
            self.core.device.destroy_render_pass(self.render_pass, None);
        }
    }
}

/// Initialize a fresh RGBA8 output, then restore every source for sampling.
///
/// # Safety
/// These images must belong to the recording command buffer's device.
/// The destination is unpublished. All inputs are in shader-read layout
/// and retained by the submitted OutputState. Bounds were checked at issue.
#[cfg(feature = "extended-rendering")]
unsafe fn initialize(
    device: &ash::Device,
    command: vk::CommandBuffer,
    image: &Image,
    previous: Option<&Image>,
    blit: Option<&crate::gpu::blit::Blit<Image>>,
    size: vk::Extent2D,
) {
    use vk::{PipelineStageFlags as Stage, AccessFlags as Access, ImageLayout as Layout};
    let range = vk::ImageSubresourceRange::default()
        .aspect_mask(vk::ImageAspectFlags::COLOR)
        .level_count(1)
        .layer_count(1);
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
    let layers = vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1);
    let copy = vk::ImageCopy::default().src_subresource(layers).dst_subresource(layers).extent(vk::Extent3D {
        width: size.width,
        height: size.height,
        depth: 1,
    });
    let stages = Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER | Stage::COLOR_ATTACHMENT_OUTPUT;
    let dst = image.native.raw;
    let previous = previous.map(|p| p.native.raw);
    let source = blit.map(|b| b.source.native.raw);
    // A disjoint self-copy may need the very same image for preservation
    // and scaling. Transition that shared source exactly once each way.
    let sources = [previous, source.filter(|&s| Some(s) != previous)];
    let read = Layout::SHADER_READ_ONLY_OPTIMAL;
    let from = Layout::TRANSFER_SRC_OPTIMAL;
    let to = Layout::TRANSFER_DST_OPTIMAL;
    let mut barriers = [transition(dst, Layout::UNDEFINED, to, Access::empty(), Access::TRANSFER_WRITE); 3];
    let count = 1 + sources.iter().flatten().count();
    for (index, &src) in sources.iter().flatten().enumerate() {
        barriers[index + 1] = transition(src, read, from, Access::SHADER_READ | Access::COLOR_ATTACHMENT_WRITE, Access::TRANSFER_READ);
    }
    // SAFETY: all operations address the sole admitted color subresource on
    // one queue. The previous image matches the full destination extent.
    unsafe {
        device.cmd_pipeline_barrier(command, stages, Stage::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &barriers[..count]);
        if let Some(old) = previous {
            device.cmd_copy_image(command, old, from, dst, to, &[copy]);
        }
        if let Some(blit) = blit {
            let d = blit.region.dst_rect;
            let partial = d.width as u32 != size.width || d.height as u32 != size.height;
            if partial {
                if previous.is_none() {
                    device.cmd_clear_color_image(command, dst, to, &vk::ClearColorValue { float32: [0.; 4] }, &[range]);
                }
                // The transformed rectangle overwrites part of the full
                // copy or zero clear. Order these two writes explicitly.
                device.cmd_pipeline_barrier(
                    command,
                    Stage::TRANSFER,
                    Stage::TRANSFER,
                    vk::DependencyFlags::empty(),
                    &[],
                    &[],
                    &[transition(dst, to, to, Access::TRANSFER_WRITE, Access::TRANSFER_WRITE)],
                );
            }
            let [x0, y0, x1, y1] = blit.source_edges();
            let rect = |x, y, right, bottom| [vk::Offset3D { x, y, z: 0 }, vk::Offset3D { x: right, y: bottom, z: 1 }];
            let region = vk::ImageBlit::default()
                .src_subresource(layers)
                .dst_subresource(layers)
                .src_offsets(rect(x0, y0, x1, y1))
                .dst_offsets(rect(d.x, d.y, d.x + d.width, d.y + d.height));
            let filter = if blit.region.filter == crate::gpu::abi::GpuFilter::Linear {
                vk::Filter::LINEAR
            } else {
                vk::Filter::NEAREST
            };
            device.cmd_blit_image(command, blit.source.native.raw, from, dst, to, &[region], filter);
        }
        barriers[0] = transition(
            dst,
            to,
            Layout::COLOR_ATTACHMENT_OPTIMAL,
            Access::TRANSFER_WRITE,
            Access::COLOR_ATTACHMENT_READ | Access::COLOR_ATTACHMENT_WRITE,
        );
        for (index, &src) in sources.iter().flatten().enumerate() {
            barriers[index + 1] = transition(src, from, read, Access::TRANSFER_READ, Access::SHADER_READ);
        }
        device.cmd_pipeline_barrier(command, Stage::TRANSFER, stages, vk::DependencyFlags::empty(), &[], &[], &barriers[..count]);
    }
}
