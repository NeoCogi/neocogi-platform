//! Native GPU checks for fallible texture construction, without an SDL window or surface.

use super::*;

/// A larger grant retains the same public profile. No other large limit
/// can compensate for a missing slot, location, byte or combined resource.
#[test]
fn vertex_input_requires_every_limit() {
    let full = wgpu::Limits {
        max_vertex_buffers: 8,
        max_vertex_attributes: 16,
        max_vertex_buffer_array_stride: 252,
        max_bind_groups_plus_vertex_buffers: 12,
        ..Default::default()
    };
    assert!(supports_vertex_input(&full));
    let larger = wgpu::Limits {
        max_vertex_buffers: 16,
        max_vertex_attributes: 32,
        ..Default::default()
    };
    assert!(supports_vertex_input(&larger));
    for short in [
        wgpu::Limits { max_vertex_buffers: 7, ..larger.clone() },
        wgpu::Limits {
            max_vertex_attributes: 15,
            ..larger.clone()
        },
        wgpu::Limits {
            max_vertex_buffer_array_stride: 251,
            ..larger.clone()
        },
        wgpu::Limits {
            max_bind_groups_plus_vertex_buffers: 11,
            ..larger
        },
    ] {
        assert!(!supports_vertex_input(&short));
    }
}

/// Ordered capability lists must never manufacture an unadvertised presentation format.
#[test]
fn presentation_format_chooses_an_advertised_non_srgb_format() {
    use wgpu::TextureFormat::{Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb};
    for (formats, expected) in [
        (vec![Bgra8UnormSrgb, Rgba8Unorm], Rgba8Unorm),
        (vec![Bgra8UnormSrgb, Rgba8Unorm, Bgra8Unorm], Bgra8Unorm),
        (vec![Rgba8Unorm, Bgra8UnormSrgb], Rgba8Unorm),
        (vec![Rgba8UnormSrgb, Bgra8Unorm], Bgra8Unorm),
    ] {
        let selected = surface_format(&formats).unwrap();
        assert_eq!(selected, expected);
        assert!(formats.contains(&selected) && !selected.is_srgb());
    }
    {
        use wgpu::TextureFormat::{Rgba16Float, Rg11b10Ufloat};
        assert!(surface_format(&[Rg11b10Ufloat]).is_err());
        assert_eq!(surface_format(&[Rg11b10Ufloat, Rgba16Float]).unwrap(), Rgba16Float);
    }
    assert!(surface_format(&[]).unwrap_err().contains("no color formats"));
    assert!(surface_format(&[Bgra8UnormSrgb, Rgba8UnormSrgb]).unwrap_err().contains("non-sRGB"));
}

