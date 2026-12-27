//! Four-sample attachments are observable only through a color resolve.
use super::*;

type Device = ComBox<IRenderDeviceAbi>;
type Surface = ComArc<IRenderSurfaceAbi>;
type Attachment = ComArc<IRenderAttachmentAbi>;

const RESOLVE: GpuBlit = GpuBlit {
    src_rect: FULL,
    flip_x: false,
    flip_y: false,
    ..SCALED
};

fn desc(format: F) -> GpuAttachmentDesc {
    let mut d = GpuAttachmentDesc::color(EXTENT);
    d.texture.format = format;
    d.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    d.samples = 4;
    d
}

fn attachment(host: &mut Device, format: F) -> Attachment {
    host.query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_attachment(desc(format))
        .into_result()
        .unwrap()
}

fn select(host: &mut Device, attachments: &[(GpuAttachmentPoint, &Attachment)]) -> Result<Surface, NcStatus> {
    let source = TargetDesc {
        attachments: attachments
            .iter()
            .map(|&(point, image)| (GpuAttachmentInfo { point, mip: 0, layer: 0 }, image.clone()))
            .collect(),
    }
    .source()
    .unwrap();
    let mut targets = host.query_mut::<IRenderTargetsAbi>().unwrap();
    let target = targets.create_target(source.as_com_ref()).into_result()?;
    assert_eq!(targets.target_info(target.as_com_ref()).into_result().unwrap().samples, 4);
    Ok(target)
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn resolve_validates_formats_sample_counts_bounds_and_lifetime() {
    let _session = native_session();
    let mut native = window();
    let mut host = &mut native.window.device;
    let caps = host.capabilities().into_result().unwrap();
    let limits = caps.limits().into_result().unwrap();
    assert_eq!(limits.max_samples, 4);
    let no = GpuSupport::Unsupported;
    for feature in [GpuFeature::AlphaToCoverage, GpuFeature::Resolve] {
        assert_ne!(caps.feature(feature).into_result(), Ok(no));
    }
    let color = F::Rgba8Unorm;
    let row = caps.format(color, GpuTextureDimension::D2, 4).into_result().unwrap();
    assert_ne!(row.attachment, no);
    assert_ne!(row.blit_src, no);
    assert_eq!((row.blit_dst, row.sampled, row.copy_src, row.readback), (no, no, no, no));
    let d = desc(color);
    let mut invalid = [d, d, desc(F::R32Uint), d, d];
    invalid[0].texture.usage = d.texture.usage | GpuTextureUsage::SAMPLED;
    invalid[1].samples = 2;
    invalid[3].texture.mip_count = 2;
    invalid[4].texture.usage = d.texture.usage | GpuTextureUsage::COPY_SRC;
    for request in invalid {
        assert_eq!(caps.texture_support(request.texture, request.samples).into_result(), Ok(no));
        assert_eq!(
            host.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(request).into_result().err(),
            Some(RENDER_E_UNSUPPORTED)
        );
    }
    let ms = attachment(&mut host, color);
    assert_eq!(
        host.query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(ms.as_com_ref())
            .into_result()
            .err(),
        Some(RENDER_E_UNSUPPORTED)
    );
    let mut targets = host.query_mut::<IRenderTargetsAbi>().unwrap();
    let single = targets.create_attachment(GpuAttachmentDesc::color(EXTENT)).into_result().unwrap();
    let point = GpuAttachmentPoint::Color;
    if limits.max_color_targets > 1 {
        assert_eq!(select(&mut host, &[(point(0), &ms), (point(1), &single)]).err(), Some(NC_E_INVALID_ARG));
    }
    let src = select(&mut host, &[(point(0), &ms)]).unwrap();
    let dst = color_target(&mut host, color);
    submit(&mut host, &src, pass(1, 0), vec![], NC_OK);
    submit(&mut host, &src, pass(1, 1), vec![], RENDER_E_UNSUPPORTED);
    read(&mut host, &src, 0, RENDER_E_UNSUPPORTED);
    blit(&mut host, &src, &dst, RESOLVE, NC_OK);
    blit(&mut host, &dst, &src, RESOLVE, RENDER_E_UNSUPPORTED);
    for bad in [
        GpuBlit { filter: GpuFilter::Linear, ..RESOLVE },
        GpuBlit { flip_x: true, ..RESOLVE },
        GpuBlit { flip_y: true, ..RESOLVE },
        GpuBlit {
            src_rect: Rect { width: 2, ..FULL },
            ..RESOLVE
        },
    ] {
        blit(&mut host, &src, &dst, bad, NC_E_INVALID_ARG);
    }
    let other = color_target(&mut host, F::Rgba8Srgb);
    blit(&mut host, &src, &other, RESOLVE, NC_E_INVALID_ARG);
    let mut next = GpuPassInfo::color(EXTENT, 1, 0, [0., 1., 0., 1.]);
    submit(&mut host, &src, next, vec![], NC_OK);
    let left = Rect { width: 2, ..FULL };
    blit(
        &mut host,
        &src,
        &dst,
        GpuBlit {
            src_rect: left,
            dst_rect: left,
            ..RESOLVE
        },
        NC_OK,
    );
    if let ComOption::Some(op) = &mut next.colors[0] {
        op.store = GpuStore::Discard;
    }
    submit(&mut host, &src, next, vec![], NC_OK);
    blit(&mut host, &src, &dst, RESOLVE, neocogi_com_sdk::NC_E_NOT_FOUND);
    assert_eq!(read(&mut host, &dst, 0, NC_OK), [GREEN, GREEN, RED, RED].repeat(2));
}

const SHADER: &[u8] = br#"(module
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) 0.5 1.0)))
    (fragment solid () (returns vec4 (location 0)) (return (vec4 1.0)))
    (fragment transparent () (returns vec4 (location 0)) (return (vec4 1.0 1.0 1.0 0.0))))"#;

