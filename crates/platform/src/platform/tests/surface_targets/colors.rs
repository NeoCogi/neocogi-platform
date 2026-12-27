//! Exercise real sparse framebuffers through the host COM interfaces.
use super::*;
mod depth;
mod exports;
mod feedback;
mod layers;
mod multisample;
use crate::gpu::source::TargetDesc;
use neocogi_com_sdk::{ComOption, NcOutputBuffer, NC_OK};

const EXTENT: Size = Size { width: 4, height: 2 };
const FULL: Rect = Rect { x: 0, y: 0, width: 4, height: 2 };
const RED: [u8; 4] = [255, 0, 0, 255];
const GREEN: [u8; 4] = [0, 255, 0, 255];
const BLUE: [u8; 4] = [0, 0, 255, 255];
const WHITE: [u8; 4] = [255; 4];
const COLORS: [[u8; 4]; 4] = [RED, GREEN, BLUE, WHITE];

/// One independent storage per logical location, reused through different targets.
fn attachments(device: &mut ComBox<IRenderDeviceAbi>) -> [ComArc<IRenderAttachmentAbi>; 4] {
    let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
    std::array::from_fn(|_| targets.create_attachment(GpuAttachmentDesc::color(EXTENT)).into_result().unwrap())
}

/// Supply rows in descending order so accidental packing is observable.
fn select(device: &mut ComBox<IRenderDeviceAbi>, colors: &[ComArc<IRenderAttachmentAbi>; 4], mask: u8) -> ComArc<IRenderSurfaceAbi> {
    let attachments = (0..4)
        .rev()
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| {
            (
                GpuAttachmentInfo {
                    point: GpuAttachmentPoint::Color(i),
                    mip: 0,
                    layer: 0,
                },
                colors[i as usize].clone(),
            )
        })
        .collect();
    let desc = TargetDesc { attachments }.source().unwrap();
    let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
    let surface = targets.create_target(desc.as_com_ref()).into_result().unwrap();
    let info = targets.target_info(surface.as_com_ref()).into_result().unwrap();
    for (i, slot) in info.colors.iter().enumerate() {
        assert_eq!(matches!(slot, ComOption::Some(GpuTargetFormat::Texture(_))), mask & (1 << i) != 0);
    }
    surface
}

/// Use different clears at each location and make a load explicit.
fn pass(mask: u8, load: u8) -> GpuPassInfo {
    let mut pass = GpuPassInfo::color(EXTENT, 1, 0, [0.; 4]);
    for (i, op) in pass.colors.iter_mut().enumerate() {
        *op = if mask & (1 << i) == 0 {
            ComOption::None
        } else {
            ComOption::Some(GpuColorOps {
                load: if load & (1 << i) == 0 { GpuLoad::Clear } else { GpuLoad::Load },
                clear: GpuClearColor::Float(COLORS[i].map(|b| f32::from(b) / 255.)),
                store: GpuStore::Store,
            })
        };
    }
    pass
}