/// Runs the actual WGPU validation layer; requires any native adapter, including a software one.
#[test]
#[ignore = "requires a native WGPU adapter; run cargo test -p neocogi-platform --no-default-features --features wgpu,test-support -- --ignored"]
fn texture_upload_failures_are_returned_without_poisoning_later_uploads() {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    // An outer scope catches any validation error the helper accidentally lets escape. A real
    // existing texture remains owned while each invalid replacement candidate is rejected.
    let outer = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let mut executor = crate::gpu::backends::wgpu::generic::Executor::new(Core::new(device.clone()), queue.clone());
    depth_limits(
        &mut crate::gpu::testing::TestDevice::<Backend>::new(executor.core.clone()).unwrap(),
        wgpu::DownlevelFlags::empty(),
    );
    let live = executor
        .image(Size { width: 1, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, Some(&[255; 4]), None, false)
        .unwrap();
    let too_wide = device.limits().max_texture_dimension_2d + 1;
    let dimensions = executor.image(Size { width: too_wide as i32, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, None, None, true);
    assert!(dimensions.err().unwrap().contains("2D limit"));
    let zero = executor.image(Size { width: 0, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, None, None, true);
    assert!(zero.err().unwrap().contains("nonzero"));

    // Deliberately undersized bytes exercise asynchronous-shaped WGPU error scopes rather than
    // just the helper's dimension precheck. This must return Err instead of reporting success.
    let invalid = executor.image(Size { width: 1, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, Some(&[0; 3]), None, false);
    assert!(invalid.is_err(), "malformed native upload must return its scoped error");
    let replacement = executor
        .image(Size { width: 1, height: 1 }, wgpu::TextureFormat::Rgba8Unorm, Some(&[17; 4]), None, false)
        .unwrap();
    assert!(pollster::block_on(outer.pop()).is_none(), "helper scopes must own their diagnostics");
    drop((replacement, live));
}

/// Reads a completed tiny RGBA target through the actual queue, preserving row orientation.
fn texture_pixels(device: &wgpu::Device, queue: &wgpu::Queue, texture: &wgpu::Texture, size: Dimensioni) -> Vec<u8> {
    let stride = (size.width as u32 * 4).div_ceil(256) * 256;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("surface readback"),
        size: u64::from(stride) * size.height as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: Some(size.height as u32),
            },
        },
        wgpu::Extent3d {
            width: size.width as u32,
            height: size.height as u32,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let (send, receive) = std::sync::mpsc::channel();
    buffer.slice(..).map_async(wgpu::MapMode::Read, move |result| send.send(result).unwrap());
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    let mapped = buffer.slice(..).get_mapped_range().unwrap();
    let result = mapped
        .chunks(stride as usize)
        .flat_map(|row| row[..size.width as usize * 4].iter().copied())
        .collect();
    drop(mapped);
    buffer.unmap();
    result
}

/// Reads the production color-only texture while keeping its independent image and format contract.
fn pixels(renderer: &WgpuRenderer, image: &Image) -> Vec<u8> {
    texture_pixels(
        &renderer.core.device,
        &renderer.generic.queue,
        &image._texture,
        Dimensioni::new(image.size.width, image.size.height),
    )
}

/// Offscreen values can outlive the renderer without retaining its queue or window.
#[test]
#[ignore = "requires an SDL native display and WGPU adapter"]
fn image_and_unused_output_release_after_renderer_shutdown() {
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let window = video.window("WGPU late release", 64, 64).hidden().build().unwrap();
    let mut renderer = WgpuRenderer::new(&window, 64, 64).unwrap();
    let core = Rc::downgrade(renderer.core_ref());
    let size = Size { width: 2, height: 2 };
    let pending = renderer.create_render_texture(size).unwrap();
    let output = renderer.create_render_texture(size).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(17, 31, 63, 255)).unwrap();
    let image = renderer.texture_frame(info, output).unwrap().finish().unwrap().unwrap();
    drop((renderer, window));
    assert!(core.upgrade().is_some());
    drop(image);
    assert!(core.upgrade().is_some());
    drop(pending);
    assert!(core.upgrade().is_none());
}

/// Real texture passes preserve source orientation and older outputs without touching window extent.
#[test]
#[ignore = "requires an SDL native display and WGPU adapter"]
fn independent_texture_frames_preserve_pixels_and_native_surface_configuration() {
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    let mut window = video.window("WGPU surface regression", 64, 64).hidden().build().unwrap();
    let oversized = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| WgpuRenderer::new(&window, 32768, 1)));
    assert!(matches!(oversized, Ok(Err(_))), "oversized construction must return Err");
    let mut renderer = WgpuRenderer::new(&window, 64, 64).unwrap();
    let too_large = FrameInfo::try_new(Dimensioni::new(32768, 1), color(0, 0, 0, 255)).unwrap();
    assert!(renderer.frame(too_large).is_err());
    assert_eq!((renderer.presentation.config().width, renderer.presentation.config().height), (64, 64));
    // A destructive native configure error must require actual reconfiguration, even for old extents.
    renderer.configuration_failure = true;
    let changed = FrameInfo::try_new(Dimensioni::new(80, 80), color(0, 0, 0, 255)).unwrap();
    assert!(renderer.frame(changed).is_err());
    assert!(matches!(renderer.presentation, Presentation::NeedsConfiguration { .. }));
    let old = FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap();
    renderer.frame(old).unwrap().finish().unwrap();
    assert!(matches!(renderer.presentation, Presentation::Ready { .. }));
    // Neither abandonment nor a resize while borrowed can acquire a window.
    drop(renderer.frame(old).unwrap());
    let stale = renderer.frame(old).unwrap();
    window.set_size(80, 64).unwrap();
    assert_eq!(stale.finish().err().unwrap().status(), crate::gpu::abi::RENDER_E_WINDOW_RETRY);
    window.set_size(64, 64).unwrap();
    renderer.frame(old).unwrap().finish().unwrap();
    // Actual native presentation errors remain inside finish's Result after successful submission.
    renderer.present_failure = true;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| renderer.frame(old).unwrap().finish()));
    assert!(matches!(result, Ok(Err(_))), "present must return its native error without panicking");
    assert!(matches!(renderer.presentation, Presentation::NeedsConfiguration { .. }));
    renderer.frame(old).unwrap().finish().unwrap();
    // Lost/outdated recovery uses the same forced path even when dimensions are unchanged.
    renderer.configuration_failure = true;
    assert!(renderer.reconfigure_surface(64, 64).is_err());
    assert!(matches!(renderer.presentation, Presentation::NeedsConfiguration { .. }));
    renderer.frame(old).unwrap().finish().unwrap();
    let size = Size { width: 1, height: 1 };
    for length in [0, 1, 3, 5] {
        assert!(
            matches!(renderer.create_texture(size,Some(&vec![0;length])),Err(TextureError::Image{source:neocogi_platform::render::ImageValidationError::PixelLength{expected:4,actual}}) if actual==length)
        );
    }
    let empty = renderer.create_texture(size, None).unwrap();
    assert_eq!(pixels(&renderer, &empty), [0; 4]);
    let source = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255];
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::wgpu::Backend>::new(renderer.core()).unwrap();
    compressed_limits(&mut gpu, renderer.core_ref().device.features());
    depth_limits(&mut gpu, renderer._adapter.get_downlevel_capabilities().flags);
    let root = crate::gpu::abi::Rect { x: 0, y: 0, width: 2, height: 2 };
    let output = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
    let resources = output.recording(&mut gpu);
    let block = sampled::block(&mut gpu, &resources, root, crate::gpu::abi::Size { width: 2, height: 2 }, &source);
    let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(0, 0, 0, 255)).unwrap();
    let replay = || {
        let mut frame = renderer.texture_frame(info, output).unwrap();
        for _ in 0..3 {
            frame.draw_block(&snapshot).unwrap();
        }
        drop(block);
        frame.finish().unwrap().unwrap()
    };
    #[cfg(feature = "test-support")]
    let first = {
        let (first, count) = crate::gpu::testing::count_submissions(replay);
        assert_eq!(count, 1, "first upload and three occurrences share the render submission");
        first
    };
    #[cfg(not(feature = "test-support"))]
    let first = replay();
    // A fresh output of exactly the same dimensions cannot accept this snapshot.
    let sibling = renderer.create_render_texture(Size { width: 2, height: 2 }).unwrap();
    let reject = || {
        let mut rejected = renderer.texture_frame(info, sibling).unwrap();
        let error = rejected.draw_block(&snapshot).unwrap_err();
        assert_eq!(error.status(), crate::gpu::abi::RENDER_E_OWNER);
        assert_eq!(rejected.finish().err(), Some(error));
    };
    #[cfg(feature = "test-support")]
    assert_eq!(crate::gpu::testing::count_submissions(reject).1, 0);
    #[cfg(not(feature = "test-support"))]
    reject();
    {
        // Replace only the upper-right texel. A full clear or an accidental
        // vertical flip would change at least two other values in this pattern.
        let patch = [99, 73, 41, 128];
        let spot = crate::gpu::abi::Rect { x: 1, y: 0, width: 1, height: 1 };
        let output = renderer
            .create_attachments(Size { width: 2, height: 2 }, crate::gpu::blit::load_rgba(first.clone()))
            .unwrap();
        let resources = output.recording(&mut gpu);
        let edit = sampled::block(&mut gpu, &resources, spot, Size { width: 1, height: 1 }, &patch);
        let draw = gpu.block_snapshot(edit.as_com_ref()).unwrap();
        let mut update = renderer.texture_frame(info, output).unwrap();
        update.draw_block(&draw).unwrap();
        let edited = update.finish().unwrap().unwrap();
        let mut expected = source;
        expected[4..8].copy_from_slice(&patch);
        assert_eq!(pixels(&renderer, &edited), expected);
    }
    assert_eq!(pixels(&renderer, &first), source);
    assert_eq!((renderer.presentation.config().width, renderer.presentation.config().height), (64, 64));
    let output = renderer.create_render_texture(Size { width: 3, height: 1 }).unwrap();
    let next = renderer
        .texture_frame(FrameInfo::try_new(Dimensioni::new(3, 1), color(17, 31, 63, 255)).unwrap(), output)
        .unwrap()
        .finish()
        .unwrap()
        .unwrap();
    assert_eq!(pixels(&renderer, &next), [17, 31, 63, 255].repeat(3));
    assert_eq!(pixels(&renderer, &first), source, "later passes must not mutate earlier snapshots");
    assert!(renderer.create_render_texture(Size { width: 131072, height: 1 }).is_err());
    assert_eq!(pixels(&renderer, &first), source);
    // A normal window frame still uses its own extent, depth attachment, and atlas binding.
    renderer
        .frame(FrameInfo::try_new(Dimensioni::new(64, 64), color(0, 0, 0, 255)).unwrap())
        .unwrap()
        .finish()
        .unwrap();
    assert_eq!(pixels(&renderer, &first), source);
    // The same original WGSL/COM blocks provide an independent native derivative reference.
    for case in derivatives::cases() {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = derivatives::block(&mut gpu, &resources, &case.source);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
        let mut frame = renderer.texture_frame(info, output).unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        let output = pixels(&renderer, &image);
        assert!((i32::from(output[(4 * 8 + 4) * 4]) - i32::from(case.red)).abs() <= 1, "{}", case.name);
    }
    // Optimized aggregate views retain exact bounds, snapshot and helper-return semantics.
    for case in crate::gpu::testing::optimization::cases() {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = crate::gpu::testing::optimization::block(&mut gpu, &resources, &case);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        crate::gpu::testing::optimization::assert_pixels(&case, &pixels(&renderer, &image));
    }
    // Generated WGSL guards textureLoad explicitly, independent of native robustness.
    for mut case in sampled::load_cases(&mut gpu) {
        for draw in 0..case.draws() {
            let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
            let resources = output.recording(&mut gpu);
            let owner = sampled::load_block(&mut gpu, &resources, &mut case, draw).unwrap();
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let mut frame = renderer
                .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap(), output)
                .unwrap();
            frame.draw_block(&snapshot).unwrap();
            let image = frame.finish().unwrap().unwrap();
            let actual = pixels(&renderer, &image);
            let center = (4 * 8 + 4) * 4;
            case.assert_pixel(&actual[center..center + 4], false);
        }
    }
    // Defined None contents and later updates are observed through real vertex/index fetches.
    let outputs = [(); 3].map(|_| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
    let surfaces = outputs.each_ref().map(|output| output.recording(&mut gpu));
    let cases = sampled::storage_cases_on(&mut gpu, surfaces.each_ref());
    for ((owner, check_pixels), output) in cases.into_iter().zip(outputs) {
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        check_pixels(&pixels(&renderer, &image));
    }
    {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = sampled::primitive_block(&mut gpu, &resources, renderer.core_ref().device.adapter_info().backend != wgpu::Backend::Gl);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        sampled::assert_primitive_pixels(
            &pixels(&renderer, &image),
            renderer.core_ref().device.adapter_info().backend != wgpu::Backend::Gl,
        );
    }
    let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
    let resources = output.recording(&mut gpu);
    let empty = sampled::block_initial(
        &mut gpu,
        &resources,
        crate::gpu::abi::Rect { x: 0, y: 0, width: 8, height: 8 },
        Size { width: 2, height: 2 },
        None,
    );
    let snapshot = gpu.block_snapshot(empty.as_com_ref()).unwrap();
    let mut frame = renderer
        .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
        .unwrap();
    frame.draw_block(&snapshot).unwrap();
    let image = frame.finish().unwrap().unwrap();
    assert_eq!(pixels(&renderer, &image), [0; 8 * 8 * 4]);
    // Real native window presentation must survive resize/recreation after private outputs.
    for (width, height) in [(96, 80), (64, 64)] {
        window.set_size(width, height).unwrap();
        renderer
            .frame(FrameInfo::try_new(Dimensioni::new(width as i32, height as i32), color(9, 11, 13, 255)).unwrap())
            .unwrap()
            .finish()
            .unwrap();
        assert_eq!(pixels(&renderer, &first), source, "presentation/resize mutated a retained output");
        assert_eq!((renderer.presentation.config().width, renderer.presentation.config().height), (width, height));
    }
}

