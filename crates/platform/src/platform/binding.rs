//! Build-selected root activation and fixed CPU service composition.
//! Only legal target/backend combinations compile this module.
use super::*;
use crate::render::abi::{GpuFeedbackVarying, ShaderVariantRequest, ShaderVaryingAssignment};
use neocogi_com_sdk::NcCopyFromBufferOffset;
mod open;
use open::Gate;
#[cfg(not(target_arch = "wasm32"))]
pub(super) use open::Services;

use neocogi_com_sdk::{ComBox, SharedBorrow, NC_E_NOINTERFACE};
use crate::render::{
    backend::abi::*,
    platform::assembly::*,
    shader::{ir::*, ast::PROGRAM_REVISION},
    compiler::CompilerObject,
};

/// The same requirements drive activation, native setup and device admission.
/// The test-only WGSL writer never changes this profile.
pub(super) fn profile() -> BackendProfile {
    #[cfg(feature = "glow")]
    let selected = (DrawableRequest::Gles3 { depth_bits: 24 }, ShaderTarget::GlslEs300);
    #[cfg(feature = "webgl")]
    let selected = (DrawableRequest::WebGl2, ShaderTarget::GlslEs300);
    #[cfg(feature = "vulkan")]
    let selected = (DrawableRequest::VulkanWindow, ShaderTarget::SpirV);
    #[cfg(feature = "wgpu")]
    let selected = (
        DrawableRequest::NativeWindow {
            view_requirement: if cfg!(target_os = "macos") {
                ViewRequirement::Metal
            } else {
                ViewRequirement::Ordinary
            },
        },
        ShaderTarget::Wgsl,
    );
    BackendProfile {
        drawable: selected.0,
        writer: ShaderWriterProfile {
            target: selected.1,
            revision: PROGRAM_REVISION,
        },
    }
}

/// A private COM identity shared by the native factory and CPU writer.
/// It has no reverse edge to a compiler, root, drawable or device.
#[com_object(persist = false, interfaces(IRenderBackend, IShaderWriterV2))]
struct Builtin {
    /// Empty outside a synchronous open request.
    gate: Gate,
    /// Concrete emitter chosen by the CPU-only target map.
    provider: crate::gpu::backends::writer::abi::Provider,
}

impl IShaderWriterV2 for Builtin {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        self.provider.writer_profile()
    }
    fn emit_result(
        &self,
        program: ComRef<'_, IShaderProgramV2Abi>,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        cap: u64,
    ) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
        self.provider.emit_result(program, request, assignments, captures, cap)
    }
}

impl IRenderBackend for Builtin {
    fn profile(&self) -> ComResult<BackendProfile, NcStatus> {
        ComResult::Ok(profile())
    }
    /// The paired private assembly authorizes one call before native import.
    fn open_result(
        &self,
        drawable: SharedBorrow<'_, IDrawableAbi>,
        compiler: SharedBorrow<'_, ShaderCompilerAbi>,
    ) -> ComResult<ComBox<IRenderDeviceResultAbi>, NcStatus> {
        self.gate.open(drawable, compiler).into()
    }
}

/// Select the statically compiled backend before calling any host service.
fn builtin(gate: Gate) -> Result<ComArc<IRenderBackendAbi>, NcStatus> {
    ComArc::try_new(Builtin {
        gate,
        provider: crate::assembly::provider(profile().writer.target)?,
    })
}

/// A direct Rust root defers fallible binding. A registered root retains
/// the exact profiled backend allocation through its writer projection.
pub(super) enum Selection {
    /// No services requested yet. Always represents the compiled family.
    Direct,
    /// Both profiles and the projection's COM identity matched at binding.
    Bound(ComArc<IShaderWriterV2Abi>, Gate),
}

impl Selection {
    /// Production compilation always uses this family's profiled backend.
    pub(super) fn compiler(&self) -> Result<ComArc<ShaderCompilerAbi>, NcStatus> {
        let (writer, _) = self.writer()?;
        ComArc::try_new(CompilerObject::bind(profile().writer.target, writer)?)
    }
    /// Keep the authorization slot paired with the selected implementation.
    fn writer(&self) -> Result<(ComArc<IShaderWriterV2Abi>, Gate), NcStatus> {
        match self {
            Self::Direct => {
                let gate = Gate::default();
                let writer = qualified(&builtin(gate.clone())?).map_err(|e| match e {
                    Error::Call(s) | Error::Rejected(s) => s,
                })?;
                Ok((writer, gate))
            }
            Self::Bound(writer, gate) => Ok((writer.clone(), gate.clone())),
        }
    }
}

/// A failed call has no completed binding outcome. Profile and identity
/// mismatches are completed rejections with an inspectable result.
enum Error {
    /// Failed communication or ownership acquisition.
    Call(NcStatus),
    /// A well-formed but incompatible backend.
    Rejected(NcStatus),
}
impl From<NcStatus> for Error {
    fn from(status: NcStatus) -> Self {
        Self::Call(status)
    }
}

/// Require the same allocation on both projections, and verify the writer
/// independently even if the backend reported the correct profile.
fn qualified(backend: &ComArc<IRenderBackendAbi>) -> Result<ComArc<IShaderWriterV2Abi>, Error> {
    let expected = profile();
    if backend.profile().into_result()? != expected {
        return Err(Error::Rejected(NC_E_INVALID_ARG));
    }
    let writer = backend
        .query::<IShaderWriterV2Abi>()
        .map_err(|e| if e == NC_E_NOINTERFACE { Error::Rejected(e) } else { Error::Call(e) })?;
    if identity(backend) != identity(&writer) || writer.writer_profile().into_result()? != expected.writer {
        return Err(Error::Rejected(NC_E_INVALID_ARG));
    }
    Ok(writer)
}

/// Only the exact selected factory can bind this activation. The assembly
/// object itself never appears on the root's queryable interface list.
#[com_object(persist = false, interfaces(IPlatformAssembly))]
struct Assembly {
    /// Authorization slot belonging to the selected instance.
    gate: Gate,
    /// Strong ownership excludes address reuse during comparison.
    selected: ComArc<IRenderBackendAbi>,
}
impl IPlatformAssembly for Assembly {
    fn bind_result(&self, backend: SharedBorrow<'_, IRenderBackendAbi>) -> ComResult<ComBox<IPlatformBindingResultAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let backend = backend.try_retain()?;
            let writer = if identity(&self.selected) == identity(&backend) {
                qualified(&backend)
            } else {
                Err(Error::Rejected(NC_E_INVALID_ARG))
            };
            let result = match writer {
                Ok(writer) => Ok(ComArc::try_new(PlatformObject::selected(Selection::Bound(writer, self.gate.clone())))?),
                Err(Error::Call(status)) => return Err(status),
                Err(Error::Rejected(status)) => Err(RenderError::new(status, "incompatible renderer backend")),
            };
            platform_binding_result(result)
        })
    }
}

/// Registered activation goes through both generated vtables. Consume the
/// report once, returning the rejection status to the plugin runtime.
pub(super) fn activate() -> Result<ComArc<PlatformAbi>, NcStatus> {
    let gate = Gate::default();
    let backend = builtin(gate.clone())?;
    let assembly: ComArc<IPlatformAssemblyAbi> = ComArc::try_new(Assembly { gate, selected: backend.clone() })?;
    let mut result = assembly.bind_result(SharedBorrow::from_arc(&backend)).into_result()?;
    result.take_platform().into_result()
}

#[cfg(test)]
mod tests;
