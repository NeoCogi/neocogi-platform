//! Import a window manager's matched display and window for Vulkan or WGPU.
use super::*;

/// Owner of one display and suitable native window or view. Hold any
/// necessary parent objects and library references through final release.
/// See [`super::attach_graphics`] for the required native safety contract.
pub trait Window: 'static {
    /// Supply a live, stable pair for the selected toolkit and generation.
    /// Use exposed pointer provenance for address fields. Keep integer IDs
    /// distinct from pointers, including the Xlib screen and Window ID.
    fn handles(&self) -> Result<NativeHandlePair, NcStatus>;
    /// Return current physical pixels, including zero during suspension.
    fn pixel_size(&self) -> Result<Size, NcStatus>;
}

/// Transfer the host window owner on its owning thread. Share the returned
/// source for this generation. Do not also present through another adapter.
/// An invalidated pair must be retired and replaced with a fresh source.
pub fn source(window: impl Window) -> Result<ComArc<IDrawableSourceAbi>, NcStatus> {
    supplied::source(window)
}
impl INativeWindowTarget for supplied::Target {
    /// Backend import validates the returned kind and representable values.
    fn handles(&self) -> ComResult<NativeHandlePair, NcStatus> {
        ComResult::from_fn(|| {
            self.generation.check()?;
            self.generation.provider.handles()
        })
    }
}
#[cfg(all(test, target_os = "linux"))]
mod tests;
