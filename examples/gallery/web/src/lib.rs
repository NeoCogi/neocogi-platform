//! The page owns the animation clock and a single linked Platform.
#![cfg(target_arch = "wasm32")]
use neocogi_render_gallery::{Gallery, Scene};
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset};
use neocogi_platform::render::app::{CloseDecision, SingleWindow, Step, Update};
use neocogi_platform::render::platform::PlatformAbi;
use wasm_bindgen::prelude::*;

// Host listeners may synchronously veto, for example to display a save
// dialog. They cannot touch the Wasm wrapper while it is borrowed by tick.
#[wasm_bindgen(inline_js = r#"
export function galleryAcceptClose() {
    return window.dispatchEvent(new Event("neocogi-gallery-close", {cancelable: true}));
}
"#)]
extern "C" {
    #[wasm_bindgen(catch, js_name = galleryAcceptClose)]
    fn accept_close() -> Result<bool, JsValue>;
}

/// The page drives completion ticks before releasing this wrapper.
#[wasm_bindgen]
pub struct BrowserGallery {
    /// Shared public renderer consumer.
    app: SingleWindow<Gallery>,
    /// Retain the linked service through window release, including forced free.
    _platform: ComArc<PlatformAbi>,
}

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}
#[wasm_bindgen]
impl BrowserGallery {
    /// Select a deterministic first scene using the same names as the CLI.
    #[wasm_bindgen(constructor)]
    pub fn new(scene: &str) -> Result<BrowserGallery, JsValue> {
        let scene = Scene::parse(scene).ok_or_else(|| error("Unknown gallery scene"))?;
        let runtime = neocogi_com_host::initialize_runtime();
        let descriptor = neocogi_platform::platform::plugin_descriptor();
        // SAFETY: the provider and its descriptor stay linked for the Wasm instance lifetime.
        let plugin = unsafe { runtime.register_plugin_descriptor(descriptor) }.map_err(error)?;
        let platform = plugin.acquire_root::<PlatformAbi>().map_err(error)?;
        let window = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"NeoCogi rendering gallery"), Gallery::SIZE)
            .map_err(error)?;
        Ok(Self {
            app: SingleWindow::new(window, |window| {
                Gallery::new(window, "WEBGL 2", scene, || {
                    if matches!(accept_close(), Ok(true)) {
                        CloseDecision::Accept
                    } else {
                        CloseDecision::Cancel
                    }
                })
            })
            .map_err(error)?,
            _platform: platform,
        })
    }
    /// Drive exactly one update, without waiting for asynchronous GPU results.
    pub fn tick(&mut self, seconds: f32, request_close: bool) -> Result<bool, JsValue> {
        let step = self
            .app
            .tick(|app, window| {
                if request_close {
                    Ok(Update::RequestClose)
                } else {
                    app.update(window, seconds, false)
                }
            })
            .map_err(error)?;
        Ok(!matches!(step, Step::Closed(_)))
    }
}
