//! Pixel regressions for native GL state isolation; run with SDL_VIDEODRIVER=offscreen.

use super::*;
use neocogi_platform::render::{abi::Size, prelude::color};
use glow::{Framebuffer, VertexArray, Texture, Sampler, Buffer};

/// SDL initialization is process-wide and rejects concurrent owners on different test threads.
pub(super) static NATIVE_SESSION: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Sets the fence observation policy for one native fixture on this thread.
pub(crate) struct WaitOverride;

/// Only the first two modes substitute results. Completion requires a real fence.
#[derive(Clone, Copy)]
enum WaitMode {
    /// Replace the first observation only.
    First(u32),
    /// Keep all uploads pending through setup, even on a fast driver.
    Pending,
    /// Allow a bounded wait when deletion must happen inside the call under test.
    Complete,
}

/// Records calls within one override's lifetime on the current context thread.
#[derive(Clone, Copy)]
struct WaitObservation {
    /// Policy in effect until the guard drops.
    mode: WaitMode,
    /// Counts logical polls, including any with a substituted result.
    count: usize,
}

thread_local! {
    /// Only a scoped native fixture may replace a wait result, never the submitted work.
    static WAIT_OBSERVATION: std::cell::Cell<Option<WaitObservation>> = const { std::cell::Cell::new(None) };
}

impl WaitOverride {
    /// Fixtures never nest on the same thread.
    fn arm(mode: WaitMode) -> Self {
        assert!(WAIT_OBSERVATION.replace(Some(WaitObservation { mode, count: 0 })).is_none());
        Self
    }

    /// Arms replacement only for the following wait, after any earlier maintenance.
    pub(crate) fn first(status: u32) -> Self {
        Self::arm(WaitMode::First(status))
    }

    /// Queue several batches before allowing even the first to retire.
    pub(crate) fn pending() -> Self {
        Self::arm(WaitMode::Pending)
    }

    /// Observe upload completion before the provisional owner is released.
    pub(crate) fn complete() -> Self {
        Self::arm(WaitMode::Complete)
    }

    /// Provider-side observation before failing a destructor selection.
    pub(crate) fn active_calls() -> usize {
        WAIT_OBSERVATION.get().map_or(0, |wait| wait.count)
    }

    /// Confirms how many observations actually ran while the scope was active.
    pub(crate) fn calls(&self) -> usize {
        WAIT_OBSERVATION.get().unwrap().count
    }
}

impl Drop for WaitOverride {
    /// Prevents an unused replacement from escaping an early return or unwind.
    fn drop(&mut self) {
        WAIT_OBSERVATION.set(None);
    }
}

/// Reports a controlled result after the native call has observed its real fence.
pub(super) fn wait_result(actual: u32, wait: impl FnOnce() -> u32) -> u32 {
    let Some(mut observation) = WAIT_OBSERVATION.get() else { return actual };
    observation.count += 1;
    WAIT_OBSERVATION.set(Some(observation));
    match observation.mode {
        WaitMode::First(status) if observation.count == 1 => status,
        WaitMode::Pending => glow::TIMEOUT_EXPIRED,
        WaitMode::Complete if actual == glow::TIMEOUT_EXPIRED => wait(),
        _ => actual,
    }
}

/// Owns application-side objects used to leave deliberately hostile persistent GL state.
pub(super) struct ForeignState {
    /// The live test context used for setup and deterministic cleanup.
    gl: Rc<glow::Context>,
    /// Incomplete application target that must never receive a UI clear or draw.
    framebuffer: Framebuffer,
    /// Vertex layout unrelated to the backend's private layout.
    array: VertexArray,
    /// Texture deliberately bound on a nonzero texture unit.
    texture: Texture,
    /// Sampler requiring mipmaps, unsuitable for the UI's one-level texture.
    sampler: Sampler,
    /// Unpack buffer that must not reinterpret an uploaded CPU slice as an offset.
    unpack: Buffer,
}

impl ForeignState {
    /// Creates independent resources without borrowing or modifying any backend-owned object.
    pub(super) fn new(gl: Rc<glow::Context>) -> Self {
        unsafe {
            Self {
                framebuffer: gl.create_framebuffer().unwrap(),
                array: gl.create_vertex_array().unwrap(),
                texture: gl.create_texture().unwrap(),
                sampler: gl.create_sampler().unwrap(),
                unpack: gl.create_buffer().unwrap(),
                gl,
            }
        }
    }

    /// Contaminates bindings, write masks, tests, blending, and upload addressing at once.
    pub(super) fn bind(&self) {
        let gl = &self.gl;
        unsafe {
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(self.framebuffer));
            gl.bind_vertex_array(Some(self.array));
            gl.active_texture(glow::TEXTURE3);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.texture));
            gl.bind_sampler(0, Some(self.sampler));
            gl.sampler_parameter_i32(self.sampler, glow::TEXTURE_MIN_FILTER, glow::NEAREST_MIPMAP_NEAREST as i32);
            gl.color_mask(false, false, false, false);
            gl.blend_equation(glow::FUNC_REVERSE_SUBTRACT);
            gl.enable(glow::STENCIL_TEST);
            gl.stencil_func(glow::NEVER, 0, u32::MAX);
            gl.enable(glow::RASTERIZER_DISCARD);
            gl.enable(glow::SAMPLE_COVERAGE);
            gl.sample_coverage(0.0, false);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, Some(self.unpack));
            gl.buffer_data_size(glow::PIXEL_UNPACK_BUFFER, 4, glow::STATIC_DRAW);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 8);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 17);
            gl.pixel_store_i32(glow::UNPACK_SKIP_PIXELS, 3);
            gl.pixel_store_i32(glow::UNPACK_SKIP_ROWS, 2);
            assert_eq!(gl.get_error(), glow::NO_ERROR);
        }
    }
}

impl Drop for ForeignState {
    /// Destroys only the test application's resources while its native context remains current.
    fn drop(&mut self) {
        unsafe {
            self.gl.delete_framebuffer(self.framebuffer);
            self.gl.delete_vertex_array(self.array);
            self.gl.delete_texture(self.texture);
            self.gl.delete_sampler(self.sampler);
            self.gl.delete_buffer(self.unpack);
        }
    }
}

