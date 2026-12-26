//! Immutable owner of one selected generation, for borrowed and COM readers.
use super::CompileError;
use neocogi_com_sdk::{com_object, ComInlineValue, ComResult, NcOutputWriter, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    ir::*,
};

/// No references into the source or earlier arena survive selection. Each
/// successful bulk read initializes exactly one complete caller-owned table.
#[com_object(persist = false, interfaces(IShaderProgramV2))]
pub(super) struct Program {
    /// Bound to the rows below once, before any publication.
    header: ProgramHeader,
    /// Frozen generation owned until the last writer reference is released.
    rows: ProgramTables,
}

/// Preserve allocation and size failures across either writer boundary.
fn error(status: NcStatus) -> CompileError {
    match status {
        NC_E_OUT_OF_MEMORY => CompileError::Allocation,
        NC_E_OUT_OF_RANGE => CompileError::Limit,
        _ => CompileError::Invalid("invalid selected shader program".into()),
    }
}

impl Program {
    /// The selected entry is last in callee-first order. The original count
    /// includes discarded functions whose symbol ordinals remain reserved.
    pub(super) fn new(rows: ProgramTables, stage: GpuShaderStage, entry: FunctionId, original_count: u32) -> Result<Self, CompileError> {
        let header = rows.header(stage, entry, original_count).map_err(error)?;
        Ok(Self { header, rows })
    }

    /// Check the compiler's own selected rows before giving up the source
    /// generation. An optional expansion can introduce additional mutable
    /// dependencies. Writer admission still checks all incoming rows afresh.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn uniform_control(&self) -> Result<bool, CompileError> {
        use neocogi_platform_contracts::render::shader::ast::{UniformControl, requires_uniform_control};
        if !self
            .rows
            .expressions
            .iter()
            .any(|e| matches!(e.kind, ProgramExprKind::Builtin { op, .. } if requires_uniform_control(op)))
        {
            return Ok(true);
        }
        let mut proof = UniformControl::default();
        for i in 0..self.rows.functions.len() {
            match proof.function(&self.rows, i, i == self.header.entry.index as usize) {
                Ok(_) => {}
                Err(NC_E_INVALID_ARG) => return Ok(false),
                Err(status) => return Err(error(status)),
            }
        }
        Ok(true)
    }

    /// A structurally valid generation can still name the wrong source
    /// function or omit a previously used binding. Compare identity with
    /// facts retained across optimization, before either kind of dispatch.
    pub(super) fn admit(
        &self,
        stage: GpuShaderStage,
        entry: &str,
        ordinal: usize,
        resources: super::ir::Declarations,
    ) -> Result<ProgramView<'_>, CompileError> {
        let view = self.view()?;
        let header = view.header();
        let f = &self.rows.functions[header.entry.index as usize];
        if header.stage != stage
            || view.entry_name() != entry
            || f.symbol_ordinal as usize != ordinal
            || !resources.indices().eq(self.rows.resources.iter().map(|r| r.symbol_ordinal as usize))
        {
            return Err(CompileError::Invalid("inconsistent shader selection".into()));
        }
        Ok(view)
    }

    /// A direct emitter borrows the same records a remote writer imports.
    pub(super) fn view(&self) -> Result<ProgramView<'_>, CompileError> {
        ProgramView::for_writer(self.header, &self.rows, cfg!(feature = "extended-rendering")).map_err(error)
    }
}

/// Fail before writing if a caller supplies a window into a table.
fn copy<T: ComInlineValue>(mut dest: NcOutputWriter<'_, T>, rows: &[T]) -> ComResult<(), NcStatus> {
    if dest.offset() != 0 || dest.capacity() != rows.len() {
        return ComResult::Err(NC_E_INVALID_ARG);
    }
    dest.extend_from_slice(rows).into()
}

/// Each NCIDL method has a distinct, statically checked element type.
macro_rules! tables {
    ($($name:ident: $row:ty),* $(,)?)=>{
        $(fn $name(&self,out:NcOutputWriter<'_,$row>)->ComResult<(),NcStatus>{
            copy(out,&self.rows.$name)
        })*
    }
}
impl IShaderProgramV2 for Program {
    fn header(&self) -> ComResult<ProgramHeader, NcStatus> {
        ComResult::Ok(self.header)
    }
    tables!(types:ProgramTypeInfo,fields:ProgramField,resources:ProgramResource,
        functions:ProgramFunction,locals:ProgramLocal,statements:ProgramStatement,
        expressions:ProgramExpression,operands:ExprId,strings:u8);
}

/// A remote writer can receive snapshots consumed through projections even
/// though the optimizer normally captures a store's complete right side.
#[cfg(all(test, feature = "vulkan"))]
#[test]
fn dynamic_aggregate_capture_keeps_its_original_address_type() {
    use super::{select, ir::Module, optimize, syntax};
    use super::{Compiler, ShaderTarget};
    use std::{
        io::Write,
        process::{Command, Stdio},
    };

    for (initializer, use_site) in [
        ("(mat2 (vec2 0.0) (vec2 1.0))", "(index x i)"),
        ("((array f32 2) 0.0 1.0)", "(vec2 (index x i))"),
        ("(Pair (mat2 (vec2 0.0) (vec2 1.0)))", "(index (. x m) i)"),
    ] {
        let source = format!(
            "(module (struct Pair (m mat2))
            (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
                (let x {initializer}) (return (vec4 {use_site} 0.0 1.0))))"
        );
        let root = syntax::parse(&source).unwrap();
        let checked = Module::validate(&root).map_err(|e| e.render(&source)).unwrap();
        let rows = optimize::run(&checked.rows).unwrap();
        let mut selected = select::freeze(&rows, 0, GpuShaderStage::Vertex, "vs").unwrap();
        let statement = &mut selected.rows.statements[0];
        let ProgramStatement::Let { local, initializer } = *statement else {
            panic!("expected a local")
        };
        *statement = ProgramStatement::Capture {
            local,
            value: Option::<ExprId>::from(initializer).unwrap(),
        };
        let super::ShaderCode::SpirV(words) = (Compiler::new(ShaderTarget::SpirV).unwrap().writer)(selected.view().unwrap(), 65536, Default::default())
            .unwrap()
            .code
        else {
            panic!()
        };
        let mut code = &words[5..];
        while let Some(&instruction) = code.first() {
            assert_ne!(instruction & 0xffff, spirv::Op::VectorExtractDynamic as u32);
            code = &code[(instruction >> 16) as usize..];
        }
        if std::env::var_os("NEOCOGI_SHADER_VALIDATORS").is_some() {
            let mut validator = Command::new("spirv-val")
                .args(["--target-env", "vulkan1.0", "-"])
                .stdin(Stdio::piped())
                .spawn()
                .unwrap();
            validator
                .stdin
                .take()
                .unwrap()
                .write_all(&words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<_>>())
                .unwrap();
            assert!(validator.wait().unwrap().success());
        }
    }
}
