//! Lexical visibility and statement semantics. Structural admission already
//! proved a tree, so these walks perform bounded work per occurrence.
use super::*;
use ProgramStatement as Stmt;
use ProgramType as T;

/// A local is introduced only after its initializer. Expired declarations
/// cannot become visible again even in a sibling block with the same spelling.
#[derive(Clone, Copy, PartialEq)]
enum State {
    /// Waiting for this declaration's one defining statement.
    Pending,
    /// Parameter or local of a live ancestor block.
    Live,
    /// An immutable snapshot, with its evaluation order within this function.
    Captured(u32),
    /// Defining block has ended.
    Ended,
}

/// Return summaries propagated from children to their enclosing statements.
#[derive(Default, Clone, Copy)]
struct Exit {
    /// Some path can exit the function, making subsequent effects conditional.
    any: bool,
    /// Every path exits, so further statements in this block are unreachable.
    all: bool,
}
/// Check unreachable statements and combine the previously computed child facts.
fn exits(facts: &[Exit], span: StatementSpan) -> Result<Exit> {
    let mut result = Exit::default();
    for entry in &facts[span.first.index as usize..][..span.count as usize] {
        require(!result.all)?;
        result.any |= entry.any;
        result.all = entry.all;
    }
    Ok(result)
}

/// One live lexical scope. The range is retained so definitions can be
/// retired at block exit without a second allocation for a list of locals.
struct Block {
    /// All direct statements of this scope.
    span: StatementSpan,
    /// Relative position within the block.
    next: u32,
    /// Whether derivatives and implicit texture samples are prohibited.
    conditional: bool,
    /// Whether break and continue are legal at this point.
    in_loop: bool,
}

/// Accumulated shader effects with one slot per function and one bit per resource.
struct Effects {
    /// Callee-first summaries of derivatives and implicit samples.
    fragment: [bool; DECLARATIONS as usize],
    /// Resource declarations directly read anywhere in the closure.
    used: u32,
    /// Operation summaries over the same reachable resource declarations.
    images: ImageUses,
}

/// Walk one tree in the active lexical environment. The explicit stack also
/// tracks conditional evaluation of short-circuit right operands.
fn visit(
    t: &ProgramTables,
    live: &[State],
    stack: &mut Vec<(ExprId, bool)>,
    effects: &mut Effects,
    function: usize,
    root: ExprId,
    conditional: bool,
) -> Result<()> {
    use ProgramExprKind::*;
    stack.push((root, conditional));
    while let Some((id, conditional)) = stack.pop() {
        let expr = t.expression(id);
        match expr.kind {
            Literal(_) => {}
            Local(id) => require(matches!(live[id.index as usize], State::Live | State::Captured(_)))?,
            Resource(id) => effects.used |= 1 << id.index,
            Unary { operand: base, .. } | Field { base, .. } | Swizzle { base, .. } => stack.push((base, conditional)),
            Index { base, index, .. } => {
                stack.push((index, conditional));
                stack.push((base, conditional));
            }
            Binary { op, left, right } => {
                stack.push((right, conditional || matches!(op, ProgramBinary::And | ProgramBinary::Or)));
                stack.push((left, conditional));
            }
            Construct(args) | Builtin { args, .. } | Call { args, .. } => {
                let ids = t.arguments(args);
                let restricted = match expr.kind {
                    Call { function, .. } => effects.fragment[function.index as usize],
                    Builtin { op, .. } => {
                        let mask = match op {
                            ProgramBuiltin::Sample | ProgramBuiltin::SampleLevel => Some(&mut effects.images.samples),
                            ProgramBuiltin::Load => Some(&mut effects.images.loads),
                            ProgramBuiltin::Dimensions => Some(&mut effects.images.dimensions),
                            _ => None,
                        };
                        if let Some(mask) = mask {
                            let Resource(r) = t.expression(ids[0]).kind else {
                                return Err(NC_E_INVALID_ARG);
                            };
                            *mask |= 1 << t.resources[r.index as usize].slot;
                        }
                        matches!(
                            op,
                            ProgramBuiltin::Sample | ProgramBuiltin::Dpdx | ProgramBuiltin::Dpdy | ProgramBuiltin::Fwidth
                        )
                    }
                    _ => false,
                };
                require(!conditional || !restricted)?;
                effects.fragment[function] |= restricted;
                stack.extend(ids.iter().rev().map(|&id| (id, conditional)));
            }
        }
    }
    Ok(())
}

/// Captures are ordered by lexical execution, independent of postorder row numbers.
fn captured(t: &ProgramTables, live: &[State], id: ExprId) -> Option<u32> {
    let ProgramExprKind::Local(local) = t.expression(id).kind else { return None };
    if let State::Captured(order) = live[local.index as usize] {
        Some(order)
    } else {
        None
    }
}

/// Guarded stores must have evaluated the value and every dynamic index
/// before any guard. Walk from leaf to root, checking captures in reverse
/// order so the RHS always precedes the first index, even for nested stores.
fn writable(t: &ProgramTables, live: &[State], mut id: ExprId, value: ExprId) -> bool {
    use ProgramExprKind::*;
    let mut guarded = false;
    let mut before = u32::MAX;
    loop {
        id = match t.expression(id).kind {
            Local(local) => return t.locals[local.index as usize].mutable && (!guarded || captured(t, live, value).is_some_and(|order| order < before)),
            Field { base, .. } | Swizzle { base, count: 1, .. } => base,
            Index { base, index, count } => {
                if let Some(constant) = crate::render::shader::access::constant_index(t, index) {
                    guarded |= constant >= count;
                } else {
                    let Some(order) = captured(t, live, index) else { return false };
                    if order >= before {
                        return false;
                    }
                    guarded = true;
                    before = order;
                }
                base
            }
            _ => return false,
        };
    }
}

