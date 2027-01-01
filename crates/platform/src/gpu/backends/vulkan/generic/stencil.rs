//! Vulkan attachment clears ignore stencil write masks. A private draw
//! replaces only selected bits and never writes color or depth.
use super::*;
use crate::{gpu::compiler::Compiler, render::shader::ShaderTarget};

/// No vertex streams, descriptor sets or user-visible shader bindings.
const SOURCE: &str = r#"(module
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) 0.5 1.0)))
    (fragment fs () (returns void) (return)))"#;

/// Map the validated eight stencil operations without changing saturation or wrap semantics.
fn stencil_op(op: GpuStencilOp) -> vk::StencilOp {
    use GpuStencilOp as Op;
    match op {
        Op::Keep => vk::StencilOp::KEEP,
        Op::Zero => vk::StencilOp::ZERO,
        Op::Replace => vk::StencilOp::REPLACE,
        Op::IncrementClamp => vk::StencilOp::INCREMENT_AND_CLAMP,
        Op::DecrementClamp => vk::StencilOp::DECREMENT_AND_CLAMP,
        Op::Invert => vk::StencilOp::INVERT,
        Op::IncrementWrap => vk::StencilOp::INCREMENT_AND_WRAP,
        Op::DecrementWrap => vk::StencilOp::DECREMENT_AND_WRAP,
        _ => unreachable!("validated stencil operation"),
    }
}

/// Ordinary pipeline draws have independent static references and masks.
pub(super) fn face(value: GpuStencilFace) -> vk::StencilOpState {
    vk::StencilOpState::default()
        .compare_op(compare(value.compare))
        .compare_mask(value.read_mask)
        .reference(value.reference)
        .write_mask(value.write_mask)
        .fail_op(stencil_op(value.fail))
        .depth_fail_op(stencil_op(value.depth_fail))
        .pass_op(stencil_op(value.pass))
}

/// Native lifetime is pinned by prepared commands and any executing submissions.
pub(super) struct Pipeline {
    /// Pipeline belongs exclusively to this logical device.
    core: Rc<Core>,
    /// Empty layout retained for the lifetime of the pipeline.
    layout: vk::PipelineLayout,
    /// Compatible with one attachment signature. The masks and reference are dynamic.
    raw: vk::Pipeline,
}
impl Drop for Pipeline {
    fn drop(&mut self) {
        // SAFETY: the final owner has retired. The core retains the device.
        unsafe {
            self.core.device.destroy_pipeline(self.raw, None);
            self.core.device.destroy_pipeline_layout(self.layout, None);
        }
    }
}

impl Executor {
    /// Reuse across values and clips. Eviction does not affect prepared work.
    pub(super) fn stencil_pipeline(&mut self, signature: Signature, pass: vk::RenderPass) -> Result<Rc<Pipeline>, String> {
        if let Some((_, pipeline)) = self.stencil.iter().find(|(key, _)| *key == signature) {
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| {
                work.clear_hits += 1;
                work.max_clear_entries = work.max_clear_entries.max(self.stencil.len());
            });
            return Ok(pipeline.clone());
        }
        if !matches!(signature.depth, Some(vk::Format::D24_UNORM_S8_UINT | vk::Format::D32_SFLOAT_S8_UINT)) {
            return Err("missing stencil attachment".into());
        }
        // A failed specialization must leave existing keys and owners intact.
        if self.stencil.len() < 64 {
            self.stencil.try_reserve(1).map_err(|e| e.to_string())?;
        }
        let pipeline = Rc::new(Pipeline::new(&self.core, signature, pass)?);
        if self.stencil.len() == 64 {
            self.stencil.clear();
        }
        self.stencil.push((signature, pipeline.clone()));
        #[cfg(any(test, feature = "test-support"))]
        crate::gpu::testing::derived::record(|work| {
            work.clear_builds += 1;
            work.max_clear_entries = work.max_clear_entries.max(self.stencil.len());
        });
        Ok(pipeline)
    }
}

