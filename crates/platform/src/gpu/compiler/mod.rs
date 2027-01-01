//! CPU shader compilation for the selected backend, with S-expression and optional Python-like frontends.
//! Linked tools can use [`Compiler`] without initializing COM, a window or a device.
//! The platform plugin exposes the same compiler through its shader factory.
#![deny(missing_docs)]
mod arena;
mod arithmetic;
mod check;
mod decimal;
mod ir;
#[cfg(all(test, feature = "test-support", not(target_arch = "wasm32")))]
mod measurement;
mod objects;
mod optimize;
mod program;
#[cfg(feature = "shader-python")]
mod python;
mod reflection;
mod select;
mod syntax;
pub(crate) mod variant;
pub use objects::CompilerObject;
pub use objects::Factory;
pub(crate) use objects::{error_status, export_code};

use neocogi_platform_contracts::render::{
    abi::GpuShaderStage,
    shader::{Shader, ShaderTarget, ShaderCode, ir::ShaderBindingName, ast::ProgramView, MAX_SHADER_SOURCE_BYTES, MAX_SHADER_ARTIFACT_BYTES},
};

/// Source error with a byte offset retained through parsing and semantic validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Diagnostic {
    /// UTF-8 byte offset at the beginning of the rejected form.
    pub offset: usize,
    /// Human-readable explanation without shared mutable error state.
    pub message: String,
}
impl Diagnostic {
    /// Report the absolute one-based line and Unicode scalar column.
    /// Only the excerpt and its caret move when the line is long.
    pub fn render(&self, source: &str) -> String {
        const WIDTH: usize = 160;
        let offset = source.floor_char_boundary(self.offset);
        let prefix = &source[..offset];
        let line = prefix.bytes().filter(|b| *b == b'\n').count() + 1;
        let start = prefix.rfind('\n').map_or(0, |i| i + 1);
        let index = source[start..offset].chars().count();
        let text = source[start..].lines().next().unwrap_or_default();
        // Center the error when possible, keeping a full window near either end.
        let left = index.saturating_sub(WIDTH / 2).min(text.chars().count().saturating_sub(WIDTH));
        let excerpt: String = text.chars().skip(left).take(WIDTH).collect();
        let indent: String = excerpt.chars().take(index - left).map(|c| if c == '\t' { c } else { ' ' }).collect();
        format!("{line}:{}: {}\n{excerpt}\n{indent}^", index + 1, self.message)
    }
}
/// Compilation failures distinguish invalid inputs, target availability, quota, and allocation.
#[derive(Debug)]
pub enum CompileError {
    /// Syntax, type, interface, or portability error, with its source location.
    Invalid(String),
    /// Selected output plus entry name exceeded the supplied or hard cap.
    Limit,
    /// Selected output is absent from this build.
    Unavailable,
    /// A bounded output allocation failed.
    Allocation,
}
impl std::fmt::Display for CompileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(s) => f.write_str(s),
            Self::Limit => f.write_str("shader artifact byte budget exceeded"),
            Self::Unavailable => f.write_str("shader compiler output is not enabled in this build"),
            Self::Allocation => f.write_str("shader artifact allocation failed"),
        }
    }
}
impl std::error::Error for CompileError {}

/// Native payload from a single writer call. Only ES300 has link names.
pub(crate) struct Emission {
    /// Encoding must agree with the fixed writer.
    pub(crate) code: ShaderCode,
    /// One row per selected ES300 resource, keyed by kind and slot.
    pub(crate) names: Vec<ShaderBindingName>,
}

