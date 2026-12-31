//! Exercise final release and revocation through generated interfaces.
use super::*;
use neocogi_com_sdk::ComOption;

/// Repeat a full lifecycle. Every observer must expire on final release
/// even when no device call intervenes.
#[test]
fn every_family_expires_immediately_without_collection() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let size = Size { width: 2, height: 2 };

    macro_rules! release {
        ($owner:ident) => {{
            let observer = gpu.resources().observe($owner.as_com_ref()).unwrap();
            drop($owner);
            assert!(observer.upgrade().is_none());
        }};
    }

    for _ in 0..2 {
        let surface = gpu.framebuffer().unwrap();
        let pipeline = vertex_pipeline(&mut gpu, &surface);
        let shader = gpu
            .create_shader(
                GpuShaderStage::Vertex,
                bytes(VERTICES.as_bytes().to_vec()).as_com_ref(),
                NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap();
        let buffer = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 36,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                ComOption::Some(bytes(vec![0; 36]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let page = gpu.current_buffer_page(buffer.as_com_ref()).into_result().unwrap();
        let mesh = triangle(&mut gpu, &page);
        let texture = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
                ComOption::None,
            )
            .into_result()
            .unwrap();
        let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
        let batch = gpu.create_batch().into_result().unwrap();
        let attachment = gpu.targets().create_attachment(GpuAttachmentDesc::color(size)).into_result().unwrap();
        let pin = gpu.resources().get(attachment.as_com_ref()).unwrap().read().clone();
        let image = crate::gpu::testing::Image::ordinary(gpu.core(), size, 1);
        let exported = gpu.export_native(image).unwrap();
        assert_eq!(exported.size().into_result().unwrap(), size);
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();

        // Shared COM clones retain one owner until the last reference drops.
        drop((surface.clone(), attachment.clone(), exported.clone()));
        release!(buffer);
        release!(page);
        release!(mesh);
        release!(texture);
        release!(sampler);
        release!(shader);
        release!(pipeline);
        release!(batch);
        release!(surface);
        release!(exported);
        release!(block);
        release!(frame);
        release!(view);
        release!(attachment);
        let observer = Rc::downgrade(&pin);
        drop(pin);
        assert_eq!(observer.strong_count(), 0);
    }
}

/// Device destruction must release storage and recorded work even while
/// application handles survive. The view shell retains only its own count.
#[test]
fn device_drop_reclaims_resources_before_surviving_handles_are_released() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let core = Rc::downgrade(&gpu.core());
    let account = gpu.account().unwrap();
    let surface = gpu.framebuffer().unwrap();
    let page = positions(&mut gpu, vec![0; 36]);
    let geometry = triangle(&mut gpu, &page);
    let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
    assert!(account.live_resources() > 0 && account.live_bytes() > 0 && account.pending_bytes() > 0);
    drop(sampler); // Mix expired observers and surviving owners.
    drop(gpu);
    assert!(core.upgrade().is_none());
    assert_eq!(
        (account.live_resources(), account.live_bytes(), account.linear_bytes(), account.pending_bytes()),
        (0, 0, 0, 0)
    );
    assert_eq!(account.live_views(), 1);
    drop((view, frame, geometry, page, surface));
    assert_eq!(account.live_views(), 0);
}

