//! Independently render every mip, face and slice through the public device.
use super::*;
use neocogi_com_sdk::{NC_E_NOT_FOUND, NC_E_OUT_OF_RANGE};
use GpuTextureDimension as D;

type Device = ComBox<IRenderDeviceAbi>;
type Attachment = ComArc<IRenderAttachmentAbi>;
type Surface = ComArc<IRenderSurfaceAbi>;

/// Select sparse color outputs from one logical texture.
fn target(device: &mut Device, attachment: &Attachment, rows: &[(u32, u32, u32)]) -> Result<Surface, NcStatus> {
    let attachments = rows
        .iter()
        .map(|&(slot, mip, layer)| {
            (
                GpuAttachmentInfo {
                    point: GpuAttachmentPoint::Color(slot),
                    mip,
                    layer,
                },
                attachment.clone(),
            )
        })
        .collect();
    let source = TargetDesc { attachments }.source().unwrap();
    device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_target(source.as_com_ref())
        .into_result()
}

/// Repeated exports of one revision must share the same bounded storage.
fn export(device: &mut Device, attachment: &Attachment) -> Result<ComArc<ITextureAbi>, NcStatus> {
    device
        .query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .completed_attachment(attachment.as_com_ref())
        .into_result()
}

/// Distinguish every subresource, including the last shrinking 3D mip.
fn texel(mip: u32, layer: u32) -> [u8; 4] {
    [mip as u8 * 47 + 11, layer as u8 * 31 + 3, 219, 99]
}

/// Read every layer of one mip using the normal imported texture path.
fn check(device: &mut Device, image: &ComBox<IGpuTextureAbi>, mip: u32, expected: &[[u8; 4]]) {
    let desc = device.texture_info(image.as_com_ref()).into_result().unwrap();
    let [width, height, depth] = desc.level_extent(mip).unwrap();
    assert_eq!(expected.len(), depth as usize);
    let region = GpuTextureRegion {
        mip,
        x: 0,
        y: 0,
        z: 0,
        width,
        height,
        depth,
    };
    let layout = GpuImageLayout::tightly_packed(4 * u64::from(width), height).unwrap();
    let work = device
        .query_mut::<IRenderTransferAbi>()
        .unwrap()
        .read_texture_result(image.as_com_ref(), region, layout)
        .into_result()
        .unwrap();
    wait(device, &work, NC_OK);
    let mut out = NcOutputBuffer::new();
    let len = (width * height * 4) as usize;
    device
        .query_mut::<IRenderCompletionAbi>()
        .unwrap()
        .readback(work.as_com_ref(), out.output(0, len * expected.len()))
        .into_result()
        .unwrap();
    for (slice, bytes) in expected.iter().zip(out.as_slice().chunks_exact(len)) {
        assert_eq!(bytes, slice.repeat(len / 4));
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn exported_mips_faces_and_slices_keep_their_own_extents_and_revisions() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let destination = device.create_surface(RenderSurfaceDesc::Image(EXTENT)).into_result().unwrap();
    let group = device
        .create_group(
            RenderGroupLimits {
                transfer_bytes: 4096,
                ..Default::default()
            },
            destination.as_com_ref(),
            RenderGroupPermissions {
                allow_transfers: true,
                ..color_permissions()
            },
        )
        .into_result()
        .unwrap();
    let resources = group.resources().into_result().unwrap();
    for (dimension, depth_or_layers) in [(D::D2, 1), (D::D2Array, 3), (D::Cube, 6), (D::D3, 4)] {
        let mut desc = GpuAttachmentDesc::color(Size { width: 4, height: 4 });
        desc.texture.dimension = dimension;
        desc.texture.depth_or_layers = depth_or_layers;
        desc.texture.mip_count = 3;
        desc.texture.usage = desc.texture.usage | GpuTextureUsage::COPY_SRC;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(GpuSupport::Emulated));
        let attachment = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
        assert_eq!(target(&mut device, &attachment, &[(0, 1, 0), (1, 1, 0)]).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(target(&mut device, &attachment, &[(0, 1, 0), (1, 2, 0)]).err(), Some(NC_E_INVALID_ARG));
        if dimension == D::D3 {
            assert_eq!(target(&mut device, &attachment, &[(0, 2, 1)]).err(), Some(NC_E_OUT_OF_RANGE));
        }
        // Initialize in reverse order. No uninitialized snapshot may escape.
        for mip in (0..3).rev() {
            let [w, h, z] = desc.texture.level_extent(mip).unwrap();
            let size = Size { width: w as i32, height: h as i32 };
            for layer in (0..z).rev() {
                assert_eq!(export(&mut device, &attachment).err(), Some(NC_E_NOT_FOUND));
                let selected = target(&mut device, &attachment, &[(0, mip, layer)]).unwrap();
                let info = device
                    .query_mut::<IRenderTargetsAbi>()
                    .unwrap()
                    .target_info(selected.as_com_ref())
                    .into_result()
                    .unwrap();
                assert_eq!(info.size, size);
                let pass = GpuPassInfo::color(size, 1, 0, texel(mip, layer).map(|b| f32::from(b) / 255.));
                submit(&mut device, &selected, pass, vec![], NC_OK);
            }
        }
        let snapshot = export(&mut device, &attachment).unwrap();
        assert_eq!(snapshot.size().into_result(), Ok(desc.texture.size()));
        let expected = GpuTextureDesc {
            usage: GpuTextureUsage::SAMPLED | GpuTextureUsage::COPY_SRC,
            ..desc.texture
        };
        assert_eq!(
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .image_info(snapshot.as_com_ref())
                .into_result()
                .unwrap(),
            expected
        );
        let old = device.import_texture(resources.as_com_ref(), snapshot.as_com_ref()).unwrap();
        let previous = snapshot;
        device.prepare_texture(resources.as_com_ref(), old.as_com_ref()).unwrap();
        let selected = target(&mut device, &attachment, &[(0, 1, 0)]).unwrap();
        let size = Size { width: 2, height: 2 };
        let replacement = GpuPassInfo::color(size, 1, 0, [0., 0., 1., 1.]);
        submit(&mut device, &selected, replacement, vec![], NC_OK);
        let snapshot = export(&mut device, &attachment).unwrap();
        if dimension == D::D2Array {
            sample(&mut device, &previous, texel(1, 0));
            sample(&mut device, &snapshot, BLUE);
        }
        let new = device.import_texture(resources.as_com_ref(), snapshot.as_com_ref()).unwrap();
        for mip in 0..3 {
            let depth = desc.texture.level_extent(mip).unwrap()[2];
            let mut colors: Vec<_> = (0..depth).map(|layer| texel(mip, layer)).collect();
            check(&mut device, &old, mip, &colors);
            if mip == 1 {
                colors[0] = BLUE;
            }
            check(&mut device, &new, mip, &colors);
        }
    }
}

/// Simultaneous writes select two layers of the same allocation. A later
/// discard invalidates only its own layer, including across target aliases.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn sparse_outputs_to_one_array_preserve_aliases_and_reject_an_invalid_load_atomically() {
    let _session = native_session();
    let mut native = window();
    let mut device = &mut native.window.device;
    if limit(&mut device) < 3 {
        return;
    }
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.dimension = D::D2Array;
    desc.texture.depth_or_layers = 2;
    let attachment = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let both = target(&mut device, &attachment, &[(2, 0, 0), (0, 0, 1)]).unwrap();
    let first = target(&mut device, &attachment, &[(0, 0, 0)]).unwrap();
    let second = target(&mut device, &attachment, &[(0, 0, 1)]).unwrap();
    submit(&mut device, &both, pass(5, 0), vec![], NC_OK);
    assert_eq!(read(&mut device, &first, 0, NC_OK), [BLUE; 8]);
    assert_eq!(read(&mut device, &second, 0, NC_OK), [RED; 8]);
    let held: Vec<_> = (0..5).map(|_| export(&mut device, &attachment).unwrap()).collect();
    let mut update = pass(5, 1);
    let ComOption::Some(op) = &mut update.colors[2] else { unreachable!() };
    op.store = GpuStore::Discard;
    submit(&mut device, &both, update, vec![], NC_OK);
    read(&mut device, &first, 0, NC_E_NOT_FOUND);
    assert_eq!(export(&mut device, &attachment).err(), Some(NC_E_NOT_FOUND));
    let mut rejected = pass(5, 4);
    let ComOption::Some(op) = &mut rejected.colors[0] else { unreachable!() };
    op.clear = GpuClearColor::Float([1.; 4]);
    submit(&mut device, &both, rejected, vec![], RENDER_E_STATE);
    assert_eq!(read(&mut device, &second, 0, NC_OK), [RED; 8]);

    // Same storage, different planes. A full blit defines the first one.
    blit(&mut device, &second, &first, SCALED, NC_OK);
    assert_eq!(read(&mut device, &first, 0, NC_OK), [RED; 8]);
    let b = export(&mut device, &attachment).unwrap();
    submit(&mut device, &both, pass(5, 4), vec![], NC_OK);
    let c = export(&mut device, &attachment).unwrap();
    submit(&mut device, &both, pass(5, 0), vec![], NC_OK);
    assert_eq!(export(&mut device, &attachment).err(), Some(RENDER_E_BUSY));
    drop(held);
    export(&mut device, &attachment).unwrap();
    drop((b, c));
}