/// Validate declaration order, function results, control flow and resource effects.
pub(super) fn validate(t: &ProgramTables, h: &ProgramHeader) -> Result<ImageUses> {
    let mut live = filled(t.locals.len(), State::Pending)?;
    let mut facts = filled(t.statements.len(), Exit::default())?;
    for (i, &stmt) in t.statements.iter().enumerate() {
        facts[i] = match stmt {
            Stmt::Return(_) => Exit { any: true, all: true },
            Stmt::If { then_block, else_block, .. } => {
                let a = exits(&facts, then_block)?;
                let b = exits(&facts, else_block)?;
                Exit { any: a.any || b.any, all: a.all && b.all }
            }
            Stmt::While { body, .. } => Exit {
                any: exits(&facts, body)?.any,
                all: false,
            },
            _ => Exit::default(),
        }
    }
    let mut effects = Effects {
        fragment: [false; DECLARATIONS as usize],
        used: 0,
        images: ImageUses::default(),
    };
    let mut blocks = Vec::new();
    let mut stack = Vec::new();
    // At most two pending blocks per active level. The expression worklist
    // cannot exceed the function's admitted number of distinct occurrences.
    blocks
        .try_reserve_exact((t.statements.len() * 2 + 1).min(2 * shape::MAX_DEPTH as usize + 1))
        .map_err(|_| NC_E_OUT_OF_MEMORY)?;
    for (i, f) in t.functions.iter().enumerate() {
        stack.try_reserve_exact(f.expressions.count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let void = t.kind(f.result_type) == T::Void;
        // The frontend makes void fallthrough explicit before selection.
        require(exits(&facts, f.body)?.all)?;
        live[f.locals.first.index as usize..][..f.parameter_count as usize].fill(State::Live);
        blocks.push(Block {
            span: f.body,
            next: 0,
            conditional: false,
            in_loop: false,
        });
        let mut order = 0;
        while let Some(frame) = blocks.last_mut() {
            if frame.next == frame.span.count {
                for &stmt in t.block(frame.span) {
                    if let Stmt::Let { local, .. } | Stmt::Borrow { local, .. } | Stmt::Capture { local, .. } = stmt {
                        live[local.index as usize] = State::Ended;
                    }
                }
                blocks.pop();
                continue;
            }
            let row = (frame.span.first.index + frame.next) as usize;
            frame.next += 1;
            let conditional = frame.conditional;
            frame.conditional |= facts[row].any;
            let in_loop = frame.in_loop;
            let mut check = |id, branch| visit(t, &live, &mut stack, &mut effects, i, id, branch);
            let stmt = t.statements[row];
            match stmt {
                Stmt::Let { local, .. } | Stmt::Borrow { local, .. } | Stmt::Capture { local, .. } => {
                    let index = local.index as usize;
                    let decl = t.locals[index];
                    require(live[index] == State::Pending)?;
                    let initializer = match stmt {
                        Stmt::Let { initializer, .. } => Option::<ExprId>::from(initializer),
                        Stmt::Borrow { source, .. } | Stmt::Capture { value: source, .. } => {
                            require(!decl.mutable)?;
                            Some(source)
                        }
                        _ => unreachable!(),
                    };
                    if let Some(id) = initializer {
                        require(t.expression(id).type_id == decl.type_id)?;
                        check(id, conditional)?;
                    } else {
                        require(decl.mutable)?;
                    }
                    live[index] = if matches!(stmt, Stmt::Capture { .. }) {
                        order += 1;
                        State::Captured(order)
                    } else {
                        State::Live
                    };
                }
                Stmt::Store { destination, value } => {
                    require(t.expression(destination).type_id == t.expression(value).type_id && writable(t, &live, destination, value))?;
                    check(value, conditional)?;
                    check(destination, conditional)?;
                }
                Stmt::If { condition, then_block, else_block } => {
                    require(t.result(condition) == T::Scalar(ProgramScalar::Bool))?;
                    check(condition, conditional)?;
                    for span in [else_block, then_block] {
                        blocks.push(Block {
                            span,
                            next: 0,
                            conditional: true,
                            in_loop,
                        });
                    }
                }
                Stmt::While { condition, body } => {
                    require(t.result(condition) == T::Scalar(ProgramScalar::Bool))?;
                    check(condition, true)?;
                    blocks.push(Block {
                        span: body,
                        next: 0,
                        conditional: true,
                        in_loop: true,
                    });
                }
                Stmt::Break | Stmt::Continue => require(in_loop)?,
                Stmt::Call { function, args } => {
                    let callee = &t.functions[function.index as usize];
                    require(t.kind(callee.result_type) == T::Void && expression::call_arguments(t, callee, args))?;
                    for &arg in t.arguments(args) {
                        check(arg, conditional)?;
                    }
                    let restricted = effects.fragment[function.index as usize];
                    require(!conditional || !restricted)?;
                    effects.fragment[i] |= restricted;
                }
                Stmt::Return(value) => {
                    if let Some(id) = Option::<ExprId>::from(value) {
                        require(t.expression(id).type_id == f.result_type)?;
                        check(id, conditional)?;
                    } else {
                        require(void)?;
                    }
                }
            }
        }
        require(h.stage == GpuShaderStage::Fragment || !effects.fragment[i])?;
    }
    require(!live.contains(&State::Pending))?;
    // Selected entries have at most 28 resources. A load or size
    // query needs its declared pair even without a filtering operation.
    require(effects.used == (1u32 << t.resources.len()) - 1)?;
    Ok(effects.images)
}
