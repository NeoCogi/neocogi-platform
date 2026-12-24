//! Statically linked WebGL2 attachment. All JS handles remain in Wasm.
use super::*;
use crate::render::backend::abi::*;
use neocogi_com_sdk::ComBox;
use web_sys::HtmlCanvasElement;

/// WebGL2 needs only the real canvas. No native address crosses the ABI.
pub fn requirements(_root: &PlatformObject) -> Result<DrawableRequest, NcStatus> {
    Ok(binding::profile().drawable)
}

/// Attach graphics to a dedicated existing canvas. Its owner keeps the
/// element in the DOM and handles all input. The endpoint synchronizes
/// the backing size from CSS on size queries and submission. Set both CSS
/// dimensions independently of the canvas width and height attributes.
/// Existing WebGL2 contexts must have a default depth buffer. Do not draw
/// to or independently manipulate the context while the endpoint or its
/// allocations are live. Allow context loss events to reach the canvas.
/// One Wasm instance rejects a second active attachment. The host must
/// ensure exclusive use across independent Wasm instances and JavaScript.
///
/// A ready result transfers once. After context loss the old renderer is
/// terminal. Observe loss on it before attaching a restored generation.
pub fn attach_canvas(root: &PlatformObject, canvas: &HtmlCanvasElement) -> Result<ComBox<IRenderEndpointResultAbi>, NcStatus> {
    let services = root.selection.services()?;
    if crate::gpu::backends::webgl::Core::attached(canvas) {
        return render_endpoint_result(Err(RenderError::new(PLATFORM_E_BUSY, "canvas already attached")));
    }
    let target = target(canvas)?;
    // SAFETY: the DOM reference and target refer to the same element.
    // Core checks identity and exclusive use before installing its listener.
    let result = match unsafe { services.open(&target, canvas) } {
        Ok(opened) => browser::resize(canvas)
            .map(|()| opened.attached.endpoint)
            .map_err(|message| RenderError::new(PLATFORM_E_BACKEND, message)),
        Err(error) => Err(error.report()?),
    };
    render_endpoint_result(result)
}

/// Physical target shared by mounted and externally supplied canvases.
pub(super) fn target(canvas: &HtmlCanvasElement) -> Result<ComArc<IDrawableAbi>, NcStatus> {
    ComArc::try_new(CanvasTarget { canvas: canvas.clone() })
}
/// Physical identity of a single static browser attachment. The actual
/// rendered extent is queried from the context after construction.
#[com_object(persist = false, interfaces(IDrawable))]
struct CanvasTarget {
    /// JS owner pinned through the last physical allocation.
    canvas: HtmlCanvasElement,
}
impl IDrawable for CanvasTarget {
    fn pixel_size(&self) -> ComResult<Size, NcStatus> {
        ComResult::from_fn(|| {
            Ok(Size {
                width: self.canvas.width().try_into().map_err(|_| NC_E_INVALID_ARG)?,
                height: self.canvas.height().try_into().map_err(|_| NC_E_INVALID_ARG)?,
            })
        })
    }
}
