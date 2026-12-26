//! Native mapping regressions share the production context and completion path.
use super::*;

/// SubData and TexSubImage retain fixed native names through repeated completed writes.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn uploaded_resource_slots_keep_native_names_across_uploads() {
    let _session = super::super::tests::NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("persistent mappings", 8, 8).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: The current SDL context is moved into Core with its matching dispatch.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    // SAFETY: This unique context and its actual parent window become Core-owned.
    let core = unsafe { Core::from_sdl(gl.clone(), window, context) }.unwrap();
    let mut executor = Executor::new(core.clone());
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(core).unwrap();
    let domain = gpu.group(Default::default(), Default::default()).unwrap();
    let resources = domain.resources().into_result().unwrap();
    let foreign = super::super::tests::ForeignState::new(gl.clone());
    // Both upload paths must detach the target from neutral state. Exercise
    // the second write only after the first backing is reusable.
    use crate::render::geometry::{create_geometry, GeometryDesc};
    for indexed in [false, true] {
        let mut buffer = gpu
            .create_dynamic_buffer(resources.as_com_ref(), GpuBufferDesc::Vertex { element_count: 4, stride: 4 })
            .into_result()
            .unwrap();
        let mut mesh = create_geometry(
            gpu.encoder(),
            resources.as_com_ref(),
            GeometryDesc::IndexedU32 {
                streams: &[],
                indices: &[0; 4],
                update: GpuBufferUpdate::Dynamic,
            },
            &[GpuDrawRange { first: 0, count: 4 }],
        )
        .unwrap();
        let mut first = None;
        for fill in [1u8, 2] {
            let source = if indexed {
                gpu.update_indices_u32(mesh.as_com_mut(), neocogi_com_sdk::NcCopyFromBufferOffset::new(0, &[u32::from(fill); 4]))
                    .into_result()
                    .unwrap();
                gpu.tables().geometries.get(mesh.as_com_ref()).unwrap().capture(0, 1).unwrap().1.unwrap().buffer
            } else {
                crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 16]).unwrap();
                gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap()
            };
            foreign.bind();
            let backing = source.native(&mut Preparation { executor: &mut executor }).unwrap();
            assert_eq!(*first.get_or_insert(backing.raw), backing.raw);
            // SAFETY: The preparation context owns the current bindings.
            unsafe {
                for binding in [glow::VERTEX_ARRAY_BINDING, glow::ELEMENT_ARRAY_BUFFER_BINDING, glow::ARRAY_BUFFER_BINDING] {
                    assert_eq!(gl.get_parameter_i32(binding), 0);
                }
            }
            drop((source, backing));
            executor.complete().unwrap();
            // SAFETY: Finish on the same context before the next refresh.
            unsafe { gl.finish() };
            executor.collect().unwrap();
        }
    }
    executor.collect().unwrap();
    for usage in [GpuBufferUpdate::Dynamic, GpuBufferUpdate::Streamed] {
        let mut create = |desc| {
            if usage == GpuBufferUpdate::Dynamic {
                gpu.create_dynamic_buffer(resources.as_com_ref(), desc)
            } else {
                gpu.create_streamed_buffer(resources.as_com_ref(), desc)
            }
            .into_result()
            .unwrap()
        };
        let mut buffer = create(GpuBufferDesc::Uniform { byte_len: 260 });
        let mut image = create(GpuBufferDesc::Texture {
            size: Size { width: 2, height: 2 },
            format: GpuTextureFormat::Rgba8Unorm,
            mip_count: 1,
        });
        let slots = if usage == GpuBufferUpdate::Dynamic { 1 } else { 3 };
        // Hold the first dynamic versions so only the lazy spare is available.
        // Native ownership of that spare must exclude writes until retirement.
        let pinned = (usage == GpuBufferUpdate::Dynamic).then(|| {
            (
                gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap(),
                gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap(),
            )
        });
        let mut expected = Vec::new();
        let mut retained_versions = Vec::new();
        for fill in 1..=8u8 {
            crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 260]).unwrap();
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &[fill; 16]).unwrap();
            let source = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
            let pixels = gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap();
            // A valid application's PBO/strides must not change the CPU source addressed on creation or refresh.
            foreign.bind();
            let backing = source.native(&mut Preparation { executor: &mut executor }).unwrap();
            let texture = pixels.native(&mut Preparation { executor: &mut executor }).unwrap();
            let identity = (backing.raw, texture.raw);
            if expected.len() < slots {
                assert!(!expected.contains(&identity));
                expected.push(identity);
                // Force every reserved streamed slot to be realized before releasing captures.
                retained_versions.push((source.clone(), pixels.clone()));
            } else {
                assert!(expected.contains(&identity), "completed uploads must reuse the existing native slots");
            }
            // Inspect the real GL uniform allocation, including its creation usage hint.
            // SAFETY: This context owns the live buffer and all reads stay within its capacity.
            unsafe {
                gl.bind_buffer(glow::UNIFORM_BUFFER, Some(backing.raw));
                assert_eq!(
                    gl.get_buffer_parameter_i32(glow::UNIFORM_BUFFER, glow::BUFFER_USAGE) as u32,
                    if usage == GpuBufferUpdate::Dynamic {
                        glow::DYNAMIC_DRAW
                    } else {
                        glow::STREAM_DRAW
                    }
                );
                let pointer = gl.map_buffer_range(glow::UNIFORM_BUFFER, 0, 272, glow::MAP_READ_BIT);
                assert!(!pointer.is_null());
                assert_eq!(&std::slice::from_raw_parts(pointer, 272)[..260], &[fill; 260]);
                assert_eq!(&std::slice::from_raw_parts(pointer, 272)[260..], &[0; 12]);
                gl.unmap_buffer(glow::UNIFORM_BUFFER);
            }
            assert_eq!(super::super::tests::read_image(&gl, &texture, 2, 2), [fill; 16]);
            drop((source, pixels));
            if usage == GpuBufferUpdate::Dynamic {
                assert_eq!(
                    crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 4]),
                    Err(RENDER_E_BUSY)
                );
                assert_eq!(
                    crate::gpu::testing::write_buffer(&mut gpu, image.as_com_mut(), 0, &[fill; 4]),
                    Err(RENDER_E_BUSY)
                );
            }
            drop((backing, texture));
            executor.complete().unwrap();
            // SAFETY: The current context completes issued uploads before the completion poll.
            unsafe { gl.finish() };
            executor.collect().unwrap();
            if retained_versions.len() == slots {
                retained_versions.clear();
            }
            crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 4]).unwrap();
            crate::gpu::testing::write_buffer(&mut gpu, image.as_com_mut(), 0, &[fill; 4]).unwrap();
        }
        drop((pinned, buffer, image));
        gpu.tables();
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes(resources.as_com_ref()).unwrap(), 0);
    }
}

