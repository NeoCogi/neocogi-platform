//! Real generated calls exercise independent permissions, selected targets and group lifetime.
use super::*;
use crate::gpu::{
    command::Command,
    target::{SurfaceTarget, SubmissionTarget},
    testing,
};

type Device = GpuDevice<testing::Backend>;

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

/// Hold the exclusive group controller while callers share only its resource factory.
fn group(
    device: &Device,
    target: Rc<SurfaceTarget<testing::Backend>>,
    permissions: RenderGroupPermissions,
) -> (ComBox<IRenderResourceGroupAbi>, ComArc<IRenderResourcesAbi>) {
    let owner = device.create_group(RenderGroupLimits::default(), target, permissions).unwrap();
    let resources = owner.resources().into_result().unwrap();
    (owner, resources)
}

/// Color and depth clears have independent permissions and rejected attempts reject their session.
#[test]
fn clear_permissions_are_independent_and_enforced_through_recording_calls() {
    let device = device();
    for color in [false, true] {
        for depth in [false, true] {
            let target = device.surface_target(RenderSurfaceKind::Framebuffer).unwrap();
            let (_owner, resources) = group(
                &device,
                target,
                RenderGroupPermissions {
                    clear_color: color,
                    clear_depth: depth,
                    ..RenderGroupPermissions::none()
                },
            );
            for test_depth in [false, true] {
                let mut frame = device.broker().begin_frame().into_result().unwrap();
                let mut session = frame.begin_view(root(), resources.as_com_ref()).into_result().unwrap();
                let mut view = session.view().into_result().unwrap();
                let result = if test_depth { view.clear_depth(0.5) } else { view.clear_color(0xff123456) };
                let allowed = if test_depth { depth } else { color };
                assert_eq!(result.into_result(), if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) });
                if allowed {
                    view.finish().into_result().unwrap();
                    let owner = session.take_block().into_result().unwrap();
                    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
                    assert_eq!(block.commands.len(), 1, "no implicit role-based clear is inserted");
                    frame.finish().into_result().unwrap();
                } else {
                    assert_eq!(session.state().into_result().unwrap(), RenderViewState::Rejected);
                    session.expire().into_result().unwrap();
                    frame.finish().into_result().unwrap();
                }
            }
        }
    }
}

/// Explicit depth initialization is a creation option; target kind alone never enables it.
#[test]
fn depth_initialization_requires_clear_permission_and_a_depth_attachment() {
    let device = device();
    let framebuffer = device.surface_target(RenderSurfaceKind::Framebuffer).unwrap();
    let image = device.surface_target(RenderSurfaceKind::Image).unwrap();
    let initialize = RenderGroupPermissions {
        initialize_depth: true,
        ..RenderGroupPermissions::none()
    };
    assert!(matches!(
        device.create_group(Default::default(), framebuffer.clone(), initialize),
        Err(NC_E_INVALID_ARG)
    ));
    let initialize = RenderGroupPermissions { clear_depth: true, ..initialize };
    assert!(matches!(device.create_group(Default::default(), image, initialize), Err(NC_E_INVALID_ARG)));
    let (_owner, resources) = group(&device, framebuffer, initialize);
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), resources.as_com_ref()).into_result().unwrap();
    session.view().into_result().unwrap().finish().into_result().unwrap();
    let owner = session.take_block().into_result().unwrap();
    let block = device.block_snapshot(owner.as_com_ref()).unwrap();
    assert!(matches!(block.commands.as_slice(), [Command::ClearDepth { depth: 1.0, clip, .. }] if *clip == root().target));
    frame.finish().into_result().unwrap();
}

/// Disabling updates still allows initialized creation; a denied update publishes no new version.
#[test]
fn uploads_obey_permission_independently_of_creation_and_drawing() {
    let device = device();
    for writable in [false, true] {
        let target = device.surface_target(RenderSurfaceKind::Framebuffer).unwrap();
        let (_owner, resources) = group(
            &device,
            target,
            RenderGroupPermissions {
                write_resources: writable,
                ..RenderGroupPermissions::none()
            },
        );
        let mut immutable = resources
            .create_static_buffer(
                GpuBufferDesc::Vertex { byte_len: 4 },
                crate::gpu::source::Bytes::source(vec![1, 2, 3, 4]).as_com_ref(),
            )
            .into_result()
            .unwrap();
        assert_eq!(
            immutable.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
            neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
        );
        let mut linear = resources.create_dynamic_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
        let mut texture = resources
            .create_dynamic_buffer(GpuBufferDesc::Texture {
                size: Size { width: 1, height: 1 },
                format: GpuTextureFormat::Rgba8Unorm,
                mip_count: 1,
            })
            .into_result()
            .unwrap();
        let expected = if writable { Ok(()) } else { Err(RENDER_E_PERMISSION) };
        assert_eq!(crate::gpu::testing::write_buffer(linear.as_com_mut(), 0, &[9; 4]), expected);
        assert_eq!(
            crate::gpu::testing::write_pixels(texture.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[9; 4]),
            expected
        );
        let bytes = device.buffer_snapshot(resources.as_com_ref(), linear.as_com_ref()).unwrap();
        assert_eq!(bytes.bytes().as_slice(), if writable { &[9; 4] } else { &[0; 4] });
        let pixels = device.texture_snapshot(resources.as_com_ref(), texture.as_com_ref()).unwrap();
        assert_eq!(pixels.pixels().unwrap().as_slice(), if writable { &[9; 4] } else { &[0; 4] });
    }
}

