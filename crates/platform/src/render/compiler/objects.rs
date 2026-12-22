//! Owned report graph: reports own exports, collections own items, items own only
//! their own metadata/name. There are no back edges or whole-code item captures.
use neocogi_platform_contracts::render::abi::*;
use super::{Compiler, CompileError};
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

/// Fixed-format shader compiler plugin instance; no mutable diagnostics or session state.
#[com_object(persist = false, interfaces(neocogi_platform_contracts::render::abi::ShaderCompiler))]
pub struct CompilerObject {
    /// Owned configuration never changes between requests or foreign callbacks.
    compiler: Compiler,
}
impl CompilerObject {
    /// Select an available output once at renderer construction, independently of any request.
    pub fn new(target: ShaderTarget) -> Result<Self, NcStatus> {
        Ok(Self {
            compiler: Compiler::new(target).map_err(|error| error_status(&error))?,
        })
    }
}

/// Preserve configuration, quota, source-validation and allocation failures distinctly.
fn error_status(error: &CompileError) -> NcStatus {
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
                    return Err(CompileError::Invalid("nonzero input offset".into()));
                }
                let source = std::str::from_utf8(source.as_slice()).map_err(|_| CompileError::Invalid("shader is not UTF-8".into()))?;
                let entry = std::str::from_utf8(entry.as_slice()).map_err(|_| CompileError::Invalid("entry is not UTF-8".into()))?;
                self.compiler
                    .compile(request.stage, source, entry, usize::try_from(request.max_output_bytes).unwrap_or(usize::MAX))
            })();
            let outcome = match result {
                Ok(shader) => Outcome::Succeeded(Exports::new(shader)?),
                Err(error) => {
                    let status = error_status(&error);
                    Outcome::Rejected {
                        status,
                        diagnostic: NcString::from_string(diagnostic_text(error)),
                    }
                }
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
    fn new(shader: Shader) -> Result<Self, NcStatus> {
        let locations = |values: Vec<neocogi_platform_contracts::render::shader::IoLocation>, direction| -> Result<ComArc<IShaderLocationsAbi>, NcStatus> {
            let items = values
                .into_iter()
                .map(|value| {
                    ComArc::try_new(Location {
                        info: ShaderLocationInfo {
                            stage: shader.stage,
                            direction,
                            location: value.location,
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
                        info: ShaderSampledTextureInfo { stage: shader.stage, slot: v.slot },
                        name: v.gl_name.map(NcString::from_string),
                    })
                })
                .collect::<Result<_, _>>()?,
        })?;
        let header = ShaderHeader {
            stage: shader.stage,
            target: shader.code.target(),
        };
        let bytes = match shader.code {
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
        Ok(Self {
            header,
            entry: NcString::from_string(shader.entry),
            code: NcBytes::from_vec(bytes),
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
impl IShaderCompilation for Report {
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
