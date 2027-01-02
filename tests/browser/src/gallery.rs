//! Exercise the same public gallery host as the standalone WebGL page.
//! Inspect the actual default framebuffer before the browser composites it.
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset};
use neocogi_platform::render::platform::PlatformAbi;
use neocogi_render_gallery::{Gallery, Scene};
use neocogi_platform::render::app::{QuitDecision, ApplicationRunner, Step, Update};
use neocogi_platform::render::platform::IApplicationHostWrapper;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(inline_js = r#"
const canvas = () => document.querySelector('canvas[aria-label="NeoCogi gallery fixture"]');
export function mounted() { return !!canvas(); }
export function resizeGallery(width, height) {
    canvas().style.width = width + 'px';
    canvas().style.height = height + 'px';
}
export function pressGallery(key) {
    for (const kind of ['keydown', 'keyup']) {
        canvas().dispatchEvent(new KeyboardEvent(kind, {key, code:key, bubbles:true, cancelable:true}));
    }
}
export function dragMeadow(x, y) {
    const c = canvas(), r = c.getBoundingClientRect();
    // Synthetic events cannot take native capture. Keep the production
    // canvas listeners and coordinate conversion in the path under test.
    c.setPointerCapture = () => {};
    try {
        for (const [kind, u, v, buttons] of [['pointerdown', .6, .5, 1], ['pointermove', x, y, 1], ['pointerup', x, y, 0]]) {
            c.dispatchEvent(new PointerEvent(kind, {isPrimary:true, pointerId:9, buttons,
                clientX:r.left + r.width * u, clientY:r.top + r.height * v, bubbles:true, cancelable:true}));
        }
    } finally {
        delete c.setPointerCapture;
    }
}
export function closeGallery(first) {
    const press = (key, code) => {
        for (const kind of ["keydown", "keyup"]) {
            canvas().dispatchEvent(new KeyboardEvent(kind, {key, code, bubbles:true, cancelable:true}));
        }
    };
    if (first) press("1", "Digit1");
    press("Escape", "Escape");
    if (first) press("7", "Digit7");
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
    /// Enter and arrow keys have matching DOM key and code values.
    #[wasm_bindgen(js_name = pressGallery)]
    fn press(key: &str);
    /// Drag from the center of the artwork to a fraction of the canvas.
    #[wasm_bindgen(js_name = dragMeadow)]
    fn drag_meadow(x: f64, y: f64);
    #[wasm_bindgen(js_name = closeGallery)]
    fn close_gallery(first: bool);
    #[wasm_bindgen(js_name = nextGalleryTask)]
    fn next_task() -> js_sys::Promise;
    #[wasm_bindgen(catch, js_name = stagePixels)]
    fn pixels() -> Result<Vec<u8>, JsValue>;
}

fn error(e: impl std::fmt::Display) -> JsValue {
    JsValue::from_str(&e.to_string())
}

/// Inspect or configure the current scene only while the runner is live.
fn command<T>(run: &mut ApplicationRunner<Gallery>, f: impl FnOnce(&mut Gallery, &mut IApplicationHostWrapper) -> T) -> Result<T, JsValue> {
    let mut value = None;
    match run
        .tick(|app, window| {
            value = Some(f(app, window));
            Ok(Update::Continue)
        })
        .map_err(error)?
    {
        Step::Running => Ok(value.unwrap()),
        _ => Err(error("Gallery closed before a test command")),
    }
}

/// A fence or query can become available only after control returns to
/// the browser. Keep the simulation clock frozen between comparisons.
async fn frame(run: &mut ApplicationRunner<Gallery>, expect: &str) -> Result<Vec<u8>, JsValue> {
    for _ in 0..120 {
        JsFuture::from(next_task()).await?;
        match run.tick(|app, window| app.update(window, 0., false)).map_err(error)? {
            Step::Idle => continue,
            Step::Running => {}
            _ => return Err(error("Gallery closed early")),
        }
        let (scene, detail) = command(run, |app, _| (app.scene(), app.detail().to_owned()))?;
        if detail.contains("UNAVAILABLE") {
            return Err(error(detail));
        }
        if detail.contains(expect) {
            let image = pixels()?;
            let (rgba, tail) = image.as_chunks::<4>();
            if !tail.is_empty() || rgba.len() < 100 || rgba.iter().all(|c| c == &rgba[0]) {
                return Err(error(format!("Empty gallery stage in {scene:?}")));
            }
            return Ok(image);
        }
    }
    let message = command(run, |app, _| {
        format!("Timed out in {:?} waiting for {expect}, got {}", app.scene(), app.detail())
    })?;
    Err(error(message))
}

/// Move the divider outside the readback rectangle in both directions.
/// This compares the same patch of grass without counting the handle.
async fn check_meadow(app: &mut ApplicationRunner<Gallery>) -> Result<(), JsValue> {
    let changed = |a: &[u8], b: &[u8]| a.iter().zip(b).filter(|(x, y)| x.abs_diff(**y) >= 5).count();
    for pair in ["blend and supersampling", "test and alpha to coverage"] {
        drag_meadow(0.25, 0.5);
        let right = frame(app, "").await?;
        drag_meadow(0.93, 0.5);
        let left = frame(app, "").await?;
        assert!(changed(&left, &right) > 1000, "Indistinguishable Meadow modes in {pair}");
        press("Enter");
    }
    let low = frame(app, "").await?;
    drag_meadow(0.93, 0.26);
    let high = frame(app, "").await?;
    assert!(changed(&low, &high) > 1000, "Lifting the camera left the Meadow unchanged");
    Ok(())
}

/// Navigate with outstanding work. Require actual picking and feedback
/// results, a resized canvas, and additional particles behind the planet.
pub(super) async fn run(platform: &ComArc<PlatformAbi>) -> Result<(), JsValue> {
    assert!(!mounted());
    let window = platform
        .create_host(NcCopyFromBufferOffset::new(0, b"NeoCogi gallery fixture"), Gallery::SIZE)
        .map_err(error)?;
    let mut first = true;
    let mut app = ApplicationRunner::new(window, |window| {
        Gallery::new(window, "WEBGL 2", Scene::Orbit, move || {
            if std::mem::take(&mut first) {
                QuitDecision::Cancel
            } else {
                QuitDecision::Accept
            }
        })
    })
    .map_err(error)?;
    assert!(mounted());
    resize(560, 370);
    for scene in Scene::ALL {
        command(&mut app, |app, _| app.select(scene))?;
        let expected = if scene == Scene::Trails { "4704 TRIANGLES" } else { "" };
        let mut observed = frame(&mut app, expected).await?;
        if scene == Scene::Picking {
            // Keep the accepted t=0 texture while a t=0.1 offscreen pass
            // succeeds but its window pass is rejected. Yield between polls.
            let mut rejected = false;
            for _ in 0..120 {
                JsFuture::from(next_task()).await?;
                if command(&mut app, |app, window| app.tick_stale_window(window, 0.1))?.map_err(error)? {
                    rejected = true;
                    break;
                }
            }
            assert!(rejected, "timed out waiting for a stale picking frame");
            command(&mut app, |app, _| app.pick([97.5 / 768., 75.5 / 512.]))?.map_err(error)?;
            frame(&mut app, "ID 01").await?;
            command(&mut app, |app, _| app.pick([2.5 / 6., 2.5 / 4.]))?.map_err(error)?;
            observed = frame(&mut app, "ID 15").await?;
        }
        // Every mode has to change the artwork, even with animation paused.
        press("Enter");
        let alternate = frame(&mut app, expected).await?;
        assert_eq!(alternate.len(), observed.len());
        assert!(alternate != observed, "Mode did not change the stage in {scene:?}");
        if matches!(scene, Scene::Skinning | Scene::Occlusion) {
            // Hold the camera and animation clock fixed. Moving the slider
            // to zero straightens the koi or removes all ambient shadow.
            for _ in 0..10 {
                press("ArrowLeft");
            }
            let rest = frame(&mut app, expected).await?;
            if scene == Scene::Skinning {
                let changed = alternate.iter().zip(rest).filter(|(a, b)| a.abs_diff(*b) >= 16).count();
                assert!(changed > 500, "Bend left the koi unchanged");
            } else {
                let mut brightened = 0;
                for (&before, after) in alternate.iter().zip(rest) {
                    assert!(after >= before, "Removing occlusion made a pixel darker");
                    brightened += usize::from(after == 255 && before < 210);
                }
                assert!(brightened > 1000, "Missing shadow in the AO view");
            }
        }
        if scene == Scene::Meadow {
            check_meadow(&mut app).await?;
        }
        if scene == Scene::Glitter {
            assert!(
                alternate.iter().zip(&observed).filter(|(a, b)| a > b).count() > 50,
                "X-ray did not reveal the hidden particles"
            );
            resize(640, 400);
            assert!(frame(&mut app, "").await?.len() > observed.len());
        }
    }
    // Input A precedes Escape. Input B must survive the veto and select
    // Trails on the following update, without remounting the canvas.
    close_gallery(true);
    let step = app.tick(|app, window| app.update(window, 0., false)).map_err(error)?;
    assert!(matches!(step, Step::Cancelled));
    assert!(mounted());
    assert_eq!(command(&mut app, |app, _| app.scene())?, Scene::Orbit);
    frame(&mut app, "4704 TRIANGLES").await?;
    assert_eq!(command(&mut app, |app, _| app.scene())?, Scene::Trails);
    // Request exit in the same task as a real presentation. The new
    // feedback result can take several browser tasks to become available.
    close_gallery(false);
    let mut step = app.tick(|app, window| app.update(window, 0., false)).map_err(error)?;
    for _ in 0..120 {
        match step {
            Step::Closed(summary) => {
                assert_eq!(summary.detail, "4704 TRIANGLES CAPTURED");
                assert!(!mounted());
                assert!(app.tick(|_, _| panic!("stale update")).is_err());
                return Ok(());
            }
            Step::Draining => {
                assert!(mounted());
                JsFuture::from(next_task()).await?;
                step = app.tick(|_, _| panic!("update during drain")).map_err(error)?;
            }
            _ => return Err(error("Second Escape did not close the gallery")),
        }
    }
    Err(error("Gallery drain timed out"))
}