/// Sample an array through a view starting at mip one. Level zero in
/// the shader must see this mip even after we replace the original plane.
fn sample(host: &mut Device, snapshot: &ComArc<ITextureAbi>, expected: [u8; 4]) {
    let surface = color_target(host, F::Rgba8Unorm);
    let owner = host
        .create_group(Default::default(), surface.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    let resources = owner.resources().into_result().unwrap();
    let source = host.import_texture(resources.as_com_ref(), snapshot.as_com_ref()).unwrap();
    let shader = Bytes::source(
        br#"(module
        (texture_2d_array image fragment 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
            (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
            (return (vec4 (index p i) 0.5 1.0)))
        (fragment fs () (returns vec4 (location 0))
            (return (load image (ivec3 0 0 0) 0))))"#
            .to_vec(),
    );
    let vs = host
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            shader.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = host
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            shader.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let mut desc = PipelineDesc::default();
    desc.bindings.push(GpuShaderBinding {
        stage: GpuShaderStage::Fragment,
        slot: 0,
        kind: GpuBindingKind::SampledTexture(GpuSampledType {
            dimension: D::D2Array,
            sample: GpuSampleType::Float,
        }),
    });
    let pipeline = host
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let sampler = host.create_sampler(resources.as_com_ref(), Default::default()).into_result().unwrap();
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    host.bind_texture(
        view.as_com_mut(),
        GpuShaderStage::Fragment,
        0,
        source.as_com_ref(),
        GpuTextureView::level(1),
        sampler.as_com_ref(),
    )
    .into_result()
    .unwrap();
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    submit(host, &surface, pass(1, 0), vec![block], NC_OK);
    assert_eq!(read(host, &surface, 0, NC_OK), [expected; 8]);
}
