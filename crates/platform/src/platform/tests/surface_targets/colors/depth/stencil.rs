//! Independently clear, load and discard both aspects. Infer each
//! stencil byte from the pixels that pass a subsequent comparison.
use super::*;

fn select(host: &mut Device, storage: &Attachment, color: Option<&Attachment>, packed: bool) -> Surface {
    let row = |point| GpuAttachmentInfo { point, mip: 0, layer: 0 };
    let point = if packed {
        GpuAttachmentPoint::DepthStencil
    } else {
        GpuAttachmentPoint::Stencil
    };
    let mut attachments = vec![(row(point), storage.clone())];
    if let Some(color) = color {
        attachments.push((row(GpuAttachmentPoint::Color(0)), color.clone()));
    }
    let source = TargetDesc { attachments }.source().unwrap();
    host.query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_target(source.as_com_ref())
        .into_result()
        .unwrap()
}

/// A clear-only group can set the left nibble inside its clip without
/// receiving permission to compare stencil, sample images or draw.
fn masked(host: &mut Device, resources: &ComArc<IRenderResourcesAbi>) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    host.push_clip(view.as_com_mut(), Rect { width: 2, ..FULL }).into_result().unwrap();
    host.clear_stencil(view.as_com_mut(), 0x115, 0x10f).into_result().unwrap();
    host.clear_stencil(view.as_com_mut(), 0, 0x100).into_result().unwrap();
    host.pop(view.as_com_mut()).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let done = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    done
}