/// Successful work must have a real queue position, rejected work cannot be polled.
fn wait(device: &mut ComBox<IRenderDeviceAbi>, work: &ComBox<IGpuSubmissionAbi>, expected: NcStatus) {
    if expected == NC_OK {
        check_outcome(work, "multiple color attachments").unwrap();
    }
    assert_eq!(work.status().into_result(), Ok(expected.code()));
    let mut completion = device.query_mut::<IRenderCompletionAbi>().unwrap();
    if expected == NC_OK {
        assert_eq!(completion.wait(work.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    } else {
        assert_eq!(completion.poll(work.as_com_ref()).into_result(), Err(RENDER_E_OWNER));
    }
}

/// Keep every submit independent of previous streams and public handles.
fn submit(
    device: &mut ComBox<IRenderDeviceAbi>,
    surface: &ComArc<IRenderSurfaceAbi>,
    mut pass: GpuPassInfo,
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
    expected: NcStatus,
) {
    pass.block_count = blocks.len() as u32;
    let blocks = stream(blocks);
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .submit_result(surface.as_com_ref(), pass, blocks.as_com_ref())
        .into_result()
        .unwrap();
    wait(device, &work, expected);
}

/// Read through the selected target, without remapping it through a second surface.
fn read(device: &mut ComBox<IRenderDeviceAbi>, surface: &ComArc<IRenderSurfaceAbi>, slot: u32, expected: NcStatus) -> Vec<[u8; 4]> {
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .read_pixels_result(
            surface.as_com_ref(),
            GpuAttachmentPoint::Color(slot),
            FULL,
            GpuImageLayout::tightly_packed(16, 2).unwrap(),
        )
        .into_result()
        .unwrap();
    wait(device, &work, expected);
    if expected != NC_OK {
        return Vec::new();
    }
    let mut out = NcOutputBuffer::new();
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(work.as_com_ref(), out.output(0, 32))
        .into_result()
        .unwrap();
    out.as_slice().as_chunks::<4>().0.to_vec()
}

/// A device may expose only one color if pipeline write masks cannot be independent.
fn limit(device: &mut ComBox<IRenderDeviceAbi>) -> u32 {
    let n = device.capabilities().into_result().unwrap().limits().into_result().unwrap().max_color_targets;
    assert!((1..=4).contains(&n));
    eprintln!("max_color_targets={n}");
    n
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn every_color_mask_preserves_location_order_and_independent_loads() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let colors = attachments(&mut device);
    let n = limit(&mut device);
    for mask in 1u8..(1 << n) {
        let surface = select(&mut device, &colors, mask);
        submit(&mut device, &surface, pass(mask, 0), vec![], NC_OK);
        for (slot, color) in COLORS.iter().enumerate() {
            if mask & (1 << slot) == 0 {
                read(&mut device, &surface, slot as u32, NC_E_INVALID_ARG);
            } else {
                assert_eq!(read(&mut device, &surface, slot as u32, NC_OK), [*color; 8]);
            }
        }
        let mut mixed = pass(mask, 0b1010);
        for (i, op) in mixed.colors.iter_mut().enumerate() {
            if let ComOption::Some(op) = op
                && i % 2 == 0
            {
                op.load = GpuLoad::DontCare;
            }
        }
        submit(&mut device, &surface, mixed, vec![], NC_OK);
        for (slot, color) in COLORS.iter().enumerate() {
            if mask & (1 << slot) != 0 {
                let expected = if slot % 2 == 0 { [0; 4] } else { *color };
                assert_eq!(read(&mut device, &surface, slot as u32, NC_OK), [expected; 8]);
            }
        }
    }
}

const SOURCE: &[u8] = br#"(module
    (struct Out (right vec4 (location 2)) (left vec4 (location 0)))
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) 0.5 1.0)))
    (fragment both () (returns Out)
        (return (Out (vec4 0.0 1.0 0.0 1.0) (vec4 1.0))))
    (fragment one () (returns vec4 (location 2))
        (return (vec4 1.0 0.0 0.0 1.0))))"#;

