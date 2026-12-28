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
/// element in the DOM and handles all input. The device synchronizes
/// the backing size from CSS on synchronize_size and submission. Set both CSS
/// dimensions independently of the canvas width and height attributes.
/// Existing WebGL2 contexts must have a default depth buffer. Do not draw
/// to or independently manipulate the context while the device or its
/// allocations are live. Allow context loss events to reach the canvas.
/// One Wasm instance rejects a second active attachment. The host must
/// ensure exclusive use across independent Wasm instances and JavaScript.
///
/// A ready result transfers once. After context loss the old renderer is
/// terminal. Release it before attaching a restored generation.
pub fn attach_canvas(root: &PlatformObject, canvas: &HtmlCanvasElement, budget: RenderBudget) -> Result<ComBox<IRenderDeviceResultAbi>, NcStatus> {
    if let Err(status) = crate::gpu::budget::Account::validate(budget) {
        return render_device_result(Err(status.into()));
    }
    let services = root.selection.services()?;
    let target = match target(canvas) {
        Ok(target) => target,
        Err(PLATFORM_E_BUSY) => return render_device_result(Err(RenderError::new(PLATFORM_E_BUSY, "canvas already attached"))),
        Err(error) => return Err(error),
    };
    // SAFETY: the DOM reference and target refer to the same element.
    // The target already reserves this element through renderer destruction.
    let result = match unsafe { services.open(&target, budget, canvas) } {
        Ok(opened) => Ok(opened.device),
        Err(error) => Err(error.report()?),
    };
    render_device_result(result)
}

thread_local! {
    /// Each Wasm instance uses JavaScript object identity for canvas reservations.
    static ACTIVE:js_sys::WeakSet<HtmlCanvasElement>=js_sys::WeakSet::new_typed();
}

/// Claim the element before any DOM mutation or getContext call. A failed COM
/// allocation drops the unpublished reservation before returning the error.
pub(crate) fn target(canvas: &HtmlCanvasElement) -> Result<ComArc<IDrawableAbi>, NcStatus> {
    ACTIVE.with(|set| {
        if set.has(canvas) {
            return Err(PLATFORM_E_BUSY);
        }
        set.add(canvas);
        // A failed allocation drops the candidate and removes this reservation.
        let candidate = CanvasTarget { canvas: canvas.clone() };
        #[cfg(any(test, feature = "test-support"))]
        WindowAllocation::CanvasTarget.check()?;
        ComArc::try_new(candidate)
    })
}

/// The mount and driver share the same target. Losing a context ends that
/// generation but does not make the canvas available to another driver.
#[com_object(persist = false, interfaces(IDrawable))]
struct CanvasTarget {
    /// Unique reservation, released after the final target reference.
    canvas: HtmlCanvasElement,
}
impl Drop for CanvasTarget {
    fn drop(&mut self) {
        ACTIVE.with(|set| {
            set.delete(&self.canvas);
        });
    }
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
