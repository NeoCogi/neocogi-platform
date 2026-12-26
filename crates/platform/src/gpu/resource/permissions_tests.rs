//! Real generated calls exercise independent permissions, selected targets and group lifetime.
use super::*;
use neocogi_com_sdk::ComArc;
use crate::gpu::{command::Command, target::SubmissionTarget, testing};

type Device = testing::TestDevice<testing::Backend>;

/// Each fixture has its own native identity and the actual portable compiler provider.
fn device() -> Device {
    testing::device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ))
}

/// Bounded full view, expressed in the same coordinates for the test's input and output.
fn root() -> RenderViewRoot {
    let bounds = Rect { x: 0, y: 0, width: 4, height: 4 };
    RenderViewRoot { local: bounds, target: bounds }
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
/// Hold the exclusive group controller while callers share only its resource factory.
fn group(
    device: &mut Device,
    target: ComArc<IRenderSurfaceAbi>,
    permissions: RenderGroupPermissions,
) -> (ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let owner = device
        .create_group(RenderGroupLimits::default(), target.as_com_ref(), permissions)
        .into_result()
        .unwrap();
    let resources = owner.resources().into_result().unwrap();
    (owner, resources)
}

/// Color and depth clears have independent permissions and rejected attempts reject their session.
#[test]
fn clear_permissions_are_independent_and_enforced_through_recording_calls() {
    let mut device = device();
    for (color, color_slots) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
        for depth in [false, true] {
            let target = surface(&mut device, RenderSurfaceKind::Framebuffer).unwrap();
            let (_owner, resources) = group(
                &mut device,
                target,
                RenderGroupPermissions {
                    color_slots,
                    clear_color: color,
                    clear_depth: depth,
                    ..RenderGroupPermissions::none()
                },
            );
            for test_depth in [false, true] {
                let mut frame = device.begin_frame().into_result().unwrap();
                let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();

                let result = if test_depth {
                    device.clear_depth(view.as_com_mut(), 0.5)
                } else {
                    device.clear_color(view.as_com_mut(), 0xff123456)
                };
                let allowed = if test_depth { depth } else { color && color_slots != 0 };
                assert_eq!(result.into_result(), if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) });
                if allowed {
                    device.end_view(view.as_com_mut()).into_result().unwrap();
                    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
                    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
                    assert_eq!(block.commands.len(), 1, "no implicit role-based clear is inserted");
                    device.end_frame(frame.as_com_mut()).into_result().unwrap();
                } else {
                    assert_eq!(device.view_state(frame.as_com_mut()).into_result().unwrap(), RenderViewState::Rejected);
                    assert_eq!(device.expire_view(frame.as_com_mut()), ComResult::Err(RENDER_E_PERMISSION));
                    device.abort_frame(frame.as_com_mut()).into_result().unwrap();
                }
            }
        }
    }
}

