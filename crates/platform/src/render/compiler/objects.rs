//! Owned report graph: reports own exports, collections own items, items own only
//! their own metadata/name. There are no back edges or whole-code item captures.
use neocogi_platform_contracts::render::abi::*;
use super::{CompileError, Emission, reflection::Reflection, variant::Request};
use neocogi_platform_contracts::render::shader::{ir::*, ast::PROGRAM_REVISION};
use neocogi_com_sdk::{NcOutputBuffer, NC_OK, ComBytesExt, ComStringExt};
use neocogi_com_sdk::{
    ComResult, com_object, ComArc, NcStatus, NcString, NcBytes, NcCopyFromBufferOffset, INcStringAbi, INcBytesAbi, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE,
    NC_E_OUT_OF_MEMORY,
};
use neocogi_platform_contracts::render::shader::{Shader, ShaderCode, MAX_DIAGNOSTIC_BYTES};

/// Stateless COM factory used by linked tools and the platform plugin's factory interface.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::ShaderCompilerFactory))]
pub struct Factory;
impl ShaderCompilerFactory for Factory {
    fn create(&self, target: ShaderTarget) -> ComResult<ComArc<ShaderCompilerAbi>, NcStatus> {
        ComResult::from_fn(|| ComArc::try_new(CompilerObject::new(target)?))
    }
}

/// Keep a rejected operation distinct from a failed interface call.
/// Only the former produces a public compilation report.
enum Failure {
    /// No consistent response could be obtained from the writer.
    Transport(NcStatus),
    /// A frontend or writer operation finished with a diagnostic.
    Rejected(RenderError),
}
impl From<NcStatus> for Failure {
    fn from(status: NcStatus) -> Self {
        Self::Transport(status)
    }
}
impl From<CompileError> for Failure {
    fn from(error: CompileError) -> Self {
        Self::Rejected(error.into())
    }
}

/// A validated program and its exact writer payload ceiling after entry deduction.
struct Selected {
    /// CPU-only immutable program. No device or native resource depends on this report.
    program: ComArc<IShaderProgramV2Abi>,
    /// Stage validated before the first writer call.
    stage: GpuShaderStage,
    /// Exact logical storage of decoded rows, excluding compiler scratch.
    #[cfg(feature = "extended-rendering")]
    program_bytes: u32,
    /// Original code quota in bytes.
    available: usize,
}

/// Fixed-format shader compiler plugin instance; no mutable diagnostics or session state.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::ShaderCompiler))]
pub struct CompilerObject {
    /// Retain a single profiled CPU writer, independent of device lifetime.
    writer: ComArc<IShaderWriterV2Abi>,
    /// Test builds can bind foreign mock encodings and extra CPU writers.
    #[cfg(any(test, feature = "test-support"))]
    target: ShaderTarget,
}
impl CompilerObject {
    /// Multiple CPU encodings can coexist in a test executable.
    #[cfg(any(test, feature = "test-support"))]
    fn expected_target(&self) -> ShaderTarget {
        self.target
    }

    /// Reject a different encoding or program revision before accepting work.
    pub(crate) fn bind(target: ShaderTarget, writer: ComArc<IShaderWriterV2Abi>) -> Result<Self, NcStatus> {
        let compiler = Self {
            writer,
            #[cfg(any(test, feature = "test-support"))]
            target,
        };
        if target != compiler.expected_target() {
            return Err(NC_E_INVALID_ARG);
        }
        compiler.check_profile()?;
        Ok(compiler)
    }