use crate::gpu::sampled_fixture as sampled;

use crate::gpu::derivative_fixture as derivatives;

/// Window and FBO draws must use the same canonical signed Y differential axis.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn canonical_signed_derivatives_match_window_and_texture_pixels() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("canonical derivatives", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: SDL's current live context owns every GL operation and resource below.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();

    // SAFETY: this fresh SDL context owns the test PBO. Even a one-pixel
    // read must isolate every host pack setting and restore it afterwards.
    unsafe {
        let pack = gl.create_buffer().unwrap();
        let names = [glow::PACK_ALIGNMENT, glow::PACK_ROW_LENGTH, glow::PACK_SKIP_ROWS, glow::PACK_SKIP_PIXELS];
        let saved = names.map(|name| gl.get_parameter_i32(name));
        let host = [8, 13, 2, 3];
        gl.bind_buffer(glow::PIXEL_PACK_BUFFER, Some(pack));
        gl.buffer_data_size(glow::PIXEL_PACK_BUFFER, 256, glow::STREAM_READ);
        for (key, value) in names.into_iter().zip(host) {
            gl.pixel_store_i32(key, value);
        }
        for image in [false, true] {
            let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(23, 47, 79, 255)).unwrap();
            let frame = if image {
                let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
                renderer.texture_frame(info, output).unwrap()
            } else {
                renderer.frame(info).unwrap()
            };
            assert_eq!(frame.finish_read::<4>(3, 3, 1, 1), [23, 47, 79, 255]);
            assert_eq!(gl.get_parameter_buffer(glow::PIXEL_PACK_BUFFER_BINDING), Some(pack));
            assert_eq!(names.map(|name| gl.get_parameter_i32(name)), host);
        }
        gl.delete_buffer(pack);
        for (key, value) in names.into_iter().zip(saved) {
            gl.pixel_store_i32(key, value);
        }
    }
    for case in derivatives::cases() {
        for offscreen in [false, true] {
            let output = offscreen.then(|| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
            let resources = match &output {
                Some(output) => output.recording(&mut gpu),
                None => gpu.framebuffer().unwrap(),
            };
            let owner = derivatives::block(&mut gpu, &resources, &case.source);
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
            let mut frame = if let Some(output) = output {
                renderer.texture_frame(info, output).unwrap()
            } else {
                renderer.frame(info).unwrap()
            };
            frame.draw_block(&snapshot).unwrap();
            let pixel = frame.finish_read::<4>(4, 4, 1, 1);
            assert!(
                (i32::from(pixel[0]) - i32::from(case.red)).abs() <= 1,
                "{} offscreen={offscreen}: {pixel:?}",
                case.name
            );
        }
    }
    for case in crate::gpu::testing::optimization::cases() {
        for offscreen in [false, true] {
            let output = offscreen.then(|| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
            let resources = match &output {
                Some(output) => output.recording(&mut gpu),
                None => gpu.framebuffer().unwrap(),
            };
            let owner = crate::gpu::testing::optimization::block(&mut gpu, &resources, &case);
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
            let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
            let mut frame = if let Some(output) = output {
                renderer.texture_frame(info, output).unwrap()
            } else {
                renderer.frame(info).unwrap()
            };
            frame.draw_block(&snapshot).unwrap();
            let pixels = frame.finish_read::<256>(0, 0, 8, 8);
            if offscreen {
                crate::gpu::testing::optimization::assert_pixels(&case, &pixels);
            } else {
                crate::gpu::testing::optimization::assert_opaque_pixels(&case, &pixels);
            }
        }
    }
}

/// Reads the default framebuffer regardless of the application-side read-target binding.
fn pixel(gl: &glow::Context, x: i32, y: i32) -> [u8; 4] {
    let mut bytes = [0; 4];
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.read_pixels(x, y, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, PixelPackData::Slice(Some(&mut bytes)));
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    bytes
}

/// Validates rendered pixels, not a mock's agreement with the implementation's call sequence.
#[test]
#[ignore = "requires a native GL ES 3 driver; run with SDL_VIDEODRIVER=offscreen"]
fn ui_draws_clears_and_uploads_survive_application_gl_state() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("GL state regression", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let foreign = ForeignState::new(gl.clone());
    foreign.bind();
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let root = crate::gpu::abi::Rect { x: 1, y: 1, width: 6, height: 6 };
    let block = sampled::block(&mut gpu, &resources, root, crate::gpu::abi::Size { width: 1, height: 1 }, &[255, 0, 0, 255]);
    foreign.bind();
    let snapshot = gpu.block_snapshot(block.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(17, 19, 23, 255)).unwrap();
    for _ in 0..2 {
        foreign.bind();
        let mut frame = renderer.frame(info).unwrap();
        foreign.bind();
        frame.draw_block(&snapshot).unwrap();
        frame.finish().unwrap();
        renderer.make_current().unwrap();
        assert_eq!(pixel(&gl, 4, 4), [255, 0, 0, 255]);
        assert_eq!(pixel(&gl, 0, 0), [17, 19, 23, 255]);
    }
    // Native image upload must independently reset hostile unpack state.
    foreign.bind();
    let size = Size { width: 1, height: 1 };
    // Admission must use this call's bytes, not the earlier slice that minted the key.
    for length in [0, 1, 3, 5] {
        assert!(matches!(renderer.create_texture(size, Some(&vec![0; length])),
            Err(TextureError::Image { source: neocogi_platform::render::ImageValidationError::PixelLength { expected: 4, actual } }) if actual == length));
    }
    renderer.create_texture(size, Some(&[255; 4])).unwrap();
    // Abandoning an unexecuted target never manufactures a draw or completion submission.
    let mut abandoned = renderer.frame(info).unwrap();
    abandoned.draw_block(&snapshot).unwrap();
    drop(abandoned);
    renderer.make_current().unwrap();
    assert_eq!(pixel(&gl, 4, 4), [255, 0, 0, 255]);
}

/// Actual native execution retains logical allocation charges after every public owner disappears.
/// Observe retention before frame teardown can collect an already-signaled fence,
/// then require complete refunds after explicit native completion and collection.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn native_completion_owns_resource_and_command_charges() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    use crate::gpu::{
        abi::*,
        source::{Bytes, PipelineDesc},
    };
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    video.gl_attr().set_depth_size(24);
    let window = video.window("GPU completion regression", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: SDL's current context remains owned until after every native object below drops.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
    /// Each ownership handoff must work independently of the driver's completion speed.
    #[derive(Clone, Copy, Debug)]
    enum CompletionPath {
        /// Publish the executed frame, whose teardown may collect completed work.
        Finish,
        /// Abandon publication while retaining and servicing already-issued draws.
        Abandon,
        /// Realize native uploads without ever acquiring or executing a frame.
        UploadOnly,
        /// Attempt a physical upload, then fail before retaining a draw.
        FailedUpload,
    }
    for path in [
        CompletionPath::Finish,
        CompletionPath::Abandon,
        CompletionPath::UploadOnly,
        CompletionPath::FailedUpload,
    ] {
        let mut device = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
        let resources = device.framebuffer().unwrap();
        let source = Bytes::source(
            br#"(module
  (struct Values (shift vec4))
  (uniform values Values vertex 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (+ (index p i) (. (. values shift) xy)) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0 0.0 0.0 1.0))))"#
                .to_vec(),
        );
        let vs = device
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fs = device
            .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let desc = PipelineDesc {
            bindings: vec![GpuShaderBinding {
                stage: GpuShaderStage::Vertex,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            }],
            ..Default::default()
        }
        .source()
        .unwrap();
        let pipeline = device
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();
        let mut recording = device.begin_frame().into_result().unwrap();
        let rect = Rect { x: 1, y: 1, width: 6, height: 6 };
        let mut view = device
            .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: rect, target: rect })
            .into_result()
            .unwrap();
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let _uniform = crate::gpu::testing::bind_uniform(&mut device, &mut view, GpuShaderStage::Vertex, 0, &[0; 16]).unwrap();
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        drop(_uniform);
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let owner = device.take_block(recording.as_com_mut()).into_result().unwrap();
        device.end_frame(recording.as_com_mut()).into_result().unwrap();
        let block = device.block_snapshot(owner.as_com_ref()).unwrap();
        let logical = device.recording_usage().unwrap().0;
        if matches!(path, CompletionPath::FailedUpload) {
            let mut frame = renderer.frame(info).unwrap();
            frame.draw_block(&block).unwrap();
            frame.draw_block(&block).unwrap();
            let retained = logical + 2 * block.replay_bytes() as u64;
            frame.backend.generic.fail_after_write = true;
            let pending = WaitOverride::pending();
            let error = frame.finish().err().unwrap();
            assert!(error.to_string().contains("injected failure after first GL upload"), "{error}");
            drop((view, recording, owner, block, pipeline, vs, fs));
            renderer.generic.collect().unwrap();
            assert!(pending.calls() > 0);
            assert_eq!(device.recording_usage().unwrap().0, retained);
            drop(pending);
            // SAFETY: The renderer has selected the owning live context.
            unsafe { gl.finish() };
            renderer.generic.collect().unwrap();
            assert_eq!(device.recording_usage().unwrap(), (0, 0));
            continue;
        }
        let prepared = renderer.lower_fixture(&block, false).unwrap();
        drop((view, recording, owner, block, pipeline, vs, fs));
        let pending = device.recording_usage().unwrap().0;
        // A submitted draw needs both the logical capacity and native rows.
        // Uploads alone can return empty native command arrays immediately.
        assert!(pending > logical && logical > 0);
        let pending = if matches!(path, CompletionPath::UploadOnly) { logical } else { pending };
        // The executor must own issued work after the last public/prepared owner
        // disappears, before any subsequent fence poll is allowed to release it.
        let mut assert_retained = || {
            assert!(device.live_bytes().unwrap() > 0, "{path:?}");
            assert_eq!(device.recording_usage().unwrap(), (pending, 0), "{path:?}");
        };
        match path {
            CompletionPath::Finish | CompletionPath::Abandon => {
                // Retire preparation uploads first, so their capacity receipts
                // cannot hide a missing owner for the subsequently issued draw.
                renderer.generic.complete().unwrap();
                // SAFETY: This live current context owns the preparatory uploads.
                unsafe { gl.finish() };
                renderer.generic.collect().unwrap();
                let mut frame = renderer.begin_window(info).unwrap();
                frame.apply_native(&prepared);
                drop(prepared);
                assert_retained();
                if matches!(path, CompletionPath::Finish) {
                    frame.finish().unwrap();
                } else {
                    drop(frame);
                }
                assert_eq!(pixel(&gl, 4, 4), [255, 0, 0, 255]);
                // Readback completes these draws. An eager poll is legal here;
                // it must not make retention assertions depend on driver timing.
                renderer.generic.collect().unwrap();
            }
            CompletionPath::FailedUpload => unreachable!(),
            CompletionPath::UploadOnly => {
                drop(prepared);
                assert_retained();
            }
        }
        // Finish immediate draws, seal any abandoned batch, then observe its fence. Tests avoid
        // assuming that an immediately issued fence has already signaled on every native driver.
        renderer.generic.complete().unwrap();
        unsafe {
            gl.finish();
        }
        renderer.generic.collect().unwrap();
        assert_eq!(device.live_bytes().unwrap(), 0);
        assert_eq!(device.recording_usage().unwrap(), (0, 0));
    }
}

