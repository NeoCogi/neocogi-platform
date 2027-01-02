//! Independently clear, load and discard both aspects. Infer each
//! stencil byte from the pixels that pass a subsequent comparison.
use super::*;
mod feedback;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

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

/// A regional stencil clear can set the left nibble inside its clip without
/// receiving permission to compare stencil, sample images or draw.
fn masked(host: &mut Device, resources: &ComArc<IRenderSurfaceAbi>) -> ComBox<IRenderViewBlockAbi> {
    masks(host, resources, false)
}

/// Wgpu specializes the write mask. Keep references to the first
/// specialization in the prepared list until after cache eviction.
fn masks(host: &mut Device, resources: &ComArc<IRenderSurfaceAbi>, pressure: bool) -> ComBox<IRenderViewBlockAbi> {
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
        .into_result()
        .unwrap();
    host.push_clip(view.as_com_mut(), Rect { width: 2, ..FULL }).into_result().unwrap();
    if pressure {
        // Only the very first draw can set bit seven. The two repeated
        // keys must hit before and immediately after crossing 64.
        for mask in std::iter::once(0x80).chain(1..=63).chain([1, 64, 64]) {
            host.clear_stencil(view.as_com_mut(), 0xa0, mask).into_result().unwrap();
        }
    }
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
    let mut native = window();
    let device = &mut native.window.device;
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
        let pressure = cfg!(feature = "wgpu") && !tested;
        tested = true;
        let storage = storage.unwrap();
        let color = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .create_attachment(GpuAttachmentDesc::color(EXTENT))
            .into_result()
            .unwrap();
        let only = select(device, &storage, None, packed);
        let target = select(device, &storage, Some(&color), packed);
        let info = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .target_info(target.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(info.stencil, ComOption::Some(GpuTargetFormat::Texture(format)));
        assert_eq!(info.depth, if packed { info.stencil } else { ComOption::None });
        let restricted = only.clone();
        let resources = target.clone();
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
        submit(device, &target, load, vec![], RENDER_E_STATE);
        let clear = masks(device, &restricted, pressure);
        let mut init = make(0, L::Clear, L::Clear, S::Store, S::Store);
        if pressure && let ComOption::Some(op) = &mut init.stencil {
            op.clear = 0x20;
        }
        let (_, counts) = crate::gpu::testing::derived::measure(|| {
            submit(device, &only, init, vec![clear], NC_OK);
        });
        if pressure {
            assert_eq!(counts.max_clear_entries, 64);
            assert_eq!(counts.clear_builds + counts.clear_hits, 68);
            assert!((65..=66).contains(&counts.clear_builds));
        }
        // Compare against A5 after the masked clear. Only the matching
        // fragment samples update the stencil using the front face.
        let mut state = both(GpuStencilFace {
            compare: GpuCompare::Equal,
            reference: 0xa5,
            pass: Op::IncrementWrap,
            ..Default::default()
        });
        state.back.pass = Op::DecrementWrap;
        let step = block(device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
        submit(device, &target, load, vec![step], NC_OK);
        let left = [GREEN, GREEN, RED, RED, GREEN, GREEN, RED, RED];
        assert_eq!(read(device, &target, 0, NC_OK), left);
        state.front.reference = 0xa6;
        state.back.reference = 0xa6;
        let step = block(device, &resources, Draw::Stencil(state, GpuFrontFace::Cw, GpuCompare::Always));
        submit(device, &target, load, vec![step], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), left);
        let test = block(device, &resources, equal(0xa5));
        submit(device, &target, load, vec![test], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), left);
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
                let test = block(device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
                submit(device, &target, load, vec![test], NC_OK);
                assert_eq!(
                    read(device, &target, 0, NC_OK),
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
                let step = block(device, &resources, Draw::Stencil(state, GpuFrontFace::Ccw, GpuCompare::Always));
                submit(device, &target, p, vec![step], NC_OK);
                let test = block(device, &resources, equal(expected));
                submit(device, &target, load, vec![test], NC_OK);
                assert_eq!(read(device, &target, 0, NC_OK), [GREEN; 8], "{op:?} from {initial} with mask {mask}");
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
        let step = block(device, &resources, Draw::Stencil(tests, GpuFrontFace::Ccw, GpuCompare::Less));
        submit(device, &target, make(1, L::Load, L::Load, S::Discard, S::Store), vec![step], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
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
        submit(device, &target, load, vec![], RENDER_E_STATE);
        let test = block(device, &resources, equal(0x5a));
        submit(device, &target, make(1, L::Clear, L::Load, S::Store, S::Store), vec![test], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), left);
        let test = block(device, &resources, equal(0));
        submit(device, &target, make(1, L::Load, L::Load, S::Store, S::Discard), vec![test], NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), [RED, RED, GREEN, GREEN, RED, RED, GREEN, GREEN]);
        submit(device, &target, load, vec![], RENDER_E_STATE);
        submit(device, &target, make(1, L::Load, L::DontCare, S::Store, S::Store), vec![], NC_OK);
        if export {
            let image = device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .completed_attachment(storage.as_com_ref())
                .into_result()
                .unwrap();
            let test = block(device, &resources, Draw::Sample(&image));
            submit(device, &target, load, vec![test], NC_OK);
            assert_eq!(read(device, &target, 0, NC_OK), [[64, 64, 0, 255]; 8]);
        }
    }
    assert_eq!(
        caps.feature(GpuFeature::SeparateStencil).into_result().unwrap() != GpuSupport::Unsupported,
        tested
    );
    assert!(tested || cfg!(feature = "wgpu"));
}