#[path = "generic_tests.rs"]
mod generic;

use crate::gpu::sampled_fixture as sampled;

use crate::gpu::derivative_fixture as derivatives;

/// A wgpu renderer can select either convention even on the same host.
#[test]
fn flat_inputs_follow_the_selected_adapter() {
    assert!(!first_provoking(wgpu::Backend::Gl));
    for backend in [wgpu::Backend::Vulkan, wgpu::Backend::Metal, wgpu::Backend::Dx12] {
        assert!(first_provoking(backend));
    }
}

/// The GL adapter flattens both stages into one set of sixteen slots.
/// The public counts also leave room for one private block in each stage.
#[test]
fn binding_counts_fit_device_and_adapter_tables() {
    use crate::render::shader::BindingLimits;
    use wgpu::Backend::{Gl, Vulkan};
    let mut limits = wgpu::Limits::default();
    assert_eq!(binding_limits(&limits, Vulkan), BindingLimits { textures: 16, uniforms: 11 });
    assert_eq!(binding_limits(&limits, Gl), BindingLimits { textures: 8, uniforms: 11 });
    limits.max_uniform_buffers_per_shader_stage = 13;
    assert_eq!(binding_limits(&limits, Vulkan), BindingLimits::MAX);
    limits.max_bindings_per_bind_group = 31;
    assert_eq!(binding_limits(&limits, Vulkan), BindingLimits { textures: 15, uniforms: 12 });
    limits.max_non_sampler_bindings = 39;
    assert_eq!(binding_limits(&limits, Gl), BindingLimits { textures: 6, uniforms: 12 });
    limits.max_samplers_per_shader_stage = 5;
    limits.max_sampled_textures_per_shader_stage = 4;
    assert_eq!(binding_limits(&limits, Vulkan), BindingLimits { textures: 4, uniforms: 12 });
}

