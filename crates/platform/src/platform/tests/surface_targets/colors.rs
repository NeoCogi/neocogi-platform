//! Exercise real sparse framebuffers through the host COM interfaces.
use super::*;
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
        assert_eq!(
            matches!(slot, ComOption::Some(GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Unorm))),
            mask & (1 << i) != 0
        );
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
    let native = window();
    let mut device = native.device;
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
    let native = window();
    let mut device = native.device;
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
    let native = window();
    let mut device = native.device;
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