/// A depth comparison and a stencil comparison independently identify
/// the two halves of the same packed image. Verify both after every copy.
fn inspect(device: &mut Device, target: &Surface, resources: &ComArc<IRenderSurfaceAbi>, pass: GpuPassInfo, left: [bool; 8]) {
    if matches!(pass.stencil, ComOption::Some(_)) {
        let test = block(device, resources, equal(0xa5));
        submit(device, target, pass, vec![test], NC_OK);
        assert_eq!(read(device, target, 0, NC_OK), left.map(|v| if v { GREEN } else { RED }));
    }
    if matches!(pass.depth, ComOption::Some(_)) {
        let test = block(device, resources, Draw::Test);
        submit(device, target, pass, vec![test], NC_OK);
        assert_eq!(read(device, target, 0, NC_OK), left.map(|v| if v { RED } else { GREEN }));
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn depth_stencil_blits_validate_and_preserve_both_planes() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let left = [true, true, false, false, true, true, false, false];
    for (format, point) in [
        (F::Depth16Unorm, GpuAttachmentPoint::Depth),
        (F::Depth24Unorm, GpuAttachmentPoint::Depth),
        (F::Depth32Float, GpuAttachmentPoint::Depth),
        (F::Stencil8, GpuAttachmentPoint::Stencil),
        (F::Depth24Stencil8, GpuAttachmentPoint::DepthStencil),
        (F::Depth32FloatStencil8, GpuAttachmentPoint::DepthStencil),
    ] {
        let support = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        if support.attachment == GpuSupport::Unsupported {
            continue;
        }
        eprintln!("Depth or stencil blit {format:?}");
        assert_eq!([support.blit_src, support.blit_dst], [support.attachment; 2]);
        let z = point != GpuAttachmentPoint::Stencil;
        let s = point != GpuAttachmentPoint::Depth;
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
        desc.texture.format = format;
        let mut make = |with_color| {
            let texture = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
            let color = if with_color {
                Some(
                    device
                        .query_mut::<IRenderTargetsAbi>()
                        .unwrap()
                        .create_attachment(GpuAttachmentDesc::color(EXTENT))
                        .into_result()
                        .unwrap(),
                )
            } else {
                None
            };
            if s {
                select(device, &texture, color.as_ref(), z)
            } else {
                select_depth(device, &texture, color.as_ref())
            }
        };
        let source = make(false);
        let dst = make(true);
        let from = source.clone();
        let to = dst.clone();
        let from = from.clone();
        let to = to.clone();
        let mut clear = pass(0, 0);
        let mut load = pass(1, 0);
        if z {
            clear.depth = ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Store,
                clear: 0.,
            });
            load.depth = ComOption::Some(GpuDepthOps {
                load: GpuLoad::Load,
                store: GpuStore::Store,
                clear: 0.,
            });
        }
        if s {
            clear.stencil = ComOption::Some(GpuStencilOps {
                load: GpuLoad::Clear,
                store: GpuStore::Store,
                clear: 0xa0,
            });
            load.stencil = ComOption::Some(GpuStencilOps {
                load: GpuLoad::Load,
                store: GpuStore::Store,
                clear: 0,
            });
        }
        let copy = GpuBlit {
            src: point,
            dst: point,
            src_rect: FULL,
            dst_rect: FULL,
            flip_x: false,
            flip_y: false,
            filter: GpuFilter::Nearest,
        };
        blit(device, &source, &dst, copy, NC_E_NOT_FOUND);
        let mut blocks = Vec::new();
        if z {
            blocks.push(block(device, &from, Draw::Prepass));
        }
        if s {
            blocks.push(masked(device, &from));
        }
        submit(device, &source, clear, blocks, NC_OK);
        blit(device, &source, &dst, copy, NC_OK);
        blit(device, &source, &dst, GpuBlit { filter: GpuFilter::Linear, ..copy }, NC_E_INVALID_ARG);
        blit(device, &dst, &dst, copy, NC_E_INVALID_ARG);
        blit(
            device,
            &source,
            &dst,
            GpuBlit {
                dst: GpuAttachmentPoint::Color(0),
                ..copy
            },
            NC_E_INVALID_ARG,
        );
        let wrong = if z { GpuAttachmentPoint::Stencil } else { GpuAttachmentPoint::Depth };
        blit(device, &source, &dst, GpuBlit { src: wrong, dst: wrong, ..copy }, NC_E_INVALID_ARG);
        blit(device, &source, &dst, GpuBlit { dst_rect: Rect { y: 1, ..FULL }, ..copy }, NC_E_OUT_OF_RANGE);
        inspect(device, &dst, &to, load, left);
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .blit_result(source.as_com_ref(), dst.as_com_ref(), GpuBlit { flip_x: true, flip_y: true, ..copy })
            .into_result()
            .unwrap();
        #[cfg(feature = "glow")]
        assert_eq!(work.status().into_result(), Ok(NC_OK.code()));
        if work.status().into_result() == Ok(RENDER_E_UNSUPPORTED.code()) {
            inspect(device, &dst, &to, load, left);
        } else {
            wait(device, &work, NC_OK);
            eprintln!("Regional depth or stencil blit {format:?}");
            inspect(device, &dst, &to, load, left.map(|v| !v));
            // Shrink to a single row, preserving the previous bottom half.
            let half = GpuBlit {
                dst_rect: Rect { height: 1, ..FULL },
                ..copy
            };
            blit(device, &source, &dst, half, NC_OK);
            inspect(device, &dst, &to, load, [true, true, false, false, false, false, true, true]);
            // A discarded bottom half must be initialized before any
            // part of the new image becomes readable.
            let mut discard = load;
            if let ComOption::Some(op) = &mut discard.depth {
                op.store = GpuStore::Discard;
            }
            if let ComOption::Some(op) = &mut discard.stencil {
                op.store = GpuStore::Discard;
            }
            submit(device, &dst, discard, vec![], NC_OK);
            blit(device, &source, &dst, half, NC_OK);
            inspect(device, &dst, &to, load, [true, true, false, false, false, false, false, false]);
            // Non-overlapping self copy must use the earlier version.
            let within = GpuBlit {
                src_rect: half.dst_rect,
                dst_rect: Rect { y: 1, ..half.dst_rect },
                ..copy
            };
            blit(device, &dst, &dst, within, NC_OK);
            inspect(device, &dst, &to, load, left);
        }
        if s && z {
            if let ComOption::Some(op) = &mut clear.stencil {
                op.store = GpuStore::Discard;
            }
            submit(device, &source, clear, vec![], NC_OK);
            blit(device, &source, &dst, copy, NC_E_NOT_FOUND);
            inspect(device, &dst, &to, load, left);
        }
    }
}

