//! DOM construction and input implement the same platform contracts as the native SDL assembly.
use neocogi_com_sdk::ComResult;
use super::*;
use wasm_bindgen::JsCast;
use web_sys::{CssStyleDeclaration, HtmlCanvasElement};

/// DOM and browser input setup return text. Keep typed platform errors
/// out of this conversion so reservation failures retain their status.
fn backend_error(message: impl Into<String>) -> RenderError {
    RenderError::new(PLATFORM_E_BACKEND, message)
}

impl PlatformObject {
    /// Allocates an independent canvas for each COM window; no two devices accidentally share
    /// one WebGL context. Applications style canvas elements using ordinary page CSS.
    #[cfg(any(test, all(feature = "test-support", target_arch = "wasm32")))]
    pub(super) fn window(&self, title: &str, size: Size) -> Result<WindowObject, RenderError> {
        self.window_with_budget(title, size, RenderBudget::default())
    }

    /// Validate the immutable limits before acquiring a window, input or graphics context.
    pub(super) fn window_with_budget(&self, title: &str, size: Size, budget: RenderBudget) -> Result<WindowObject, RenderError> {
        crate::gpu::budget::Account::validate(budget)?;
        let services = self.selection.services()?;
        let window = Self::mount(title, size)?;
        let target = &window.target;
        // SAFETY: both handles identify this newly appended, dedicated canvas.
        let opened = unsafe { services.open(target, budget, &window) }?;
        let drawable = opened.extent.clone();
        let input = input::BrowserInputHost::new(&window, drawable).map_err(backend_error)?;
        #[cfg(any(test, feature = "test-support"))]
        let weak = target.downgrade();
        let window = WindowObject {
            device: opened.device,
            window,
            extent: opened.extent,
            #[cfg(any(test, feature = "test-support"))]
            target: weak,
            input,
            polling: Cell::new(false),
        };
        let _ = window.window.focus();
        Ok(window)
    }

    /// Own partial DOM construction so failure leaves no orphan canvas.
    /// Reserve before DOM changes so callbacks cannot attach a second device.
    fn mount(title: &str, size: Size) -> Result<MountedCanvas, RenderError> {
        let document = web_sys::window()
            .and_then(|window| window.document())
            .ok_or_else(|| backend_error("browser document unavailable"))?;
        let canvas = document
            .create_element("canvas")
            .map_err(|error| backend_error(js_error(error)))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| backend_error("created element is not a canvas"))?;
        let target = window::target(&canvas).map_err(|status| RenderError::from(status).context("reserve canvas"))?;
        let window = MountedCanvas { canvas, target };
        let canvas = &window.canvas;
        canvas.set_attribute("aria-label", title).map_err(|error| backend_error(js_error(error)))?;
        canvas.set_width(size.width as u32);
        canvas.set_height(size.height as u32);
        canvas.style().set_css_text("display:block;width:100%;height:100%;outline:none");
        document
            .body()
            .ok_or_else(|| backend_error("browser body unavailable"))?
            .append_child(canvas)
            .map_err(|error| backend_error(js_error(error)))?;
        resize(&window).map_err(backend_error)?;
        Ok(window)
    }
}

/// Owns removal of the appended element during construction and after
/// publication. Window fields drop input listeners and endpoint projections
/// first. Keep the reservation through synchronous DOM removal callbacks.
pub(super) struct MountedCanvas {
    /// Element owned by this mount.
    canvas: HtmlCanvasElement,
    /// The same reservation used by the WebGL driver.
    target: ComArc<crate::render::backend::abi::IDrawableAbi>,
}

impl std::ops::Deref for MountedCanvas {
    type Target = HtmlCanvasElement;
    fn deref(&self) -> &Self::Target {
        &self.canvas
    }
}
impl Drop for MountedCanvas {
    fn drop(&mut self) {
        self.canvas.remove();
    }
}

