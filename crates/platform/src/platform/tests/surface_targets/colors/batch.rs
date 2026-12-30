//! Real render, transfer and presentation in one ordered receipt.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn reads_exact_earlier_output_across_alias_rewrite_and_blit() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let other = attachments(device);
    let first = select(device, &colors, 1);
    let alias = select(device, &colors, 1);
    let copy = select(device, &other, 1);
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let empty = stream(vec![]);
    let consumer = stream(vec![sample_block(device, &screen, Sample::Pass(0, &colors[0]), false)]);
    let camera = GpuPassInfo::window(SIZE, 9, 1, [0.; 4]);
    let mut batch = device.create_batch().into_result().unwrap();
    // No producer exists. An invalid addition cannot consume the window position.
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, consumer.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    assert_eq!(
        device
            .add_pass(batch.as_com_mut(), first.as_com_ref(), pass(1, 0), empty.as_com_ref())
            .into_result(),
        Ok(0)
    );
    let region = GpuBlit {
        src: GpuAttachmentPoint::Color(0),
        dst: GpuAttachmentPoint::Color(0),
        src_rect: FULL,
        dst_rect: FULL,
        flip_x: false,
        flip_y: false,
        filter: GpuFilter::Nearest,
    };
    assert_eq!(
        device.add_blit(batch.as_com_mut(), alias.as_com_ref(), copy.as_com_ref(), region).into_result(),
        Ok(1)
    );
    let blue = GpuPassInfo::color(EXTENT, 2, 0, [0., 0., 1., 1.]);
    assert_eq!(
        device.add_pass(batch.as_com_mut(), alias.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Ok(2)
    );
    let mut stale = camera;
    stale.size.width -= 1;
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), stale, consumer.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_WINDOW_RETRY)
    );
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, consumer.as_com_ref(), ComOption::Some(FULL))
            .into_result(),
        Ok(3)
    );
    assert_eq!(
        device.add_pass(batch.as_com_mut(), alias.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Err(RENDER_E_STATE)
    );
    drop((consumer, empty, alias, colors, other, screen));
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    check_outcome(&work, "ordered window").unwrap();
    assert_eq!(work.accepted().into_result(), Ok(true));
    let again = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(again.accepted().into_result(), Ok(false));
    wait(device, &again, RENDER_E_STATE);
    wait(device, &work, NC_OK);
    let mut pixels = NcOutputBuffer::new();
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(work.as_com_ref(), pixels.output(0, 32))
        .into_result()
        .unwrap();
    assert_eq!(pixels.as_slice(), RED.repeat(8));
    assert_eq!(read(device, &first, 0, NC_OK), [BLUE; 8]);
    assert_eq!(read(device, &copy, 0, NC_OK), [RED; 8]);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn preflight_failure_preserves_committed_heads_and_bounds_the_whole_builder() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let target = select(device, &colors, 1);
    let fresh = attachments(device);
    let absent = select(device, &fresh, 1);
    let empty = stream(vec![]);
    submit(device, &target, pass(1, 0), vec![], NC_OK);
    let mut batch = device.create_batch().into_result().unwrap();
    let blue = GpuPassInfo::color(EXTENT, 2, 0, [0., 0., 1., 1.]);
    assert_eq!(
        device.add_pass(batch.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Ok(0)
    );
    assert_eq!(
        device
            .add_pass(batch.as_com_mut(), absent.as_com_ref(), pass(1, 1), empty.as_com_ref())
            .into_result(),
        Ok(1)
    );
    let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
    assert_eq!(work.accepted().into_result(), Ok(false));
    wait(device, &work, RENDER_E_STATE);
    assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
    let mut full = device.create_batch().into_result().unwrap();
    for i in 0..256 {
        assert_eq!(
            device.add_pass(full.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
            Ok(i)
        );
    }
    assert_eq!(
        device.add_pass(full.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref()).into_result(),
        Err(NC_E_OUT_OF_RANGE)
    );
    let impossible = device.submit_batch_result(full.as_com_mut()).into_result().unwrap();
    wait(device, &impossible, NC_E_OUT_OF_RANGE);
    let mut batch = device.create_batch().into_result().unwrap();
    let screen = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let foreign = stream(vec![sample_block(device, &screen, Sample::Pass(0, &fresh[0]), false)]);
    let camera = GpuPassInfo::window(SIZE, 2, 1, [0.; 4]);
    device
        .add_pass(batch.as_com_mut(), target.as_com_ref(), blue, empty.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(
        device
            .add_window_pass(batch.as_com_mut(), camera, foreign.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_OWNER)
    );
    let mut discard = pass(1, 0);
    if let ComOption::Some(ops) = &mut discard.colors[0] {
        ops.store = GpuStore::Discard;
    }
    let mut discarded = device.create_batch().into_result().unwrap();
    device
        .add_pass(discarded.as_com_mut(), absent.as_com_ref(), discard, empty.as_com_ref())
        .into_result()
        .unwrap();
    assert_eq!(
        device
            .add_window_pass(discarded.as_com_mut(), camera, foreign.as_com_ref(), ComOption::None)
            .into_result(),
        Err(RENDER_E_STATE)
    );
    drop((discarded, batch));
    assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
}

/// A standalone undefined load must fail without reading a malformed
/// stream. The same load is legal after a store in its own explicit batch.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn single_load_rejects_undefined_contents_but_batch_loads_see_prior_stores() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let colors = attachments(device);
    let target = select(device, &colors, 1);
    let empty = stream(vec![]);
    for discarded in [false, true] {
        if discarded {
            let mut discard = pass(1, 0);
            let ComOption::Some(color) = &mut discard.colors[0] else { unreachable!() };
            color.store = GpuStore::Discard;
            submit(device, &target, discard, vec![], NC_OK);
        }
        let malformed = GpuPassInfo { block_count: 1, ..pass(1, 1) };
        let refused = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), malformed, empty.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(refused.accepted().into_result(), Ok(false));
        wait(device, &refused, RENDER_E_STATE);
        let mut batch = device.create_batch().into_result().unwrap();
        for load in [0, 1] {
            assert_eq!(
                device
                    .add_pass(batch.as_com_mut(), target.as_com_ref(), pass(1, load), empty.as_com_ref())
                    .into_result(),
                Ok(u32::from(load))
            );
        }
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        wait(device, &work, NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), [RED; 8]);
    }
}
