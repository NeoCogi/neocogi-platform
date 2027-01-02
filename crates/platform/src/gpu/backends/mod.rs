//! Concrete graphics families behind mutually exclusive renderer features.
//!
//! Each module owns its API-specific handles, preparation, submission and retirement. Native
//! families retain distinct concrete resource types and driver identities. The builtin platform
//! selects one family per build; Glow is the default. Audio and window hosting share that build.

/// Delivery policy for one graphics submission, independent of pass count.
#[derive(Copy, Clone, PartialEq, Eq)]
pub(crate) enum Delivery {
    /// Reject saturation before issue. The caller can poll earlier receipts.
    Receipt,
    /// Native callers can wait for space. WebGL must yield to the browser.
    Synchronous,
}

/// Divide a validated byte copy into at most three disjoint commands.
/// Some native drivers lower an entire unaligned range as byte operations.
/// Matching word offsets let the interior use a single aligned command.
/// Each item holds the source offset, destination offset and byte count.
/// Incompatible offsets or a sub-word copy retain the original command.
#[cfg(not(feature = "wgpu"))]
fn copy_spans(src: usize, dst: usize, len: usize) -> impl Iterator<Item = (usize, usize, usize)> {
    let head = src.wrapping_neg() & 3;
    let (start, end) = if src % 4 == dst % 4 && len >= head + 4 {
        (head, head + ((len - head) & !3))
    } else {
        (0, 0)
    };
    [0..start, start..end, end..len]
        .into_iter()
        .filter(|part| !part.is_empty())
        .map(move |part| (src + part.start, dst + part.start, part.len()))
}

/// Cover every pair of byte lanes, both short edges and the exact large
/// prefix that used to send eight MiB through a driver's unaligned path.
#[cfg(all(test, not(feature = "wgpu")))]
#[test]
fn native_copy_spans_are_exact_and_keep_whole_words_together() {
    for src in 0..8 {
        for dst in 0..8 {
            for len in 0..33 {
                let mut copied = 0;
                for (from, to, count) in copy_spans(src, dst, len) {
                    assert_eq!((from, to), (src + copied, dst + copied));
                    assert_ne!(count, 0);
                    if src % 4 == dst % 4 && count >= 4 && len >= (src.wrapping_neg() & 3) + 4 {
                        assert_eq!((from | to | count) & 3, 0);
                    }
                    copied += count;
                }
                assert_eq!(copied, len);
            }
        }
    }
    let mid = 8 << 20;
    assert!(copy_spans(0, 0, mid + 1).eq([(0, 0, mid), (mid, mid, 1)]));
    assert!(copy_spans(1, 5, mid + 4).eq([(1, 5, 3), (4, 8, mid), (mid + 4, mid + 8, 1)]));
    assert!(copy_spans(1, 2, mid).eq([(1, 2, mid)]));
}

/// Shared OpenGL ES/WebGL executor, including resource-owned physical context lifetime.
#[cfg(any(feature = "glow", feature = "webgl"))]
pub mod glow;
/// Vulkan execution, native allocations and completion-fenced retirement.
#[cfg(all(feature = "vulkan", not(target_arch = "wasm32")))]
pub mod vulkan;
/// Browser canvas adapter sharing the GL executor and concrete resource family.
#[cfg(feature = "webgl")]
pub mod webgl {
    pub use super::glow::{Backend, Core, Image, Output};
}
/// Native WGPU execution, scoped validation and queue-completion retirement.
#[cfg(all(feature = "wgpu", not(target_arch = "wasm32")))]
pub mod wgpu;

// CPU emission is independent of window and device initialization.
#[cfg(any(feature = "glow", feature = "webgl"))]
#[path = "glow/glsl.rs"]
pub(crate) mod glsl;
#[cfg(feature = "vulkan")]
#[path = "vulkan/spv.rs"]
pub(crate) mod spv;
#[cfg(any(feature = "wgpu", test, feature = "test-support"))]
#[path = "wgpu/wgsl.rs"]
pub(crate) mod wgsl;
pub(crate) mod writer;

/// Each Rust owner must be sufficient by itself. A second live output
/// or a test holding the core strongly would hide a missing parent link.
#[cfg(all(test, any(feature = "wgpu", feature = "vulkan")))]
#[test]
#[ignore = "requires an SDL display and native GPU"]
fn each_direct_owner_can_outlive_the_last_window() {
    use neocogi_platform::render::{abi::Size, prelude::*};
    use std::rc::Rc;
    #[cfg(feature = "vulkan")]
    use vulkan::VulkanRenderer as Renderer;
    #[cfg(feature = "wgpu")]
    use self::wgpu::WgpuRenderer as Renderer;

    #[cfg(feature = "vulkan")]
    let _session = vulkan::surface_tests::NATIVE_SESSION.lock().unwrap();
    let sdl = sdl2::init().unwrap();
    let video = sdl.video().unwrap();
    for case in ["cloned upload", "finished frame", "unused target"] {
        let mut builder = video.window(case, 64, 64);
        #[cfg(all(feature = "vulkan", not(target_os = "macos")))]
        builder.vulkan();
        #[cfg(target_os = "macos")]
        builder.set_window_flags(builder.window_flags() | sdl2::sys::SDL_WindowFlags::SDL_WINDOW_METAL as u32);
        let window = builder.hidden().build().unwrap();
        let mut renderer = Renderer::new(&window, 64, 64).unwrap();
        let core = Rc::downgrade(renderer.core_ref());
        let size = Size { width: 2, height: 2 };
        let retained = match case {
            "cloned upload" => {
                let original = renderer.create_texture(size, Some(&[19; 16])).unwrap();
                (Some(original.clone()), None)
            }
            "finished frame" => {
                let output = renderer.create_render_texture(size).unwrap();
                let info = FrameInfo::try_new(Dimensioni::new(2, 2), color(1, 2, 3, 255)).unwrap();
                (Some(renderer.texture_frame(info, output).unwrap().finish().unwrap().unwrap()), None)
            }
            "unused target" => (None, Some(renderer.create_render_texture(size).unwrap())),
            _ => unreachable!(),
        };
        drop((renderer, window));
        assert!(core.upgrade().is_some(), "{case}");
        drop(retained);
        assert!(core.upgrade().is_none(), "{case}");
    }
}
