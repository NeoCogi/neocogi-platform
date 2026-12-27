//! End-to-end transfers from immutable native images through real COM handles.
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

/// Exercise both read paths and the different destination byte offsets.
/// The texture copy writes an interior mip and a nonzero array layer.
fn copy_snapshot(device: &mut ComBox<IRenderDeviceAbi>, group: &ComArc<IRenderResourcesAbi>, source: &ComBox<IGpuTextureAbi>, format: F, pixels: &[u8]) {
    let mut pitched = vec![0u8; 20];
    pitched[1..9].copy_from_slice(&pixels[4..12]);
    pitched[12..20].copy_from_slice(&pixels[20..28]);
    let read = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_texture_result(source.as_com_ref(), SLICE, PITCH)
        .into_result()
        .unwrap();
    let mut buffer = device
        .create_buffer(
            group.as_com_ref(),
            GpuBufferDesc {
                byte_len: 23,
                usage: GpuBufferUsage::COPY_DST | GpuBufferUsage::COPY_SRC,
                update: GpuBufferUpdate::Device,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let copy = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .copy_texture_to_buffer_result(source.as_com_ref(), SLICE, buffer.as_com_mut(), PITCH)
        .into_result()
        .unwrap();
    wait(device, &copy, NC_OK);
    let packed = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_buffer_result(buffer.as_com_ref(), 0, 23)
        .into_result()
        .unwrap();
    drop(buffer);
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 2,
        mip_count: 2,
        usage: GpuTextureUsage::COPY_DST | GpuTextureUsage::COPY_SRC,
        ..GpuTextureDesc::sampled_2d(Size { width: 8, height: 4 }, format, GpuBufferUpdate::Device)
    };
    let mut texture = device.create_texture(group.as_com_ref(), desc, ComOption::None).into_result().unwrap();
    let region = GpuTextureCopy {
        src: SLICE,
        dst: GpuTextureRegion { mip: 1, z: 1, ..SLICE },
    };
    let copy = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .copy_texture_result(source.as_com_ref(), texture.as_com_mut(), region)
        .into_result()
        .unwrap();
    wait(device, &copy, NC_OK);
    let result = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_texture_result(
            texture.as_com_ref(),
            GpuTextureRegion {
                mip: 1,
                x: 0,
                width: 4,
                depth: 2,
                ..SLICE
            },
            GpuImageLayout::tightly_packed(16, 2).unwrap(),
        )
        .into_result()
        .unwrap();
    drop(texture);
    verify(device, read, &pitched);
    pitched.resize(23, 0);
    verify(device, packed, &pitched);
    let mut expected = vec![0u8; 64];
    expected[36..44].copy_from_slice(&pixels[4..12]);
    expected[52..60].copy_from_slice(&pixels[20..28]);
    verify(device, result, &expected);
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn exported_images_intersect_rights_and_copy_exact_native_revisions() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let surface = device.create_surface(RenderSurfaceDesc::Image(EXTENT)).into_result().unwrap();
    let group = device
        .create_group(
            RenderGroupLimits {
                transfer_bytes: 256,
                ..Default::default()
            },
            surface.as_com_ref(),
            RenderGroupPermissions {
                allow_transfers: true,
                ..color_permissions()
            },
        )
        .into_result()
        .unwrap();
    let r = group.resources().into_result().unwrap();
    let limited = device
        .create_group(Default::default(), surface.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let restricted = limited.resources().into_result().unwrap();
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
    let input = device.import_texture(r.as_com_ref(), image.as_com_ref()).unwrap();
    drop((image, bytes));
    copy_snapshot(&mut device, &r, &input, F::Rgba8Unorm, &pixels);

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
        submit(&mut device, &target, init, vec![], NC_OK);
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
        let reduced = device.import_texture(restricted.as_com_ref(), image.as_com_ref());
        if mask == read {
            assert_eq!(reduced.err().unwrap().status, RENDER_E_PERMISSION);
        } else {
            assert_eq!(device.texture_info(reduced.unwrap().as_com_ref()).into_result().unwrap().usage, sample);
        }
        let mut source = device.import_texture(r.as_com_ref(), image.as_com_ref()).unwrap();
        assert_eq!(device.texture_info(source.as_com_ref()).into_result().unwrap().usage, mask);
        device.prepare_texture(r.as_com_ref(), source.as_com_ref()).unwrap();
        if mask == read {
            let sampler = device.create_sampler(r.as_com_ref(), Default::default()).into_result().unwrap();
            let mut frame = device.begin_frame().into_result().unwrap();
            let mut view = device
                .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, r.as_com_ref())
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
        wait(&mut device, &denied, RENDER_E_PERMISSION);
        let ComOption::Some(op) = &mut init.colors[0] else { unreachable!() };
        op.load = GpuLoad::DontCare;
        submit(&mut device, &target, init, vec![], NC_OK);
        if mask == both {
            blit(&mut device, &target, &surface, SCALED, NC_OK);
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
            copy_snapshot(&mut device, &r, &source, format, &expected.repeat(8));
        } else {
            let denied = device
                .query_mut::<IRenderTransferAbi>()
                .unwrap()
                .read_texture_result(source.as_com_ref(), SLICE, PITCH)
                .into_result()
                .unwrap();
            wait(&mut device, &denied, RENDER_E_PERMISSION);
        }
    }
}
