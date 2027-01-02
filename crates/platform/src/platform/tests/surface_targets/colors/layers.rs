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

/// A collection of independent planes cannot be exported as one native image.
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

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn individual_mips_faces_and_slices_keep_their_own_extents_and_pixels() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();

    for (dimension, depth_or_layers) in [(D::D2, 1), (D::D2Array, 3), (D::Cube, 6), (D::D3, 4)] {
        let mut desc = GpuAttachmentDesc::color(Size { width: 4, height: 4 });
        desc.texture.dimension = dimension;
        desc.texture.depth_or_layers = depth_or_layers;
        desc.texture.mip_count = 3;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(GpuSupport::Unsupported));
        desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(GpuSupport::Emulated));
        let attachment = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
        assert_eq!(target(device, &attachment, &[(0, 1, 0), (1, 1, 0)]).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(target(device, &attachment, &[(0, 1, 0), (1, 2, 0)]).err(), Some(NC_E_INVALID_ARG));
        if dimension == D::D3 {
            assert_eq!(target(device, &attachment, &[(0, 2, 1)]).err(), Some(NC_E_OUT_OF_RANGE));
        }
        // Read the selected native plane directly at each reduced extent.
        for mip in (0..3).rev() {
            let [w, h, z] = desc.texture.level_extent(mip).unwrap();
            let size = Size { width: w as i32, height: h as i32 };
            for layer in (0..z).rev() {
                let selected = target(device, &attachment, &[(0, mip, layer)]).unwrap();
                let info = device
                    .query_mut::<IRenderTargetsAbi>()
                    .unwrap()
                    .target_info(selected.as_com_ref())
                    .into_result()
                    .unwrap();
                assert_eq!(info.size, size);
                let pass = GpuPassInfo::color(size, 1, 0, texel(mip, layer).map(|b| f32::from(b) / 255.));
                submit(device, &selected, pass, vec![], NC_OK);
                let rect = Rect { x: 0, y: 0, width: size.width, height: size.height };
                let layout = GpuImageLayout::tightly_packed(u64::from(w) * 4, h).unwrap();
                let work = device.query_mut::<IRenderTargetsAbi>().unwrap()
                    .read_pixels_result(selected.as_com_ref(), GpuAttachmentPoint::Color(0), rect, layout).into_result().unwrap();
                wait(device, &work, NC_OK);
                let mut out = NcOutputBuffer::new();
                let n = (w * h) as usize;
                device.query_mut::<IRenderCompletionAbi>().unwrap().readback(work.as_com_ref(), out.output(0, n * 4)).into_result().unwrap();
                assert_eq!(out.as_slice(), texel(mip, layer).repeat(n));
            }
        }
        assert_eq!(export(device, &attachment).err(), Some(RENDER_E_PERMISSION));
    }
}

/// Simultaneous writes select two layers of the same allocation. A later
/// discard invalidates only its own layer, including across target aliases.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn sparse_outputs_to_one_array_preserve_aliases_and_reject_an_invalid_load_atomically() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    if limit(device) < 3 {
        return;
    }
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.dimension = D::D2Array;
    desc.texture.depth_or_layers = 2;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let attachment = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let both = target(device, &attachment, &[(2, 0, 0), (0, 0, 1)]).unwrap();
    let first = target(device, &attachment, &[(0, 0, 0)]).unwrap();
    let second = target(device, &attachment, &[(0, 0, 1)]).unwrap();
    submit(device, &both, pass(5, 0), vec![], NC_OK);
    assert_eq!(read(device, &first, 0, NC_OK), [BLUE; 8]);
    assert_eq!(read(device, &second, 0, NC_OK), [RED; 8]);
    let mut update = pass(5, 1);
    let ComOption::Some(op) = &mut update.colors[2] else { unreachable!() };
    op.store = GpuStore::Discard;
    submit(device, &both, update, vec![], NC_OK);
    read(device, &first, 0, NC_E_NOT_FOUND);
    assert_eq!(export(device, &attachment).err(), Some(RENDER_E_PERMISSION));
    let mut rejected = pass(5, 4);
    let ComOption::Some(op) = &mut rejected.colors[0] else { unreachable!() };
    op.clear = GpuClearColor::Float([1.; 4]);
    submit(device, &both, rejected, vec![], RENDER_E_STATE);
    assert_eq!(read(device, &second, 0, NC_OK), [RED; 8]);

    // Same storage, different planes. A full blit defines the first one.
    blit(device, &second, &first, SCALED, NC_OK);
    assert_eq!(read(device, &first, 0, NC_OK), [RED; 8]);
    submit(device, &both, pass(5, 4), vec![], NC_OK);
    assert_eq!(read(device, &first, 0, NC_OK), [RED; 8]);
    submit(device, &both, pass(5, 0), vec![], NC_OK);
    assert_eq!(read(device, &first, 0, NC_OK), [BLUE; 8]);
}

