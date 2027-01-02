//! End-to-end transfers from retained buffers and native images through real COM handles.
use super::*;

/// Observe the same result twice, including all requested prefix and row padding.
fn verify(device: &mut ComBox<IRenderDeviceAbi>, work: ComBox<IGpuSubmissionAbi>, expected: &[u8]) {
    wait(device, &work, NC_OK);
    let mut q = device.query_mut::<IRenderCompletionAbi>().unwrap();
    for _ in 0..2 {
        let mut out = NcOutputBuffer::new();
        q.readback(work.as_com_ref(), out.output(0, expected.len())).into_result().unwrap();
        assert_eq!(out.as_slice(), expected);
    }
}

/// Retain each displaced mapping through its first GPU consumer. The
/// second slice starts after an alignment gap in the original allocation.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn append_growth_keeps_each_copy_source_until_its_first_transfer() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let mut sources = Vec::new();
    for (i, size) in [5, 4, 4096, 8192, 16384].into_iter().enumerate() {
        let bytes = vec![i as u8 + 1; size];
        let source = device.append_buffer(GpuBufferUsage::UNIFORM, neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &bytes)).into_result().unwrap();
        sources.push((source, bytes));
    }
    let mut dst = device.create_writable_buffer(GpuBufferDesc { usage: GpuBufferUsage::NONE, byte_len: 4 }).into_result().unwrap();
    for (source, bytes) in sources.into_iter().rev() {
        let region = GpuBufferCopy { src_offset: (bytes.len() as u64 - 4) & !3, dst_offset: 0, byte_len: 4 };
        let copy = device.query_mut::<IRenderTransferAbi>().unwrap()
            .copy_buffer_result(source.query_ref::<IGpuBufferAbi>().unwrap(), dst.as_com_mut(), region).into_result().unwrap();
        drop(source);
        wait(device, &copy, NC_OK);
        let read = device.query_mut::<IRenderTransferAbi>().unwrap()
            .read_writable_buffer_result(dst.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 4 }).into_result().unwrap();
        verify(device, read, &bytes[..4]);
    }
}

/// Address the middle two pixels in both rows.
const SLICE: GpuTextureRegion = GpuTextureRegion {
    mip: 0,
    x: 1,
    y: 0,
    z: 0,
    width: 2,
    height: 2,
    depth: 1,
};
const PITCH: GpuImageLayout = GpuImageLayout {
    offset: 1,
    row_bytes: 11,
    slice_bytes: 22,
};