/// Guarded GLSL must execute safely too; GLSL array policies alone do not inject Naga bounds checks.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn dynamic_shader_indices_cannot_escape_uniform_or_private_storage() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    use crate::gpu::{
        abi::*,
        source::{Bytes, PipelineDesc},
    };
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    video.gl_attr().set_depth_size(24);
    let window = video.window("GL shader bounds", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) 0.5 1.0)))
  (struct Values (items (array vec4 2)) (indices uvec4))
  (uniform data Values fragment 0)
  (fragment fs () (returns vec4 (location 0))
    (var local ((array vec4 2) (vec4 0.25) (vec4 0.75)))
    (set (index local (. (. data indices) x)) (vec4 1.0))
    (return (+ (index (. data items) (. (. data indices) y)) (index local 0)))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::Uniform(48),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let mut bytes = vec![0; 32];
    for index in [2u32, 999, 0, 0] {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &bytes).unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniform);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
    let mut frame = renderer.frame(info).unwrap();
    frame.draw_block(&snapshot).unwrap();
    frame.finish().unwrap();
    // A native window may have an opaque RGB default framebuffer with no alpha channel.
    assert_eq!(&pixel(&gl, 4, 4)[..3], &[64; 3]);
}

/// Legal application identifiers containing a builtin's spelling must survive native source normalization.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn fragment_identifiers_containing_builtin_names_compile_and_render() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    use crate::gpu::{
        abi::*,
        source::{Bytes, PipelineDesc},
    };
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    video.gl_attr().set_depth_size(24);
    let window = video.window("GL identifier normalization", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
  (fn my_gl_FragCoord_color ((v vec4)) (returns vec4) (return v))
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (my_gl_FragCoord_color (vec4 0.25 0.5 0.75 1.0)))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc::default().source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
    let mut frame = renderer.frame(info).unwrap();
    frame.draw_block(&snapshot).unwrap();
    frame.finish().unwrap();
    assert_eq!(&pixel(&gl, 4, 4)[..3], &[64, 128, 191]);
}