/// The native device may expose a subset of adapter features. Never
/// advertise ETC2 on an unenabled device. Reject an unaligned root and
/// charge the whole physical prefix for a 3 by 2 restricted interval.
pub(super) fn compressed_limits(gpu: &mut crate::gpu::testing::TestDevice<Backend>, enabled: wgpu::Features) {
    use crate::gpu::abi::*;
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    let caps = gpu.capabilities().into_result().unwrap();
    let format = GpuTextureFormat::Etc2Rgb8Unorm;
    let supported = enabled.contains(wgpu::Features::TEXTURE_COMPRESSION_ETC2);
    let desc = GpuTextureDesc {
        mip_count: 4,
        ..GpuTextureDesc::sampled_2d(Size { width: 12, height: 8 }, format, GpuTextureUpdate::Dynamic)
    };
    assert_eq!(
        caps.texture_support(desc, 1).into_result(),
        Ok(if supported { GpuSupport::Native } else { GpuSupport::Unsupported })
    );
    if !supported {
        return;
    }
    // Root levels have 6, 2, 1 and 1 blocks. Selecting level two
    // requires a second image with the first three levels (nine blocks).
    for limit in [151, 152] {
        let mut gpu = crate::gpu::testing::TestDevice::<Backend>::with_budget(
            gpu.core(),
            RenderBudget {
                live_bytes: limit,
                feedback_bytes: 0,
                transfer_bytes: 0,
                ..Default::default()
            },
        )
        .unwrap();

        for invalid in [GpuTextureDesc { height: 9, ..desc }, GpuTextureDesc { width: 11, ..desc }] {
            assert_eq!(caps.texture_support(invalid, 1).into_result(), Ok(GpuSupport::Unsupported));
            assert_eq!(gpu.create_texture(invalid, ComOption::None).into_result().err(), Some(RENDER_E_UNSUPPORTED));
        }
        let image = gpu.create_texture(desc, ComOption::None).into_result().unwrap();
        let selected = gpu.selected_texture_snapshot(image.as_com_ref(), GpuTextureView::level(2));
        if limit == 151 {
            assert!(matches!(selected, Err(NC_E_OUT_OF_RANGE)));
        } else {
            let view = selected.unwrap();
            assert_eq!(view.desc().size(), Size { width: 3, height: 2 });
            assert_eq!(view.pixels().unwrap().len(), 8);
            let (physical, base, bytes) = view.prefixed_upload().unwrap();
            assert_eq!((physical.mip_count, base, bytes.len()), (3, 2, 72));
            assert_eq!(gpu.live_bytes().unwrap(), 152);
        }
        assert_eq!(gpu.live_bytes().unwrap(), 80);
    }
}