/// Native floating-point blits can round the last sample of a one-texel
/// region to the adjacent texel. Verify both ends and the vertical flip.
#[cfg(not(feature = "wgpu"))]
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn stencil_blit_uses_exact_large_pixel_centers() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let mut desc = GpuAttachmentDesc::color(Size { width: 8192, height: 2 });
    desc.texture.format = F::Stencil8;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    if device
        .capabilities()
        .into_result()
        .unwrap()
        .texture_support(desc.texture, 1)
        .into_result()
        .unwrap()
        == GpuSupport::Unsupported
    {
        return;
    }
    let mut make = |width, color: Option<&Attachment>| {
        let mut desc = desc;
        desc.texture.width = width;
        let storage = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
        select(device, &storage, color, false)
    };
    let seed = make(4, None);
    let source = make(4098, None);
    let dst = make(8192, None);
    let mut clear = pass(0, 0);
    clear.stencil = ComOption::Some(GpuStencilOps {
        load: GpuLoad::Clear,
        store: GpuStore::Store,
        clear: 0xa5,
    });
    submit(device, &seed, clear, vec![], NC_OK);
    let rect = |x, width| Rect { x, width, ..FULL };
    let point = GpuAttachmentPoint::Stencil;
    let place = GpuBlit {
        src: point,
        dst: point,
        src_rect: Rect { height: 1, ..rect(0, 1) },
        dst_rect: Rect { height: 1, ..rect(4096, 1) },
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .blit_result(seed.as_com_ref(), source.as_com_ref(), place)
        .into_result()
        .unwrap();
    if work.status().into_result() == Ok(RENDER_E_UNSUPPORTED.code()) {
        return;
    }
    wait(device, &work, NC_OK);
    let color = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_attachment(GpuAttachmentDesc::color(EXTENT))
        .into_result()
        .unwrap();
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.format = F::Stencil8;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let copy = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let target = select(device, &copy, Some(&color), false);
    let resources = target.clone();
    let mut load = pass(1, 0);
    load.stencil = ComOption::Some(GpuStencilOps {
        load: GpuLoad::Load,
        store: GpuStore::Store,
        clear: 0,
    });
    for flip_x in [false, true] {
        let stretch = GpuBlit {
            src_rect: rect(4096, 1),
            dst_rect: rect(0, 8192),
            flip_x,
            flip_y: true,
            ..place
        };
        blit(device, &source, &dst, stretch, NC_OK);
        for x in [if flip_x { 0 } else { 8191 }, if flip_x { 8191 } else { 0 }] {
            blit(
                device,
                &dst,
                &target,
                GpuBlit {
                    src_rect: rect(x, 1),
                    dst_rect: rect(0, 1),
                    ..place
                },
                NC_OK,
            );
            let test = block(device, &resources, equal(0xa5));
            submit(device, &target, load, vec![test], NC_OK);
            assert_eq!(
                read(device, &target, 0, NC_OK),
                [RED, RED, RED, RED, GREEN, RED, RED, RED],
                "x={x}, flip_x={flip_x}"
            );
        }
    }
}