/// A provider may spell standard main/precision differently from Naga. Driver
/// pixels establish the semantic adapter, including canonical winding on both targets.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn shader_handoff_adapts_varied_glsl_and_culling() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("shader handoff", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: SDL owns the current live context throughout every program/VAO operation.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    // SAFETY: this dispatch targets the transferred SDL context.
    let core = unsafe { Core::from_sdl(gl.clone(), window, _context) }.unwrap();
    let vertex = "#version 300 es\nvoid main();\nvoid /* entry */ main(void){ highp vec2 p[3]=vec2[3](vec2(-.8,-.8),vec2(.8,-.8),vec2(0.,.8)); gl_Position=vec4(p[gl_VertexID],.25,1.); gl_Position=vec4(gl_Position.x,-gl_Position.y,2.*gl_Position.z-gl_Position.w,gl_Position.w); }";
    let fragment = "#version 300 es\n#if 0\nprecision highp float;\n#endif\nlayout(location=0) out highp vec4 color;\nvoid main(){ color=vec4(gl_FragCoord.y / 8.,0.,0.,1.); }";
    for offscreen in [false, true] {
        let vertex = shader_adapter::vertex(vertex, offscreen).unwrap();
        let (fragment, height) = shader_adapter::fragment(fragment, offscreen).unwrap();
        let program = create_program(&core, &vertex, &fragment, None).unwrap();
        // SAFETY: linked program and VAO are created in this current context;
        // no caller data pointer is used by the procedural draw.
        unsafe {
            let vao = gl.create_vertex_array().unwrap();
            gl.bind_vertex_array(Some(vao));
            gl.use_program(Some(program));
            if let Some(height) = height {
                let location = gl.get_uniform_location(program, &height);
                gl.uniform_1_f32(location.as_ref(), 8.);
            }
            gl.viewport(0, 0, 8, 8);
            gl.enable(glow::CULL_FACE);
            gl.cull_face(glow::BACK);
            gl.front_face(if offscreen { glow::CW } else { glow::CCW });
            gl.clear_color(0., 0., 0., 1.);
            gl.clear(glow::COLOR_BUFFER_BIT);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            let mut pixel = [0u8; 4];
            gl.read_pixels(4, 3, 1, 1, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut pixel)));
            let expected = if offscreen { 112i32 } else { 143 };
            assert!((pixel[0] as i32 - expected).abs() <= 1, "offscreen={offscreen}: {pixel:?}");
            assert_eq!(gl.get_error(), glow::NO_ERROR);
            gl.delete_vertex_array(vao);
            gl.delete_program(program);
        }
    }
}

/// Two framebuffer views preserve the texture versions their blocks captured.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn independent_views_keep_distinct_native_resources() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("independent views", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: all native resources are released before the owning current SDL context.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut owners = Vec::new();
    let mut snapshots = Vec::new();
    let root = crate::gpu::abi::Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    for rgba in [[255, 0, 0, 255], [0, 0, 255, 255]] {
        let resources = gpu.framebuffer().unwrap();
        let owner = sampled::block(&mut gpu, &resources, root, crate::gpu::abi::Size { width: 1, height: 1 }, &rgba);
        snapshots.push(gpu.block_snapshot(owner.as_com_ref()).unwrap());
        owners.push((resources, owner));
    }
    for (snapshot, expected) in snapshots.iter().zip([[255, 0, 0, 255], [0, 0, 255, 255]]) {
        let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
        let mut frame = renderer.frame(info).unwrap();
        frame.draw_block(snapshot).unwrap();
        frame.finish().unwrap();
        renderer.make_current().unwrap();
        assert_eq!(pixel(&gl, 4, 4), expected);
    }
}

/// Single-use output publication keeps shared pixels independent of attachment retirement.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn owned_outputs_retire_attachments_without_rewriting_shared_images() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|e| e.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("owned output", 8, 8).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: dispatch is loaded for the unique context moved into Core.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let core = unsafe { Core::from_sdl(gl.clone(), window, context) }.unwrap();
    let mut renderer = GLRenderer::new(core, 8, 8).unwrap();
    let size = Size { width: 2, height: 2 };
    let output = renderer.create_render_texture(size).unwrap();
    let fbo = output.state.framebuffer();
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(7, 31, 63, 255)).unwrap();
    let image = renderer.texture_frame(info, output).unwrap().finish().unwrap().unwrap();
    unsafe {
        gl.finish();
    }
    renderer.maintain().unwrap();
    unsafe {
        assert!(!gl.is_framebuffer(fbo));
        assert!(gl.is_texture(image.raw));
    }
    let actual = read_image(&gl, &image, 2, 2);
    assert_eq!(actual, [7, 31, 63, 255].repeat(4));
    renderer.incomplete_output = true;
    assert!(renderer.create_render_texture(size).is_err());
    let retry = renderer.create_render_texture(size).unwrap();
    let unused = retry.state.framebuffer();
    drop(retry);
    // SAFETY: the unused target has no submitted owners. Last release
    // deletes its actual framebuffer directly on this current context.
    unsafe { assert!(!gl.is_framebuffer(unused)) };
    renderer.maintain().unwrap();
    assert_eq!(read_image(&gl, &image, 2, 2), actual);
    let raw = image.raw;
    drop(image);
    // SAFETY: the remaining renderer still owns the selected context.
    // The final release queued the idle texture without selecting GL.
    unsafe { assert!(gl.is_texture(raw)) };
    renderer.maintain().unwrap();
    // SAFETY: maintenance selected this generation and drained the texture.
    unsafe {
        assert!(!gl.is_texture(raw));
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
}

