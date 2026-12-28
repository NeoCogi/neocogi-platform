//! Real generated calls validate attachment classes, limits and device ownership.
use super::*;
use neocogi_com_sdk::ComArc;
use crate::gpu::testing;

type Device = testing::TestDevice<testing::Backend>;

/// Each fixture has its own native identity and the actual portable compiler provider.
fn device() -> Device {
    testing::device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ))
}

/// Create an authentic target for each class through the generated host.
fn surface(device: &mut Device, kind: RenderSurfaceKind) -> Result<ComArc<IRenderSurfaceAbi>, NcStatus> {
    device
        .create_surface(match kind {
            RenderSurfaceKind::Framebuffer => RenderSurfaceDesc::Framebuffer,
            RenderSurfaceKind::Image => RenderSurfaceDesc::Image(Size { width: 4, height: 4 }),
            _ => return Err(NC_E_INVALID_ARG),
        })
        .into_result()
}
/// A shader result needs a depth attachment even when fixed-function depth
/// writes and comparisons are disabled. The color mask is independent.
#[test]
fn fragment_depth_requires_an_attachment_even_with_depth_writes_disabled() {
    let mut device = device();
    let source = crate::gpu::source::Bytes::source(
        br#"(module
          (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0)))
          (struct Out (c vec4 (location 0)) (z f32 (builtin frag_depth)))
          (fragment both () (returns Out) (return (Out (vec4 1.0) 0.25)))
          (fragment flat () (returns vec4 (location 0)) (return (vec4 1.0)))
          (fragment depth () (returns f32 (builtin frag_depth)) (return 0.25)))"#
            .to_vec(),
    );
    for kind in [RenderSurfaceKind::Image, RenderSurfaceKind::Framebuffer] {
        let target = surface(&mut device, kind).unwrap();
        let resources = target;
        let mut shader = |stage, name: &[u8]| {
            device
                .create_shader(stage, source.as_com_ref(), neocogi_com_sdk::NcCopyFromBufferOffset::new(0, name))
                .unwrap()
        };
        let vertex = shader(GpuShaderStage::Vertex, b"vs");
        let both = shader(GpuShaderStage::Fragment, b"both");
        let depth = shader(GpuShaderStage::Fragment, b"depth");
        let flat = shader(GpuShaderStage::Fragment, b"flat");
        let offset = Some(GpuDepthBias { factor: 1., units: 1. });
        for (fragment, color_write, bias) in [(&both, 15, None), (&depth, 0, None), (&flat, 15, offset)] {
            let description = crate::gpu::source::PipelineDesc {
                state: GpuPipelineInfo {
                    blend: if color_write == 0 {
                        GpuBlendState::no_color()
                    } else {
                        GpuBlendState::default()
                    },
                    depth: GpuDepthState { bias: bias.into(), ..Default::default() },
                    ..Default::default()
                },
                ..Default::default()
            }
            .source()
            .unwrap();
            let result = device
                .create_pipeline(resources.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                .into_result();
            if kind == RenderSurfaceKind::Image {
                assert!(matches!(result, Err(NC_E_INVALID_ARG)));
            } else {
                result.unwrap();
            }
        }
    }
}

/// Shaders may address more attachment families than the
/// host window and image targets expose. Reject before native creation.
#[test]
fn sparse_fragment_colors_require_matching_target_attachments() {
    let mut device = device();
    for kind in [RenderSurfaceKind::Image, RenderSurfaceKind::Framebuffer] {
        let target = surface(&mut device, kind).unwrap();
        let resources = target;
        let source = crate::gpu::source::Bytes::source(
            br#"(module
            (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0)))
            (fragment id () (returns u32 (location 0)) (return 7u))
            (fragment slot () (returns vec4 (location 1)) (return (vec4 1.0)))
            (fragment short () (returns vec2 (location 0)) (return (vec2 1.0)))
            (struct Out (a vec4 (location 0)) (b ivec4 (location 2)))
            (fragment both () (returns Out) (return (Out (vec4 1.0) (ivec4 -1)))))"#
                .to_vec(),
        );
        let vertex = device
            .create_shader(
                GpuShaderStage::Vertex,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap();
        for entry in [b"id".as_slice(), b"slot", b"short", b"both"] {
            let fragment = device
                .create_shader(
                    GpuShaderStage::Fragment,
                    source.as_com_ref(),
                    neocogi_com_sdk::NcCopyFromBufferOffset::new(0, entry),
                )
                .unwrap();
            let mut check = |desc: crate::gpu::source::PipelineDesc| {
                let source = desc.source().unwrap();
                device
                    .create_pipeline(resources.as_com_ref(), source.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
                    .into_result()
                    .err()
            };
            let desc = crate::gpu::source::PipelineDesc::default();
            if entry == b"slot" {
                // Location one is legal, but the default mask names zero.
                assert_eq!(check(desc), Some(NC_E_INVALID_ARG));
                let mut missing = crate::gpu::source::PipelineDesc::default();
                missing.state.blend.color_outputs = 2;
                missing.state.blend.color_write = 0;
                assert_eq!(check(missing), Some(NC_E_INVALID_ARG));
            } else if entry == b"both" {
                // Integer outputs are legal, but this target has no slot two.
                assert_eq!(check(desc), Some(NC_E_INVALID_ARG));
            } else {
                assert_eq!(check(desc), Some(RENDER_E_UNSUPPORTED));
            }
        }
    }
}

/// Mandatory capacities are positive. Optional queues may be disabled independently.
#[test]
fn device_budget_rejects_invalid_limits_and_round_trips_the_extremes() {
    let d = RenderBudget::default();
    for invalid in [
        RenderBudget { resources: 0, ..d },
        RenderBudget { resources: 65_537, ..d },
        RenderBudget {
            live_bytes: 0,
            feedback_bytes: 0,
            transfer_bytes: 0,
            ..d
        },
        RenderBudget { live_bytes: 1, ..d },
        RenderBudget { live_bytes: (1 << 30) + 1, ..d },
        RenderBudget { pending_bytes: 0, ..d },
        RenderBudget { pending_bytes: (64 << 20) + 1, ..d },
        RenderBudget { frame_draws: 0, ..d },
        RenderBudget { frame_elements: 0, ..d },
        RenderBudget { live_views: 0, ..d },
        RenderBudget { stack_depth: 0, ..d },
        RenderBudget { stack_depth: 65, ..d },
        RenderBudget { transfer_bytes: d.live_bytes + 1, ..d },
        RenderBudget { feedback_bytes: d.live_bytes + 1, ..d },
        RenderBudget { query_count: 65_537, ..d },
    ] {
        assert_eq!(
            Device::with_budget(testing::Core::new(), invalid).err(),
            Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
        );
    }
    for budget in [
        d,
        RenderBudget {
            live_bytes: 1,
            transfer_bytes: 0,
            feedback_bytes: 0,
            query_count: 0,
            ..d
        },
        RenderBudget {
            resources: 65_536,
            stack_depth: 64,
            query_count: 65_536,
            pending_bytes: 64 << 20,
            live_bytes: 1 << 30,
            transfer_bytes: 1 << 30,
            feedback_bytes: 1 << 30,
            ..d
        },
    ] {
        let device = Device::with_budget(testing::Core::new(), budget).unwrap();
        assert_eq!(device.render_budget().into_result().unwrap(), budget);
    }
}