/// Attachment writes, depth comparisons and resource updates are not represented by one role flag.
#[test]
fn pipeline_color_write_depth_write_and_depth_read_permissions_are_separate() {
    let device = device();
    let source = crate::gpu::source::Bytes::source(
        br#"(module
  (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#
            .to_vec(),
    );
    for permission in 0..8 {
        let permissions = RenderGroupPermissions {
            write_color: permission & 1 != 0,
            write_depth: permission & 2 != 0,
            read_depth: permission & 4 != 0,
            ..RenderGroupPermissions::none()
        };
        let target = device.surface_target(RenderSurfaceKind::Framebuffer).unwrap();
        let (_owner, resources) = group(&device, target, permissions);
        let vertex = resources
            .create_shader(
                GpuShaderStage::Vertex,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap();
        let fragment = resources
            .create_shader(
                GpuShaderStage::Fragment,
                source.as_com_ref(),
                neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .unwrap();
        for requested in 0..8 {
            let description = crate::gpu::source::PipelineDesc {
                state: GpuPipelineInfo {
                    color_write: if requested & 1 != 0 { 15 } else { 0 },
                    depth_write: requested & 2 != 0,
                    depth_compare: if requested & 4 != 0 { GpuCompare::LessEqual } else { GpuCompare::Always },
                    ..GpuPipelineInfo::default()
                },
                ..crate::gpu::source::PipelineDesc::default()
            }
            .source()
            .unwrap();
            let pipeline = resources.create_pipeline(description.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref());
            if requested & !permission == 0 {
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
    let device = device();
    let image = device.surface_target(RenderSurfaceKind::Image).unwrap();
    let other_image = device.surface_target(RenderSurfaceKind::Image).unwrap();
    let (mut owner, resources) = group(&device, image.clone(), RenderGroupPermissions::none());
    let (_second, _resources) = group(&device, image.clone(), RenderGroupPermissions::none());
    let mut frame = device.broker().begin_frame().into_result().unwrap();
    let mut session = frame.begin_view(root(), resources.as_com_ref()).into_result().unwrap();
    session.view().into_result().unwrap().finish().into_result().unwrap();
    let owner_block = session.take_block().into_result().unwrap();
    let block = device.block_snapshot(owner_block.as_com_ref()).unwrap();
    frame.finish().into_result().unwrap();
    assert_eq!(block.admit(), Ok(()));
    assert_eq!(SubmissionTarget::Exact(&image).check(block.target()), Ok(()));
    assert_eq!(SubmissionTarget::Exact(&other_image).check(block.target()), Err(RENDER_E_OWNER));
    assert_eq!(SubmissionTarget::Framebuffer.check(block.target()), Err(RENDER_E_OWNER));
    let foreign = testing::device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    assert!(matches!(
        foreign.create_group(Default::default(), image.clone(), RenderGroupPermissions::none()),
        Err(RENDER_E_OWNER)
    ));
    owner.close().into_result().unwrap();
    assert_eq!(block.admit(), Err(neocogi_com_sdk::NC_E_DROPPED));
}

/// Existing native image import is explicitly delegated, regardless of which target was selected.
#[test]
fn image_import_permission_is_independent_of_target_and_resource_update_permission() {
    let device = device();
    let image = testing::Image::ordinary(device.inner.core.clone(), Size { width: 1, height: 1 }, 7);
    for kind in [RenderSurfaceKind::Framebuffer, RenderSurfaceKind::Image] {
        for allow in [false, true] {
            let target = device.surface_target(kind).unwrap();
            let (_owner, resources) = group(
                &device,
                target,
                RenderGroupPermissions {
                    import_images: allow,
                    ..RenderGroupPermissions::none()
                },
            );
            let result = device.import_texture(resources.as_com_ref(), image.clone());
            if allow {
                let imported = result.unwrap();
                assert!(device.imported_texture_snapshot(resources.as_com_ref(), imported.as_com_ref()).is_ok());
            } else {
                assert!(matches!(result, Err(RENDER_E_PERMISSION)));
            }
        }
    }
}

/// Permission denial must precede foreign reads and preserve both resource versions and their quota charges.
#[test]
fn denied_upload_preserves_initialized_storage_and_logical_capacity() {
    let device = device();
    let target = device.surface_target(RenderSurfaceKind::Framebuffer).unwrap();
    let (_owner, resources) = group(&device, target, RenderGroupPermissions::none());
    let mut linear = resources.create_dynamic_buffer(GpuBufferDesc::Vertex { byte_len: 4 }).into_result().unwrap();
    let mut texture = resources
        .create_dynamic_buffer(GpuBufferDesc::Texture {
            size: Size { width: 1, height: 1 },
            format: GpuTextureFormat::Rgba8Unorm,
            mip_count: 1,
        })
        .into_result()
        .unwrap();
    let before = device.live_bytes(resources.as_com_ref()).unwrap();
    assert_eq!(
        linear.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(
        texture.upload(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[0; 4])),
        neocogi_com_sdk::ComResult::Err(RENDER_E_PERMISSION)
    );
    assert_eq!(device.live_bytes(resources.as_com_ref()).unwrap(), before);
    assert_eq!(
        device.buffer_snapshot(resources.as_com_ref(), linear.as_com_ref()).unwrap().bytes().as_slice(),
        &[0; 4]
    );
    assert_eq!(
        device
            .texture_snapshot(resources.as_com_ref(), texture.as_com_ref())
            .unwrap()
            .pixels()
            .unwrap()
            .as_slice(),
        &[0; 4]
    );
}