/// Both blits write distinct planes of one array. A rejected second blit
/// must also discard the first private replacement.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn ordered_blits_share_one_array_and_publish_both_layers_atomically() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let mut desc = GpuAttachmentDesc::color(EXTENT);
    desc.texture.dimension = D::D2Array;
    desc.texture.depth_or_layers = 2;
    desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
    let attachment = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result().unwrap();
    let first = target(device, &attachment, &[(0, 0, 0)]).unwrap();
    let second = target(device, &attachment, &[(0, 0, 1)]).unwrap();
    submit(device, &first, pass(1, 0), vec![], NC_OK);
    submit(device, &second, GpuPassInfo::color(EXTENT, 1, 0, [0., 0., 1., 1.]), vec![], NC_OK);
    drop(attachment);
    let left = Rect { width: 2, ..FULL };
    let right = Rect { x: 2, ..left };
    let blit = GpuBlit {
        src_rect: left,
        dst_rect: right,
        ..SCALED
    };
    for reject in [true, false] {
        let mut batch = device.create_batch().into_result().unwrap();
        assert_eq!(
            device.add_blit(batch.as_com_mut(), first.as_com_ref(), second.as_com_ref(), blit).into_result(),
            Ok(0)
        );
        // The invalid control overlaps the just-written plane with itself.
        let (dst, region) = if reject {
            (&second, GpuBlit { dst_rect: left, ..blit })
        } else {
            (&first, blit)
        };
        assert_eq!(
            device.add_blit(batch.as_com_mut(), second.as_com_ref(), dst.as_com_ref(), region).into_result(),
            Ok(1)
        );
        let work = device.submit_batch_result(batch.as_com_mut()).into_result().unwrap();
        assert_eq!(work.accepted().into_result(), Ok(!reject));
        wait(device, &work, if reject { NC_E_INVALID_ARG } else { NC_OK });
        if reject {
            assert_eq!(read(device, &first, 0, NC_OK), [RED; 8]);
            assert_eq!(read(device, &second, 0, NC_OK), [BLUE; 8]);
        } else {
            assert_eq!(read(device, &first, 0, NC_OK), [RED, RED, BLUE, BLUE, RED, RED, BLUE, BLUE]);
            assert_eq!(read(device, &second, 0, NC_OK), [BLUE, BLUE, RED, RED, BLUE, BLUE, RED, RED]);
        }
    }
}

/// A recorded view exposes the selected mip at shader level zero.
fn layer_block(host: &mut Device, resources: &Surface, source: &ComBox<IGpuTextureAbi>, mip: u32) -> ComBox<IRenderViewBlockAbi> {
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
        .create_shader(GpuShaderStage::Vertex, shader.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = host
        .create_shader(GpuShaderStage::Fragment, shader.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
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
    let sampler = host.create_sampler(Default::default()).into_result().unwrap();
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: FULL, target: FULL })
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    host.bind_texture(
        view.as_com_mut(),
        GpuShaderStage::Fragment,
        0,
        source.as_com_ref(),
        GpuTextureView::level(mip),
        sampler.as_com_ref(),
    )
    .into_result()
    .unwrap();
    host.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Four different windows on one authored mip chain must keep the old
/// selection reproducible even after a new version has reached the GPU.
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn rotate_four_mips_patch_and_replay_both_generations() {
    use crate::gpu::{
        abi::GpuTextureUpdate,
        testing::{derived::measure, write_mip},
    };
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let target = color_target(device, F::Rgba8Unorm);
    let desc = GpuTextureDesc {
        dimension: D::D2Array,
        depth_or_layers: 2,
        mip_count: 4,
        ..GpuTextureDesc::sampled_2d(Size { width: 8, height: 8 }, F::Rgba8Unorm, GpuTextureUpdate::Dynamic)
    };
    let mut source = device.create_texture(desc, ComOption::None).into_result().unwrap();
    let corner = Rect { x: 0, y: 0, width: 1, height: 1 };
    for mip in 0..4 {
        write_mip(device, source.as_com_mut(), mip, corner, &texel(mip, 0)).unwrap();
    }
    let (old, counts) = measure(|| std::array::from_fn::<_, 4, _>(|i| stream(vec![layer_block(device, &target, &source, i as u32)])));
    assert_eq!((counts.mip_selections, counts.mip_hits), (4, 0));
    assert_eq!(counts.mip_visible_bytes, 680);
    let verify = |device: &mut Device, blocks: &ComArc<IRenderStreamAbi>, expected: [u8; 4]| {
        let mut p = pass(1, 0);
        p.block_count = 1;
        let work = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .submit_result(target.as_com_ref(), p, RenderBlocks::Stream(blocks.as_com_ref()))
            .into_result()
            .unwrap();
        wait(device, &work, NC_OK);
        assert_eq!(read(device, &target, 0, NC_OK), [expected; 8]);
    };
    for (i, blocks) in old.iter().enumerate() {
        verify(device, blocks, texel(i as u32, 0));
    }
    write_mip(device, source.as_com_mut(), 2, corner, &BLUE).unwrap();
    let (new, changed) = measure(|| stream(vec![layer_block(device, &target, &source, 2)]));
    assert_eq!((changed.mip_selections, changed.mip_hits, changed.mip_visible_bytes), (1, 0, 32));
    drop(source);
    verify(device, &new, BLUE);
    for i in [2, 3, 1, 0] {
        verify(device, &old[i], texel(i as u32, 0));
    }
    verify(device, &new, BLUE);
}
