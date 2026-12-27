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
    use crate::render::geometry::{create_geometry, GpuGeometryDesc, GpuIndexDesc, GpuIndexData};
    for indexed in [false, true] {
        let mut buffer = gpu
            .create_buffer(
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 16,
                    usage: GpuBufferUsage::VERTEX,
                    update: GpuBufferUpdate::Dynamic,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let mut mesh = create_geometry(
            &mut gpu.encoder(),
            resources.as_com_ref(),
            GpuGeometryDesc {
                primitive: Default::default(),
                streams: &[],
                indices: Some(GpuIndexDesc {
                    data: GpuIndexData::U32(&[0; 4]),
                    update: GpuBufferUpdate::Dynamic,
                }),
                ranges: &[GpuDrawRange { first: 0, count: 4 }],
            },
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
            if first.is_none() {
                foreign.bind();
                executor.reserve_buffer(&source).unwrap();
                assert!(source.native.idle());
                assert_eq!(source.dirty_range(), 0..source.bytes().len());
            }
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
        let mut buffer = gpu
            .create_buffer(
                resources.as_com_ref(),
                GpuBufferDesc {
                    byte_len: 260,
                    usage: GpuBufferUsage::UNIFORM,
                    update: usage,
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        // Repeated uploads to level one exercise the same native
        // names and staging capacity with a nonzero byte offset.
        let mip = u32::from(cfg!(feature = "extended-rendering"));
        let size = Size { width: 2 << mip, height: 2 << mip };
        let mut image = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc {
                    mip_count: mip + 1,
                    ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, usage)
                },
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let slots = if usage == GpuBufferUpdate::Dynamic { 1 } else { 3 };
        // Pin two linear captures and the first texture. The last slot
        // cannot be reused while its native owner survives.
        let pinned = (usage == GpuBufferUpdate::Dynamic).then(|| {
            (
                gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap(),
                {
                    crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[0]).unwrap();
                    gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap()
                },
                gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap(),
            )
        });
        let mut expected = Vec::new();
        let mut retained_versions = Vec::new();
        for fill in 1..=8u8 {
            crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 260]).unwrap();
            crate::gpu::testing::write_mip(&mut gpu, image.as_com_mut(), mip, Rect { x: 0, y: 0, width: 2, height: 2 }, &[fill; 16]).unwrap();
            let source = gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()).unwrap();
            let pixels = gpu.texture_snapshot(resources.as_com_ref(), image.as_com_ref()).unwrap();
            // A valid application's PBO/strides must not change the CPU source addressed on creation or refresh.
            if expected.len() < slots {
                foreign.bind();
                executor.reserve_buffer(&source).unwrap();
                assert!(source.native.idle());
                assert_eq!(source.dirty_range(), 0..source.bytes().len());
            }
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
            assert_eq!(super::super::tests::read_mip(&gl, &texture, mip, 2, 2), [fill; 16]);
            drop((source, pixels));
            if usage == GpuBufferUpdate::Dynamic {
                crate::gpu::testing::write_buffer(&mut gpu, buffer.as_com_mut(), 0, &[fill; 4]).unwrap();
                assert!(matches!(gpu.buffer_snapshot(resources.as_com_ref(), buffer.as_com_ref()), Err(RENDER_E_BUSY)));
                assert_eq!(
                    crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]),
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
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]).unwrap();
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
    verify_shared_uniform(&mut gpu, &mut renderer, &resources, &gl);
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

