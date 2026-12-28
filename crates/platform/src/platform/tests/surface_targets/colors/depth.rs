//! Depth-only rendering, cross-target loads and immutable shadow maps.
use super::*;
use neocogi_com_sdk::NC_E_NOT_FOUND;

type Device = ComBox<IRenderDeviceAbi>;
type Attachment = ComArc<IRenderAttachmentAbi>;
type Surface = ComArc<IRenderSurfaceAbi>;

/// One storage may participate in depth-only and combined passes.
fn select_depth(host: &mut Device, depth: &Attachment, color: Option<&Attachment>) -> Surface {
    let point = |point| GpuAttachmentInfo { point, mip: 0, layer: 0 };
    let mut attachments = vec![(point(GpuAttachmentPoint::Depth), depth.clone())];
    if let Some(c) = color {
        attachments.push((point(GpuAttachmentPoint::Color(0)), c.clone()));
    }
    let source = TargetDesc { attachments }.source().unwrap();
    host.query_mut::<IRenderTargetsAbi>()
        .unwrap()
        .create_target(source.as_com_ref())
        .into_result()
        .unwrap()
}

const SOURCE: &[u8] = br#"(module
    (texture_depth image fragment 0)
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
        (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
        (return (vec4 (index p i) 0.75 1.0)))
    (fragment prepass () (returns void) (return))
    (fragment test () (returns vec4 (location 0)) (return (vec4 0.0 1.0 0.0 1.0)))
    (fragment sample_z () (returns vec4 (location 0))
        (return (vec4 (load image (ivec2 0) 0) (load image (ivec2 3 1) 0) 0.0 1.0))))"#;