/// Explicit depth initialization is a creation option; target kind alone never enables it.
#[test]
fn depth_initialization_requires_clear_permission_and_a_depth_attachment() {
    let mut device = device();
    let framebuffer = surface(&mut device, RenderSurfaceKind::Framebuffer).unwrap();
    let image = surface(&mut device, RenderSurfaceKind::Image).unwrap();
    let initialize = RenderGroupPermissions {
        initialize_depth: true,
        ..RenderGroupPermissions::none()
    };
    assert!(matches!(
        device.create_group(Default::default(), framebuffer.as_com_ref(), initialize).into_result(),
        Err(NC_E_INVALID_ARG)
    ));
    let initialize = RenderGroupPermissions { clear_depth: true, ..initialize };
    assert!(matches!(
        device.create_group(Default::default(), image.as_com_ref(), initialize).into_result(),
        Err(NC_E_INVALID_ARG)
    ));
    let (_owner, resources) = group(&mut device, framebuffer, initialize);
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = device.take_block(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    assert!(matches!(block.commands.as_slice(), [Command::ClearDepth { depth: 1.0, clip, .. }] if *clip == root().target));
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
}

/// Disabling updates still allows initialized creation; a denied update publishes no new version.
#[test]
fn uploads_obey_permission_independently_of_creation_and_drawing() {
    let mut device = device();
    for writable in [false, true] {
        let target = surface(&mut device, RenderSurfaceKind::Framebuffer).unwrap();
        let (_owner, resources) = group(
            &mut device,
            target,
            RenderGroupPermissions {
                write_resources: writable,
                ..RenderGroupPermissions::none()
            },
        );
        let mut immutable = device
            .create_buffer(
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Static,
                },
                neocogi_com_sdk::ComOption::Some(crate::gpu::source::Bytes::source(vec![1, 2, 3, 4]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        assert_eq!(
            device.upload_buffer(immutable.as_com_mut(), neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
            neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
        );
        let mut linear = device
            .create_buffer(
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let mut texture = device
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic),
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let expected = if writable { Ok(()) } else { Err(RENDER_E_PERMISSION) };
        assert_eq!(crate::gpu::testing::write_buffer(&mut device, linear.as_com_mut(), 0, &[9; 4]), expected);
        assert_eq!(
            crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[9; 4]),
            expected
        );
        let bytes = device.buffer_snapshot(resources.as_com_ref(), linear.as_com_ref()).unwrap();
        assert_eq!(bytes.bytes().as_slice(), if writable { &[9; 4] } else { &[0; 4] });
        let pixels = device.texture_snapshot(resources.as_com_ref(), texture.as_com_ref()).unwrap();
        assert_eq!(pixels.pixels().unwrap(), if writable { &[9; 4] } else { &[0; 4] });
    }
}

/// Attachment writes, depth comparisons and resource updates are not represented by one role flag.
#[test]
fn pipeline_color_write_depth_write_and_depth_read_permissions_are_separate() {
    let mut device = device();
    let source = crate::gpu::source::Bytes::source(
        br#"(module
  (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#
            .to_vec(),
    );
    for permission in 0..16 {
        let permissions = RenderGroupPermissions {
            color_slots: (permission >> 3) & 1,
            write_color: permission & 1 != 0,
            write_depth: permission & 2 != 0,
            read_depth: permission & 4 != 0,
            ..RenderGroupPermissions::none()
        };
        let target = surface(&mut device, RenderSurfaceKind::Framebuffer).unwrap();
        let (_owner, resources) = group(&mut device, target, permissions);
        let vertex = device
            .create_shader(
                resources.as_com_ref(),
                GpuShaderStage::Vertex,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap();
        let fragment = device
            .create_shader(
                resources.as_com_ref(),
                GpuShaderStage::Fragment,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .unwrap();
        for requested in 0..8 {
            let description = crate::gpu::source::PipelineDesc {
                state: GpuPipelineInfo {
                    blend: GpuBlendState {
                        color_write: if requested & 1 != 0 { 15 } else { 0 },
                        ..Default::default()
                    },
                    depth: GpuDepthState {
                        write: requested & 2 != 0,
                        compare: if requested & 4 != 0 { GpuCompare::LessEqual } else { GpuCompare::Always },
                        ..Default::default()
                    },
                    ..GpuPipelineInfo::default()
                },
                ..crate::gpu::source::PipelineDesc::default()
            }
            .source()
            .unwrap();
            let pipeline = device.create_pipeline(resources.as_com_ref(), description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref());
            if requested & !permission == 0 && (requested & 1 == 0 || permissions.color_slots != 0) {
                assert!(pipeline.into_result().is_ok(), "permissions={permission}, requested={requested}");
            } else {
                assert!(
                    matches!(pipeline, neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)),
                    "permissions={permission}, requested={requested}"
                );
            }
        }
    }
}

/// Several groups may select one image, while another image or native device cannot substitute for it.
#[test]
fn target_identity_group_ownership_and_closure_are_independent() {
    let mut device = device();
    let image = surface(&mut device, RenderSurfaceKind::Image).unwrap();
    let other_image = surface(&mut device, RenderSurfaceKind::Image).unwrap();
    let (mut owner, resources) = group(&mut device, image.clone(), RenderGroupPermissions::none());
    let (_second, _resources) = group(&mut device, image.clone(), RenderGroupPermissions::none());
    let mut frame = device.begin_frame().into_result().unwrap();
    let mut view = device.begin_view(frame.as_com_mut(), root(), resources.as_com_ref()).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let owner_block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    let block = device.block_snapshot(owner_block.as_com_ref()).unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(block.admit(), Ok(()));
    assert_eq!(
        SubmissionTarget::Exact(&device.tables().surfaces.get(image.as_com_ref()).unwrap().target).check(block.target()),
        Ok(())
    );
    assert_eq!(
        SubmissionTarget::Exact(&device.tables().surfaces.get(other_image.as_com_ref()).unwrap().target).check(block.target()),
        Err(RENDER_E_OWNER)
    );
    assert_eq!(SubmissionTarget::Framebuffer.check(block.target()), Err(RENDER_E_OWNER));
    let mut foreign = testing::device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    assert!(matches!(
        foreign
            .create_group(Default::default(), image.as_com_ref(), RenderGroupPermissions::none())
            .into_result(),
        Err(RENDER_E_OWNER)
    ));
    owner.close().into_result().unwrap();
    assert_eq!(block.admit(), Err(neocogi_com_sdk::NC_E_DROPPED));
}

/// Existing native image import is explicitly delegated, regardless of which target was selected.
#[test]
fn image_import_permission_is_independent_of_target_and_resource_update_permission() {
    let mut device = device();
    let image = testing::Image::ordinary(device.core(), Size { width: 1, height: 1 }, 7);
    for kind in [RenderSurfaceKind::Framebuffer, RenderSurfaceKind::Image] {
        for allow in [false, true] {
            let target = surface(&mut device, kind).unwrap();
            let (_owner, resources) = group(
                &mut device,
                target,
                RenderGroupPermissions {
                    import_images: allow,
                    ..RenderGroupPermissions::none()
                },
            );
            let result = device.import_native(resources.as_com_ref(), image.clone());
            if allow {
                let imported = result.unwrap();
                assert!(device.texture_snapshot(resources.as_com_ref(), imported.as_com_ref()).is_ok());
            } else {
                assert!(matches!(result, Err(RENDER_E_PERMISSION)));
            }
        }
    }
}

/// Permission denial must precede foreign reads and preserve both resource versions and their quota charges.
#[test]
fn denied_upload_preserves_initialized_storage_and_logical_capacity() {
    let mut device = device();
    let target = surface(&mut device, RenderSurfaceKind::Framebuffer).unwrap();
    let (_owner, resources) = group(&mut device, target, RenderGroupPermissions::none());
    let mut linear = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Dynamic,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let mut texture = device
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let before = device.live_bytes(resources.as_com_ref()).unwrap();
    assert_eq!(
        device.upload_buffer(linear.as_com_mut(), neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(
        crate::gpu::testing::write_pixels(&mut device, texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[0; 4]),
        Err(RENDER_E_PERMISSION)
    );
    assert_eq!(device.live_bytes(resources.as_com_ref()).unwrap(), before);
    assert_eq!(
        device.buffer_snapshot(resources.as_com_ref(), linear.as_com_ref()).unwrap().bytes().as_slice(),
        &[0; 4]
    );
    assert_eq!(
        device.texture_snapshot(resources.as_com_ref(), texture.as_com_ref()).unwrap().pixels().unwrap(),
        &[0; 4]
    );
}

/// Attachment slots constrain the two independent color permissions. Future
/// optional rights must require explicit delegation on both default paths.
#[test]
fn additional_group_rights_and_resource_limits_are_bounded_at_creation() {
    use neocogi_com_sdk::NC_E_OUT_OF_RANGE;
    let mut device = device();
    let deny = RenderGroupPermissions::none();
    let ordinary = RenderGroupPermissions::default();
    assert_eq!((deny.color_slots, ordinary.color_slots), (0, 1));
    for p in [deny, ordinary] {
        assert!(!p.read_stencil && !p.write_stencil && !p.clear_stencil);
        assert!(!p.allow_queries && !p.allow_feedback && !p.allow_transfers);
    }
    let defaults = RenderGroupLimits::default();
    assert_eq!((defaults.query_count, defaults.feedback_bytes, defaults.transfer_bytes), (0, 0, 0));
    for kind in [RenderSurfaceKind::Framebuffer, RenderSurfaceKind::Image] {
        let target = surface(&mut device, kind).unwrap();
        for permissions in [
            RenderGroupPermissions { color_slots: 2, ..deny },
            RenderGroupPermissions { color_slots: 0x80, ..deny },
            RenderGroupPermissions { read_stencil: true, ..deny },
            RenderGroupPermissions { write_stencil: true, ..deny },
            RenderGroupPermissions { clear_stencil: true, ..deny },
        ] {
            assert!(matches!(
                device.create_group(defaults, target.as_com_ref(), permissions),
                ComResult::Err(NC_E_INVALID_ARG)
            ));
        }
        let maximum = RenderGroupLimits {
            query_count: 65_536,
            feedback_bytes: defaults.live_bytes,
            transfer_bytes: defaults.live_bytes,
            ..defaults
        };
        let _valid = device.create_group(maximum, target.as_com_ref(), deny).into_result().unwrap();
        for invalid in [
            RenderGroupLimits {
                query_count: maximum.query_count + 1,
                ..maximum
            },
            RenderGroupLimits {
                feedback_bytes: maximum.live_bytes + 1,
                ..maximum
            },
            RenderGroupLimits {
                transfer_bytes: maximum.live_bytes + 1,
                ..maximum
            },
        ] {
            assert!(matches!(
                device.create_group(invalid, target.as_com_ref(), deny),
                ComResult::Err(NC_E_OUT_OF_RANGE)
            ));
        }
    }
}

/// A shader result needs a depth attachment even when fixed-function depth
/// writes and comparisons are disabled. The color mask is independent.
#[cfg(feature = "extended-rendering")]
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
        let (_owner, resources) = group(
            &mut device,
            target,
            RenderGroupPermissions {
                color_slots: 1,
                write_color: true,
                ..RenderGroupPermissions::none()
            },
        );
        let mut shader = |stage, name: &[u8]| {
            device
                .create_shader(
                    resources.as_com_ref(),
                    stage,
                    source.as_com_ref(),
                    neocogi_com_sdk::NcCopyFromBufferOffset::new(0, name),
                )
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

/// Extended shaders may address more attachment families than the
/// host window and image targets expose. Reject before native creation.
#[cfg(feature = "extended-rendering")]
#[test]
fn sparse_fragment_colors_require_matching_target_attachments() {
    let mut device = device();
    for kind in [RenderSurfaceKind::Image, RenderSurfaceKind::Framebuffer] {
        let target = surface(&mut device, kind).unwrap();
        let (_owner, resources) = group(
            &mut device,
            target,
            RenderGroupPermissions {
                color_slots: 1,
                write_color: true,
                ..RenderGroupPermissions::none()
            },
        );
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
                resources.as_com_ref(),
                GpuShaderStage::Vertex,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap();
        for entry in [b"id".as_slice(), b"slot", b"short", b"both"] {
            let fragment = device
                .create_shader(
                    resources.as_com_ref(),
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