fn both(face: GpuStencilFace) -> GpuStencilState {
    GpuStencilState { front: face, back: face }
}
fn equal(reference: u32) -> Draw<'static> {
    Draw::Stencil(
        both(GpuStencilFace {
            compare: GpuCompare::Equal,
            reference,
            ..Default::default()
        }),
        GpuFrontFace::Ccw,
        GpuCompare::Always,
    )
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn stencil_masks_faces_and_packed_validity_reach_pixels() {
    let _session = native_session();
    let native = window();
    let mut device = native.device;
    let caps = device.capabilities().into_result().unwrap();
    let mut tested = false;
    for format in [F::Stencil8, F::Depth24Stencil8, F::Depth32FloatStencil8] {
        let packed = format != F::Stencil8;
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.format = format;
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
        let support = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(support.attachment));
        let export = packed && support.sampled != GpuSupport::Unsupported;
        if export {
            desc.texture.usage = desc.texture.usage | GpuTextureUsage::SAMPLED;
        }
        let storage = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result();
        if support.attachment == GpuSupport::Unsupported {
            assert_eq!(storage.err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        eprintln!("Stencil attachment {format:?}");
        tested = true;
        let storage = storage.unwrap();
        let color = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .create_attachment(GpuAttachmentDesc::color(EXTENT))
            .into_result()
            .unwrap();
        let only = select(&mut device, &storage, None, packed);
        let target = select(&mut device, &storage, Some(&color), packed);
        let info = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .target_info(target.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(info.stencil, ComOption::Some(GpuTargetFormat::Texture(format)));
        assert_eq!(info.depth, if packed { info.stencil } else { ComOption::None });
        let restricted = device
            .create_group(
                Default::default(),
                only.as_com_ref(),
                RenderGroupPermissions {
                    clear_stencil: true,
                    ..RenderGroupPermissions::none()
                },
            )
            .into_result()
            .unwrap();
        let group = device
            .create_group(
                Default::default(),
                target.as_com_ref(),
                RenderGroupPermissions {
                    read_stencil: true,
                    write_stencil: true,
                    read_depth: packed,
                    ..color_permissions()
                },
            )
            .into_result()
            .unwrap();
        let resources = group.resources().into_result().unwrap();
        let make = |colors, z, s, store_z, store_s| {
            let mut p = pass(colors, 0);
            if packed {
                p.depth = ComOption::Some(GpuDepthOps { load: z, store: store_z, clear: 0.25 });
            }
            p.stencil = ComOption::Some(GpuStencilOps { load: s, store: store_s, clear: 0x1a0 });
            p
        };
        use GpuLoad as L;
        use GpuStore as S;
        use GpuStencilOp as Op;
        let load = make(1, L::Load, L::Load, S::Store, S::Store);
        submit(&mut device, &target, load, vec![], RENDER_E_STATE);
        let clear = masked(&mut device, &restricted.resources().into_result().unwrap());
        submit(&mut device, &only, make(0, L::Clear, L::Clear, S::Store, S::Store), vec![clear], NC_OK);
        // Compare against A5 after the masked clear. Only the matching
        // fragment samples update the stencil using the front face.
        let mut state = both(GpuStencilFace {
            compare: GpuCompare::Equal,
            reference: 0xa5,
            pass: Op::IncrementWrap,
            ..Default::default()
        });
        state.back.pass = Op::DecrementWrap;
        let step = block(&mut device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
        submit(&mut device, &target, load, vec![step], NC_OK);
        let left = [GREEN, GREEN, RED, RED, GREEN, GREEN, RED, RED];
        assert_eq!(read(&mut device, &target, 0, NC_OK), left);
        state.front.reference = 0xa6;
        state.back.reference = 0xa6;
        let step = block(&mut device, &resources, Draw::Stencil(state, GpuFrontFace::Cw, GpuCompare::Always));
        submit(&mut device, &target, load, vec![step], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), left);
        let test = block(&mut device, &resources, equal(0xa5));
        submit(&mut device, &target, load, vec![test], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), left);
        if !packed {
            // Both operands become zero, even if a caller sets bits above
            // stencil precision. A zero write mask must not disable testing.
            for (compare, pass) in [
                (GpuCompare::Never, false),
                (GpuCompare::Less, false),
                (GpuCompare::Equal, true),
                (GpuCompare::LessEqual, true),
                (GpuCompare::Greater, false),
                (GpuCompare::NotEqual, false),
                (GpuCompare::GreaterEqual, true),
                (GpuCompare::Always, true),
            ] {
                let state = both(GpuStencilFace {
                    compare,
                    reference: 5,
                    read_mask: 0x100,
                    write_mask: 0x200,
                    ..Default::default()
                });
                let test = block(&mut device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
                submit(&mut device, &target, load, vec![test], NC_OK);
                assert_eq!(
                    read(&mut device, &target, 0, NC_OK),
                    [if pass { GREEN } else { RED }; 8],
                    "zero stencil masks with {compare:?}"
                );
            }
            // Saturation and wrapping disagree exactly at the endpoints.
            // A masked replace merges only the selected low bits.
            for (initial, op, mask, expected) in [
                (255, Op::IncrementClamp, 255, 255),
                (255, Op::IncrementWrap, 255, 0),
                (0, Op::DecrementClamp, 255, 0),
                (0, Op::DecrementWrap, 255, 255),
                (0x08, Op::Replace, 0x0f, 0x0f),
                (0x80, Op::Replace, 0x0f, 0x8f),
                (0x0f, Op::IncrementClamp, 0x0f, 0),
                (0x9c, Op::Keep, 255, 0x9c),
            ] {
                let mut p = load;
                p.stencil = ComOption::Some(GpuStencilOps {
                    load: L::Clear,
                    store: S::Store,
                    clear: initial,
                });
                let state = both(GpuStencilFace {
                    reference: 256,
                    write_mask: mask,
                    pass: op,
                    ..Default::default()
                });
                let step = block(&mut device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
                submit(&mut device, &target, p, vec![step], NC_OK);
                let test = block(&mut device, &resources, equal(expected));
                submit(&mut device, &target, load, vec![test], NC_OK);
                assert_eq!(read(&mut device, &target, 0, NC_OK), [GREEN; 8], "{op:?} from {initial} with mask {mask}");
            }
            continue;
        }
        // .75 fails Less against .25. Stencil success and failure select
        // depth-fail and fail respectively without any color writes.
        let tests = both(GpuStencilFace {
            compare: GpuCompare::Equal,
            reference: 0xa5,
            depth_fail: Op::Invert,
            fail: Op::Zero,
            ..Default::default()
        });
        let step = block(&mut device, &resources, Draw::Stencil(tests, GpuFrontFace::Ccw, GpuCompare::Less));
        submit(&mut device, &target, make(1, L::Load, L::Load, S::Discard, S::Store), vec![step], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), [RED; 8]);
        if export {
            assert_eq!(
                device
                    .query_mut::<IRenderTargetsAbi>()
                    .unwrap()
                    .completed_attachment(storage.as_com_ref())
                    .into_result()
                    .err(),
                Some(NC_E_NOT_FOUND)
            );
        }
        submit(&mut device, &target, load, vec![], RENDER_E_STATE);
        let test = block(&mut device, &resources, equal(0x5a));
        submit(&mut device, &target, make(1, L::Clear, L::Load, S::Store, S::Store), vec![test], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), left);
        let test = block(&mut device, &resources, equal(0));
        submit(&mut device, &target, make(1, L::Load, L::Load, S::Store, S::Discard), vec![test], NC_OK);
        assert_eq!(read(&mut device, &target, 0, NC_OK), [RED, RED, GREEN, GREEN, RED, RED, GREEN, GREEN]);
        submit(&mut device, &target, load, vec![], RENDER_E_STATE);
        submit(&mut device, &target, make(1, L::Load, L::DontCare, S::Store, S::Store), vec![], NC_OK);
        if export {
            let image = device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .completed_attachment(storage.as_com_ref())
                .into_result()
                .unwrap();
            let test = block(&mut device, &resources, Draw::Sample(&image));
            submit(&mut device, &target, load, vec![test], NC_OK);
            assert_eq!(read(&mut device, &target, 0, NC_OK), [[64, 64, 0, 255]; 8]);
        }
    }
    assert_eq!(
        caps.feature(GpuFeature::SeparateStencil).into_result().unwrap() != GpuSupport::Unsupported,
        tested
    );
    assert!(tested || cfg!(feature = "wgpu"));
}