    /// A foreign provider may change its advertised profile after binding.
    /// Reject that change before passing another program to the writer.
    fn check_profile(&self) -> Result<(), NcStatus> {
        let profile = self.writer.writer_profile().into_result()?;
        if profile.target != self.expected_target() || profile.revision != PROGRAM_REVISION {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(())
    }
    /// Validate frontend input and independently reconcile the returned
    /// encoding, names and code. Transport errors preserve their status.
    fn lower(&self, request: ShaderCompileRequest, source: &str, entry: &str) -> Result<Exports, Failure> {
        let stage = request.stage;
        let prepared = super::prepare(stage, source, entry, usize::try_from(request.max_output_bytes).unwrap_or(usize::MAX))?;
        let view = prepared.view(stage, entry)?;
        let reflection = Reflection::read(view)?;
        #[cfg(feature = "extended-rendering")]
        let program_bytes = u32::try_from(view.header().storage()?.decoded_bytes).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let available = prepared.available;
        let program: ComArc<IShaderProgramV2Abi> = ComArc::try_new(prepared.program)?;
        let selected = Selected {
            program,
            stage,
            available,
            #[cfg(feature = "extended-rendering")]
            program_bytes,
        };
        let shader = self.emit(&selected, reflection, entry, Request::standalone(), available)?;
        #[cfg(feature = "extended-rendering")]
        let retained = Retained::new(selected, self.writer.clone(), &shader);
        Ok(Exports::new(
            shader,
            #[cfg(feature = "extended-rendering")]
            retained,
        )?)
    }

    /// The first emission and every specialization cross the same bounded
    /// importer. A writer cannot change its encoding or increase the quota.
    fn emit(&self, selected: &Selected, reflection: Reflection, entry: &str, request: Request<'_>, limit: usize) -> Result<Shader, Failure> {
        self.check_profile()?;
        let target = self.expected_target();
        let stage = selected.stage;
        let available = selected.available.min(limit);
        let report = self
            .writer
            .emit_result(
                selected.program.as_com_ref(),
                request.info,
                NcCopyFromBufferOffset::new(0, request.assignments),
                NcCopyFromBufferOffset::new(0, request.captures),
                available as u64,
            )
            .into_result()?;
        let status = NcStatus::from_code(report.status().into_result()?);
        if status.is_err() {
            // A secondary diagnostic failure cannot erase the primary status.
            let message = report
                .message()
                .into_result()
                .and_then(|text| text.to_string_bounded(MAX_DIAGNOSTIC_BYTES))
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| status.to_string());
            return Err(Failure::Rejected(RenderError::new(status, message)));
        }
        if status != NC_OK {
            return Err(NC_E_INVALID_ARG.into());
        }
        if report.target().into_result()? != target {
            return Err(NC_E_INVALID_ARG.into());
        }
        let expected = reflection.name_count(target);
        let mut buffer = NcOutputBuffer::new();
        report.names(buffer.output(0, expected)).into_result()?;
        if buffer.len() != expected {
            return Err(NC_E_INVALID_ARG.into());
        }
        let code = report.code().into_result()?;
        let len = code.len()?;
        if len > available as u64 {
            return Err(CompileError::Limit.into());
        }
        let code = ShaderCode::copy_export(&code, target, len as usize)?;
        if report.target().into_result()? != target || report.status().into_result()? != NC_OK.code() {
            return Err(NC_E_INVALID_ARG.into());
        }
        drop(report);
        Ok(reflection.finish(stage, entry, target, available, Emission { code, names: buffer.into_vec() })?)
    }
}

impl From<CompileError> for RenderError {
    /// Normalize the operation status and bound the diagnostic once.
    fn from(error: CompileError) -> Self {
        Self::new(error_status(&error), diagnostic_text(error))
    }
}

