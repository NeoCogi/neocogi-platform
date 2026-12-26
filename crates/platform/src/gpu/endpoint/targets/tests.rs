//! Target construction and pass validation through the exclusive COM projections.
use super::*;
use crate::{
    gpu::{endpoint::fixture::TestDevice, testing},
    render::source::TargetDesc,
};
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, NC_E_NOT_FOUND};

/// A non-square target makes extent checks sensitive to swapped axes.
const SIZE: Size = Size { width: 8, height: 4 };

/// Compare capability answers with host and delegated admission.
#[test]
fn attachment_usage_is_host_only_and_cannot_be_forged() {
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let mut other = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let desc = GpuAttachmentDesc::color(SIZE);
    let caps = device.encoder().capabilities().into_result().unwrap();
    let d = desc.texture;
    assert_eq!(caps.texture_support(d, 1).into_result(), Ok(GpuSupport::Native));
    assert_eq!(caps.format(d.format, d.dimension, 1).into_result().unwrap().attachment, GpuSupport::Native);
    assert_eq!(crate::gpu::resource::texture_bytes(d, false), Err(NC_E_INVALID_ARG));
    for (texture, samples, error) in [
        (d, 0, NC_E_INVALID_ARG),
        (d, 2, RENDER_E_UNSUPPORTED),
        (GpuTextureDesc { update: GpuBufferUpdate::Streamed, ..d }, 1, NC_E_INVALID_ARG),
        (GpuTextureDesc { usage: GpuTextureUsage::SAMPLED, ..d }, 1, NC_E_INVALID_ARG),
        (GpuTextureDesc { width: 0, ..d }, 1, NC_E_INVALID_ARG),
        (
            GpuTextureDesc {
                usage: d.usage | GpuTextureUsage::COPY_DST,
                ..d
            },
            1,
            RENDER_E_UNSUPPORTED,
        ),
    ] {
        assert_eq!(
            device.targets().create_attachment(GpuAttachmentDesc { texture, samples }).into_result().err(),
            Some(error)
        );
        if texture.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
            let expected = if error == RENDER_E_UNSUPPORTED {
                Ok(GpuSupport::Unsupported)
            } else {
                Err(error)
            };
            assert_eq!(caps.texture_support(texture, samples).into_result(), expected);
        }
    }
    let a = device.targets().create_attachment(desc).into_result().unwrap();
    let source = TargetDesc::color(a.clone()).source().unwrap();
    assert_eq!(other.targets().create_target(source.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
    assert_eq!(other.targets().completed_attachment(a.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
    assert_eq!(device.targets().completed_attachment(a.as_com_ref()).into_result().err(), Some(NC_E_NOT_FOUND));
    let private = device
        .targets()
        .create_attachment(GpuAttachmentDesc {
            texture: GpuTextureDesc {
                usage: GpuTextureUsage::RENDER_ATTACHMENT,
                ..d
            },
            samples: 1,
        })
        .into_result()
        .unwrap();
    assert_eq!(
        device.targets().completed_attachment(private.as_com_ref()).into_result().err(),
        Some(RENDER_E_PERMISSION)
    );
    let target = device.targets().create_target(source.as_com_ref()).into_result().unwrap();
    drop((source, a));
    assert_eq!(target.kind().into_result(), Ok(RenderSurfaceKind::Target));
    assert_eq!(device.resize(target.as_com_ref(), SIZE).into_result(), Err(NC_E_INVALID_ARG));
    assert_eq!(device.surface_size(target.as_com_ref()).into_result().unwrap().width, 8);
    assert_eq!(other.targets().target_info(target.as_com_ref()).into_result().err(), Some(RENDER_E_OWNER));
    let info = device.targets().target_info(target.as_com_ref()).into_result().unwrap();
    assert!(matches!(
        info.colors[0],
        ComOption::Some(GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Unorm))
    ));
    assert!(matches!(info.presentation, ComOption::None));
}

#[test]
fn target_selection_rejects_overlaps_dimensions_and_wrong_aspects() {
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let create = |device: &mut TestDevice<testing::Backend>, size| device.targets().create_attachment(GpuAttachmentDesc::color(size)).into_result().unwrap();
    let a = create(&mut device, SIZE);
    let b = create(&mut device, SIZE);
    let c = create(&mut device, Size { height: 1, ..SIZE });
    let first = GpuAttachmentInfo {
        point: GpuAttachmentPoint::Color(0),
        mip: 0,
        layer: 0,
    };
    let second = GpuAttachmentInfo {
        point: GpuAttachmentPoint::Color(1),
        ..first
    };
    let source = TargetDesc {
        attachments: vec![(second, b.clone()), (first, a.clone())],
    }
    .source()
    .unwrap();
    let target = device.targets().create_target(source.as_com_ref()).into_result().unwrap();
    let info = device.targets().target_info(target.as_com_ref()).into_result().unwrap();
    assert_eq!(info.colors[0], info.colors[1]);
    assert!(matches!(
        info.colors[0],
        ComOption::Some(GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Unorm))
    ));
    for (attachments, error) in [
        (vec![(first, a.clone()), (first, b.clone())], NC_E_INVALID_ARG),
        (vec![(first, a.clone()), (second, a.clone())], NC_E_INVALID_ARG),
        (vec![(first, a.clone()), (second, c)], NC_E_INVALID_ARG),
        (vec![(GpuAttachmentInfo { mip: 1, ..first }, a.clone())], NC_E_OUT_OF_RANGE),
        (vec![(GpuAttachmentInfo { layer: 1, ..first }, a.clone())], NC_E_OUT_OF_RANGE),
        (
            vec![(
                GpuAttachmentInfo {
                    point: GpuAttachmentPoint::Depth,
                    ..first
                },
                a.clone(),
            )],
            NC_E_INVALID_ARG,
        ),
        (
            vec![(
                GpuAttachmentInfo {
                    point: GpuAttachmentPoint::Color(4),
                    ..first
                },
                a,
            )],
            NC_E_INVALID_ARG,
        ),
    ] {
        let source = TargetDesc { attachments }.source().unwrap();
        assert_eq!(device.targets().create_target(source.as_com_ref()).into_result().err(), Some(error));
    }
}

/// Malformed pass metadata is rejected before any stream provider call.
#[test]
fn one_color_pass_checks_its_complete_envelope() {
    let info = attachment::color_info(SIZE);
    let valid = GpuPassInfo::color(SIZE, 77, 1, [-1., 0.25, 2., 0.]);
    let ColorPass { frame, init, stores, .. } = color_pass(valid, info, Images::<()>::default()).unwrap();
    assert_eq!(frame.clear(), [-1., 0.25, 2., 0.]);
    assert!(init[0].as_ref().unwrap().previous.is_none());
    assert_eq!(stores[0], GpuStore::Store);
    let ComOption::Some(color) = valid.colors[0] else { unreachable!() };
    let mut missing = valid;
    missing.colors[0] = ComOption::None;
    let mut extra = valid;
    extra.colors[1] = valid.colors[0];
    let with = |ops| {
        let mut pass = valid;
        pass.colors[0] = ComOption::Some(ops);
        pass
    };
    for pass in [
        missing,
        extra,
        GpuPassInfo { size: Size { width: 7, ..SIZE }, ..valid },
        GpuPassInfo {
            block_count: MAX_RENDER_BLOCKS + 1,
            ..valid
        },
        GpuPassInfo { invocation: 0, ..valid },
        GpuPassInfo {
            depth: ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Store,
                clear: 1.,
            }),
            ..valid
        },
        GpuPassInfo {
            stencil: ComOption::Some(GpuStencilOps {
                load: GpuLoad::Clear,
                store: GpuStore::Store,
                clear: 1,
            }),
            ..valid
        },
        with(GpuColorOps {
            clear: GpuClearColor::Sint([0; 4]),
            ..color
        }),
        with(GpuColorOps {
            clear: GpuClearColor::Float([f32::NAN; 4]),
            ..color
        }),
    ] {
        assert_eq!(color_pass(pass, info, Images::<()>::default()).err(), Some(NC_E_INVALID_ARG));
    }
    let dont_care = with(GpuColorOps { load: GpuLoad::DontCare, ..color });
    assert_eq!(color_pass(dont_care, info, Images::<()>::default()).unwrap().frame.clear(), [0.; 4]);
    let load = with(GpuColorOps { load: GpuLoad::Load, ..color });
    assert_eq!(color_pass(load, info, Images::<()>::default()).err(), Some(RENDER_E_STATE));
    let loaded = color_pass(load, info, [Some(Rc::new(())), None, None, None]).unwrap();
    assert!(loaded.init[0].as_ref().unwrap().previous.is_some());
}

