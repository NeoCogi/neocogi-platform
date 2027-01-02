//! Offscreen render passes. The ordinary graphics slots own command
//! storage and completion, including work with no window destination.
use super::*;

/// Only the default single-color pass is shared by these destinations.
pub(super) struct Offscreen {
    /// Physical owner survives until the pass is destroyed.
    core: Rc<renderer::Core>,
    /// Compatible with RGBA8 framebuffers and no depth attachment.
    pub(super) render_pass: vk::RenderPass,
}
impl Offscreen {
    /// Building an image target does not create a command pool or fence.
    pub(super) fn new(core: &Rc<renderer::Core>) -> Result<Self> {
        let render_pass = pass::create(
            &core.device,
            renderer::Signature::single(vk::Format::R8G8B8A8_UNORM, None),
            vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
            None,
        )?;
        Ok(Self { core: core.clone(), render_pass })
    }
    /// The same recording works as the prefix of a swapchain command buffer.
    pub(super) fn record_batch(
        device: &ash::Device,
        default_pass: vk::RenderPass,
        command: vk::CommandBuffer,
        executor: &renderer::Executor,
        passes: &[crate::gpu::device::backend_driver::Prepared],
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
                pass.commands.as_slice(),
            )?;
        }
        Ok(())
    }
    /// Source image transitions, render and query resolution form one unit.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record(
        device: &ash::Device,
        default_pass: vk::RenderPass,
        command: vk::CommandBuffer,
        executor: &renderer::Executor,
        output: &Rc<OutputState>,
        clear: vk::ClearValue,
        width: u32,
        height: u32,
        blocks: &[PreparedBlock],
    ) -> Result<()> {
        let signature = output.signature();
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
        let blit = output
            .colors
            .as_ref()
            .and_then(|set| set.depth.as_ref())
            .and_then(|depth| depth.init.region.as_ref().map(|transfer| (depth, transfer)));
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
            if let Some((depth, transfer)) = blit {
                blit_depth(device, command, depth, transfer, &output.depth_regions);
            }
        }
        Ok(())
    }
}
impl Drop for Offscreen {
    fn drop(&mut self) {
        // SAFETY: renderer shutdown settles both graphics slots first.
        unsafe { self.core.device.destroy_render_pass(self.render_pass, None) }
    }
}

/// Preserve the last stored image for Load, then restore it for sampling.
///
/// # Safety
/// These images must belong to the recording command buffer's device.
/// The destination is unpublished. All inputs are in shader-read layout
/// and retained by the submitted OutputState. Bounds were checked at issue.
unsafe fn initialize(device: &ash::Device, command: vk::CommandBuffer, image: &Image, previous: &Image, size: vk::Extent2D, aspect: vk::ImageAspectFlags) {
    use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};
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
        transition(
            src,
            read,
            from,
            Access::SHADER_READ | Access::TRANSFER_READ | Access::TRANSFER_WRITE | writes,
            Access::TRANSFER_READ,
        ),
    ];
    let after = [
        transition(dst, to, target, Access::TRANSFER_WRITE, reads | writes),
        transition(src, from, read, Access::TRANSFER_READ, Access::SHADER_READ | Access::TRANSFER_READ),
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
pub(super) fn depth_regions(depth: &crate::gpu::blit::DepthTarget<Image>, transfer: &crate::gpu::blit::DepthBlit<Image>) -> Result<Vec<vk::ImageBlit>> {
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
    if result.is_empty() {
        return Err("empty Vulkan depth blit".into());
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
    let prior = Access::SHADER_READ | Access::TRANSFER_READ | Access::TRANSFER_WRITE | Access::DEPTH_STENCIL_ATTACHMENT_WRITE;
    let before = [
        transition(src, read, from, prior, Access::TRANSFER_READ),
        transition(dst, read, to, prior, Access::TRANSFER_WRITE),
    ];
    let after = [
        transition(src, from, read, Access::TRANSFER_READ, Access::SHADER_READ | Access::TRANSFER_READ),
        transition(dst, to, read, Access::TRANSFER_WRITE, Access::SHADER_READ | Access::TRANSFER_READ),
    ];
    // SAFETY: the physical device supports BLIT_SRC and BLIT_DST for
    // this exact format, and both coordinate ranges were checked.
    unsafe {
        device.cmd_pipeline_barrier(command, stages, Stage::TRANSFER, vk::DependencyFlags::empty(), &[], &[], &before);
        device.cmd_blit_image(command, src, from, dst, to, regions, vk::Filter::NEAREST);
        device.cmd_pipeline_barrier(command, Stage::TRANSFER, stages, vk::DependencyFlags::empty(), &[], &[], &after);
    }
}