/// Preserve configuration, quota, source-validation and allocation failures distinctly.
pub(crate) fn error_status(error: &CompileError) -> NcStatus {
    match error {
        CompileError::Invalid(_) => NC_E_INVALID_ARG,
        CompileError::Unavailable => neocogi_platform_contracts::render::shader::SHADER_E_TARGET_UNAVAILABLE,
        CompileError::Limit => NC_E_OUT_OF_RANGE,
        CompileError::Allocation => NC_E_OUT_OF_MEMORY,
    }
}
impl ShaderCompiler for CompilerObject {
    fn compile_result(
        &self,
        request: ShaderCompileRequest,
        source: NcCopyFromBufferOffset<'_, u8>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComArc<IShaderCompilationAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let result = (|| {
                if source.offset() != 0 || entry.offset() != 0 {
                    return Err(CompileError::Invalid("nonzero input offset".into()).into());
                }
                let source = std::str::from_utf8(source.as_slice()).map_err(|_| CompileError::Invalid("shader is not UTF-8".into()))?;
                let entry = std::str::from_utf8(entry.as_slice()).map_err(|_| CompileError::Invalid("entry is not UTF-8".into()))?;
                self.lower(request, source, entry)
            })();
            let outcome = match result {
                Ok(exports) => Outcome::Succeeded(exports),
                Err(Failure::Transport(status)) => return Err(status),
                Err(Failure::Rejected(error)) => Outcome::Rejected {
                    status: error.status,
                    diagnostic: NcString::from_string(error.message),
                },
            };
            ComArc::try_new(Report { outcome })
        })
    }
}

/// An exported diagnostic can outlive the report. Truncating in place would
/// retain the entire rejected token's allocation, even for a short UTF-8 prefix.
fn diagnostic_text(error: CompileError) -> String {
    let detail = match error {
        CompileError::Invalid(text) => text,
        other => other.to_string(),
    };
    if detail.capacity() <= MAX_DIAGNOSTIC_BYTES {
        detail
    } else {
        detail[..detail.floor_char_boundary(MAX_DIAGNOSTIC_BYTES)].to_owned()
    }
}

/// Capacity, visible length and the last complete scalar are independent.
#[test]
fn diagnostic_exports_drop_excess_capacity() {
    for text in ["短".to_owned(), "x".repeat(MAX_DIAGNOSTIC_BYTES - 1) + "短", "é".repeat(MAX_DIAGNOSTIC_BYTES)] {
        let mut spare = String::with_capacity(1 << 20);
        spare.push_str(&text);
        let actual = diagnostic_text(CompileError::Invalid(spare));
        assert_eq!(actual, text[..text.floor_char_boundary(MAX_DIAGNOSTIC_BYTES)]);
        assert!(actual.capacity() <= MAX_DIAGNOSTIC_BYTES);
    }
}