/// A white fullscreen triangle exposes the surviving sample count against black.
/// The optional clipped depth/stencil clears leave only the left half eligible.
fn masked(
    host: &mut Device,
    resources: &ComArc<IRenderResourcesAbi>,
    multisample: GpuMultisampleState,
    transparent: bool,
    packed: bool,
) -> Result<ComBox<IRenderViewBlockAbi>, NcStatus> {
    let source = Bytes::source(SHADER.to_vec());
    let mut shader = |stage, entry: &[u8]| {
        host.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, if transparent { b"transparent" } else { b"solid" });
    let mut desc = PipelineDesc::default();
    desc.state.multisample = multisample;
    if packed {
        desc.state.depth.compare = GpuCompare::Less;
        let face = GpuStencilFace {
            compare: GpuCompare::Equal,
            reference: 5,
            ..Default::default()
        };
        desc.state.stencil = ComOption::Some(GpuStencilState { front: face, back: face });
    }
    let pipeline = host
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()?;
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    if packed {
        host.push_clip(view.as_com_mut(), Rect { width: 2, ..FULL }).into_result().unwrap();
        host.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
        host.clear_stencil(view.as_com_mut(), 5, 15).into_result().unwrap();
        host.pop(view.as_com_mut()).into_result().unwrap();
    }
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    Ok(block)
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn coverage_inversion_alpha_and_clipped_depth_stencil_reach_resolved_pixels() {
    let _session = native_session();
    let mut native = window();
    let mut host = &mut native.window.device;
    let caps = host.capabilities().into_result().unwrap();
    let color = attachment(&mut host, F::Rgba8Unorm);
    let dst = color_target(&mut host, F::Rgba8Unorm);
    let state = |value, invert| GpuMultisampleState {
        coverage: ComOption::Some(GpuCoverage { value, invert }),
        ..Default::default()
    };
    let group = host
        .create_group(Default::default(), dst.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    assert_eq!(masked(&mut host, &resources, state(0.5, false), false, false).err(), Some(RENDER_E_UNSUPPORTED));
    for format in [None, Some(F::Depth24Stencil8), Some(F::Depth32FloatStencil8)] {
        let packed = format.is_some();
        let mut rows = vec![(GpuAttachmentPoint::Color(0), &color)];
        let depth;
        let mut pass = GpuPassInfo::color(EXTENT, 1, 0, [0., 0., 0., 1.]);
        let mut rights = color_permissions();
        if let Some(format) = format {
            if caps.texture_support(desc(format).texture, 4).into_result().unwrap() == GpuSupport::Unsupported {
                continue;
            }
            eprintln!("4x packed clear and coverage {format:?}");
            depth = attachment(&mut host, format);
            rows.push((GpuAttachmentPoint::DepthStencil, &depth));
            pass.depth = ComOption::Some(GpuDepthOps {
                load: GpuLoad::Clear,
                store: GpuStore::Discard,
                clear: 0.,
            });
            pass.stencil = ComOption::Some(GpuStencilOps {
                load: GpuLoad::Clear,
                store: GpuStore::Discard,
                clear: 0,
            });
            rights.read_depth = true;
            rights.clear_depth = true;
            rights.read_stencil = true;
            rights.clear_stencil = true;
        }
        let src = select(&mut host, &rows).unwrap();
        let group = host.create_group(Default::default(), src.as_com_ref(), rights).into_result().unwrap();
        let resources = group.resources().into_result().unwrap();
        assert_eq!(
            masked(&mut host, &resources, state(f32::NAN, false), false, packed).err(),
            Some(NC_E_INVALID_ARG)
        );
        if packed {
            let mut invalid = pass;
            if let ComOption::Some(ops) = &mut invalid.depth {
                ops.store = GpuStore::Store;
            }
            submit(&mut host, &src, invalid, vec![], RENDER_E_UNSUPPORTED);
        }
        let alpha = GpuMultisampleState {
            alpha_to_coverage: true,
            ..Default::default()
        };
        for (mask, transparent, expected) in [
            (state(0.5, false), false, 128u8),
            (state(0.25, true), false, 191),
            (state(-1., false), false, 0),
            (state(2., false), false, 255),
            (alpha, true, 0),
            (alpha, false, 255),
        ] {
            let block = masked(&mut host, &resources, mask, transparent, packed);
            if matches!(mask.coverage, ComOption::Some(_)) && caps.feature(GpuFeature::Coverage).into_result().unwrap() == GpuSupport::Unsupported {
                assert_eq!(block.err(), Some(RENDER_E_UNSUPPORTED));
                continue;
            }
            let block = block.unwrap();
            submit(&mut host, &src, pass, vec![block], NC_OK);
            blit(&mut host, &src, &dst, RESOLVE, NC_OK);
            for (i, pixel) in read(&mut host, &dst, 0, NC_OK).iter().enumerate() {
                let n = if !packed || i % 4 < 2 { expected } else { 0 };
                assert!(
                    pixel[..3].iter().all(|v| v.abs_diff(n) <= 1),
                    "coverage {mask:?}, transparent {transparent}, packed {packed}, pixel {i}: {pixel:?}, expected {n}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn sparse_multisample_draws_resolve_each_location_independently() {
    let _session = native_session();
    let mut native = window();
    let mut host = &mut native.window.device;
    if limit(&mut host) < 3 {
        return;
    }
    let a = attachment(&mut host, F::Rgba8Unorm);
    let b = attachment(&mut host, F::Rgba8Unorm);
    let src = select(&mut host, &[(GpuAttachmentPoint::Color(2), &b), (GpuAttachmentPoint::Color(0), &a)]).unwrap();
    let group = host
        .create_group(
            Default::default(),
            src.as_com_ref(),
            RenderGroupPermissions { color_slots: 5, ..color_permissions() },
        )
        .into_result()
        .unwrap();
    let block = draw(&mut host, &group.resources().into_result().unwrap(), true, NC_OK).unwrap();
    submit(&mut host, &src, pass(5, 0), vec![block], NC_OK);
    let dst = color_target(&mut host, F::Rgba8Unorm);
    for (slot, expected) in [(0, WHITE), (2, GREEN)] {
        blit(
            &mut host,
            &src,
            &dst,
            GpuBlit {
                src: GpuAttachmentPoint::Color(slot),
                ..RESOLVE
            },
            NC_OK,
        );
        assert_eq!(read(&mut host, &dst, 0, NC_OK), [expected; 8]);
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn every_advertised_multisample_format_can_clear_and_resolve_its_colors() {
    let _session = native_session();
    let mut native = window();
    let mut host = &mut native.window.device;
    let caps = host.capabilities().into_result().unwrap();
    let no = GpuSupport::Unsupported;
    for tag in 0..=F::Stencil8.0 {
        let format = GpuTextureFormat(tag);
        let info = format.info().unwrap();
        let row = caps.format(format, GpuTextureDimension::D2, 4).into_result().unwrap();
        if !info.color_renderable && !matches!(info.class, Class::Stencil | Class::Depth | Class::DepthStencil) {
            assert_eq!(row.attachment, no);
            continue;
        }
        assert_eq!(caps.texture_support(desc(format).texture, 4).into_result(), Ok(row.attachment), "{format:?}");
        if row.attachment == no {
            continue;
        }
        eprintln!("4x attachment {format:?}");
        let mut pass = pass(1, 0);
        let color = info.color_renderable;
        let point = match info.class {
            Class::Float => GpuAttachmentPoint::Color(0),
            Class::Depth => GpuAttachmentPoint::Depth,
            Class::Stencil => GpuAttachmentPoint::Stencil,
            Class::DepthStencil => GpuAttachmentPoint::DepthStencil,
            _ => panic!("integer multisampling is unavailable"),
        };
        assert_eq!(row.blit_src != no, color);
        if !color {
            pass.colors[0] = ComOption::None;
            if info.class != Class::Stencil {
                pass.depth = ComOption::Some(GpuDepthOps {
                    load: GpuLoad::Clear,
                    store: GpuStore::Discard,
                    clear: 0.5,
                });
            }
            if info.class != Class::Depth {
                pass.stencil = ComOption::Some(GpuStencilOps {
                    load: GpuLoad::Clear,
                    store: GpuStore::Discard,
                    clear: 5,
                });
            }
        }
        let storage = attachment(&mut host, format);
        let src = select(&mut host, &[(point, &storage)]).unwrap();
        submit(&mut host, &src, pass, vec![], NC_OK);
        if color {
            let dst = color_target(&mut host, format);
            blit(&mut host, &src, &dst, RESOLVE, NC_OK);
            let mut expected = vec![0; info.bytes as usize];
            let components = [1., 0., 0., 1.];
            encode_pixels(PixelSlice::F32(&components[..info.components as usize]), format, &mut expected).unwrap();
            check_texels(&mut host, &dst, 0, &expected);
        }
    }
}
