//! Immutable owner of one selected generation, for borrowed and COM readers.
use super::CompileError;
use neocogi_com_sdk::{com_object, ComInlineValue, ComResult, NcOutputWriter, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    ir::*,
};

/// No references into the source or earlier arena survive selection. Each
/// successful bulk read initializes exactly one complete caller-owned table.
#[com_object(persist = false, interfaces(IShaderProgramV1))]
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

    /// A direct emitter borrows the same records a remote writer imports.
    pub(super) fn view(&self) -> Result<ProgramView<'_>, CompileError> {
        ProgramView::new(self.header, &self.rows).map_err(error)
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
impl IShaderProgramV1 for Program {
    fn header(&self) -> ComResult<ProgramHeader, NcStatus> {
        ComResult::Ok(self.header)
    }
    tables!(types:ProgramTypeInfo,fields:ProgramField,resources:ProgramResource,
        functions:ProgramFunction,locals:ProgramLocal,statements:ProgramStatement,
        expressions:ProgramExpression,operands:ExprId,strings:u8);
}