/// A successful graph is complete; rejection cannot accidentally export partial code.
enum Outcome {
    /// All translation and admission steps finished.
    Succeeded(Exports),
    /// A typed compiler failure and bounded per-call text.
    Rejected { status: NcStatus, diagnostic: ComArc<INcStringAbi> },
}
/// Independent immutable code exports and typed collections, each stored once.
struct Exports {
    /// Original checked program and writer, only for builds that support linking.
    #[cfg(feature = "extended-rendering")]
    retained: Box<Retained>,
    /// Required identity derived from the selected typed artifact.
    header: ShaderHeader,
    /// Selected entry name.
    entry: ComArc<INcStringAbi>,
    /// Independent byte export in the encoding declared by the header.
    code: ComArc<INcBytesAbi>,
    /// Location input items.
    inputs: ComArc<IShaderLocationsAbi>,
    /// Location output items.
    outputs: ComArc<IShaderLocationsAbi>,
    /// Active uniform items.
    uniforms: ComArc<IShaderUniformsAbi>,
    /// Active paired textures.
    textures: ComArc<IShaderSampledTexturesAbi>,
    /// Success has an owned empty diagnostic.
    diagnostic: ComArc<INcStringAbi>,
}
impl Exports {
    /// Moves plain outputs into independent SDK-owned exports before publishing the report.
    fn new(shader: Shader, #[cfg(feature = "extended-rendering")] retained: Box<Retained>) -> Result<Self, NcStatus> {
        let locations = |values: Vec<neocogi_platform_contracts::render::shader::IoLocation>, direction| -> Result<ComArc<IShaderLocationsAbi>, NcStatus> {
            let items = values
                .into_iter()
                .map(|value| {
                    ComArc::try_new(Location {
                        info: ShaderLocationInfo {
                            stage: shader.stage,
                            direction,
                            location: value.location,
                            first_location: value.first_location,
                            columns: value.columns,
                            elements: value.elements,
                            scalar: value.shape.kind,
                            components: value.shape.components,
                            qualifier: value.qualifier,
                        },
                    })
                })
                .collect::<Result<_, _>>()?;
            ComArc::try_new(Locations { items })
        };
        let inputs = locations(shader.inputs, ShaderDirection::Input)?;
        let outputs = locations(shader.outputs, ShaderDirection::Output)?;
        let uniforms = ComArc::try_new(Uniforms {
            items: shader
                .uniforms
                .into_iter()
                .map(|v| {
                    ComArc::try_new(Uniform {
                        info: ShaderUniformInfo {
                            stage: shader.stage,
                            slot: v.slot,
                            byte_len: v.byte_len,
                        },
                        name: v.gl_block.map(NcString::from_string),
                    })
                })
                .collect::<Result<_, _>>()?,
        })?;
        let textures = ComArc::try_new(Textures {
            items: shader
                .textures
                .into_iter()
                .map(|v| {
                    ComArc::try_new(Texture {
                        info: v.info,
                        name: v.gl_name.map(NcString::from_string),
                    })
                })
                .collect::<Result<_, _>>()?,
        })?;
        let header = ShaderHeader {
            fragment_position: shader.fragment_position,
            front_facing: shader.front_facing,
            uses_discard: shader.uses_discard,
            writes_depth: shader.writes_depth,
            writes_point_size: shader.writes_point_size,
            reads_point_coord: shader.reads_point_coord,
            reads_depth_range: shader.reads_depth_range,
            revision: PROGRAM_REVISION,
            #[cfg(feature = "extended-rendering")]
            program_bytes: retained.program_bytes(),
            #[cfg(not(feature = "extended-rendering"))]
            program_bytes: 0,
            stage: shader.stage,
            target: shader.code.target(),
        };
        Ok(Self {
            header,
            #[cfg(feature = "extended-rendering")]
            retained,
            entry: NcString::from_string(shader.entry),
            code: export_code(shader.code)?,
            inputs,
            outputs,
            uniforms,
            textures,
            diagnostic: NcString::from_utf8_str(""),
        })
    }
}
/// One immutable report, with exhaustive access to success versus rejection.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::IShaderCompilation))]
struct Report {
    /// Complete immutable outcome.
    outcome: Outcome,
}
impl Report {
    /// Preserve the original rejection status for every artifact getter.
    fn exports(&self) -> Result<&Exports, NcStatus> {
        match &self.outcome {
            Outcome::Succeeded(v) => Ok(v),
            Outcome::Rejected { status, .. } => Err(*status),
        }
    }
}
#[cfg(feature = "extended-rendering")]
mod specialization;
#[cfg(feature = "extended-rendering")]
use specialization::Retained;

