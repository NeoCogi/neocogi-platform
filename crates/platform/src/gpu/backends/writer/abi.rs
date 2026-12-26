//! Synchronous COM adapter for the same CPU emitter used by Rust.
//! The provider retains neither the program nor validation scratch.
use crate::render::compiler::{Emit, export_code, variant::Request};
use neocogi_com_sdk::NcCopyFromBufferOffset;
use neocogi_com_sdk::{com_object, ComRef, ComArc, ComResult, NcStatus, NcOutputWriter, INcBytesAbi, INcStringAbi, NcString, NC_E_INVALID_ARG, NC_OK};
use neocogi_platform_contracts::render::{
    abi::{IRenderOutcome, RenderError, ShaderVariantRequest, ShaderVaryingAssignment, GpuFeedbackVarying},
    shader::{
        ShaderTarget,
        ast::{ProgramTables, ProgramView, PROGRAM_REVISION},
        ir::*,
        MAX_SHADER_ARTIFACT_BYTES,
    },
};

/// A backend-owned fixed CPU profile. Stateless emitters can be acquired
/// even if the selected video driver cannot create a drawable.
#[com_object(persist = false, interfaces(IShaderWriterV2))]
pub(crate) struct Provider {
    /// Immutable native output format.
    target: ShaderTarget,
    /// Selected algorithm, shared with the direct constructor.
    emit: Emit,
}

impl Provider {
    /// The same stateless provider supports standalone and backend-owned writers.
    pub(crate) fn new(target: ShaderTarget, emit: Emit) -> Self {
        Self { target, emit }
    }
}

/// Successful exports own their storage independently of the writer.
struct Artifact {
    /// Derived from the native code variant.
    target: ShaderTarget,
    /// Text or little endian bytes, immutable across calls.
    code: ComArc<INcBytesAbi>,
    /// Native link names keyed by stage, kind and slot.
    names: Vec<ShaderBindingName>,
}
impl Provider {
    /// Validate the complete imported generation before a single emission.
    fn lower(&self, header: ProgramHeader, rows: &ProgramTables, request: &Request<'_>, cap: u64) -> Result<Artifact, RenderError> {
        request.check()?;
        let view = ProgramView::for_writer(header, rows, cfg!(feature = "extended-rendering"))?;
        #[cfg(feature = "extended-rendering")]
        let layout = request.layout(self.target, view)?;
        #[cfg(not(feature = "extended-rendering"))]
        let layout = Default::default();
        let limit = cap.min((MAX_SHADER_ARTIFACT_BYTES - view.entry_name().len()) as u64) as usize;
        let emission = (self.emit)(view, limit, layout)?;
        let target = emission.code.target();
        if self.target != target {
            return Err(NC_E_INVALID_ARG.into());
        }
        Ok(Artifact {
            target,
            code: export_code(emission.code)?,
            names: emission.names,
        })
    }
}

impl IShaderWriterV2 for Provider {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        ComResult::Ok(ShaderWriterProfile {
            target: self.target,
            revision: PROGRAM_REVISION,
        })
    }
    fn emit_result(
        &self,
        program: ComRef<'_, IShaderProgramV2Abi>,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        max_code_bytes: u64,
    ) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // A failed table getter prevents the call from acquiring its
            // input. Completed transfers proceed to operation validation.
            let request = Request::read(request, &assignments, &captures)?;
            let (header, rows) = ProgramTables::read(&program)?;
            ComArc::try_new(Report {
                result: self.lower(header, &rows, &request, max_code_bytes),
            })
        })
    }
}

/// The report holds either complete exports or the original operation
/// status and bounded diagnostic. Transport errors remain on the outer call.
#[com_object(persist = false, interfaces(IShaderEmission))]
struct Report {
    /// Immutable terminal result of one synchronous emission.
    result: Result<Artifact, RenderError>,
}
impl Report {
    /// All artifact getters return the same operation error on rejection.
    fn artifact(&self) -> Result<&Artifact, NcStatus> {
        self.result.as_ref().map_err(|e| e.status)
    }
}
impl IRenderOutcome for Report {
    fn status(&self) -> ComResult<i32, NcStatus> {
        ComResult::Ok(self.result.as_ref().map_or_else(|e| e.status, |_| NC_OK).code())
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::Ok(NcString::from_utf8_str(self.result.as_ref().err().map_or("", |e| e.message.as_str())))
    }
}
impl IShaderEmission for Report {
    fn target(&self) -> ComResult<ShaderTarget, NcStatus> {
        ComResult::from_fn(|| Ok(self.artifact()?.target))
    }
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.artifact()?.code.clone()))
    }
    fn names(&self, mut out: NcOutputWriter<'_, ShaderBindingName>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let names = &self.artifact()?.names;
            if out.offset() != 0 || out.capacity() != names.len() {
                return Err(NC_E_INVALID_ARG);
            }
            out.extend_from_slice(names)
        })
    }
}