/// A packed producer stores both components. Sampling only its depth must
/// produce the same pixels with and without the intermediate packed copy.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn packed_blit_preserves_stencil_and_publishes_depth_to_the_declared_consumer() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let format = GpuTextureFormat::Depth24Stencil8;
    let support = device
        .capabilities()
        .into_result()
        .unwrap()
        .format(format, GpuTextureDimension::D2, 1)
        .into_result()
        .unwrap();
    if support.attachment == GpuSupport::Unsupported || support.sampled == GpuSupport::Unsupported {
        return;
    }
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.format = format;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT | GpuTextureUsage::SAMPLED;
    let mut make = || device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let a = make();
    let b = make();
    let src = select(device, &a, None, true);
    let dst = select(device, &b, None, true);
    let colors = attachments(device);
    let output = super::super::select(device, &colors, 1);
    let make_pass = |mask, load, store| {
        let mut p = pass(mask, 0);
        p.depth = ComOption::Some(GpuDepthOps { load, store, clear: 0.25 });
        p.stencil = ComOption::Some(GpuStencilOps { load, store: GpuStore::Store, clear: 3 });
        p
    };
    let point = GpuAttachmentPoint::DepthStencil;
    let blit = GpuBlit {
        src: point,
        dst: point,
        src_rect: FULL,
        dst_rect: FULL,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    let mut consume = pass(1, 0);
    consume.block_count = 1;
    let mut discarded = device.create_batch().into_result().unwrap();
    let discard = make_pass(0, GpuLoad::Clear, GpuStore::Discard);
    device
        .add_pass(discarded.as_com_mut(), src.as_com_ref(), discard, RenderBlocks::Empty)
        .into_result()
        .unwrap();
    let invalid = stream(vec![block(device, &output, Draw::PassDepth(0, &a))]);
    assert_eq!(
        device
            .add_pass(discarded.as_com_mut(), output.as_com_ref(), consume, RenderBlocks::Stream(invalid.as_com_ref()))
            .into_result(),
        Err(RENDER_E_STATE)
    );
    drop((invalid, discarded));

    for (copy, storage, wrong) in [(false, &a, &b), (true, &b, &a)] {
        let mut batch = device.create_batch().into_result().unwrap();
        let write = make_pass(0, GpuLoad::Clear, GpuStore::Store);
        let mut index = device
            .add_pass(batch.as_com_mut(), src.as_com_ref(), write, RenderBlocks::Empty)
            .into_result()
            .unwrap();
        if copy {
            index = device
                .add_blit(batch.as_com_mut(), src.as_com_ref(), dst.as_com_ref(), blit)
                .into_result()
                .unwrap();
        }
        for (producer, binding, expected) in [
            (index + 1, storage, Err(RENDER_E_STATE)),
            (index, wrong, Err(RENDER_E_OWNER)),
            (index, storage, Ok(index + 1)),
        ] {
            let blocks = stream(vec![block(device, &output, Draw::PassDepth(producer, binding))]);
            assert_eq!(
                device
                    .add_pass(batch.as_com_mut(), output.as_com_ref(), consume, RenderBlocks::Stream(blocks.as_com_ref()))
                    .into_result(),
                expected
            );
        }
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        wait(device, &work, NC_OK);
        assert_eq!(read(device, &output, 0, NC_OK), [[64, 64, 0, 255]; 8]);
        let combined = select(device, storage, Some(&colors[0]), true);
        let test = block(device, &combined, equal(3));
        submit(device, &combined, make_pass(1, GpuLoad::Load, GpuStore::Store), vec![test], NC_OK);
        assert_eq!(read(device, &combined, 0, NC_OK), [GREEN; 8]);
    }
}