impl IShaderCompilation for Report {
    fn specialize_result(
        &self,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        max_code_bytes: u64,
    ) -> ComResult<ComArc<IShaderVariantAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let exports = self.exports()?;
            #[cfg(feature = "extended-rendering")]
            return exports.retained.specialize(
                exports.header.target,
                Request::read(request, &assignments, &captures)?,
                usize::try_from(max_code_bytes).unwrap_or(usize::MAX),
            );
            #[cfg(not(feature = "extended-rendering"))]
            {
                let _ = (exports, request, assignments, captures, max_code_bytes);
                Err(RENDER_E_UNSUPPORTED)
            }
        })
    }
    fn status(&self) -> ComResult<i32, NcStatus> {
        ComResult::Ok(
            match &self.outcome {
                Outcome::Succeeded(_) => neocogi_com_sdk::NC_OK,
                Outcome::Rejected { status, .. } => *status,
            }
            .code(),
        )
    }
    fn diagnostic(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::Ok(match &self.outcome {
            Outcome::Succeeded(v) => v.diagnostic.clone(),
            Outcome::Rejected { diagnostic, .. } => diagnostic.clone(),
        })
    }
    fn header(&self) -> ComResult<ShaderHeader, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.header))
    }
    fn entry_point(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.entry.clone()))
    }
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.code.clone()))
    }
    fn inputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.inputs.clone()))
    }
    fn outputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.outputs.clone()))
    }
    fn uniforms(&self) -> ComResult<ComArc<IShaderUniformsAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.uniforms.clone()))
    }
    fn sampled_textures(&self) -> ComResult<ComArc<IShaderSampledTexturesAbi>, NcStatus> {
        ComResult::from_fn(|| Ok(self.exports()?.textures.clone()))
    }
}
/// Independent numeric location item.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::IShaderLocation))]
struct Location {
    /// No parent owner.
    info: ShaderLocationInfo,
}
impl IShaderLocation for Location {
    fn info(&self) -> ComResult<ShaderLocationInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
}
/// Independent uniform item and native name.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::IShaderUniform))]
struct Uniform {
    /// Copied layout.
    info: ShaderUniformInfo,
    /// Native block identifier.
    name: Option<ComArc<INcStringAbi>>,
}
impl IShaderUniform for Uniform {
    fn info(&self) -> ComResult<ShaderUniformInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    fn glsl_block_name(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.name.clone().ok_or(neocogi_com_sdk::NC_E_NOINTERFACE).into()
    }
}
/// Independent sampled-pair item and native name.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::IShaderSampledTexture))]
struct Texture {
    /// Copied slot.
    info: ShaderSampledTextureInfo,
    /// Native combined sampler identifier.
    name: Option<ComArc<INcStringAbi>>,
}
impl IShaderSampledTexture for Texture {
    fn info(&self) -> ComResult<ShaderSampledTextureInfo, NcStatus> {
        ComResult::Ok(self.info)
    }
    fn glsl_name(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.name.clone().ok_or(neocogi_com_sdk::NC_E_NOINTERFACE).into()
    }
}
/// Generates only storage/retention mechanics for three explicitly named contracts.
macro_rules! collection {
    ($object:ident,$contract:path,$trait:ident,$item:ty) => {
        /// Immutable collection, retaining only its own independent items.
        #[com_object(persist = false, interfaces($contract))]
        struct $object {
            /// Bounded items in stable index order.
            items: Vec<ComArc<$item>>,
        }
        impl $trait for $object {
            fn len(&self) -> ComResult<u32, NcStatus> {
                ComResult::Ok(self.items.len() as u32)
            }
            fn get(&self, index: u32) -> ComResult<ComArc<$item>, NcStatus> {
                self.items.get(index as usize).cloned().ok_or(NC_E_OUT_OF_RANGE).into()
            }
        }
    };
}
collection!(
    Locations,
    neocogi_platform_contracts::render::abi::IShaderLocations,
    IShaderLocations,
    IShaderLocationAbi
);
collection!(
    Uniforms,
    neocogi_platform_contracts::render::abi::IShaderUniforms,
    IShaderUniforms,
    IShaderUniformAbi
);
collection!(
    Textures,
    neocogi_platform_contracts::render::abi::IShaderSampledTextures,
    IShaderSampledTextures,
    IShaderSampledTextureAbi
);

/// Transfer text storage directly and encode little-endian words without
/// assuming the host's byte order or the alignment of a byte export.
pub(crate) fn export_code(code: ShaderCode) -> Result<ComArc<INcBytesAbi>, NcStatus> {
    let bytes = match code {
        ShaderCode::Wgsl(text) | ShaderCode::GlslEs300(text) => text.into_bytes(),
        ShaderCode::SpirV(words) => {
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(words.len() * 4).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            for word in words {
                bytes.extend_from_slice(&word.to_le_bytes());
            }
            bytes
        }
    };

    Ok(NcBytes::from_vec(bytes))
}

#[cfg(test)]
mod tests;