/// Use one streamed allocation as both a 20-byte uniform and the three
/// positions immediately following it. Keep three draws for delayed replay.
fn verify_shared_uniform(
    gpu: &mut crate::gpu::testing::TestDevice<Backend>,
    renderer: &mut super::super::GLRenderer,
    resources: &neocogi_com_sdk::ComArc<IRenderResourcesAbi>,
    gl: &glow::Context,
) {
    use crate::render::{
        RendererBackend,
        geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream},
        source::{Bytes, PipelineDesc},
    };
    use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset};
    use crate::gpu::testing::uniforms::center_pixel;
    let group = resources.as_com_ref();
    let code = Bytes::source(
        br#"(module
        (struct Values (a f32) (b f32) (c f32) (d f32) (red f32))
        (uniform values Values fragment 0)
        (vertex vs ((p vec2 (location 0))) (returns vec4 (builtin position)) (return (vec4 p 0.5 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 (. values red) 0.0 0.0 1.0))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(group, GpuShaderStage::Vertex, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(group, GpuShaderStage::Fragment, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 8,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 2, GpuVertexConversion::Float)],
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::Uniform(20),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(group, desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut buffer = gpu
        .create_buffer(
            group,
            GpuBufferDesc {
                byte_len: 44,
                usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM | GpuBufferUsage::COPY_SRC,
                update: GpuBufferUpdate::Streamed,
            },
            ComOption::None,
        )
        .into_result()
        .unwrap();
    let mesh = create_geometry(
        &mut gpu.encoder(),
        group,
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[Some(GpuVertexStream {
                buffer: buffer.as_com_ref(),
                offset: 20,
                stride: 8,
                element_count: 3,
            })],
            indices: None,
            ranges: &[GpuDrawRange { first: 0, count: 3 }],
        },
    )
    .unwrap();
    let mut replay = Vec::new();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    for round in 0..3 {
        for i in 0..3 {
            let red = 20 + round * 60 + i * 10;
            let data: Vec<_> = [0., 0., 0., 0., f32::from(red) / 255., -1., -1., 3., -1., -1., 3.]
                .into_iter()
                .flat_map(f32::to_le_bytes)
                .collect();
            gpu.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(0, &data))
                .into_result()
                .unwrap();
            let mut frame = gpu.begin_frame().into_result().unwrap();
            let mut view = gpu
                .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, group)
                .into_result()
                .unwrap();
            gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
            gpu.bind_uniform_buffer(view.as_com_mut(), GpuShaderStage::Fragment, 0, buffer.as_com_ref(), 0, 20)
                .into_result()
                .unwrap();
            gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
            gpu.end_view(view.as_com_mut()).into_result().unwrap();
            let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
            gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
            let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let Command::Draw(draw) = block.commands().last().unwrap() else {
                panic!("missing logical draw")
            };
            assert!(Rc::ptr_eq(&draw.vertex_buffers[0].buffer, &draw.uniforms[0].data.buffer));
            // Retire the invalidated copy from the previous rotation before
            // measuring this revision's independent charge.
            renderer.maintain().unwrap();
            let before = gpu.live_bytes(group).unwrap();
            let mut first = None;
            for _ in 0..2 {
                let prepared = renderer.prepare_block(&block, false).unwrap();
                let PreparedCommand::Draw(draw) = prepared.data.commands.last().unwrap() else {
                    panic!("missing GL draw")
                };
                let (_, copy, offset, len) = &draw.uniforms[0];
                assert_eq!((*offset, *len), (0, 32));
                assert_eq!(*first.get_or_insert(copy.raw), copy.raw);
                let (_, shared, base) = &draw.vertices[0];
                assert_eq!(*base, 20);
                assert_ne!(copy.raw, shared.raw);
                assert_eq!(gpu.live_bytes(group).unwrap(), before + 32, "round={round} draw={i}");
                // SAFETY: both buffers are live in the current GL context.
                // Check the native capacity before mapping and unmap before drawing.
                unsafe {
                    for (name, wanted) in [(copy.raw, 32usize), (shared.raw, 48)] {
                        gl.bind_buffer(glow::UNIFORM_BUFFER, Some(name));
                        assert_eq!(gl.get_buffer_parameter_i32(glow::UNIFORM_BUFFER, glow::BUFFER_SIZE), wanted as i32);
                        let ptr = gl.map_buffer_range(glow::UNIFORM_BUFFER, 0, wanted as i32, glow::MAP_READ_BIT);
                        assert!(!ptr.is_null());
                        let bytes = std::slice::from_raw_parts(ptr, wanted);
                        let active = if wanted == 32 { 20 } else { 44 };
                        assert_eq!(&bytes[..active], &data[..active]);
                        assert!(bytes[active..].iter().all(|v| *v == 0));
                        gl.unmap_buffer(glow::UNIFORM_BUFFER);
                    }
                    gl.bind_buffer(glow::UNIFORM_BUFFER, None);
                }
            }
            replay.push((owner, red));
        }
        for (owner, red) in replay.drain(..).rev() {
            assert_eq!(center_pixel(gpu, renderer, owner.as_com_ref()), [red, 0, 0, 255]);
        }
        // SAFETY: Finish only this test's owning context before the next complete ring.
        unsafe { gl.finish() };
        renderer.maintain().unwrap();
    }
}
