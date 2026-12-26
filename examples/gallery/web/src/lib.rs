//! The page owns the animation clock and a single linked Platform.
#![cfg(target_arch = "wasm32")]
use neocogi_render_gallery::{Gallery, Scene};
use neocogi_com_sdk::NcCopyFromBufferOffset;
use neocogi_platform::render::platform::PlatformAbi;
use wasm_bindgen::prelude::*;

/// Browser-owned application. Calling free releases the mounted drawable.
#[wasm_bindgen]
pub struct BrowserGallery {
    /// Shared public renderer consumer.
    app: Gallery,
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
            app: Gallery::new(window, "WEBGL 2", scene).map_err(error)?,
        })
    }
    /// Drive exactly one update, without waiting for asynchronous GPU results.
    pub fn tick(&mut self, seconds: f32) -> Result<bool, JsValue> {
        self.app.tick(seconds, false).map(|step| !step.closed()).map_err(error)
    }
}
