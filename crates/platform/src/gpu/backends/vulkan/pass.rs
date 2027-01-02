//! Common attachment assembly for native presentation, private outputs and native readback tests.
use super::*;

/// Create one color pass and an optional depth attachment with explicit host-selected final layouts.
/// Initial UNDEFINED discards old contents; subpass references always select attachment-optimal
/// layouts. Readback finals preserve depth; ordinary presentation may discard it after the pass.
pub(super) fn create(
    device: &ash::Device,
    signature: renderer::Signature,
    color_final: vk::ImageLayout,
    depth_final: Option<vk::ImageLayout>,
) -> Result<vk::RenderPass> {
    with_loads(device, signature, color_final, depth_final, 0, false, false)
}

/// A preserved color starts in attachment layout after a transfer. Format,
/// samples, references and dependencies stay identical to the clear pass
/// for render pass compatibility with existing framebuffers and pipelines.
pub(super) fn with_loads(
    device: &ash::Device,
    signature: renderer::Signature,
    color_final: vk::ImageLayout,
    depth_final: Option<vk::ImageLayout>,
    loads: u8,
    load_depth: bool,
    load_stencil: bool,
) -> Result<vk::RenderPass> {
    if signature.depth.is_some() != depth_final.is_some() {
        return Err("depth format/final layout mismatch".into());
    }
    // Dense attachment descriptions match framebuffer view order.
    // Sparse subpass references preserve the fragment shader locations.
    let ms = signature.samples != vk::SampleCountFlags::TYPE_1;
    let mut attachments = Vec::with_capacity(if ms { 9 } else { 5 });
    let mut colors = [vk::AttachmentReference::default()
        .attachment(vk::ATTACHMENT_UNUSED)
        .layout(vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL); 4];
    for (location, reference) in colors.iter_mut().enumerate() {
        if signature.mask & (1 << location) == 0 {
            continue;
        }
        let load = loads & (1 << location) != 0;
        reference.attachment = attachments.len() as u32;
        attachments.push(
            vk::AttachmentDescription::default()
                .format(signature.colors[location])
                .samples(signature.samples)
                .load_op(if load { vk::AttachmentLoadOp::LOAD } else { vk::AttachmentLoadOp::CLEAR })
                .store_op(if ms { vk::AttachmentStoreOp::DONT_CARE } else { vk::AttachmentStoreOp::STORE })
                .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                .initial_layout(if load {
                    vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL
                } else {
                    vk::ImageLayout::UNDEFINED
                })
                .final_layout(if ms { vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL } else { color_final }),
        );
    }
    let depth = vk::AttachmentReference::default()
        .attachment(attachments.len() as u32)
        .layout(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL);
    if let (Some(format), Some(final_layout)) = (signature.depth, depth_final) {
        attachments.push(
            vk::AttachmentDescription::default()
                .format(format)
                .samples(signature.samples)
                .load_op(if load_depth {
                    vk::AttachmentLoadOp::LOAD
                } else {
                    vk::AttachmentLoadOp::CLEAR
                })
                .store_op(if final_layout == vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL {
                    vk::AttachmentStoreOp::DONT_CARE
                } else {
                    vk::AttachmentStoreOp::STORE
                })
                .stencil_load_op(if load_stencil {
                    vk::AttachmentLoadOp::LOAD
                } else {
                    vk::AttachmentLoadOp::CLEAR
                })
                .stencil_store_op(if final_layout == vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL {
                    vk::AttachmentStoreOp::DONT_CARE
                } else {
                    vk::AttachmentStoreOp::STORE
                })
                .initial_layout(if load_depth || load_stencil {
                    vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL
                } else {
                    vk::ImageLayout::UNDEFINED
                })
                .final_layout(final_layout),
        );
    }
    // Resolve references have the same sparse locations. Appending them
    // leaves the indices of all clear values unchanged.
    let mut resolves = colors;
    if ms {
        for (i, reference) in resolves.iter_mut().enumerate() {
            if reference.attachment == vk::ATTACHMENT_UNUSED {
                continue;
            }
            reference.attachment = attachments.len() as u32;
            attachments.push(
                vk::AttachmentDescription::default()
                    .format(signature.colors[i])
                    .samples(vk::SampleCountFlags::TYPE_1)
                    .load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .store_op(vk::AttachmentStoreOp::STORE)
                    .stencil_load_op(vk::AttachmentLoadOp::DONT_CARE)
                    .stencil_store_op(vk::AttachmentStoreOp::DONT_CARE)
                    .initial_layout(vk::ImageLayout::UNDEFINED)
                    .final_layout(color_final),
            );
        }
    }
    let mut subpass = vk::SubpassDescription::default()
        .pipeline_bind_point(vk::PipelineBindPoint::GRAPHICS)
        .color_attachments(&colors[..signature.slots()]);
    if ms && signature.mask != 0 {
        subpass = subpass.resolve_attachments(&resolves[..signature.slots()]);
    }
    if signature.depth.is_some() {
        subpass = subpass.depth_stencil_attachment(&depth);
    }
    let stages = vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::EARLY_FRAGMENT_TESTS | vk::PipelineStageFlags::LATE_FRAGMENT_TESTS;
    let writes = vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_WRITE;
    let mut dependencies = vec![
        vk::SubpassDependency::default()
            .src_subpass(vk::SUBPASS_EXTERNAL)
            .dst_subpass(0)
            .src_stage_mask(stages | vk::PipelineStageFlags::TRANSFER)
            .dst_stage_mask(stages)
            .src_access_mask(writes | vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(writes | vk::AccessFlags::COLOR_ATTACHMENT_READ | vk::AccessFlags::DEPTH_STENCIL_ATTACHMENT_READ),
    ];
    if color_final == vk::ImageLayout::TRANSFER_SRC_OPTIMAL || depth_final == Some(vk::ImageLayout::TRANSFER_SRC_OPTIMAL) {
        dependencies.push(
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(stages)
                .src_access_mask(writes)
                .dst_stage_mask(vk::PipelineStageFlags::TRANSFER)
                .dst_access_mask(vk::AccessFlags::TRANSFER_READ),
        );
    } else if color_final == vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL {
        dependencies.push(
            vk::SubpassDependency::default()
                .src_subpass(0)
                .dst_subpass(vk::SUBPASS_EXTERNAL)
                .src_stage_mask(stages)
                .src_access_mask(writes)
                .dst_stage_mask(vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER | vk::PipelineStageFlags::TRANSFER)
                .dst_access_mask(vk::AccessFlags::SHADER_READ | vk::AccessFlags::TRANSFER_READ),
        );
    }
    let subpasses = [subpass];
    // SAFETY: Every attachment/reference and dependency remains initialized/live for this native
    // call. The caller immediately arms deterministic render-pass ownership or returns the error.
    unsafe {
        device.create_render_pass(
            &vk::RenderPassCreateInfo::default()
                .attachments(&attachments)
                .subpasses(&subpasses)
                .dependencies(&dependencies),
            None,
        )
    }
    .map_err(|e| format!("create graphics render pass: {e:?}"))
}