/// Record one shader that writes both colors or only location two. An
/// inconsistent mask and a restricted group's pipeline must fail at creation.
fn draw(host: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, both: bool, expected: NcStatus) -> Option<ComBox<IRenderViewBlockAbi>> {
    let source = Bytes::source(SOURCE.to_vec());
    let mut shader = |stage, entry: &[u8]| {
        host.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, if both { b"both" } else { b"one" });
    let mask = if both { 5 } else { 4 };
    let mut pipeline = |color_outputs| {
        let desc = PipelineDesc {
            state: GpuPipelineInfo {
                blend: GpuBlendState { color_outputs, ..Default::default() },
                ..Default::default()
            },
            ..PipelineDesc::default()
        }
        .source()
        .unwrap();
        host.create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
    };
    if expected != NC_OK {
        assert_eq!(pipeline(mask).err(), Some(expected));
        return None;
    }
    assert_eq!(pipeline(1).err(), Some(NC_E_INVALID_ARG));
    let pipeline = pipeline(mask).unwrap();
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    Some(block)
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn sparse_shader_draws_and_regional_clears_preserve_other_locations() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    if limit(&mut device) < 3 {
        return;
    }
    let colors = attachments(&mut device);
    let surface = select(&mut device, &colors, 5);
    let mut group = |color_slots| {
        device
            .create_group(
                Default::default(),
                surface.as_com_ref(),
                RenderGroupPermissions { color_slots, ..color_permissions() },
            )
            .into_result()
    };
    assert_eq!(group(7).err(), Some(NC_E_INVALID_ARG));
    let limited = group(1).unwrap();
    let full = group(5).unwrap();
    draw(&mut device, &limited.resources().into_result().unwrap(), true, RENDER_E_PERMISSION);
    let resources = full.resources().into_result().unwrap();
    let both = draw(&mut device, &resources, true, NC_OK).unwrap();
    submit(&mut device, &surface, pass(5, 0), vec![both], NC_OK);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [WHITE; 8]);
    assert_eq!(read(&mut device, &surface, 2, NC_OK), [GREEN; 8]);
    let second = draw(&mut device, &resources, false, NC_OK).unwrap();
    let clear = clear_block(&mut device, &resources, Rect { width: 2, ..FULL }, u32::from_le_bytes(BLUE));
    submit(&mut device, &surface, pass(5, 5), vec![second, clear], NC_OK);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [BLUE, BLUE, WHITE, WHITE, BLUE, BLUE, WHITE, WHITE]);
    assert_eq!(read(&mut device, &surface, 2, NC_OK), [RED; 8]);

    // The source and destination select different locations on the same target.
    let blit = GpuBlit {
        src: GpuAttachmentPoint::Color(2),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: FULL,
        dst_rect: FULL,
        filter: GpuFilter::Nearest,
        flip_x: false,
        flip_y: false,
    };
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .blit_result(surface.as_com_ref(), surface.as_com_ref(), blit)
        .into_result()
        .unwrap();
    wait(&mut device, &work, NC_OK);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [RED; 8]);
    let work = device.blit_window_result(surface.as_com_ref(), blit).into_result().unwrap();
    wait(&mut device, &work, NC_OK);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn a_busy_last_color_or_discard_never_partially_advances_a_pass() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    if limit(&mut device) < 4 {
        return;
    }
    let colors = attachments(&mut device);
    let surface = select(&mut device, &colors, 9);
    let mut held = Vec::new();
    for _ in 0..3 {
        submit(&mut device, &surface, pass(9, 0), vec![], NC_OK);
        held.push(
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .completed_attachment(colors[3].as_com_ref())
                .into_result()
                .unwrap(),
        );
    }
    let mut update = pass(9, 0);
    let ComOption::Some(first) = &mut update.colors[0] else { unreachable!() };
    first.clear = GpuClearColor::Float([0., 1., 0., 1.]);
    let ComOption::Some(last) = &mut update.colors[3] else { unreachable!() };
    last.store = GpuStore::Discard;
    submit(&mut device, &surface, update, vec![], RENDER_E_BUSY);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [RED; 8]);
    assert_eq!(read(&mut device, &surface, 3, NC_OK), [WHITE; 8]);
    held.remove(0);
    submit(&mut device, &surface, update, vec![], NC_OK);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [GREEN; 8]);
    read(&mut device, &surface, 3, neocogi_com_sdk::NC_E_NOT_FOUND);
    submit(&mut device, &surface, pass(9, 8), vec![], RENDER_E_STATE);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [GREEN; 8]);
}

use crate::render::abi::{encode_pixels, PixelSlice, GpuTextureClass as Class, GpuTextureFormat as F};

/// Request a nontrivially pitched rectangle and check both the data and all
/// padding bytes. The copy should not expose native component padding.
fn check_texels(device: &mut ComBox<IRenderDeviceAbi>, surface: &ComArc<IRenderSurfaceAbi>, slot: u32, expected: &[u8]) {
    let row = expected.repeat(3);
    let pitch = row.len() + 5;
    let rect = Rect { x: 1, width: 3, ..FULL };
    let layout = GpuImageLayout {
        offset: 3,
        row_bytes: pitch as u64,
        slice_bytes: 2 * pitch as u64,
    };
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .read_pixels_result(surface.as_com_ref(), GpuAttachmentPoint::Color(slot), rect, layout)
        .into_result()
        .unwrap();
    wait(device, &work, NC_OK);
    let mut expected = vec![0u8; 3];
    expected.extend_from_slice(&row);
    expected.extend_from_slice(&[0u8; 5]);
    expected.extend_from_slice(&row);
    let mut out = NcOutputBuffer::new();
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(work.as_com_ref(), out.output(0, expected.len()))
        .into_result()
        .unwrap();
    assert_eq!(out.as_slice(), expected);
}