/// An unused instance does not participate in capture. A required uniform
/// must be live at each draw but may die before sealing a successful draw.
#[test]
fn final_release_before_sealing_preserves_only_already_captured_uniforms() {
    for second_draw in [false, true] {
        let mut gpu = new_device(ComArc::new(
            neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
        ));
        let surface = gpu.framebuffer().unwrap();
        let pipeline = transform_pipeline(&mut gpu, &surface);
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let mut buffer = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 64,
                    usage: GpuBufferUsage::UNIFORM,
                    memory: GpuMemory::Upload,
                },
                ComOption::None,
            )
            .into_result()
            .unwrap();
        let page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[42; 64]).unwrap();
        gpu.bind_uniform_buffer(
            view.as_com_mut(),
            GpuShaderStage::Vertex,
            0,
            page.as_com_ref(),
            GpuBufferRange { offset: 0, byte_len: 64 },
        )
        .into_result()
        .unwrap();
        let unused = positions(&mut gpu, vec![0; 36]);
        gpu.bind_instance_buffer(
            view.as_com_mut(),
            7,
            unused.as_com_ref(),
            GpuVertexStreamInfo { offset: 0, stride: 12, element_count: 3 },
        )
        .into_result()
        .unwrap();
        drop(unused);
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        let observer = gpu.resources().observe(page.as_com_ref()).unwrap();
        drop((page, buffer));
        assert_eq!(observer.strong_count(), 0);
        if second_draw {
            assert_eq!(gpu.draw(view.as_com_mut(), 3, 1, 0), ComResult::Err(NC_E_DROPPED));
            assert_eq!(gpu.take_block(frame.as_com_mut()).into_result().err(), Some(NC_E_DROPPED));
            gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        } else {
            drop(pipeline);
            assert_eq!(gpu.resources().occupied::<IGpuBufferPageAbi>(), 0);
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
            let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            assert_eq!(block.draw_at(0).unwrap().uniforms[0].data.bytes(), &[42; 64]);
        }
    }
}

/// A sealed block retains exactly one reference per draw to each backing.
#[test]
fn indexed_draws_retain_only_the_captured_versions() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let surface = gpu.framebuffer().unwrap();
    let page = positions(&mut gpu, vec![0; 36]);
    let pipeline = vertex_pipeline(&mut gpu, &surface);
    let mesh = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                page: page.as_com_ref(),
                offset: 0,
                stride: 12,
                element_count: 3,
            })],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2]),
                sets_per_page: 0,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let index = gpu
        .resources()
        .get(mesh.as_com_ref())
        .unwrap()
        .with(|g| Ok(Rc::downgrade(&g.index_slots()[0])))
        .unwrap();
    let selected = Rc::downgrade(&gpu.pipeline_snapshot(pipeline.as_com_ref()).unwrap());
    let vertex = Rc::downgrade(&gpu.page_snapshot(page.as_com_ref()).unwrap());
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
    let counts = || [index.strong_count(), vertex.strong_count(), selected.strong_count()];
    let before = counts();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    assert_eq!(before, counts());
    for i in 1..=2 {
        gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
        assert_eq!(counts(), before.map(|x| x + i));
    }
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    assert_eq!(counts(), before.map(|x| x + 2));
    drop((mesh, page, pipeline));
    assert_eq!(counts(), [2, 2, 2]);
    drop(block);
    assert_eq!(counts(), [0, 0, 0]);
}

/// Both ownership modes preserve the concrete handle through SDK dispatch.
#[test]
fn interface_round_trips_recover_the_same_payload() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let before = gpu.resources().observe(sampler.as_com_ref()).unwrap();
    let unknown = sampler.query::<neocogi_com_sdk::IUnknown>().ok().unwrap();
    let sampler = unknown.query::<IGpuSamplerAbi>().ok().unwrap();
    assert!(before.ptr_eq(&gpu.resources().observe(sampler.as_com_ref()).unwrap()));

    let core = gpu.core();
    let image = gpu
        .export_native(crate::gpu::testing::Image::ordinary(core, Size { width: 1, height: 1 }, 1))
        .unwrap();
    let before = gpu.resources().observe(image.as_com_ref()).unwrap();
    let weak = image.downgrade();
    let parent = image.query::<IRenderDriverBoundAbi>().unwrap();
    drop(image);
    let recovered = parent.query::<ITextureAbi>().unwrap();
    drop(parent);
    let promoted = weak.upgrade().unwrap().unwrap();
    drop(recovered);
    assert!(before.ptr_eq(&gpu.resources().observe(promoted.as_com_ref()).unwrap()));
    drop(promoted);
    assert!(before.upgrade().is_none());
}
