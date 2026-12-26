//! wgpu copies cannot scale or reflect a rectangle. Use one private
//! pipeline per renderer and scissor a full-screen triangle to the write area.
use super::{Core, Image};
use crate::gpu::{abi::GpuFilter, blit::Blit};

/// Fragment centers and source edges are both relative to the upper left.
/// The signed source span supplies either direction independently.
const SHADER: &str = r#"
@group(0) @binding(0) var image: texture_2d<f32>;
@group(0) @binding(1) var filtering: sampler;
@group(0) @binding(2) var<uniform> regions: array<vec4f,2>;

@vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let corners = array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3));
    return vec4f(corners[i],0,1);
}
@fragment fn fs(@builtin(position) p: vec4f) -> @location(0) vec4f {
    let t = (p.xy - regions[1].xy) / regions[1].zw;
    let src = regions[0].xy + t * regions[0].zw;
    return textureSampleLevel(image, filtering, src / vec2f(textureDimensions(image,0)), 0.0);
}
"#;

/// Immutable single-sample RGBA8 state. No application pipeline, bind group
/// or shader compiler callback participates in a trusted host transfer.
pub(super) struct Pipeline {
    /// Derived layout is private to this one pipeline.
    raw: wgpu::RenderPipeline,
    /// Two clamp-to-edge samplers, selected by the validated filter.
    samplers: [wgpu::Sampler; 2],
}
impl Pipeline {
    /// Resolve construction errors before retaining anything in the renderer.
    pub(super) fn new(core: &Core) -> Result<Self, String> {
        core.scoped(|| {
            let module = core.device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("neocogi.blit"),
                source: wgpu::ShaderSource::Wgsl(SHADER.into()),
            });
            let raw = core.device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some("neocogi.blit"),
                layout: None,
                vertex: wgpu::VertexState {
                    module: &module,
                    entry_point: Some("vs"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive: Default::default(),
                depth_stencil: None,
                multisample: Default::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some("fs"),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::TextureFormat::Rgba8Unorm.into())],
                }),
                multiview_mask: None,
                cache: None,
            });
            let samplers = [wgpu::FilterMode::Nearest, wgpu::FilterMode::Linear].map(|filter| {
                core.device.create_sampler(&wgpu::SamplerDescriptor {
                    mag_filter: filter,
                    min_filter: filter,
                    ..Default::default()
                })
            });
            Ok(Self { raw, samplers })
        })
    }

    /// Issue one draw inside the output's load or clear pass. The caller
    /// retains the source image through submission. The command buffer owns
    /// references to the bind group and the 32-byte transform uniform.
    pub(super) fn record(&self, core: &Core, pass: &mut wgpu::RenderPass<'_>, blit: &Blit<Image>) {
        let [x, y, right, bottom] = blit.source_edges();
        let d = blit.region.dst_rect;
        let mut bytes = [0u8; 32];
        for (dst, n) in bytes
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip([x, y, right - x, bottom - y, d.x, d.y, d.width, d.height])
        {
            dst.copy_from_slice(&(n as f32).to_le_bytes());
        }
        let buffer = core.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("neocogi.blit.regions"),
            size: 32,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::UNIFORM,
            mapped_at_creation: false,
        });
        core.queue.write_buffer(&buffer, 0, &bytes);
        let sampler = &self.samplers[usize::from(blit.region.filter == GpuFilter::Linear)];
        let group = core.device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("neocogi.blit.bindings"),
            layout: &self.raw.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&blit.source.view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: buffer.as_entire_binding(),
                },
            ],
        });
        pass.set_pipeline(&self.raw);
        pass.set_bind_group(0, &group, &[]);
        pass.set_scissor_rect(d.x as u32, d.y as u32, d.width as u32, d.height as u32);
        pass.draw(0..3, 0..1);
    }
}