/// Exercise every declared color format, including unsupported combinations.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn color_formats_preserve_clear_load_and_export_bytes() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let mut count = 0;
    for tag in 0..=F::Stencil8.0 {
        let format = GpuTextureFormat(tag);
        let info = format.info().unwrap();
        if !info.color_renderable {
            continue;
        }
        let support = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.format = format;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(support.attachment));
        let result = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result();
        if support.attachment == GpuSupport::Unsupported {
            assert_eq!(result.err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        eprintln!("renderable color {format:?}");
        count += 1;
        assert_eq!(support.blend == GpuSupport::Native, info.class == Class::Float);
        let color = result.unwrap();
        let source = TargetDesc::color(color.clone()).source().unwrap();
        let surface = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .create_target(source.as_com_ref())
            .into_result()
            .unwrap();
        let group = device
            .create_group(Default::default(), surface.as_com_ref(), color_permissions())
            .into_result()
            .unwrap();
        let mut first = pass(1, 0);
        let ComOption::Some(op) = &mut first.colors[0] else { unreachable!() };
        let mut pixel = vec![0; info.bytes as usize];
        let n = info.components as usize;
        // A pass through f32 would change these 32-bit integers.
        let wide = info.bytes == 4 * info.components;
        let sint = if wide {
            [-0x0100_0001, i32::MAX, i32::MIN, 0x1234_5678]
        } else {
            [-17, 6, -3, 1]
        };
        let uint = if wide {
            [0x0100_0001, u32::MAX, 0x89ab_cdef, 0x1234_5678]
        } else {
            [71, 3, 62, 1]
        };
        let unorm = [1., 0., 1., 1.];
        let (clear, lanes) = match info.class {
            Class::Sint => (GpuClearColor::Sint(sint), PixelSlice::I32(&sint[..n])),
            Class::Uint => (GpuClearColor::Uint(uint), PixelSlice::U32(&uint[..n])),
            _ => (GpuClearColor::Float(unorm), PixelSlice::F32(&unorm[..n])),
        };
        op.clear = clear;
        encode_pixels(lanes, format, &mut pixel).unwrap();
        submit(&mut device, &surface, first, vec![], NC_OK);
        check_texels(&mut device, &surface, 0, &pixel);
        submit(&mut device, &surface, pass(1, 1), vec![], NC_OK);
        check_texels(&mut device, &surface, 0, &pixel);
        let (export, meta) = {
            let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
            let image = targets.completed_attachment(color.as_com_ref()).into_result().unwrap();
            let meta = targets.image_info(image.as_com_ref()).into_result().unwrap();
            (image, meta)
        };
        assert_eq!(meta.format, format);
        let imported = device
            .import_texture(group.resources().into_result().unwrap().as_com_ref(), export.as_com_ref())
            .unwrap();
        assert_eq!(device.texture_info(imported.as_com_ref()).into_result(), Ok(meta));
        let dest = color_target(&mut device, format);
        let can_blit = support.blit_src != GpuSupport::Unsupported && support.blit_dst != GpuSupport::Unsupported;
        let expected = if can_blit { NC_OK } else { RENDER_E_UNSUPPORTED };
        blit(&mut device, &surface, &dest, SCALED, expected);
        if can_blit {
            check_texels(&mut device, &dest, 0, &pixel);
            if info.class != Class::Float {
                blit(&mut device, &surface, &dest, GpuBlit { filter: GpuFilter::Linear, ..SCALED }, NC_E_INVALID_ARG);
                check_texels(&mut device, &dest, 0, &pixel);
            }
        }
    }
    eprintln!("tested {count} renderable color formats");
    assert!(count > 0);
}

