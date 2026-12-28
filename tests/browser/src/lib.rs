//! Final browser test artifact; native builds contain no browser provider dependencies.
#![deny(missing_docs)]

/// Executes the actual platform DOM/WebGL assertions under this artifact's single host.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub async fn run_platform_input_tests() {
    let _runtime = neocogi_com_host::initialize_runtime();
    neocogi_platform::platform::testing::run_platform_input_tests().await;
}

#[cfg(target_arch = "wasm32")]
mod gallery;

/// Exercise the actual gallery and audio service under one linked provider.
/// Report the transition after the gallery releases its canvas, before opening audio.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub async fn run_gallery_and_audio_tests(begin_audio: js_sys::Function) -> Result<(), wasm_bindgen::JsValue> {
    let runtime = neocogi_com_host::initialize_runtime();
    let descriptor = neocogi_platform::platform::plugin_descriptor();
    // SAFETY: The descriptor and provider code remain linked for the lifetime of this Wasm instance.
    let plugin = unsafe { runtime.register_plugin_descriptor(descriptor) }.map_err(|status| wasm_bindgen::JsValue::from_str(&status.to_string()))?;
    let platform = plugin.acquire_root().map_err(|status| wasm_bindgen::JsValue::from_str(&status.to_string()))?;
    gallery::run(&platform).await?;
    begin_audio.call0(&wasm_bindgen::JsValue::UNDEFINED)?;
    neocogi_platform::audio::testing::run(platform).await
}

/// Exercise synchronous and asynchronous clipboard receipts independently of the page.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen]
pub async fn run_platform_clipboard_tests() {
    let _runtime = neocogi_com_host::initialize_runtime();
    neocogi_platform::platform::testing::run_platform_clipboard_tests().await;
}