/// Host reads accept odd layout. Native GPU copies require whole RGBA texels.
fn copy_snapshot(device: &mut ComBox<IRenderDeviceAbi>, source: &ComBox<IGpuTextureAbi>, format: F, pixels: &[u8]) {
    let mut pitched = vec![0u8; 20];
    pitched[1..9].copy_from_slice(&pixels[4..12]);
    pitched[12..20].copy_from_slice(&pixels[20..28]);
    let read = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_texture_result(source.as_com_ref(), SLICE, PITCH)
        .into_result()
        .unwrap();
    verify(device, read, &pitched);
    let mut buffer = device.create_writable_buffer(GpuBufferDesc { byte_len: 28, usage: GpuBufferUsage::NONE }).into_result().unwrap();
    let aligned = GpuImageLayout { offset: 4, row_bytes: 12, slice_bytes: 24 };
    let copy = device.query_mut::<IRenderTransferAbi>().unwrap()
        .copy_texture_to_buffer_result(source.as_com_ref(), SLICE, buffer.as_com_mut(), aligned).into_result().unwrap();
    if format != F::Rgba8Unorm {
        assert_eq!(copy.status().into_result(), Ok(RENDER_E_UNSUPPORTED.code()));
        assert!(!copy.accepted().into_result().unwrap());
        return;
    }
    wait(device, &copy, NC_OK);
    let packed = device.query_mut::<IRenderTransferAbi>().unwrap()
        .read_writable_buffer_result(buffer.as_com_ref(), GpuBufferRange { offset: 0, byte_len: 28 }).into_result().unwrap();
    drop(buffer);
    let mut expected = [0u8; 28];
    expected[4..12].copy_from_slice(&pixels[4..12]);
    expected[16..24].copy_from_slice(&pixels[20..28]);
    verify(device, packed, &expected);
    let desc = GpuTextureDesc {
        usage: GpuTextureUsage::COPY_DST | GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(EXTENT, format, GpuTextureUpdate::Device)
    };
    let mut texture = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let copy = device.query_mut::<IRenderTransferAbi>().unwrap()
        .copy_texture_result(source.as_com_ref(), texture.as_com_mut(), GpuTextureCopy { src: SLICE, dst: SLICE }).into_result().unwrap();
    wait(device, &copy, NC_OK);
    let result = device.query_mut::<IRenderTransferAbi>().unwrap()
        .read_texture_result(texture.as_com_ref(), SLICE, PITCH).into_result().unwrap();
    drop(texture);
    verify(device, result, &pitched);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn exported_images_preserve_usage_and_copy_exact_native_revisions() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Image(EXTENT)).into_result().unwrap();
    let r = surface.clone();
    let read = GpuTextureUsage::COPY_SRC;
    let sample = GpuTextureUsage::SAMPLED;
    let both = read | sample;
    let pixels: Vec<u8> = (0..32).map(|i| i * 7 + 1).collect();
    let bytes = Bytes::source(pixels.clone());
    let image = device.create_image(EXTENT, ComOption::Some(bytes.as_com_ref())).unwrap();
    assert_eq!(
        device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .image_info(image.as_com_ref())
            .into_result()
            .unwrap()
            .usage,
        both
    );
    let input = device.import_texture(image.as_com_ref()).unwrap();
    drop((image, bytes));
    copy_snapshot(device, &input, F::Rgba8Unorm, &pixels);

    let caps = device.capabilities().into_result().unwrap();
    for (mask, format) in [(sample, F::Rgba8Unorm), (read, F::Rgba8Unorm), (both, F::Rgba8Unorm), (read, F::R32Uint)] {
        if caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap().attachment == GpuSupport::Unsupported {
            continue;
        }
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT | mask;
        desc.texture.format = format;
        let support = if mask.contains(read) { GpuSupport::Emulated } else { GpuSupport::Native };
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(support));
        let (color, target) = {
            let mut host = device.query_mut::<IRenderTargetsAbi>().unwrap();
            let color = host.create_attachment(desc).into_result().unwrap();
            let source = TargetDesc::color(color.clone()).source().unwrap();
            let target = host.create_target(source.as_com_ref()).into_result().unwrap();
            (color, target)
        };
        let mut init = pass(1, 0);
        let expected = if format == F::R32Uint {
            let ComOption::Some(op) = &mut init.colors[0] else { unreachable!() };
            op.clear = GpuClearColor::Uint([0xaabb_ccdd; 4]);
            0xaabb_ccddu32.to_le_bytes()
        } else {
            RED
        };
        submit(device, &target, init, vec![], NC_OK);
        let image = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(color.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .image_info(image.as_com_ref())
                .into_result()
                .unwrap()
                .usage,
            mask
        );
        let mut source = device.import_texture(image.as_com_ref()).unwrap();
        assert_eq!(source.as_com_ref().desc().into_result().unwrap().usage, mask);
        device.prepare_texture(source.as_com_ref()).unwrap();
        if mask == read {
            let sampler = device.create_sampler(Default::default()).into_result().unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), r.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
                .into_result()
                .unwrap();
            assert_eq!(
                device
                    .bind_texture(
                        view.as_com_mut(),
                        GpuShaderStage::Fragment,
                        0,
                        source.as_com_ref(),
                        Default::default(),
                        sampler.as_com_ref()
                    )
                    .into_result(),
                Err(RENDER_E_PERMISSION)
            );
            assert_eq!(device.end_view(view.as_com_mut()).into_result(), Err(RENDER_E_PERMISSION));
            device.abort_frame(frame.as_com_mut()).into_result().unwrap();
        }
        let denied = device
            .query_mut::<IRenderTransferAbi>()
            .unwrap()
            .copy_within_texture_result(source.as_com_mut(), GpuTextureCopy { src: SLICE, dst: SLICE })
            .into_result()
            .unwrap();
        wait(device, &denied, RENDER_E_PERMISSION);
        let ComOption::Some(op) = &mut init.colors[0] else { unreachable!() };
        op.load = GpuLoad::DontCare;
        submit(device, &target, init, vec![], NC_OK);
        if mask == both {
            blit(device, &target, &surface, SCALED, NC_OK);
            let snapshot = device.completed_image(surface.as_com_ref()).into_result().unwrap();
            assert_eq!(
                device
                    .query_mut::<IRenderTargetsAbi>()
                    .unwrap()
                    .image_info(snapshot.as_com_ref())
                    .into_result()
                    .unwrap()
                    .usage,
                both
            );
        }
        drop((image, color, target));
        if mask.contains(read) {
            copy_snapshot(device, &source, format, &expected.repeat(8));
        } else {
            let denied = device
                .query_mut::<IRenderTransferAbi>()
                .unwrap()
                .read_texture_result(source.as_com_ref(), SLICE, PITCH)
                .into_result()
                .unwrap();
            wait(device, &denied, RENDER_E_PERMISSION);
        }
    }
}