/// Predict uploader availability independently from the granted adapter
/// flags so a missing depth mapping cannot silently disable pixel checks.
fn depth_limits(gpu: &mut crate::gpu::testing::TestDevice<Backend>, flags: wgpu::DownlevelFlags) {
    use crate::gpu::abi::*;
    let caps = gpu.capabilities().into_result().unwrap();
    for dimension in [GpuTextureDimension::D2, GpuTextureDimension::Cube, GpuTextureDimension::D2Array] {
        let row = caps.format(GpuTextureFormat::Depth16Unorm, dimension, 1).into_result().unwrap();
        let available = cfg!(target_endian = "little")
            && flags.contains(wgpu::DownlevelFlags::DEPTH_TEXTURE_AND_BUFFER_COPIES)
            && flags.contains(wgpu::DownlevelFlags::COMPARISON_SAMPLERS);
        assert_eq!(row.sampled, if available { GpuSupport::Native } else { GpuSupport::Unsupported });
        assert_eq!(row.comparison, row.sampled);
    }
}

/// Never request an unadvertised usage or reinterpret a different pixel layout.
#[test]
fn capture_requires_the_configured_copy_bit_and_byte_color() {
    use wgpu::{TextureFormat::*, TextureUsages as U};
    let usage = U::RENDER_ATTACHMENT;
    for format in [Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb] {
        assert!(!direct_capture(format, usage));
        assert!(direct_capture(format, usage | U::COPY_SRC));
    }
    for format in [Rgba16Float, Rgb10a2Unorm] {
        assert!(!direct_capture(format, usage | U::COPY_SRC));
    }
}