const PICKING: &[u8] = br#"(module
    (struct Out (color vec4 (location 0)) (id u32 (location 2)) (value i32 (location 3)))
    (texture_u32 previous fragment 0)
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) 0.5 1.0)))
    (fragment pick () (returns Out)
        (return (Out (vec4 0.0 1.0 0.0 0.0) 2864434397u -123)))
    (fragment copy () (returns u32 (location 2))
        (return (. (load previous (ivec2 0) 0) x))))"#;

/// Draw with additive blending on the normalized color and integer outputs
/// that must bypass blending. A second program samples the old immutable ID.
fn picking_block(
    host: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    previous: Option<&ComArc<ITextureAbi>>,
) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(PICKING.to_vec());
    let mut shader = |stage, entry: &[u8]| {
        host.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, if previous.is_some() { b"copy" } else { b"pick" });
    let mut desc = PipelineDesc::default();
    if previous.is_some() {
        desc.bindings.push(GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType {
                dimension: GpuTextureDimension::D2,
                sample: GpuSampleType::Uint,
            }),
        });
        desc.state.blend.color_outputs = 4;
    } else {
        let add = GpuBlendEquation::Add {
            src: GpuBlendFactor::One,
            dst: GpuBlendFactor::One,
        };
        desc.state.blend = GpuBlendState {
            color_outputs: 13,
            ..GpuBlendState::equations(add, add)
        };
    }
    let desc = desc.source().unwrap();
    let pipeline = host
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let input = previous.map(|image| {
        let imported = host.import_texture(resources.as_com_ref(), image.as_com_ref()).unwrap();
        let sampler = host.create_sampler(resources.as_com_ref(), Default::default()).into_result().unwrap();
        (imported, sampler)
    });
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    // Bindings are weak until draw snapshots both live resources.
    if let Some((image, sampler)) = &input {
        host.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            image.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
    }
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn mixed_colors_blend_only_the_normalized_result_and_reuse_an_integer_snapshot() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    if limit(&mut device) < 4 || caps.feature(GpuFeature::MixedAttachmentBlend).into_result().unwrap() == GpuSupport::Unsupported {
        return;
    }
    if [F::R32Uint, F::R16Sint]
        .into_iter()
        .any(|format| caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap().attachment == GpuSupport::Unsupported)
    {
        return;
    }
    let mut colors = attachments(&mut device);
    for (index, format) in [(2, F::R32Uint), (3, F::R16Sint)] {
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.format = format;
        colors[index] = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    }
    let surface = select(&mut device, &colors, 13);
    let group = device
        .create_group(
            Default::default(),
            surface.as_com_ref(),
            RenderGroupPermissions { color_slots: 13, ..color_permissions() },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    // A floating shader may not write an integer target.
    draw(&mut device, &resources, true, RENDER_E_UNSUPPORTED);
    let block = picking_block(&mut device, &resources, None);
    let mut first = pass(13, 0);
    submit(&mut device, &surface, first, vec![], NC_E_INVALID_ARG);
    let ComOption::Some(id) = &mut first.colors[2] else { unreachable!() };
    id.clear = GpuClearColor::Uint([17; 4]);
    let ComOption::Some(value) = &mut first.colors[3] else { unreachable!() };
    value.clear = GpuClearColor::Sint([2; 4]);
    submit(&mut device, &surface, first, vec![block], NC_OK);
    check_texels(&mut device, &surface, 0, &[255, 255, 0, 255]);
    check_texels(&mut device, &surface, 2, &[0xdd, 0xcc, 0xbb, 0xaa]);
    check_texels(&mut device, &surface, 3, &(-123i16).to_le_bytes());
    let snapshot = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .completed_attachment(colors[2].as_com_ref())
        .into_result()
        .unwrap();
    let copy = picking_block(&mut device, &resources, Some(&snapshot));
    drop(snapshot);
    submit(&mut device, &surface, first, vec![], NC_OK);
    check_texels(&mut device, &surface, 2, &17u32.to_le_bytes());
    let clear = clear_block(&mut device, &resources, Rect { width: 2, ..FULL }, u32::from_le_bytes(BLUE));
    submit(&mut device, &surface, pass(13, 13), vec![copy, clear], NC_OK);
    assert_eq!(read(&mut device, &surface, 0, NC_OK), [BLUE, BLUE, RED, RED, BLUE, BLUE, RED, RED]);
    check_texels(&mut device, &surface, 2, &[0xdd, 0xcc, 0xbb, 0xaa]);
    check_texels(&mut device, &surface, 3, &2i16.to_le_bytes());
}