/// Each directly owned result separately keeps the physical context alive
/// after the renderer has shut down. The last owner releases it immediately.
#[test]
#[ignore = "requires native GL ES3"]
fn direct_owners_outlive_renderer_independently() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    for kind in 0..3 {
        let window = video.window("late result", 8, 8).opengl().hidden().build().unwrap();
        let context = window.gl_create_context().unwrap();
        // SAFETY: this dispatch was loaded for the unique SDL context
        // transferred into the core on the same thread.
        let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
        let core = unsafe { Core::from_sdl(gl, window, context) }.unwrap();
        let weak = Rc::downgrade(&core);
        let mut renderer = GLRenderer::new(core, 8, 8).unwrap();
        let size = Size { width: 2, height: 2 };
        let (image, output) = match kind {
            0 => {
                let original = renderer.create_texture(size, None).unwrap();
                (Some(original.clone()), None)
            }
            1 => {
                let output = renderer.create_render_texture(size).unwrap();
                let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(4, 5, 6, 255)).unwrap();
                (renderer.texture_frame(info, output).unwrap().finish().unwrap(), None)
            }
            _ => (None, Some(renderer.create_render_texture(size).unwrap())),
        };
        drop(renderer);
        assert!(weak.upgrade().is_some());
        drop((image, output));
        assert!(weak.upgrade().is_none());
    }
}

/// Reads immutable pixels using a temporary host-owned read attachment.
pub(crate) fn read_image(gl: &glow::Context, image: &Image, width: i32, height: i32) -> Vec<u8> {
    read_mip(gl, image, 0, width, height)
}

/// Attach exactly the level under test. A base-level read would miss
/// updates to the smaller levels of the same native allocation.
pub(crate) fn read_mip(gl: &glow::Context, image: &Image, mip: u32, width: i32, height: i32) -> Vec<u8> {
    let mut pixels = vec![19; (width * height * 4) as usize];
    // SAFETY: image belongs to this selected live context and output covers its exact RGBA extent.
    unsafe {
        let fbo = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::READ_FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), mip as i32);
        assert_eq!(gl.check_framebuffer_status(glow::READ_FRAMEBUFFER), glow::FRAMEBUFFER_COMPLETE);
        gl.read_pixels(0, 0, width, height, glow::RGBA, glow::UNSIGNED_BYTE, PixelPackData::Slice(Some(&mut pixels)));
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
        gl.delete_framebuffer(fbo);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
    pixels
}

/// Explicit finish observes retirement exactly once. Unissued frames need no sync.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn explicit_finish_reports_retirement_and_preserves_primary_errors() {
    use neocogi_platform::render::abi::RENDER_E_BACKEND;

    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("explicit GL retirement", 4, 4).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: This is the live, current context being transferred to its unique physical owner.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let core = unsafe { Core::from_sdl(gl.clone(), window, context) }.unwrap();
    let mut renderer = GLRenderer::new(core, 4, 4).unwrap();
    let size = Size { width: 2, height: 2 };
    let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(7, 31, 63, 255)).unwrap();
    let next_info = FrameInfo::try_new(Dimensioni::new(2, 2), color(19, 47, 91, 255)).unwrap();
    let output = renderer.create_render_texture(size).unwrap();
    let previous = renderer.texture_frame(info, output).unwrap().finish().unwrap().unwrap();

    // SAFETY: The context remains current and every frame below uses its exact live objects.
    let quiesce = |renderer: &mut GLRenderer| {
        unsafe { gl.finish() };
        renderer.maintain().unwrap();
    };
    quiesce(&mut renderer);

    let output = renderer.create_render_texture(size).unwrap();
    let frame = renderer.texture_frame(next_info, output).unwrap();
    let first_wait = WaitOverride::first(glow::WAIT_FAILED);
    let failure = frame.finish().err().unwrap();
    assert_eq!(failure.status(), RENDER_E_BACKEND);
    assert_eq!(failure.to_string(), "failed to observe graphics completion");
    assert_eq!(first_wait.calls(), 1, "explicit finish must disarm abandonment cleanup");
    drop(first_wait);
    quiesce(&mut renderer);
    assert_eq!(read_image(&gl, &previous, 2, 2), [7, 31, 63, 255].repeat(4));

    let output = renderer.create_render_texture(size).unwrap();
    let mut frame = renderer.begin_output(next_info, output).unwrap();
    frame.error = Some(FrameError::new("earlier draw error"));
    let first_wait = WaitOverride::first(glow::WAIT_FAILED);
    assert_eq!(frame.finish().err().unwrap().to_string(), "earlier draw error");
    assert_eq!(first_wait.calls(), 1);
    drop(first_wait);
    quiesce(&mut renderer);

    let output = renderer.create_render_texture(size).unwrap();
    let fbo = output.state.framebuffer();
    let frame = renderer.texture_frame(next_info, output).unwrap();
    let first_wait = WaitOverride::first(glow::TIMEOUT_EXPIRED);
    let completed = frame.finish().unwrap().unwrap();
    assert_eq!(first_wait.calls(), 1);
    drop(first_wait);
    // SAFETY: The live context owns this FBO. A pending wait must retain its attachment owner.
    assert!(unsafe { gl.is_framebuffer(fbo) });
    quiesce(&mut renderer);
    // SAFETY: Testing deletion by name is valid even after this framebuffer is destroyed.
    assert!(!unsafe { gl.is_framebuffer(fbo) });
    assert_eq!(read_image(&gl, &completed, 2, 2), [19, 47, 91, 255].repeat(4));

    let output = renderer.create_render_texture(size).unwrap();
    let fbo = output.state.framebuffer();
    let frame = renderer.texture_frame(next_info, output).unwrap();
    let first_wait = WaitOverride::first(glow::WAIT_FAILED);
    drop(frame);
    assert_eq!(first_wait.calls(), 0, "abandonment must not issue a clear or observe a sync");
    drop(first_wait);
    quiesce(&mut renderer);
    // SAFETY: Maintenance has reclaimed the framebuffer, and the name can be queried safely.
    assert!(!unsafe { gl.is_framebuffer(fbo) });

    let output = renderer.create_render_texture(size).unwrap();
    let frame = renderer.texture_frame(next_info, output).unwrap();
    // SAFETY: Passing an invalid enum exercises the real GL error channel without memory access.
    unsafe { gl.enable(u32::MAX) };
    assert!(frame.finish().err().unwrap().to_string().contains("0x0500"));
    quiesce(&mut renderer);
    let output = renderer.create_render_texture(size).unwrap();
    let retry = renderer.texture_frame(next_info, output).unwrap().finish().unwrap().unwrap();
    assert_eq!(read_image(&gl, &retry, 2, 2), [19, 47, 91, 255].repeat(4));
}

