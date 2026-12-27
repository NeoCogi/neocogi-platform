//! Exercise the same public gallery host as the standalone WebGL page.
//! Inspect the actual default framebuffer before the browser composites it.
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset};
use neocogi_platform::render::platform::PlatformAbi;
use neocogi_render_gallery::{Gallery, Scene, Step};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(inline_js = r#"
const canvas = () => document.querySelector('canvas[aria-label="NeoCogi gallery fixture"]');
export function mounted() { return !!canvas(); }
export function resizeGallery(width, height) {
    canvas().style.width = width + 'px';
    canvas().style.height = height + 'px';
}
export function toggleGallery() {
    for (const kind of ['keydown', 'keyup']) {
        canvas().dispatchEvent(new KeyboardEvent(kind, {key:'Enter', code:'Enter', bubbles:true, cancelable:true}));
    }
}
export function nextGalleryTask() { return new Promise(resolve => setTimeout(resolve, 0)); }
export function stagePixels() {
    const gl = canvas().getContext('webgl2');
    const w = gl.drawingBufferWidth, h = gl.drawingBufferHeight;
    // The central part of the stage excludes all overlay text and buttons.
    const width = Math.floor(w / 2), height = Math.floor(h / 2);
    const pixels = new Uint8Array(4 * width * height);
    const read = gl.getParameter(gl.READ_FRAMEBUFFER_BINDING);
    const buffer = gl.getParameter(gl.PIXEL_PACK_BUFFER_BINDING);
    const packing = [gl.PACK_ALIGNMENT, gl.PACK_ROW_LENGTH, gl.PACK_SKIP_ROWS, gl.PACK_SKIP_PIXELS];
    const saved = packing.map(k => gl.getParameter(k));
    gl.bindFramebuffer(gl.READ_FRAMEBUFFER, null);
    const source = gl.getParameter(gl.READ_BUFFER);
    try {
        gl.readBuffer(gl.BACK);
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
        packing.forEach((k, i) => gl.pixelStorei(k, i === 0 ? 1 : 0));
        gl.readPixels(Math.floor(w * 0.35), Math.floor(h / 4), width, height, gl.RGBA, gl.UNSIGNED_BYTE, pixels);
    } finally {
        packing.forEach((k, i) => gl.pixelStorei(k, saved[i]));
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, buffer);
        gl.readBuffer(source);
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER, read);
    }
    const error = gl.getError();
    if (error !== gl.NO_ERROR) throw new Error('Gallery WebGL error ' + error);
    return pixels;
}
"#)]
extern "C" {
    fn mounted() -> bool;
    #[wasm_bindgen(js_name = resizeGallery)]
    fn resize(width: u32, height: u32);
    #[wasm_bindgen(js_name = toggleGallery)]
    fn toggle();
    #[wasm_bindgen(js_name = nextGalleryTask)]
    fn next_task() -> js_sys::Promise;
    #[wasm_bindgen(catch, js_name = stagePixels)]
    fn pixels() -> Result<Vec<u8>, JsValue>;
}

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

/// A fence or query can become available only after control returns to
/// the browser. Keep the simulation clock frozen between comparisons.
async fn frame(app: &mut Gallery, expect: &str) -> Result<Vec<u8>, JsValue> {
    for _ in 0..120 {
        JsFuture::from(next_task()).await?;
        match app.tick(0., false).map_err(|e| error(format!("{:?} {e}", app.scene())))? {
            Step::Closed => return Err(error("Gallery closed early")),
            Step::Idle => continue,
            Step::Presented => {}
        }
        if app.detail().contains("UNAVAILABLE") {
            return Err(error(app.detail()));
        }
        if app.detail().contains(expect) {
            let image = pixels()?;
            let (rgba, tail) = image.as_chunks::<4>();
            if !tail.is_empty() || rgba.len() < 100 || rgba.iter().all(|c| c == &rgba[0]) {
                return Err(error(format!("Empty gallery stage in {:?}", app.scene())));
            }
            return Ok(image);
        }
    }
    Err(error(format!("Timed out in {:?} waiting for {expect}, got {}", app.scene(), app.detail())))
}

/// Navigate with outstanding work. Require actual picking and feedback
/// results, a resized canvas, and additional particles behind the planet.
pub(super) async fn run(platform: &ComArc<PlatformAbi>) -> Result<(), JsValue> {
    assert!(!mounted());
    let window = platform
        .create_window(NcCopyFromBufferOffset::new(0, b"NeoCogi gallery fixture"), Gallery::SIZE)
        .map_err(error)?;
    let mut app = Gallery::new(window, "WEBGL 2", Scene::Orbit).map_err(error)?;
    assert!(mounted());
    resize(560, 370);
    for scene in Scene::ALL {
        app.select(scene);
        let expected = if scene == Scene::Trails { "4704 TRIANGLES" } else { "" };
        let mut observed = frame(&mut app, expected).await?;
        if scene == Scene::Picking {
            // Keep the accepted t=0 texture while a t=0.1 offscreen pass
            // succeeds but its window pass is rejected. Yield between polls.
            let mut rejected = false;
            for _ in 0..120 {
                JsFuture::from(next_task()).await?;
                if app.tick_stale_window(0.1).map_err(error)? {
                    rejected = true;
                    break;
                }
            }
            assert!(rejected, "timed out waiting for a stale picking frame");
            app.pick([97.5 / 768., 75.5 / 512.]).map_err(error)?;
            frame(&mut app, "ID 01").await?;
            app.pick([2.5 / 6., 2.5 / 4.]).map_err(error)?;
            observed = frame(&mut app, "ID 15").await?;
        }
        // Every mode has to change the artwork, even with animation paused.
        toggle();
        let alternate = frame(&mut app, expected).await?;
        assert_eq!(alternate.len(), observed.len());
        assert!(alternate != observed, "Mode did not change the stage in {scene:?}");
        if scene == Scene::Glitter {
            assert!(
                alternate.iter().zip(&observed).filter(|(a, b)| a > b).count() > 50,
                "X-ray did not reveal the hidden particles"
            );
            resize(640, 400);
            assert!(frame(&mut app, "").await?.len() > observed.len());
        }
    }
    drop(app);
    assert!(!mounted());
    Ok(())
}
