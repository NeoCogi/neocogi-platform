//! Build-time composition of renderer-specific services.
use crate::render::compiler::{Compiler, CompileError, Emit};
use neocogi_platform_contracts::render::shader::ShaderTarget;

/// One encoding for the build-selected platform. The owning platform
/// module rejects illegal feature combinations before any activation.
pub(crate) const fn shader_target() -> ShaderTarget {
    if cfg!(feature = "vulkan") {
        ShaderTarget::SpirV
    } else if cfg!(feature = "wgpu") {
        ShaderTarget::Wgsl
    } else {
        ShaderTarget::GlslEs300
    }
}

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

use crate::render::compiler::{CompilerObject, error_status};
use neocogi_com_sdk::{ComArc, NcStatus};
use neocogi_platform_contracts::render::shader::ir::IShaderWriterV3Abi;

/// Construct the selected CPU implementation without touching the video driver.
pub(crate) fn cpu_writer(target: ShaderTarget) -> Result<ComArc<IShaderWriterV3Abi>, NcStatus> {
    ComArc::try_new(provider(target)?)
}

/// One mapping supplies both CPU-only compilers and renderer projections.
pub(crate) fn provider(target: ShaderTarget) -> Result<crate::gpu::backends::writer::abi::Provider, NcStatus> {
    let emit = writer(target).map_err(|e| error_status(&e))?;
    Ok(crate::gpu::backends::writer::abi::Provider::new(target, emit))
}
impl CompilerObject {
    /// A deployed compiler has the same fixed encoding as the selected
    /// platform, even when using a separately provided writer. Resolve it
    /// statically so a compact importer only needs its own encoding.
    #[cfg(not(any(test, feature = "test-support")))]
    pub(crate) fn expected_target(&self) -> ShaderTarget {
        shader_target()
    }

    /// Bind a compatible writer once, before any request or native initialization.
    pub fn new(target: ShaderTarget) -> Result<Self, NcStatus> {
        Self::bind(target, cpu_writer(target)?)
    }
}