/// Actual texture sampling and ordinary-image readback observe defined zero RGBA contents.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn absent_initial_images_are_native_zero_without_a_cpu_zero_payload() {
    use crate::gpu::{abi::*};
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    video.gl_attr().set_depth_size(24);
    let window = video.window("zero initialization", 4, 4).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: SDL selected the owned live context and its loader resolves functions for it.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name) as *const _) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        4,
        4,
    )
    .unwrap();
    let mut device = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let output = renderer.create_render_texture(Size { width: 4, height: 4 }).unwrap();
    let resources = output.recording(&mut device);
    let block = sampled::block_initial(
        &mut device,
        &resources,
        crate::gpu::abi::Rect { x: 0, y: 0, width: 4, height: 4 },
        Size { width: 2, height: 2 },
        None,
    );
    let snapshot = device.block_snapshot(block.as_com_ref()).unwrap();
    let info = FrameInfo::try_new(Dimensioni::new(4, 4), Color { r: 99, g: 77, b: 55, a: 255 }).unwrap();
    let mut frame = renderer.texture_frame(info, output).unwrap();
    frame.draw_block(&snapshot).unwrap();
    let image = frame.finish().unwrap().unwrap();
    renderer.make_current().unwrap();
    assert_eq!(read_image(&gl, &image, 4, 4), [0; 64]);
    let image = renderer.create_texture(Size { width: 2, height: 2 }, None).unwrap();
    // SAFETY: This temporary FBO retains an installed native image and is deleted before its owner.
    unsafe {
        let framebuffer = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(image.raw), 0);
        assert_eq!(gl.check_framebuffer_status(glow::FRAMEBUFFER), glow::FRAMEBUFFER_COMPLETE);
        let mut output = [19; 16];
        gl.read_pixels(0, 0, 2, 2, glow::RGBA, glow::UNSIGNED_BYTE, PixelPackData::Slice(Some(&mut output)));
        assert_eq!(output, [0; 16]);
        gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        gl.delete_framebuffer(framebuffer);
        assert_eq!(gl.get_error(), glow::NO_ERROR);
    }
}

/// A retained prepared block keeps the physical context, not its former renderer, alive.
/// Its final release while B is current must not delete B's coincidentally numbered objects.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn late_native_owners_preserve_their_context_and_next_driver_reselects_its_own() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    video.gl_attr().set_depth_size(24);
    let window_a = video.window("late core A", 4, 4).opengl().hidden().build().unwrap();
    let context_a = window_a.gl_create_context().unwrap();
    // SAFETY: SDL selected this owned physical context before resolving its dispatch.
    let gl_a = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    // SAFETY: Transfer the unique context whose dispatch was just loaded.
    let core_a = unsafe { Core::from_sdl(gl_a, window_a, context_a) }.unwrap();
    let weak_a = Rc::downgrade(&core_a);
    let mut renderer_a = GLRenderer::new(core_a, 4, 4).unwrap();
    let mut gpu_a = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer_a.core()).unwrap();
    let metadata_a = gpu_a.driver_identity().into_result().unwrap();
    let domain_a = gpu_a.framebuffer().unwrap();
    let resources_a = domain_a.clone();
    let root = crate::gpu::abi::Rect { x: 0, y: 0, width: 4, height: 4 };
    let size = crate::gpu::abi::Size { width: 1, height: 1 };
    let block_a = sampled::block(&mut gpu_a, &resources_a, root, size, &[255, 0, 0, 255]);
    let snapshot_a = gpu_a.block_snapshot(block_a.as_com_ref()).unwrap();
    let prepared_a = renderer_a.lower_fixture(&snapshot_a, false).unwrap();
    drop((renderer_a, block_a, resources_a, domain_a, gpu_a));
    assert!(weak_a.upgrade().is_some(), "prepared allocations retain actual context lifetime");

    let window_b = video.window("live core B", 4, 4).opengl().hidden().build().unwrap();
    let context_b = window_b.gl_create_context().unwrap();
    // SAFETY: SDL selected B's unique live context for this dispatch.
    let gl_b = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    // SAFETY: B's unique physical owner and matching dispatch move together.
    let core_b = unsafe { Core::from_sdl(gl_b.clone(), window_b, context_b) }.unwrap();
    let mut renderer_b = GLRenderer::new(core_b, 4, 4).unwrap();
    let mut gpu_b = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer_b.core()).unwrap();
    assert_ne!(metadata_a.as_raw().object, gpu_b.driver_identity().into_result().unwrap().as_raw().object);
    let domain_b = gpu_b.framebuffer().unwrap();
    let resources_b = domain_b.clone();
    let block_b = sampled::block(&mut gpu_b, &resources_b, root, size, &[0, 255, 0, 255]);
    let snapshot_b = gpu_b.block_snapshot(block_b.as_com_ref()).unwrap();
    let rejected_info = FrameInfo::try_new(Dimensioni::new(4, 4), color(0, 0, 0, 255)).unwrap();
    let mut rejected = renderer_b.frame(rejected_info).unwrap();
    let error = rejected.draw_block(&snapshot_a).unwrap_err();
    assert_eq!(error.status(), crate::gpu::abi::RENDER_E_OWNER);
    assert_eq!(rejected.draw_block(&snapshot_b), Err(error.clone()));
    assert_eq!(rejected.finish().err(), Some(error));
    drop(snapshot_a);
    assert!(weak_a.upgrade().is_some(), "native handles retain their actual context");
    renderer_b.make_current().unwrap();
    drop(prepared_a);
    assert!(weak_a.upgrade().is_none(), "metadata cannot retain A's physical context");
    let info = FrameInfo::try_new(Dimensioni::new(4, 4), Color { r: 99, g: 77, b: 55, a: 255 }).unwrap();
    let mut frame = renderer_b.frame(info).unwrap();
    frame.draw_block(&snapshot_b).unwrap();
    frame.finish().unwrap();
    renderer_b.make_current().unwrap();
    let mut pixels = [19; 64];
    // SAFETY: B's supported frame entry reselected B and this output covers its live drawable.
    unsafe {
        gl_b.read_pixels(0, 0, 4, 4, glow::RGBA, glow::UNSIGNED_BYTE, PixelPackData::Slice(Some(&mut pixels)));
    }
    assert!(pixels.as_chunks::<4>().0.iter().all(|pixel| *pixel == [0, 255, 0, 255]));
}