/// Windows have no stored depth or color history across submissions.
#[test]
fn window_pass_requires_a_complete_presentable_frame() {
    let rgba = [0.001, 0.5, 2., -0.5];
    let valid = GpuPassInfo::window(SIZE, 8, 0, rgba);
    assert_eq!(window_pass(valid).unwrap().1.clear(), rgba);
    let ComOption::Some(depth) = valid.depth else { unreachable!() };
    let with = |d| GpuPassInfo { depth: ComOption::Some(d), ..valid };
    for clear in [0., 0.25, 1.] {
        assert_eq!(window_pass(with(GpuDepthOps { clear, ..depth })).unwrap().1.clear_depth(), clear);
    }
    for clear in [-0.1, 1.1, f32::INFINITY, f32::NAN] {
        assert_eq!(window_pass(with(GpuDepthOps { clear, ..depth })).err(), Some(NC_E_INVALID_ARG));
    }
    assert_eq!(
        window_pass(with(GpuDepthOps {
            load: GpuLoad::DontCare,
            clear: f32::NAN,
            ..depth
        }))
        .unwrap()
        .1
        .clear_depth(),
        1.
    );
    assert_eq!(window_pass(with(GpuDepthOps { load: GpuLoad::Load, ..depth })).err(), Some(RENDER_E_STATE));
    assert_eq!(window_pass(with(GpuDepthOps { store: GpuStore::Store, ..depth })).err(), Some(NC_E_INVALID_ARG));
    assert_eq!(window_pass(GpuPassInfo { depth: ComOption::None, ..valid }).err(), Some(NC_E_INVALID_ARG));
    let mut pass = valid;
    let ComOption::Some(color) = &mut pass.colors[0] else { unreachable!() };
    color.load = GpuLoad::Load;
    assert_eq!(window_pass(pass).err(), Some(RENDER_E_STATE));
    let ComOption::Some(color) = &mut pass.colors[0] else { unreachable!() };
    color.load = GpuLoad::DontCare;
    color.store = GpuStore::Discard;
    assert_eq!(window_pass(pass).err(), Some(NC_E_INVALID_ARG));
}

