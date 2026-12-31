//! Exercise the storage release predicate and drain order through the generated
//! interfaces. Inspect the interval between public destruction and collection.
use super::*;
use neocogi_com_sdk::ComOption;

/// Repeat a complete lifecycle with the same device so every family must
/// reclaim its vacancies. Geometry unlinks immediately. Among the queued
/// families only frames and views bypass the draw checkpoint.
#[test]
fn every_family_expires_once_and_reuses_its_slots() {
    let mut gpu = new_device(ComArc::new(
        neocogi_platform::render::compiler::CompilerObject::new(neocogi_platform::render::shader::ShaderTarget::Wgsl).unwrap(),
    ));
    let size = Size { width: 2, height: 2 };

    // Borrow the tables before dropping the handle. Calling tables() again
    // would collect the release and invalidate the observation.
    macro_rules! release {
        ($field:ident, $owner:ident, $storage:expr) => {{
            let tables = gpu.tables();
            let before = tables.$field.occupied();
            let observer = tables.$field.observe($owner.as_com_ref()).unwrap();
            assert!(!tables.$field.has_releases());
            drop($owner);
            assert_eq!(observer.strong_count(), 0);
            assert_eq!(tables.$field.resolve(&observer).err(), Some(NC_E_DROPPED));
            assert!(tables.$field.has_releases());
            assert_eq!(tables.has_resource_releases(), $storage, "{}", stringify!($field));
            tables.drain_releases();
            assert!(!tables.$field.has_releases());
            assert_eq!(tables.$field.occupied(), before - 1);
            tables.drain_releases();
            assert_eq!(tables.$field.occupied(), before - 1);
            tables.$field.slot_count()
        }};
        ($field:ident, $owner:ident) => {
            release!($field, $owner, true)
        };
    }

    let mut previous = None;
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
        let pin = gpu.tables().attachments.get(attachment.as_com_ref()).unwrap().clone();
        let image = crate::gpu::testing::Image::ordinary(gpu.core(), size, 1);
        let exported = gpu.export_native(image).unwrap();
        assert_eq!(exported.size().into_result().unwrap(), size);
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let mut view = gpu.begin_view(frame.as_com_mut(), surface.as_com_ref(), root()).into_result().unwrap();
        gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();

        // A clone never creates a new row or sends an early notification.
        let tables = gpu.tables();
        drop((surface.clone(), attachment.clone(), exported.clone()));
        assert!(!tables.has_resource_releases());
        let high_water = [
            release!(buffers, buffer),
            release!(pages, page),
            {
                let tables = gpu.tables();
                assert_eq!(tables.geometries.occupied(), 1);
                let capacity = tables.geometries.capacity();
                drop(mesh);
                assert_eq!(tables.geometries.occupied(), 0);
                assert!(!tables.has_resource_releases());
                capacity
            },
            release!(gpu_textures, texture),
            release!(samplers, sampler),
            release!(shaders, shader),
            release!(pipelines, pipeline),
            release!(batches, batch),
            release!(surfaces, surface),
            release!(textures, exported),
            release!(blocks, block),
            release!(frames, frame, false),
            release!(views, view, false),
            release!(attachments, attachment),
            {
                let tables = gpu.tables();
                assert!(tables.images.resolve(&Rc::downgrade(&pin)).is_ok());
                let observer = Rc::downgrade(&pin);
                drop(pin);
                assert_eq!(observer.strong_count(), 0);
                assert_eq!(tables.images.slot_count(), 1);
                assert!(tables.images.has_releases());
                assert!(tables.has_resource_releases());
                tables.drain_releases();
                tables.drain_releases();
                assert_eq!(tables.images.occupied(), 0);
                assert!(!tables.has_resource_releases());
                tables.images.slot_count()
            },
        ];
        if let Some(old) = previous.replace(high_water) {
            assert_eq!(old, high_water);
        }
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
    drop(sampler); // Leave one release in flight alongside the live handles.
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
        let observer = gpu.tables().pages.observe(page.as_com_ref()).unwrap();
        drop((page, buffer));
        assert_eq!(observer.strong_count(), 0);
        if second_draw {
            assert_eq!(gpu.draw(view.as_com_mut(), 3, 1, 0), ComResult::Err(NC_E_DROPPED));
            assert_eq!(gpu.take_block(frame.as_com_mut()).into_result().err(), Some(NC_E_DROPPED));
            gpu.abort_frame(frame.as_com_mut()).into_result().unwrap();
        } else {
            drop(pipeline);
            assert_eq!(gpu.tables().pages.occupied(), 0);
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
            let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            assert_eq!(block.draw_at(0).unwrap().uniforms[0].data.bytes(), &[42; 64]);
        }
    }
}
