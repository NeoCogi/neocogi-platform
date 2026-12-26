//! Definite assignment of pure output parameters in the normalized body.
//! Each bit covers one scalar, excluding alignment and stride padding.
//! The packed result size bound caps the live set at 16,384 bits.
use super::*;
use neocogi_platform_contracts::render::shader::access;
use std::ops::Range;

/// Members appear after their types. Count real components once per
/// declared type before visiting any body.
pub(in super::super) fn validate_assignments(t: &ProgramTables, module: &Module) -> Result<(), CheckError> {
    let mut widths = Vec::new();
    arena::reserve(&mut widths, t.types.len())?;
    for ty in &t.types {
        widths.push(match ty.kind {
            ProgramType::Scalar(_) => 1usize,
            ProgramType::Vector { lanes, .. } => lanes as usize,
            ProgramType::Matrix { columns, rows, .. } => (columns * rows) as usize,
            ProgramType::Array { element_type, count, .. } => widths[element_type.index as usize] * count as usize,
            ProgramType::Struct { fields, .. } => t.members(fields).iter().map(|m| widths[m.type_id.index as usize]).sum(),
            ProgramType::Void | ProgramType::Texture { .. } => 0,
        });
    }
    for (f, source) in t.functions.iter().zip(&module.functions) {
        if source.outputs.out == 0 {
            continue;
        }
        let mut slots = Vec::new();
        let mut bits = 0;
        for i in 0..source.params.len() {
            if !source.outputs.reads(i) {
                let index = f.locals.first.index + source.outputs.local(source.params.len(), i) as u32;
                let width = widths[t.locals[index as usize].type_id.index as usize];
                slots.push((LocalId { index }, bits..bits + width));
                bits += width;
            }
        }
        let proof = Assignment {
            t,
            widths: &widths,
            slots,
            offset: source.offset,
        };
        proof.block(t.block(f.body), &mut vec![0; bits.div_ceil(64)], &mut Transfers::default())?;
    }
    Ok(())
}

/// An exact projection may establish assignment. For a dynamic index
/// any element may be read and no single element is guaranteed written.
struct Place {
    /// Scalar component interval within this function's output set.
    range: Range<usize>,
    /// An earlier projection had an unknown index.
    dynamic: bool,
}

/// Per-function immutable input to the lexical walk.
struct Assignment<'a> {
    /// Source-checked statements after call normalization.
    t: &'a ProgramTables,
    /// Number of scalar components in each type.
    widths: &'a [usize],
    /// At most sixteen pure output variables.
    slots: Vec<(LocalId, Range<usize>)>,
    /// Source location of the offending helper.
    offset: usize,
}

/// Intersection of assignments reaching a common successor.
fn intersect(into: &mut [u64], other: &[u64]) {
    for (word, right) in into.iter_mut().zip(other) {
        *word &= *right;
    }
}

/// Independently meet the state on edges leaving and repeating a loop.
#[derive(Default)]
struct Transfers {
    /// At the successor of the loop.
    exits: Option<Vec<u64>>,
    /// At its step or trailing test.
    repeats: Option<Vec<u64>>,
}

/// The first incoming edge defines the initial state at a join.
fn merge(incoming: &mut Option<Vec<u64>>, bits: &[u64]) {
    if let Some(previous) = incoming {
        intersect(previous, bits);
    } else {
        *incoming = Some(bits.to_vec());
    }
}