/// CPU emitter selected once by platform assembly. The input lifetime
/// prevents the writer from retaining a borrowed program.
pub(crate) type Emit = fn(ProgramView<'_>, usize, variant::Layout) -> Result<Emission, CompileError>;

/// Stateless CPU compiler configured once for one output format.
pub struct Compiler {
    /// Immutable request configuration.
    target: ShaderTarget,
    /// Direct typed entry point, independent of COM and window activation.
    writer: Emit,
}
impl Compiler {
    /// Platform assembly checks availability before passing a fixed emitter.
    pub(crate) fn with_writer(target: ShaderTarget, writer: Emit) -> Self {
        Self { target, writer }
    }
    /// Check every declaration, then compile the selected entry and reachable
    /// helpers. The budget covers both code and entry bytes.
    pub fn compile(&self, stage: GpuShaderStage, source: &str, entry: &str, budget: usize) -> Result<Shader, CompileError> {
        let prepared = prepare(stage, source, entry, budget)?;
        let view = prepared.view(stage, entry)?;
        let reflection = reflection::Reflection::read(view)?;
        let layout = variant::Layout::standalone(self.target, stage, &reflection)?;
        let emitted = (self.writer)(view, prepared.available, layout)?;
        reflection.finish(stage, entry, self.target, prepared.available, emitted)
    }
}

/// Owned result of frontend processing. Keep just the source identities
/// needed to check the rewritten entry before moving it across the ABI.
struct Prepared {
    /// One complete selected generation.
    program: program::Program,
    /// Remaining code budget after accounting for the entry.
    available: usize,
    /// Requested entry's source ordinal.
    index: usize,
    /// Transitive resources observed during checking.
    resources: ir::Declarations,
}
impl Prepared {
    /// Direct and COM callers derive reflection from the same checked input.
    fn view(&self, stage: GpuShaderStage, entry: &str) -> Result<ProgramView<'_>, CompileError> {
        self.program.admit(stage, entry, self.index, self.resources)
    }
}

/// Neither parsing nor selection depends on the chosen writer or caller.
fn prepare(stage: GpuShaderStage, source: &str, entry: &str, budget: usize) -> Result<Prepared, CompileError> {
    if !matches!(stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment)
        || source.is_empty()
        || source.len() > MAX_SHADER_SOURCE_BYTES
        || entry.is_empty()
        || entry.len() > 128
    {
        return Err(CompileError::Invalid("shader source, stage, or entry exceeds the graphics profile".into()));
    }
    let available = budget.min(MAX_SHADER_ARTIFACT_BYTES).checked_sub(entry.len()).ok_or(CompileError::Limit)?;
    let root = syntax::parse(source).map_err(|d| CompileError::Invalid(d.render(source)))?;
    let checked = ir::Module::validate(&root).map_err(|e| e.render(source))?;
    let offset = root.offset;
    drop(root);

    let index = checked
        .module
        .functions
        .iter()
        .position(|f| f.name == entry && f.stage == Some(stage))
        .ok_or_else(|| {
            CompileError::Invalid(
                Diagnostic {
                    offset,
                    message: format!("requested graphics entry '{entry}' does not exist for this stage"),
                }
                .render(source),
            )
        })?;
    let resources = select::active_resources(&checked.rows, index)?;
    let offset = checked.module.functions[index].offset;
    drop(checked.module);
    let rewritten = optimize::run(&checked.rows)?;
    let program = select::freeze(&rewritten, index, stage, entry)?;
    drop(rewritten);
    let program = if program.uniform_control()? {
        program
    } else {
        // Retry at most once. Release the rejected generation before
        // rebuilding with mandatory transformations only.
        drop(program);
        let required = optimize::rewrite(&checked.rows, false)?;
        drop(checked.rows);
        let program = select::freeze(&required, index, stage, entry)?;
        drop(required);
        if !program.uniform_control()? {
            return Err(CompileError::Invalid(
                Diagnostic {
                    offset,
                    message: "cannot prove uniform control flow after required fragment shader lowering".into(),
                }
                .render(source),
            ));
        }
        program
    };
    Ok(Prepared { program, available, index, resources })
}

/// Standalone compilers can be shared between workers without COM activation.
const _: fn() = || {
    fn require<T: Send + Sync>() {}
    require::<Compiler>();
};
