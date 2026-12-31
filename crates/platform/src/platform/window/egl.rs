//! Import a host-owned EGL/GLES3 binding without SDL initialization.
use super::*;
use std::ffi::c_void;

/// Owner of one dedicated display, context and original draw/read surfaces.
/// Keep the native library and all four objects live until the last owner
/// drops. The embedding application controls destruction in its Drop impl.
/// Keep callbacks independent of this generation's resources. A callback
/// retaining one of its allocations would keep both alive indefinitely.
/// See [`super::attach_graphics`] for the required native safety contract.
pub trait Binding: 'static {
    /// Observe physical draw surface pixels, including zero during suspension.
    fn pixel_size(&self) -> Result<Size, NcStatus>;
    /// Select this exact EGL display, draw and read surface, and GLES context.
    /// A final resource release can call this synchronously on the owner
    /// thread, even inside another provider call. Allow nested selection and
    /// leave this binding current on success. Do not hold an exclusive borrow
    /// across such releases or call back into the borrowed render device.
    fn make_current(&self) -> Result<(), RenderError>;
    /// Return a GLES entry point for this ASCII name without a terminator.
    /// Resolve required core calls and return null for missing optional ones.
    /// Keep this generation current during resolution and all later use.
    fn resolve(&self, symbol: &str) -> *const c_void;
    /// Present the draw surface once. Any failure ends this binding.
    /// The endpoint drives presentation. Supply a binding with an explicit
    /// swap operation and do not also present it from the host event loop.
    fn swap(&self) -> Result<(), RenderError>;
}

/// Move a binding into its unique source on the owner thread. Share the
/// returned source among all clients of this generation. Never supply a
/// second adapter for the same physical binding.
pub fn source(binding: impl Binding) -> Result<ComArc<IDrawableSourceAbi>, NcStatus> {
    supplied::source(binding)
}

impl supplied::Target {
    /// A failed native operation is a completed rejection. Never reopen
    /// the same context after a loss or retry an ambiguous swap.
    fn perform(&self, operation: impl FnOnce(&dyn Binding) -> Result<(), RenderError>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.generation.check()?;
            match operation(self.generation.provider.as_ref()) {
                Ok(()) => {
                    // Selection or swap can reenter and retire this generation.
                    self.generation.check()?;
                    Ok(self.generation.success.clone())
                }
                Err(error) => {
                    self.generation.retire();
                    Ok(operation_result(Err(error)))
                }
            }
        })
    }
}
impl IGlesContext for supplied::Target {
    fn make_current_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.perform(|binding| binding.make_current())
    }
    fn resolve(&self, name: NcCopyFromBufferOffset<'_, u8>) -> ComResult<GlProcAddress, NcStatus> {
        ComResult::from_fn(|| {
            self.generation.check()?;
            let symbol = super::gl_symbol(name)?;
            let pointer = self.generation.provider.resolve(symbol);
            Ok(GlProcAddress {
                address: pointer.expose_provenance() as u64,
            })
        })
    }
    fn swap_result(&self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.perform(|binding| binding.swap())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