/// Integer clear lanes never wrap on narrow or packed storage. Values that
/// a chosen load operation ignores cannot invalidate an otherwise legal pass.
#[test]
fn integer_clears_reject_wrong_classes_and_out_of_range_components() {
    use GpuTextureFormat as F;
    use GpuClearColor as C;
    let ops = |clear| GpuColorOps {
        load: GpuLoad::Clear,
        store: GpuStore::Store,
        clear,
    };
    for (format, value) in [
        (F::R8Uint, C::Uint([256; 4])),
        (F::R16Sint, C::Sint([-32769; 4])),
        (F::Rgb10A2Uint, C::Uint([0, 0, 0, 4])),
    ] {
        assert_eq!(clear_color(format, ops(value)), Err(NC_E_OUT_OF_RANGE));
    }
    for (format, value) in [(F::R8Uint, C::Sint([1; 4])), (F::R16Sint, C::Float([1.; 4])), (F::R8Unorm, C::Uint([0; 4]))] {
        assert_eq!(clear_color(format, ops(value)), Err(NC_E_INVALID_ARG));
        assert!(clear_color(format, GpuColorOps { load: GpuLoad::DontCare, ..ops(value) }).is_ok());
    }
    let id = C::Uint([u32::MAX; 4]);
    assert_eq!(clear_color(F::R32Uint, ops(id)), Ok(id));
}

/// The public chain may fit while its expanded native import cannot.
/// The four-layer neighbor exactly fills a 64 MiB RGBA allocation.
#[test]
fn layered_exports_require_room_for_the_physical_upload() {
    let mut gpu = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let caps = gpu.encoder().capabilities().into_result().unwrap();
    let mut desc = GpuAttachmentDesc::color(Size { width: 2048, height: 2048 });
    desc.texture.format = GpuTextureFormat::Rgb8Unorm;
    desc.texture.dimension = GpuTextureDimension::D2Array;
    for usage in [
        GpuTextureUsage::SAMPLED,
        GpuTextureUsage::COPY_SRC,
        GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC,
    ] {
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT | usage;
        desc.texture.depth_or_layers = 5;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Err(NC_E_OUT_OF_RANGE));
        assert_eq!(gpu.targets().create_attachment(desc).into_result().err(), Some(NC_E_OUT_OF_RANGE));
        desc.texture.depth_or_layers = 4;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(GpuSupport::Emulated));
        gpu.targets().create_attachment(desc).into_result().unwrap();
    }
    // A private render target never needs a packed texture upload.
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    desc.texture.depth_or_layers = 5;
    assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(GpuSupport::Emulated));
    gpu.targets().create_attachment(desc).into_result().unwrap();
}