impl IPlatformWindow for WindowObject {
    window_render_interfaces!();
    /// Returns only the separate delegable clipboard identity.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        clipboard::Clipboard::browser().into()
    }

    /// Observe the current backing size without changing it.
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.extent.size()
    }
    /// Borrows one destination during delivery and rejects callback-driven recursive polling.
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        ComResult::from_fn(|| {
            if self.polling.replace(true) {
                return Err(PLATFORM_E_BUSY);
            }
            let _polling = Polling { active: &self.polling };
            Ok(if self.input.poll(destination)? { PollStatus::Event } else { PollStatus::Idle })
        })
    }
    /// Keeps DOM composition active at committed editable focus without stealing external page focus.
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let area = match area {
                TextInputArea::None => None,
                TextInputArea::Area(area) if area.width >= 0 && area.height >= 0 => Some(area),
                _ => return Err(NC_E_INVALID_ARG),
            };
            self.input.synchronize(&self.window, area)
        })
    }
}

/// Visible canvas content measured in fractional viewport CSS pixels.
pub(super) struct CanvasContent {
    /// Viewport location of the top-left content edge.
    pub(super) origin: [f64; 2],
    /// Displayed content size after axis-aligned translation and positive scaling.
    pub(super) extent: [f64; 2],
}

impl CanvasContent {
    /// Observes the layout and viewport boxes without changing the canvas backing.
    pub(super) fn measure(canvas: &HtmlCanvasElement) -> Option<Self> {
        let bounds = canvas.get_bounding_client_rect();
        let mut content = Self {
            origin: [bounds.left(), bounds.top()],
            extent: [bounds.width(), bounds.height()],
        };
        if content.extent == [0.0, 0.0] {
            return Some(content);
        }
        let style = web_sys::window()?.get_computed_style(canvas).ok()??;
        let border_box = style.get_property_value("box-sizing").ok()? == "border-box";
        for (axis, [size, start_border, start_padding, end_border, end_padding]) in [
            ["width", "border-left-width", "padding-left", "border-right-width", "padding-right"],
            ["height", "border-top-width", "padding-top", "border-bottom-width", "padding-bottom"],
        ]
        .into_iter()
        .enumerate()
        {
            let start = css_pixels(&style, start_border)? + css_pixels(&style, start_padding)?;
            let end = css_pixels(&style, end_border)? + css_pixels(&style, end_padding)?;
            let used = css_pixels(&style, size)?;
            let layout_content = if border_box { (used - start - end).max(0.0) } else { used };
            let layout_border = start + layout_content + end;
            // The border rectangle includes ancestor scaling. Apply its axis ratio to the insets
            // and content size together so they share the pointer and textarea's viewport space.
            let scale = if layout_border > 0.0 { content.extent[axis] / layout_border } else { 0.0 };
            content.origin[axis] += start * scale;
            content.extent[axis] = layout_content * scale;
        }
        Some(content)
    }
}

/// Reads one resolved, nonnegative layout length in CSS pixels.
fn css_pixels(style: &CssStyleDeclaration, property: &str) -> Option<f64> {
    let value = style.get_property_value(property).ok()?;
    let pixels = value.strip_suffix("px")?.parse::<f64>().ok()?;
    (pixels.is_finite() && pixels >= 0.0).then_some(pixels)
}

/// Requests a backing from the displayed content and device scale. The WebGL
/// context independently reports the drawing-buffer size it could allocate.
pub(crate) fn resize(canvas: &HtmlCanvasElement) -> Result<(), String> {
    let scale = web_sys::window().map(|window| window.device_pixel_ratio()).unwrap_or(1.0);
    let request = || CanvasContent::measure(canvas).map(|content| content.extent.map(|extent| (extent * scale).round().clamp(1.0, f64::from(i32::MAX)) as u32));
    let Some([width, height]) = request() else { return Ok(()) };
    if [canvas.width(), canvas.height()] == [width, height] {
        return Ok(());
    }
    // Attributes are layout inputs for intrinsically sized canvases.
    // Save their exact spelling and absence before changing the bitmap.
    let previous = ["width", "height"].map(|key| (key, canvas.get_attribute(key)));
    if canvas.width() != width {
        canvas.set_width(width);
    }
    if canvas.height() != height {
        canvas.set_height(height);
    }
    if request() != Some([width, height]) {
        for (key, value) in previous {
            match value {
                Some(text) => canvas.set_attribute(key, &text),
                None => canvas.remove_attribute(key),
            }
            .map_err(js_error)?;
        }
        return Err("canvas CSS size must be independent of its backing dimensions".into());
    }
    Ok(())
}

/// Preserves JavaScript construction details in the returned owned construction error.
fn js_error(error: wasm_bindgen::JsValue) -> String {
    error.as_string().unwrap_or_else(|| format!("{error:?}"))
}
