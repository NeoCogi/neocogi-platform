//! Build-time composition of renderer-specific services.
use crate::render::compiler::{Compiler, CompileError, Emit};
use neocogi_platform_contracts::render::shader::ShaderTarget;

/// Resolve a CPU writer before opening a window or activating a device.
/// Unknown wire tags and disabled targets have distinct public errors.
fn writer(target: ShaderTarget) -> Result<Emit, CompileError> {
    match target {
        #[cfg(any(feature = "glow", feature = "webgl"))]
        ShaderTarget::GlslEs300 => Ok(crate::gpu::backends::glsl::emit),
        #[cfg(feature = "vulkan")]
        ShaderTarget::SpirV => Ok(crate::gpu::backends::spv::emit),
        #[cfg(any(feature = "wgpu", test, feature = "test-support"))]
        ShaderTarget::Wgsl => Ok(crate::gpu::backends::wgsl::emit),
        _ if matches!(target, ShaderTarget::Wgsl | ShaderTarget::SpirV | ShaderTarget::GlslEs300) => Err(CompileError::Unavailable),
        _ => Err(CompileError::Invalid("unknown shader target".into())),
    }
}
impl Compiler {
    /// Select the requested CPU emitter for the lifetime of this compiler.
    pub fn new(target: ShaderTarget) -> Result<Self, CompileError> {
        Ok(Self::with_writer(target, writer(target)?))
    }
}