/// Depth renderability, aspect, extent and permissions must agree before preparation.
#[test]
fn depth_selection_and_pass_require_an_exact_match() {
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let mut desc = GpuAttachmentDesc::color(SIZE);
    desc.texture.format = GpuTextureFormat::Depth16Unorm;
    let d = desc.texture;
    let caps = device.encoder().capabilities().into_result().unwrap();
    for texture in [
        GpuTextureDesc {
            usage: d.usage | GpuTextureUsage::COPY_SRC,
            ..d
        },
        GpuTextureDesc { mip_count: 2, ..d },
        GpuTextureDesc {
            dimension: GpuTextureDimension::D2Array,
            depth_or_layers: 2,
            ..d
        },
    ] {
        assert_eq!(caps.texture_support(texture, 1).into_result(), Ok(GpuSupport::Unsupported));
        assert_eq!(
            device
                .targets()
                .create_attachment(GpuAttachmentDesc { texture, samples: 1 })
                .into_result()
                .err(),
            Some(RENDER_E_UNSUPPORTED)
        );
    }
    let a = device.targets().create_attachment(desc).into_result().unwrap();
    let b = device.targets().create_attachment(desc).into_result().unwrap();
    let c = device
        .targets()
        .create_attachment(GpuAttachmentDesc::color(Size { height: 1, ..SIZE }))
        .into_result()
        .unwrap();
    let depth = GpuAttachmentInfo {
        point: GpuAttachmentPoint::Depth,
        mip: 0,
        layer: 0,
    };
    let color = GpuAttachmentInfo {
        point: GpuAttachmentPoint::Color(0),
        ..depth
    };
    for attachments in [
        vec![(color, a.clone())],
        vec![(depth, a.clone()), (depth, b)],
        vec![(depth, a.clone()), (color, c)],
    ] {
        let source = TargetDesc { attachments }.source().unwrap();
        assert_eq!(device.targets().create_target(source.as_com_ref()).into_result().err(), Some(NC_E_INVALID_ARG));
    }
    let source = TargetDesc { attachments: vec![(depth, a)] }.source().unwrap();
    let surface = device.targets().create_target(source.as_com_ref()).into_result().unwrap();
    let resources = device.tables();
    let target = &resources.surfaces.get(surface.as_com_ref()).unwrap().target;
    assert!(target.has_depth());
    assert_eq!(target.color_mask(), 0);
    let permissions = RenderGroupPermissions {
        read_depth: true,
        write_depth: true,
        ..RenderGroupPermissions::none()
    };
    assert_eq!(target.validate(permissions), Ok(()));
    assert_eq!(target.validate(RenderGroupPermissions { color_slots: 1, ..permissions }), Err(NC_E_INVALID_ARG));
    assert_eq!(
        target.validate(RenderGroupPermissions { initialize_depth: true, ..permissions }),
        Err(NC_E_INVALID_ARG)
    );
    let selection = target.selection.as_ref().unwrap();
    let mut pass = GpuPassInfo::color(SIZE, 77, 0, [0.; 4]);
    pass.colors.fill(ComOption::None);
    let ops = GpuDepthOps {
        load: GpuLoad::Clear,
        store: GpuStore::Store,
        clear: 0.5,
    };
    assert_eq!(depth_pass(resources, selection, &mut pass).err(), Some(NC_E_INVALID_ARG));
    let check = |value| depth_pass(resources, selection, &mut GpuPassInfo { depth: ComOption::Some(value), ..pass });
    for clear in [f32::INFINITY, f32::NAN, -0.1, 1.1] {
        assert_eq!(check(GpuDepthOps { clear, ..ops }).err(), Some(NC_E_INVALID_ARG));
    }
    for clear in [0., 0.5, 1.] {
        assert_eq!(check(GpuDepthOps { clear, ..ops }).unwrap().0.unwrap().clear, clear);
    }
    assert_eq!(check(GpuDepthOps { load: GpuLoad::Load, ..ops }).err(), Some(RENDER_E_STATE));
    assert_eq!(check(GpuDepthOps { load: GpuLoad::DontCare, ..ops }).unwrap().0.unwrap().clear, 1.);
    assert!(color_pass::<()>(pass, selection.info, Default::default()).is_ok());
}