impl Assignment<'_> {
    /// Map nested projections to the scalar interval they cover. Visit
    /// subscript operands even when the base belongs to an ordinary local.
    fn place(&self, id: ExprId, bits: &[u64]) -> Result<Option<Place>, Diagnostic> {
        let expr = self.t.expression(id);
        let width = self.widths[expr.type_id.index as usize];
        let (base, offset) = match expr.kind {
            E::Local(slot) => {
                return Ok(self
                    .slots
                    .iter()
                    .find(|(l, _)| *l == slot)
                    .map(|(_, range)| Place { range: range.clone(), dynamic: false }));
            }
            E::Field { base, member } => {
                let ProgramType::Struct { fields, .. } = self.t.result(base) else {
                    unreachable!()
                };
                let offset = self.t.members(fields)[..member.index as usize]
                    .iter()
                    .map(|m| self.widths[m.type_id.index as usize])
                    .sum();
                (base, Some(offset))
            }
            E::Swizzle { base, lanes, count: 1 } => (base, Some(lanes[0] as usize)),
            E::Index { base, index, count } => {
                self.read(index, bits)?;
                let n = access::constant_index(self.t, index);
                if n.is_some_and(|n| n >= count) {
                    // The failed read returns zero, but computing the base
                    // still evaluates its operands and inner subscripts.
                    self.place(base, bits)?;
                    return Ok(None);
                }
                (base, n.map(|n| n as usize * width))
            }
            E::Swizzle { base, lanes, count } => {
                if let Some(place) = self.place(base, bits)? {
                    if place.dynamic {
                        self.require(place.range, bits)?;
                    } else {
                        for &lane in &lanes[..count as usize] {
                            let start = place.range.start + lane as usize;
                            self.require(start..start + 1, bits)?;
                        }
                    }
                }
                return Ok(None);
            }
            E::Literal(_) | E::Resource(_) => return Ok(None),
            E::Unary { operand, .. } => {
                self.read(operand, bits)?;
                return Ok(None);
            }
            E::Binary { left, right, .. } => {
                self.read(left, bits)?;
                self.read(right, bits)?;
                return Ok(None);
            }
            E::Call { args, .. } | E::Builtin { args, .. } | E::Construct(args) => {
                for &arg in self.t.arguments(args) {
                    self.read(arg, bits)?;
                }
                return Ok(None);
            }
        };
        let Some(mut place) = self.place(base, bits)? else { return Ok(None) };
        if let Some(offset) = offset {
            if !place.dynamic {
                let start = place.range.start + offset;
                place.range = start..start + width;
            }
        } else {
            place.dynamic = true;
        }
        Ok(Some(place))
    }

    /// Report a read or implicit copy-out that may observe missing data.
    fn require(&self, mut range: Range<usize>, bits: &[u64]) -> Result<(), Diagnostic> {
        if range.any(|i| bits[i / 64] & (1 << (i % 64)) == 0) {
            return Err(Diagnostic {
                offset: self.offset,
                message: "out parameter must be fully assigned before reading or returning".into(),
            });
        }
        Ok(())
    }

    /// Read only the selected components of a place or visit all operands
    /// of a computed expression.
    fn read(&self, id: ExprId, bits: &[u64]) -> Result<(), Diagnostic> {
        if let Some(place) = self.place(id, bits)? {
            self.require(place.range, bits)?;
        }
        Ok(())
    }

    /// Only source-constant booleans and negations can remove a path.
    fn constant(&self, id: ExprId) -> Option<bool> {
        match self.t.expression(id).kind {
            E::Literal(ProgramLiteral::Bool(value)) => Some(value),
            E::Unary { op: ProgramUnary::Not, operand } => Some(!self.constant(operand)?),
            _ => None,
        }
    }

    /// Recognize the private first-iteration guard by local identity.
    /// The immediately preceding true initializer excludes this region
    /// on entry. Check it at the meet of all back edges instead.
    fn header(&self, previous: Option<&S>, body: &[S]) -> Option<StatementSpan> {
        let S::Let { local, initializer } = *previous? else { return None };
        if self.constant(Option::<ExprId>::from(initializer)?) != Some(true) {
            return None;
        }
        let S::If { condition, then_block, else_block } = *body.first()? else {
            return None;
        };
        let E::Unary { op: ProgramUnary::Not, operand } = self.t.expression(condition).kind else {
            return None;
        };
        (else_block.count == 0 && self.t.expression(operand).kind == E::Local(local)).then_some(then_block)
    }

    /// Return whether any invocation can fall through this block. An early
    /// exit never weakens the other branch's assignment set. Collect breaks
    /// at their nearest loop while checking the first iteration's reads.
    fn block(&self, body: &[S], bits: &mut [u64], edges: &mut Transfers) -> Result<bool, Diagnostic> {
        for (i, &stmt) in body.iter().enumerate() {
            match stmt {
                S::Let { initializer, .. } => {
                    if let Some(e) = Option::from(initializer) {
                        self.read(e, bits)?;
                    }
                }
                S::Borrow { source, .. } | S::Capture { value: source, .. } => self.read(source, bits)?,
                S::Store { destination, value } => {
                    self.read(value, bits)?;
                    if let Some(place) = self.place(destination, bits)?
                        && !place.dynamic
                    {
                        for i in place.range {
                            bits[i / 64] |= 1 << (i % 64);
                        }
                    }
                }
                S::If { condition, then_block, else_block } => {
                    self.read(condition, bits)?;
                    if let Some(value) = self.constant(condition) {
                        let branch = if value { then_block } else { else_block };
                        if !self.block(self.t.block(branch), bits, edges)? {
                            return Ok(false);
                        }
                        continue;
                    }
                    let mut other = bits.to_vec();
                    let yes = self.block(self.t.block(then_block), bits, edges)?;
                    let no = self.block(self.t.block(else_block), &mut other, edges)?;
                    match (yes, no) {
                        (true, true) => intersect(bits, &other),
                        (false, true) => bits.copy_from_slice(&other),
                        (true, false) => {}
                        (false, false) => return Ok(false),
                    }
                }
                S::While { condition, body: span } => {
                    self.read(condition, bits)?;
                    let mut nested = Transfers::default();
                    if self.constant(condition) != Some(true) {
                        merge(&mut nested.exits, bits);
                    }
                    let statements = self.t.block(span);
                    let header = self.header(body[..i].last(), statements);
                    let first = &statements[usize::from(header.is_some())..];
                    if self.block(first, bits, &mut nested)? {
                        merge(&mut nested.repeats, bits);
                    }
                    // Assignments only accumulate. The first body and the
                    // first back edge give the weakest incoming states for
                    // each respective region, even for nested loops.
                    if let (Some(step), Some(mut next)) = (header, nested.repeats.take()) {
                        self.block(self.t.block(step), &mut next, &mut nested)?;
                    }
                    let Some(exits) = nested.exits else { return Ok(false) };
                    bits.copy_from_slice(&exits);
                }
                S::Call { args, .. } => {
                    for &arg in self.t.arguments(args) {
                        self.read(arg, bits)?;
                    }
                }
                S::Return(value) => {
                    if let Some(e) = Option::from(value) {
                        self.read(e, bits)?;
                    }
                    return Ok(false);
                }
                S::Break => {
                    merge(&mut edges.exits, bits);
                    return Ok(false);
                }
                S::Continue => {
                    merge(&mut edges.repeats, bits);
                    return Ok(false);
                }
                S::Discard => return Ok(false),
            }
        }
        Ok(true)
    }
}