/// Cache entries for two target variants must never keep their shared source alive.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn unsubmitted_target_variants_release_the_source_and_all_charges() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("owned variants", 8, 8).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: SDL selected this unique context before loading its dispatch and transferring ownership.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let core = unsafe { Core::from_sdl(gl, window, context) }.unwrap();
    let mut renderer = GLRenderer::new(core, 8, 8).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let shader = &derivatives::cases()[0].source;
    for _ in 0..8 {
        let owner = derivatives::block(&mut gpu, &resources, shader);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let draw = snapshot.draw_at(0).unwrap();
        let source = Rc::downgrade(&draw.pipeline);
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let image = output.recording(&mut gpu);
        let image_owner = derivatives::block(&mut gpu, &image, shader);
        let offscreen = gpu.block_snapshot(image_owner.as_com_ref()).unwrap();
        let image_source = Rc::downgrade(&offscreen.draw_at(0).unwrap().pipeline);
        let window = renderer.lower_fixture(&snapshot, false).unwrap();
        let texture = renderer.lower_fixture(&offscreen, true).unwrap();
        let repeated = renderer.lower_fixture(&snapshot, false).unwrap();
        let native = |block: &PreparedBlock| block.first_pipeline();
        assert!(Rc::ptr_eq(&native(&window), &native(&repeated)), "warm preparation must reuse the same program");
        assert!(
            !Rc::ptr_eq(&native(&window), &native(&texture)),
            "target adaptation needs separate native programs"
        );
        drop((snapshot, owner, offscreen, image_owner, image, output));
        assert!(image_source.upgrade().is_none());
        assert!(source.upgrade().is_none(), "native programs must not retain their source version");
        assert!(gpu.live_bytes().unwrap() > 0);
        drop((window, texture, repeated));
        renderer.maintain().unwrap();
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    }
    // SAFETY: the test owns this current native ES context. Deliberately
    // leave fixed restart enabled before drawing the real vertex 65535.
    unsafe {
        renderer.gl.enable(glow::PRIMITIVE_RESTART_FIXED_INDEX);
    }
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
        renderer.make_current().unwrap();
        check_pixels(&read_image(&renderer.gl, &image, 8, 8));
    }
    {
        let output = renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap();
        let resources = output.recording(&mut gpu);
        let owner = sampled::primitive_block(&mut gpu, &resources, false);
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let mut frame = renderer
            .texture_frame(FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 255, 0, 255)).unwrap(), output)
            .unwrap();
        frame.draw_block(&snapshot).unwrap();
        let image = frame.finish().unwrap().unwrap();
        renderer.make_current().unwrap();
        sampled::assert_primitive_pixels(&read_image(&renderer.gl, &image, 8, 8), false);
    }
}

/// Exact mip-zero texel reads retain explicit coordinate guards on windows and FBOs.
#[test]
#[ignore = "requires native GL ES3; run with SDL_VIDEODRIVER=offscreen"]
fn exact_texel_reads_keep_coordinate_bounds_on_both_targets() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("guarded texel reads", 8, 8).opengl().hidden().build().unwrap();
    let context = window.gl_create_context().unwrap();
    // SAFETY: This current live context owns the loaded dispatch and moves into Core.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: Transfer the unique context with its matching SDL window and loader.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();

    for offscreen in [false, true] {
        let output = offscreen.then(|| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
        let resources = match &output {
            Some(output) => output.recording(&mut gpu),
            None => gpu.framebuffer().unwrap(),
        };
        if let Some(owner) = sampled::point_block(&mut gpu, &resources) {
            let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();

            let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
            let mut frame = if let Some(output) = output {
                renderer.texture_frame(info, output).unwrap()
            } else {
                renderer.frame(info).unwrap()
            };
            frame.draw_block(&snapshot).unwrap();
            let pixels = frame.finish_read::<256>(0, 0, 8, 8);
            sampled::assert_point_pixels(&pixels, !offscreen);
        }
    }
    for mut case in sampled::load_cases(&mut gpu) {
        for draw in 0..case.draws() {
            for offscreen in [false, true] {
                let output = offscreen.then(|| renderer.create_render_texture(Size { width: 8, height: 8 }).unwrap());
                let resources = match &output {
                    Some(output) => output.recording(&mut gpu),
                    None => gpu.framebuffer().unwrap(),
                };
                let owner = sampled::load_block(&mut gpu, &resources, &mut case, draw).unwrap();
                let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
                let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
                let mut frame = if let Some(output) = output {
                    renderer.texture_frame(info, output).unwrap()
                } else {
                    renderer.frame(info).unwrap()
                };
                frame.draw_block(&snapshot).unwrap();
                let actual = frame.finish_read::<4>(4, 4, 1, 1);
                // The SDL default framebuffer is opaque; only the RGBA texture target stores alpha.
                case.assert_pixel(&actual, !offscreen);
            }
        }
    }
}