/// Packed images occupy both aspects. Standalone stencil is an
/// attachment-only allocation with an inaccessible physical depth plane.
#[test]
fn stencil_requires_the_right_aspect_and_clear_permission() {
    use GpuAttachmentPoint as Point;
    use GpuTextureFormat as F;
    let mut device = TestDevice::<testing::Backend>::new(testing::Core::new()).unwrap();
    let mut desc = GpuAttachmentDesc::color(SIZE);
    desc.texture.format = F::Stencil8;
    assert_eq!(device.targets().create_attachment(desc).into_result().err(), Some(RENDER_E_UNSUPPORTED));
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let stencil = device.targets().create_attachment(desc).into_result().unwrap();
    assert_eq!(
        device.targets().completed_attachment(stencil.as_com_ref()).into_result().err(),
        Some(RENDER_E_UNSUPPORTED)
    );
    desc.texture.format = F::Depth24Stencil8;
    let packed = device.targets().create_attachment(desc).into_result().unwrap();
    desc.texture.format = F::Depth16Unorm;
    let depth = device.targets().create_attachment(desc).into_result().unwrap();
    let row = |point| GpuAttachmentInfo { point, mip: 0, layer: 0 };
    for (attachments, expected) in [
        (vec![(row(Point::Depth), packed.clone())], NC_E_INVALID_ARG),
        (vec![(row(Point::Stencil), packed.clone())], NC_E_INVALID_ARG),
        (vec![(row(Point::DepthStencil), stencil.clone())], NC_E_INVALID_ARG),
        (
            vec![(row(Point::DepthStencil), packed.clone()), (row(Point::Stencil), stencil.clone())],
            NC_E_INVALID_ARG,
        ),
        (vec![(row(Point::Depth), depth), (row(Point::Stencil), stencil.clone())], RENDER_E_UNSUPPORTED),
    ] {
        let source = TargetDesc { attachments }.source().unwrap();
        assert_eq!(device.targets().create_target(source.as_com_ref()).into_result().err(), Some(expected));
    }
    for (point, attachment) in [(Point::Stencil, stencil), (Point::DepthStencil, packed)] {
        let source = TargetDesc {
            attachments: vec![(row(point), attachment)],
        }
        .source()
        .unwrap();
        let surface = device.targets().create_target(source.as_com_ref()).into_result().unwrap();
        let resources = device.tables();
        let target = &resources.surfaces.get(surface.as_com_ref()).unwrap().target;
        assert!(target.has_stencil());
        assert_eq!(target.has_depth(), point == Point::DepthStencil);
        let mut pass = GpuPassInfo::window(SIZE, 7, 0, [0.; 4]);
        if !target.has_depth() {
            pass.depth = ComOption::None;
        }
        assert_eq!(
            depth_pass(resources, target.selection.as_ref().unwrap(), &mut pass).err(),
            Some(NC_E_INVALID_ARG)
        );
        let controller = device
            .create_group(
                Default::default(),
                surface.as_com_ref(),
                RenderGroupPermissions {
                    write_stencil: true,
                    read_stencil: true,
                    ..RenderGroupPermissions::none()
                },
            )
            .into_result()
            .unwrap();
        let group = controller.resources().into_result().unwrap();
        let mut frame = device.begin_frame().into_result().unwrap();
        let rect = Rect { x: 0, y: 0, width: 4, height: 4 };
        let mut view = device
            .begin_view(frame.as_com_mut(), RenderViewRoot { local: rect, target: rect }, group.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(device.clear_stencil(view.as_com_mut(), 1, 255).into_result(), Err(RENDER_E_PERMISSION));
        assert_eq!(device.expire_view(frame.as_com_mut()).into_result(), Err(RENDER_E_PERMISSION));
        device.abort_frame(frame.as_com_mut()).into_result().unwrap();
    }
}
