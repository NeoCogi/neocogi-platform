//! Prove that all structural rows have one parent in the right function.
//! Postorder storage lets us propagate ownership and depth backwards without
//! recursion or a work queue. Each successful step consumes one new edge.
use super::*;
use std::ops::Range;

/// Checked half-open range, including an empty range at the owner's end.
fn span(first: u32, count: u32, owner: Range<usize>) -> Result<Range<usize>> {
    let end = first.checked_add(count).ok_or(NC_E_OUT_OF_RANGE)? as usize;
    require(first as usize >= owner.start && end <= owner.end)?;
    Ok(first as usize..end)
}

/// The previous end of each independently partitioned table.
#[derive(Default)]
struct Cursor {
    /// Next unclaimed local declaration.
    locals: usize,
    /// Next unclaimed expression occurrence.
    expressions: usize,
    /// Next unclaimed argument slot.
    operands: usize,
    /// Next unclaimed statement occurrence.
    statements: usize,
}

/// Consume a function's contiguous ownership interval in program order.
fn claim(cursor: &mut usize, first: u32, count: u32, len: usize) -> Result<Range<usize>> {
    require(first as usize == *cursor)?;
    let rows = span(first, count, *cursor..len)?;
    *cursor = rows.end;
    Ok(rows)
}

/// Maximum nested paths after up to eight expansions of a depth-96 source,
/// with room for synthesized exit flags and loop-condition guards.
pub(super) const MAX_DEPTH: u16 = 2048;

/// One zero sentinel per structural occurrence, released before semantic checks.
struct Parents {
    /// A positive value records the depth assigned by this row's sole parent.
    depths: Vec<u16>,
}
impl Parents {
    /// Allocation is bounded by an already admitted table length.
    fn new(len: usize) -> Result<Self> {
        Ok(Self { depths: filled(len, 0)? })
    }
    /// A second parent rejects immediately, including repeated operand slots.
    fn attach(&mut self, index: usize, depth: u16) -> Result<()> {
        bound(depth <= MAX_DEPTH)?;
        require(self.depths[index] == 0)?;
        self.depths[index] = depth;
        Ok(())
    }
    /// A missing mark during the reverse pass proves the row is orphaned.
    fn depth(&self, index: usize) -> Result<u16> {
        let value = self.depths[index];
        require(value != 0)?;
        Ok(value)
    }
}

/// Check complete ownership before the type checker can index a child directly.
pub(super) fn validate(t: &ProgramTables, h: &ProgramHeader, extended: bool) -> Result<()> {
    let mut cursor = Cursor::default();
    let mut statements = Parents::new(t.statements.len())?;
    let mut expressions = Parents::new(t.expressions.len())?;
    let mut operands = Parents::new(t.operands.len())?;
    let mut symbol = [false; DECLARATIONS as usize];
    let mut called = [false; DECLARATIONS as usize];
    for (index, f) in t.functions.iter().enumerate() {
        require(f.symbol_ordinal < h.original_function_count && !std::mem::replace(&mut symbol[f.symbol_ordinal as usize], true))?;
        require(f.parameter_count <= 16 && f.parameter_count <= f.locals.count && f.result_type.index < h.type_count)?;
        let locals = claim(&mut cursor.locals, f.locals.first.index, f.locals.count, t.locals.len())?;
        let exprs = claim(&mut cursor.expressions, f.expressions.first.index, f.expressions.count, t.expressions.len())?;
        let args = claim(&mut cursor.operands, f.operands.first, f.operands.count, t.operands.len())?;
        let stmts = claim(&mut cursor.statements, f.statements.first.index, f.statements.count, t.statements.len())?;
        for local in &t.locals[locals.clone()] {
            require(local.type_id.index < h.type_count)?;
        }
        let local = |id: LocalId| require(locals.contains(&(id.index as usize)));
        for root in span(f.body.first.index, f.body.count, stmts.clone())? {
            statements.attach(root, 1)?;
        }
        for i in stmts.clone().rev() {
            use ProgramStatement::*;
            let depth = statements.depth(i)?;
            let mut block = |slice: StatementSpan| -> Result<()> {
                for child in span(slice.first.index, slice.count, stmts.start..if slice.count == 0 { stmts.end } else { i })? {
                    statements.attach(child, depth + 1)?;
                }
                Ok(())
            };
            let mut root = |id: ExprId| -> Result<()> {
                require(exprs.contains(&(id.index as usize)))?;
                expressions.attach(id.index as usize, depth + 1)
            };
            match t.statements[i] {
                Let { local: id, initializer } => {
                    local(id)?;
                    if let Some(init) = Option::from(initializer) {
                        root(init)?;
                    }
                }
                Borrow { local: id, source } | Capture { local: id, value: source } => {
                    local(id)?;
                    root(source)?;
                }
                Store { destination, value } => {
                    root(value)?;
                    root(destination)?;
                }
                If { condition, then_block, else_block } => {
                    root(condition)?;
                    block(then_block)?;
                    block(else_block)?;
                }
                Call { function, args: list } => {
                    require(extended && (function.index as usize) < index)?;
                    called[function.index as usize] = true;
                    for slot in span(list.first, list.count, args.clone())? {
                        operands.attach(slot, 1)?;
                        root(t.operands[slot])?;
                    }
                }
                Return(value) => {
                    if let Some(value) = Option::from(value) {
                        root(value)?;
                    }
                }
                While { condition, body } => {
                    root(condition)?;
                    block(body)?;
                }
                Discard => require(extended && h.stage == GpuShaderStage::Fragment)?,
                Break | Continue => {}
            }
        }
        for i in exprs.clone().rev() {
            use ProgramExprKind::*;
            let depth = expressions.depth(i)?;
            let mut child = |id: ExprId| -> Result<()> {
                require((exprs.start..i).contains(&(id.index as usize)))?;
                expressions.attach(id.index as usize, depth + 1)
            };
            let expr = t.expressions[i];
            require(expr.type_id.index < h.type_count)?;
            match expr.kind {
                Literal(_) => {}
                Local(id) => local(id)?,
                Resource(id) => require(id.index < h.resource_count)?,
                Field { base, .. } | Swizzle { base, .. } | Unary { operand: base, .. } => child(base)?,
                Index { base, index: subscript, .. } | Binary { left: base, right: subscript, .. } => {
                    child(base)?;
                    child(subscript)?;
                }
                Construct(list) | Builtin { args: list, .. } | Call { args: list, .. } => {
                    if let Call { function, .. } = expr.kind {
                        require((function.index as usize) < index)?;
                        called[function.index as usize] = true;
                    }
                    for slot in span(list.first, list.count, args.clone())? {
                        operands.attach(slot, 1)?;
                        child(t.operands[slot])?;
                    }
                }
            }
        }
    }
    require(
        cursor.expressions == t.expressions.len()
            && cursor.locals == t.locals.len()
            && cursor.statements == t.statements.len()
            && cursor.operands == t.operands.len(),
    )?;
    require(!operands.depths.contains(&0))?;
    // Every call points backwards. One uncalled final entry and no other
    // roots therefore imply every selected helper is reachable.
    require(h.entry.index + 1 == h.function_count && called[..h.entry.index as usize].iter().all(|used| *used))
}