impl Pipeline {
    /// Compile the built-in triangle through the same SPIR-V writer as a
    /// user shader. All failures occur during preparation, before recording.
    fn new(core: &Rc<Core>, signature: Signature, pass: vk::RenderPass) -> Result<Self, String> {
        let device = &core.device;
        let compiler = Compiler::with_writer(ShaderTarget::SpirV, crate::gpu::backends::spv::emit);
        let module = |stage, name| -> Result<_, String> {
            let shader = compiler.compile(stage, SOURCE, name, 65536).map_err(|e| e.to_string())?;
            let entry = CString::new(shader.entry).map_err(|e| e.to_string())?;
            let info = vk::ShaderModuleCreateInfo::default().code(shader.code.spirv().ok_or("missing stencil shader")?);
            // SAFETY: valid words from the built-in writer outlive creation.
            // The guard always releases the module after pipeline construction.
            let raw = unsafe { device.create_shader_module(&info, None) }.map_err(|e| core.failure("create stencil shader", e))?;
            Ok((ResourceGuard::new(raw, |m| unsafe { device.destroy_shader_module(m, None) }), entry))
        };
        let (vs, vs_name) = module(GpuShaderStage::Vertex, "vs")?;
        let (fs, fs_name) = module(GpuShaderStage::Fragment, "fs")?;
        let stages = [
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::VERTEX)
                .module(*vs.get())
                .name(&vs_name),
            vk::PipelineShaderStageCreateInfo::default()
                .stage(vk::ShaderStageFlags::FRAGMENT)
                .module(*fs.get())
                .name(&fs_name),
        ];
        // SAFETY: the fixed shaders have no resources. Ownership transfers
        // to the pipeline only after its creation succeeds.
        let layout = ResourceGuard::new(
            unsafe { device.create_pipeline_layout(&vk::PipelineLayoutCreateInfo::default(), None) }.map_err(|e| core.failure("create stencil layout", e))?,
            |layout| unsafe { device.destroy_pipeline_layout(layout, None) },
        );
        let input = vk::PipelineVertexInputStateCreateInfo::default();
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default().topology(vk::PrimitiveTopology::TRIANGLE_LIST);
        let viewport = vk::PipelineViewportStateCreateInfo::default().viewport_count(1).scissor_count(1);
        let raster = vk::PipelineRasterizationStateCreateInfo::default().line_width(1.);
        let samples = vk::PipelineMultisampleStateCreateInfo::default().rasterization_samples(signature.samples);
        let replace = vk::StencilOpState::default().compare_op(vk::CompareOp::ALWAYS).pass_op(vk::StencilOp::REPLACE);
        let tests = vk::PipelineDepthStencilStateCreateInfo::default()
            .stencil_test_enable(true)
            .front(replace)
            .back(replace);
        let colors = [vk::PipelineColorBlendAttachmentState::default(); 4];
        let blend = vk::PipelineColorBlendStateCreateInfo::default().attachments(&colors[..signature.slots()]);
        let states = [
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::STENCIL_REFERENCE,
            vk::DynamicState::STENCIL_WRITE_MASK,
        ];
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(&states);
        let info = vk::GraphicsPipelineCreateInfo::default()
            .stages(&stages)
            .vertex_input_state(&input)
            .input_assembly_state(&assembly)
            .viewport_state(&viewport)
            .rasterization_state(&raster)
            .multisample_state(&samples)
            .depth_stencil_state(&tests)
            .color_blend_state(&blend)
            .dynamic_state(&dynamic)
            .layout(*layout.get())
            .render_pass(pass);
        // SAFETY: every descriptor points to a live local and a compatible
        // subpass. Release any partial driver results before unwinding.
        let raw = match unsafe { device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None) } {
            Ok(values) => values[0],
            Err((values, error)) => {
                for value in values {
                    unsafe { device.destroy_pipeline(value, None) };
                }
                return Err(core.failure("create stencil pipeline", error));
            }
        };
        Ok(Self {
            core: core.clone(),
            layout: layout.into_inner(),
            raw,
        })
    }

    /// # Safety
    /// The command buffer records the matching active render pass. The caller
    /// holds this pipeline through queue completion and supplies a bounded clip.
    pub(super) unsafe fn record(&self, command: vk::CommandBuffer, clip: vk::Rect2D, value: u8, mask: u8) {
        let device = &self.core.device;
        let viewport = vk::Viewport {
            x: clip.offset.x as f32,
            y: clip.offset.y as f32,
            width: clip.extent.width as f32,
            height: clip.extent.height as f32,
            min_depth: 0.,
            max_depth: 1.,
        };
        // SAFETY: the caller established the pass and clip invariants. The
        // next user draw restores its own pipeline, viewport and scissor.
        unsafe {
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, self.raw);
            device.cmd_set_viewport(command, 0, &[viewport]);
            device.cmd_set_scissor(command, 0, &[clip]);
            device.cmd_set_stencil_write_mask(command, vk::StencilFaceFlags::FRONT_AND_BACK, u32::from(mask));
            device.cmd_set_stencil_reference(command, vk::StencilFaceFlags::FRONT_AND_BACK, u32::from(value));
            device.cmd_draw(command, 3, 1, 0, 0);
        }
    }
}