/// A reflected twofold expansion from the source's right half.
const SCALED: GpuBlit = GpuBlit {
    src: GpuAttachmentPoint::Color(0),
    dst: GpuAttachmentPoint::Color(0),
    src_rect: Rect { x: 2, width: 2, ..FULL },
    dst_rect: FULL,
    flip_x: true,
    flip_y: true,
    filter: GpuFilter::Nearest,
};

/// Deliberately omit sampled and copy permissions. The host owns both targets.
fn color_target(device: &mut ComBox<IRenderDeviceAbi>, format: F) -> ComArc<IRenderSurfaceAbi> {
    sized_color(device, format, EXTENT)
}

/// Select one host-only color using the requested physical width and height.
fn sized_color(device: &mut ComBox<IRenderDeviceAbi>, format: F, extent: Size) -> ComArc<IRenderSurfaceAbi> {
    let mut desc = GpuAttachmentDesc::color(extent);
    desc.texture.format = format;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let mut targets = device.query_mut::<IRenderTargetsAbi>().unwrap();
    let attachment = targets.create_attachment(desc).into_result().unwrap();
    let source = TargetDesc::color(attachment).source().unwrap();
    targets.create_target(source.as_com_ref()).into_result().unwrap()
}

/// The completion must refer to the newly accepted destination, even
/// when the previous version was reused as the source of the transfer.
fn blit(device: &mut ComBox<IRenderDeviceAbi>, source: &ComArc<IRenderSurfaceAbi>, dest: &ComArc<IRenderSurfaceAbi>, region: GpuBlit, expected: NcStatus) {
    let work = device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .blit_result(source.as_com_ref(), dest.as_com_ref(), region)
        .into_result()
        .unwrap();
    wait(device, &work, expected);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn blit_converts_channels_within_one_color_class_and_preserves_partial_writes() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let mut tested = 0;
    for (from, to, clear, result) in [
        (F::R8Unorm, F::Rgba8Unorm, GpuClearColor::Float([1.; 4]), RED),
        (F::R8Uint, F::Rgba8Uint, GpuClearColor::Uint([197; 4]), [197, 0, 0, 1]),
        (F::R16Uint, F::Rgba8Uint, GpuClearColor::Uint([497; 4]), [255, 0, 0, 1]),
        (F::R16Sint, F::Rgba8Sint, GpuClearColor::Sint([-300; 4]), [128, 0, 0, 1]),
        (F::R16Sint, F::Rgba8Sint, GpuClearColor::Sint([-123; 4]), [(-123i8) as u8, 0, 0, 1]),
    ] {
        let support = |f| caps.format(f, GpuTextureDimension::D2, 1).into_result().unwrap();
        if support(from).blit_src == GpuSupport::Unsupported
            || support(to).blit_dst == GpuSupport::Unsupported
            || support(to).blit_src == GpuSupport::Unsupported
        {
            continue;
        }
        tested += 1;
        let src = color_target(&mut device, from);
        let dst = color_target(&mut device, to);
        let mut init = pass(1, 0);
        let ComOption::Some(op) = &mut init.colors[0] else { unreachable!() };
        op.clear = clear;
        submit(&mut device, &src, init, vec![], NC_OK);
        let left = Rect { width: 2, ..FULL };
        let linear = if from == F::R8Unorm { GpuFilter::Linear } else { GpuFilter::Nearest };
        blit(&mut device, &src, &dst, GpuBlit { dst_rect: left, filter: linear, ..SCALED }, NC_OK);
        let zero = [0; 4];
        let half = [result, result, zero, zero, result, result, zero, zero];
        assert_eq!(read(&mut device, &dst, 0, NC_OK), half);
        if from != F::R8Unorm && support(F::Rgba8Unorm).blit_src != GpuSupport::Unsupported {
            let float = color_target(&mut device, F::Rgba8Unorm);
            submit(&mut device, &float, pass(1, 0), vec![], NC_OK);
            blit(&mut device, &float, &dst, SCALED, NC_E_INVALID_ARG);
            assert_eq!(read(&mut device, &dst, 0, NC_OK), half);
        }
        blit(
            &mut device,
            &dst,
            &dst,
            GpuBlit {
                src_rect: left,
                dst_rect: Rect { x: 2, ..left },
                ..SCALED
            },
            NC_OK,
        );
        assert_eq!(read(&mut device, &dst, 0, NC_OK), [result; 8]);
    }
    eprintln!("tested {tested} cross-format blits");
}