/// Exercise real VAO deletion across consecutive frames, including the safe
/// forgotten-frame path. Fences retain charges independently of VAO state.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn frame_arrays_end_before_indexed_buffer_retirement() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("canonical derivatives", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
    // SAFETY: SDL's current live context owns every GL operation and resource below.
    let gl = Rc::new(unsafe { glow::Context::from_loader_function(|name| video.gl_get_proc_address(name).cast()) });
    let mut renderer = GLRenderer::new(
        // SAFETY: The loader belongs to this live SDL context; transfer its unique physical owner.
        unsafe { Core::from_sdl(gl.clone(), window.clone(), _context) }.unwrap(),
        8,
        8,
    )
    .unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::glow::Backend>::new(renderer.core()).unwrap();
    let resources = gpu.framebuffer().unwrap();

    let info = FrameInfo::try_new(Dimensioni::new(8, 8), color(0, 0, 0, 255)).unwrap();
    let proc = video.gl_get_proc_address("glIsVertexArray");
    assert!(!proc.is_null());
    // SAFETY: This GLES3 context exports the core GLboolean(GLuint) query.
    let is_array: unsafe extern "system" fn(u32) -> u8 = unsafe { std::mem::transmute(proc) };
    let live = |array: glow::VertexArray| {
        // SAFETY: Both executors use the same current context. Deleted names
        // are legal inputs and must return false before any name reuse.
        unsafe { is_array(array.0.get()) != 0 }
    };
    let name = |frame: &NativeFrame<'_>| frame.backend.as_ref().unwrap().generic.frame_array().unwrap();
    renderer.fail_begin = true;
    assert!(renderer.begin_window(info).is_err());
    assert!(renderer.generic.frame_array().is_none());
    let mut prepare = |renderer: &mut GLRenderer| {
        let owner = crate::gpu::testing::sampled::zero_storage_block(&mut gpu, &resources);
        let block = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        renderer.lower_fixture(&block, false).unwrap()
    };
    let mut broken = prepare(&mut renderer);
    broken.remove_last_vertices();
    let mut frame = renderer.begin_window(info).unwrap();
    frame.apply_native(&broken);
    let failed = name(&frame);
    assert!(live(failed));
    // SAFETY: The executor has returned from a failed command on this context.
    unsafe {
        for binding in [
            glow::VERTEX_ARRAY_BINDING,
            glow::ELEMENT_ARRAY_BUFFER_BINDING,
            glow::ARRAY_BUFFER_BINDING,
            glow::CURRENT_PROGRAM,
        ] {
            assert_eq!(gl.get_parameter_i32(binding), 0);
        }
    }
    assert!(frame.finish().err().unwrap().to_string().contains("prepared vertex slot missing"));
    assert!(!live(failed));
    drop(broken);
    let prepared = prepare(&mut renderer);
    let buffers = prepared.last_buffers();
    let procedural = {
        let case = crate::gpu::testing::optimization::cases()
            .into_iter()
            .find(|case| case.name == "subscript_white")
            .unwrap();
        let owner = crate::gpu::testing::optimization::block(&mut gpu, &resources, &case);
        renderer.lower_fixture(&gpu.block_snapshot(owner.as_com_ref()).unwrap(), false).unwrap()
    };
    let mut first = renderer.begin_window(info).unwrap();
    first.apply_native(&prepared);
    let a = name(&first);
    first.finish().unwrap();
    assert!(!live(a));
    // Retire the first submission before injecting a timeout for the next.
    // SAFETY: the fixture still owns this current context.
    unsafe { gl.finish() };
    renderer.maintain().unwrap();
    let mut second = renderer.begin_window(info).unwrap();
    second.apply_native(&prepared);
    second.apply_native(&prepared);
    let b = name(&second);
    assert!(live(b));
    assert_eq!(pixel(&gl, 4, 4), [255, 0, 0, 255]);
    assert_eq!(pixel(&gl, 6, 4), [0, 0, 255, 255]);
    // Narrow to zero attributes without replacing the frame array.
    second.apply_native(&procedural);
    assert_eq!(name(&second), b);
    assert_eq!(pixel(&gl, 6, 4), [255; 4]);
    drop((prepared, procedural));
    std::mem::forget(second);
    let timeout = WaitOverride::first(glow::TIMEOUT_EXPIRED);
    renderer.maintain().unwrap();
    assert_eq!(timeout.calls(), 1);
    assert!(!live(b));
    drop(timeout);
    assert!(gpu.live_bytes().unwrap() > 0);
    let timeout = WaitOverride::first(glow::TIMEOUT_EXPIRED);
    let next = renderer.begin_window(info).unwrap();
    assert_eq!(timeout.calls(), 1);
    drop(timeout);
    // SAFETY: Only query names on their own current context.
    assert!(buffers.iter().all(|&buffer| unsafe { gl.is_buffer(buffer) }));
    next.finish().unwrap();
    // SAFETY: All draws and fences belong to this current context.
    unsafe { gl.finish() };
    renderer.maintain().unwrap();
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    // SAFETY: GL permits querying previously deleted names on this context.
    assert!(buffers.iter().all(|&buffer| !unsafe { gl.is_buffer(buffer) }));
    let abandoned = renderer.begin_window(info).unwrap();
    let stale = name(&abandoned);
    // SAFETY: Instantiate a clear-only name for glIsVertexArray.
    unsafe { gl.bind_vertex_array(Some(stale)) };
    std::mem::forget(abandoned);
    let next = renderer.begin_window(info).unwrap();
    assert!(!live(stale));
    drop(next);
    let started = std::time::Instant::now();
    for _ in 0..256 {
        let frame = renderer.begin_window(info).unwrap();
        assert!(frame.backend.as_ref().unwrap().generic.frame_array().is_some());
        frame.finish().unwrap();
    }
    eprintln!("clear-only frame including array lifecycle: {:?} average", started.elapsed() / 256);
}

/// Create and drop a hidden GLES context without a renderer for leak comparisons.
#[test]
#[ignore = "requires SDL GL; run with SDL_VIDEODRIVER=offscreen"]
fn sdl_context_memory_control() {
    let _session = NATIVE_SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    video.gl_attr().set_context_profile(sdl2::video::GLProfile::GLES);
    video.gl_attr().set_context_version(3, 0);
    let window = video.window("SDL memory control", 8, 8).opengl().hidden().build().unwrap();
    let _context = window.gl_create_context().unwrap();
}