/// Exact COM spans and offset-at-capacity ranges draw correctly with initialized native tails.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn logical_uniform_spans_use_private_native_extents() {
    use crate::render::RendererBackend;
    let _session = super::super::tests::NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("private uniform extent", 8, 8).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: the selected SDL context supplies this dispatch and transfers into its physical Core.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let core = unsafe { Core::from_sdl(gl.clone(), window, context) }.unwrap();
    let mut renderer = super::super::GLRenderer::new(core.clone(), 8, 8).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(core).unwrap();
    let domain = gpu.group(Default::default(), Default::default()).unwrap();
    let resources = domain.resources().into_result().unwrap();
    use crate::gpu::testing::uniforms;
    uniforms::verify_separate_stages(&mut gpu, &resources, |gpu, owner| {
        uniforms::center_pixel(gpu, &mut renderer, owner.as_com_ref())
    });
    for usage in [GpuBufferUpdate::Static, GpuBufferUpdate::Dynamic, GpuBufferUpdate::Streamed] {
        for members in 1..=8 {
            for offset in [0, 256] {
                let fixture = crate::gpu::testing::uniforms::fixture(&mut gpu, &resources, members, offset, usage);
                let logical_len = offset as usize + members as usize * 4;
                let native_len = logical_len.next_multiple_of(16);
                let source = gpu.buffer_snapshot(resources.as_com_ref(), fixture.buffer.as_com_ref()).unwrap();
                let backing = source.native(&mut Preparation { executor: &mut renderer.generic }).unwrap();
                // SAFETY: inspect initialized storage only after checking the actual allocation size.
                unsafe {
                    gl.bind_buffer(glow::UNIFORM_BUFFER, Some(backing.raw));
                    assert_eq!(gl.get_buffer_parameter_i32(glow::UNIFORM_BUFFER, glow::BUFFER_SIZE), native_len as i32);
                    let pointer = gl.map_buffer_range(glow::UNIFORM_BUFFER, 0, native_len as i32, glow::MAP_READ_BIT);
                    assert!(!pointer.is_null());
                    let bytes = std::slice::from_raw_parts(pointer, native_len);
                    assert!(bytes[..offset as usize].iter().all(|value| *value == 0xa5));
                    assert!(bytes[logical_len..].iter().all(|value| *value == 0));
                    gl.unmap_buffer(glow::UNIFORM_BUFFER);
                }
                let pixel = uniforms::center_pixel(&mut gpu, &mut renderer, fixture.block.as_com_ref());
                assert_eq!(pixel, [255, 0, 0, 255], "members={members}, offset={offset}, usage={usage:?}");
                drop((backing, source, fixture));
                // SAFETY: complete this context's issued work before retiring the fixture.
                unsafe { gl.finish() };
                renderer.maintain().unwrap();
            }
        }
    }
}

/// Checked private rounding rejects overflow before constructing any native buffer.
#[test]
fn native_uniform_extent_checks_rounding_and_signed_gl_capacity() {
    for (logical, native) in [(4, 16), (8, 16), (12, 16), (16, 16), (20, 32), (260, 272)] {
        assert_eq!(uniform_extent(logical).unwrap(), native);
    }
    assert!(uniform_extent(u64::MAX).is_err());
    assert!(uniform_extent(i32::MAX as u64).is_err());
    assert_eq!(uniform_extent(i32::MAX as u64 - 15).unwrap(), i32::MAX - 15);
}