/// Depth-only writes z=.75 over a host clear of zero. Clear the left
/// half to .25. A subsequent LessEqual draw must touch just the right.
enum Draw<'a> {
    Prepass,
    Test,
    Sample(&'a ComArc<ITextureAbi>),
    /// Test, update or inspect the stencil plane at a known depth.
    Stencil(GpuStencilState, GpuFrontFace, GpuCompare),
}
fn block(host: &mut Device, resources: &ComArc<IRenderResourcesAbi>, draw: Draw<'_>) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(SOURCE.to_vec());
    let mut desc = PipelineDesc::default();
    let mut pair = None;
    let entry: &[u8] = match draw {
        Draw::Prepass => {
            desc.state.blend = GpuBlendState::no_color();
            desc.state.depth.write = true;
            b"prepass"
        }
        Draw::Test => {
            // Keep the comparison away from the stored value despite depth quantization.
            desc.state.depth.far = 0.75;
            desc.state.depth.compare = GpuCompare::LessEqual;
            b"test"
        }
        Draw::Stencil(state, winding, compare) => {
            desc.state.stencil = ComOption::Some(state);
            desc.state.rasterization.front_face = winding;
            desc.state.depth.compare = compare;
            b"test"
        }
        Draw::Sample(image) => {
            let imported = host.import_texture(resources.as_com_ref(), image.as_com_ref()).unwrap();
            let sampler = host.create_sampler(resources.as_com_ref(), Default::default()).into_result().unwrap();
            pair = Some((imported, sampler));
            desc.bindings.push(GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType {
                    dimension: GpuTextureDimension::D2,
                    sample: GpuSampleType::Depth,
                }),
            });
            b"sample_z"
        }
    };
    let mut compile = |stage, entry: &[u8]| {
        host.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = compile(GpuShaderStage::Vertex, b"vs");
    let fs = compile(GpuShaderStage::Fragment, entry);
    let pipeline = host
        .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = host.begin_frame().into_result().unwrap();
    let mut view = host
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: FULL, target: FULL }, resources.as_com_ref())
        .into_result()
        .unwrap();
    host.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    if let Some((image, sampler)) = &pair {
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
    if matches!(draw, Draw::Prepass) {
        host.push_clip(view.as_com_mut(), Rect { width: 2, ..FULL }).into_result().unwrap();
        host.clear_depth(view.as_com_mut(), 0.25).into_result().unwrap();
        host.pop(view.as_com_mut()).into_result().unwrap();
    }
    host.end_view(view.as_com_mut()).into_result().unwrap();
    let block = host.take_block(frame.as_com_mut()).into_result().unwrap();
    host.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Depth imports require read_depth even when the destination has no depth plane.
/// Keep the group alive through submission of its independently recorded block.
fn sample_on_color_target(
    device: &mut Device,
    destination: &Surface,
    image: &ComArc<ITextureAbi>,
) -> (ComBox<IRenderResourceGroupAbi>, ComBox<IRenderViewBlockAbi>) {
    let denied = device
        .create_group(Default::default(), destination.as_com_ref(), color_permissions())
        .into_result()
        .unwrap();
    assert_eq!(
        device
            .import_texture(denied.resources().into_result().unwrap().as_com_ref(), image.as_com_ref())
            .err()
            .unwrap()
            .status,
        RENDER_E_PERMISSION
    );
    let allowed = device
        .create_group(
            Default::default(),
            destination.as_com_ref(),
            RenderGroupPermissions { read_depth: true, ..color_permissions() },
        )
        .into_result()
        .unwrap();
    let resources = allowed.resources().into_result().unwrap();

    // The group can read imported depth. A local comparison still needs an
    // attachment. Vary only the compare function on an otherwise valid pipeline.
    let source = Bytes::source(SOURCE.to_vec());
    let mut compile = |stage, entry: &[u8]| {
        device
            .create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vs = compile(GpuShaderStage::Vertex, b"vs");
    let fs = compile(GpuShaderStage::Fragment, b"test");
    let mut pipeline = |compare| {
        let mut desc = PipelineDesc::default();
        desc.state.depth.compare = compare;
        desc.state.depth.write = false;
        device
            .create_pipeline(resources.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
    };
    assert_eq!(pipeline(GpuCompare::Less).err(), Some(NC_E_INVALID_ARG));
    drop(pipeline(GpuCompare::Always).unwrap());
    let sample = block(device, &resources, Draw::Sample(image));
    (allowed, sample)
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn depth_only_load_discard_and_sampling_use_the_selected_storage() {
    let _session = native_session();
    let mut native = window();
    let device = &mut native.window.device;
    let caps = device.capabilities().into_result().unwrap();
    let mut tested = 0;
    for format in [F::Depth16Unorm, F::Depth24Unorm, F::Depth32Float] {
        let mut desc = GpuAttachmentDesc::color(EXTENT);
        desc.texture.format = format;
        let support = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        assert_eq!(caps.texture_support(desc.texture, 1).into_result(), Ok(support.attachment));
        let depth = device.query_mut::<IRenderTargetsAbi>().unwrap().create_attachment(desc).into_result();
        if support.attachment == GpuSupport::Unsupported {
            assert_eq!(depth.err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        eprintln!("Depth attachment {format:?}");
        tested += 1;
        let depth = depth.unwrap();
        let color = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .create_attachment(GpuAttachmentDesc::color(EXTENT))
            .into_result()
            .unwrap();
        let only = select_depth(device, &depth, None);
        let both = select_depth(device, &depth, Some(&color));
        let info = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .target_info(only.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!(info.depth, ComOption::Some(GpuTargetFormat::Texture(format)));
        assert!(info.colors.iter().all(|v| matches!(v, ComOption::None)));
        let group = device
            .create_group(
                Default::default(),
                only.as_com_ref(),
                RenderGroupPermissions {
                    write_depth: true,
                    clear_depth: true,
                    write_resources: true,
                    ..RenderGroupPermissions::none()
                },
            )
            .into_result()
            .unwrap();
        let z = group.resources().into_result().unwrap();
        let normal = device
            .create_group(
                Default::default(),
                both.as_com_ref(),
                RenderGroupPermissions { read_depth: true, ..color_permissions() },
            )
            .into_result()
            .unwrap();
        let c = normal.resources().into_result().unwrap();
        let mut pre = pass(0, 0);
        pre.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::Clear,
            store: GpuStore::Store,
            clear: 0.,
        });
        let mut load = pass(1, 0);
        load.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::Load,
            store: GpuStore::Store,
            clear: f32::NAN,
        });
        submit(device, &both, load, vec![], RENDER_E_STATE);
        let first = block(device, &z, Draw::Prepass);
        submit(device, &only, pre, vec![first], NC_OK);
        let image = device
            .query_mut::<IRenderTargetsAbi>()
            .unwrap()
            .completed_attachment(depth.as_com_ref())
            .into_result()
            .unwrap();
        let compare = block(device, &c, Draw::Test);
        submit(device, &both, load, vec![compare], NC_OK);
        assert_eq!(read(device, &both, 0, NC_OK), [RED, RED, GREEN, GREEN, RED, RED, GREEN, GREEN]);
        pre.depth = ComOption::Some(GpuDepthOps {
            load: GpuLoad::DontCare,
            store: GpuStore::Discard,
            clear: f32::NAN,
        });
        submit(device, &only, pre, vec![], NC_OK);
        assert_eq!(
            device
                .query_mut::<IRenderTargetsAbi>()
                .unwrap()
                .completed_attachment(depth.as_com_ref())
                .into_result()
                .err(),
            Some(NC_E_NOT_FOUND)
        );
        submit(device, &both, load, vec![], RENDER_E_STATE);
        assert_eq!(read(device, &both, 0, NC_OK), [RED, RED, GREEN, GREEN, RED, RED, GREEN, GREEN]);
        let destination = color_target(device, F::Rgba8Unorm);
        let convenience = device.create_surface(RenderSurfaceDesc::Image(EXTENT)).into_result().unwrap();
        let (_explicit_group, sample) = sample_on_color_target(device, &destination, &image);
        let (_image_group, image_sample) = sample_on_color_target(device, &convenience, &image);
        drop(image);
        submit(device, &destination, pass(1, 0), vec![sample], NC_OK);
        assert_eq!(read(device, &destination, 0, NC_OK), [[64, 191, 0, 255]; 8]);
        let render = RenderInfo { size: EXTENT, ..super::info() };
        device
            .render_image(convenience.as_com_ref(), render, stream(vec![image_sample]).as_com_ref())
            .unwrap();
        assert_eq!(read(device, &convenience, 0, NC_OK), [[64, 191, 0, 255]; 8]);
    }
    if cfg!(feature = "wgpu") && tested == 0 {
        eprintln!("No single-sample depth attachment with copy and comparison support on this adapter");
    } else {
        assert!(tested > 0);
    }
}

mod queries;
mod stencil;