/// A floating-point texel coordinate of 4096 + 8191.5 / 8192 rounds
/// to 4097. That texel is outside the one-pixel selection and holds zero.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn nearest_blit_does_not_leak_the_adjacent_id_at_large_coordinates() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let limits = caps.limits().into_result().unwrap();
    if limits.max_render_width.min(limits.max_2d) < 8192 {
        return;
    }
    let rect = |x, width| Rect { x, y: 0, width, height: 1 };
    let size = |width| Size { width, height: 1 };
    for (format, clear, expected) in [
        (F::R32Uint, GpuClearColor::Uint([0x1122_3344; 4]), 0x1122_3344u32.to_le_bytes()),
        (F::Rgba8Unorm, GpuClearColor::Float([1., 0., 0., 1.]), RED),
    ] {
        let row = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        if row.blit_src == GpuSupport::Unsupported || row.blit_dst == GpuSupport::Unsupported {
            continue;
        }
        let seed = color_target(&mut device, format);
        let src = sized_color(&mut device, format, size(4098));
        let dst = sized_color(&mut device, format, size(8192));
        let mut init = pass(1, 0);
        let ComOption::Some(op) = &mut init.colors[0] else { unreachable!() };
        op.clear = clear;
        submit(&mut device, &seed, init, vec![], NC_OK);
        let selected = rect(4096, 1);
        blit(
            &mut device,
            &seed,
            &src,
            GpuBlit {
                src_rect: rect(0, 1),
                dst_rect: selected,
                ..SCALED
            },
            NC_OK,
        );
        for flip_x in [false, true] {
            blit(
                &mut device,
                &src,
                &dst,
                GpuBlit {
                    src_rect: selected,
                    dst_rect: rect(0, 8192),
                    flip_x,
                    ..SCALED
                },
                NC_OK,
            );
            let work = device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .read_pixels_result(
                    dst.as_com_ref(),
                    GpuAttachmentPoint::Color(0),
                    rect(if flip_x { 0 } else { 8191 }, 1),
                    GpuImageLayout::tightly_packed(4, 1).unwrap(),
                )
                .into_result()
                .unwrap();
            wait(&mut device, &work, NC_OK);
            let mut out = NcOutputBuffer::new();
            device
                .query_mut::<IRenderCompletionAbi>()
                .unwrap()
                .readback(work.as_com_ref(), out.output(0, 4))
                .into_result()
                .unwrap();
            assert_eq!(out.as_slice(), expected, "format {format:?}, flip {flip_x}");
        }
    }
}

/// Read the newest pitched result first, after dropping both public sources.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn three_queued_texture_revisions_keep_their_pitched_readbacks() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let target = color_target(&mut device, F::Rgba8Unorm);
    let group = device
        .create_group(
            RenderGroupLimits { transfer_bytes: 64, ..Default::default() },
            target.as_com_ref(),
            RenderGroupPermissions {
                allow_transfers: true,
                ..color_permissions()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    let versions = crate::gpu::testing::transfers::issue(&mut device, &resources);
    for version in versions.into_iter().rev() {
        wait(&mut device, &version.read, NC_OK);
        if let Some(copy) = &version.copy {
            wait(&mut device, copy, NC_OK);
        }
        version.check(&mut device);
    }
}
