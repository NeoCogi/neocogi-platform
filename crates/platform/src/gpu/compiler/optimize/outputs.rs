//! Lower calls with writable arguments before normal expansion. Only
//! value parameters and a single owned result reach V3 or native writers.
use super::*;

/// One saved writable place. The root and every dynamic subscript have
/// already been resolved. A final vector swizzle may need scalar stores.
struct Destination {
    /// Path in the destination generation. Consumed by the last store.
    path: ExprId,
    /// Ordered destination lanes when the final projection is a swizzle.
    lanes: Option<([u8; 4], u8)>,
    /// Type of the corresponding result member.
    ty: TypeId,
}

impl Rewrite<'_> {
    /// Writable source signatures are only visible during normalization.
    pub(super) fn has_outputs(&self, id: FunctionId) -> bool {
        self.signatures.get(id.index as usize).is_some_and(|f| f.outputs.writable != 0)
    }

    /// A private snapshot owns its value even when later arguments modify
    /// the original place. It must never turn into a borrowed caller path.
    fn snapshot(&mut self, value: ExprId, out: &mut Vec<S>) -> Result<LocalId> {
        let local = self.temporary(self.dst.expression(value).type_id, false)?;
        push(out, S::Capture { local, value })?;
        Ok(local)
    }

    /// Rebuild a second use of a checked address. Only captured locals
    /// and constants occur in indices, so no user expression can run twice.
    fn copy_path(&mut self, id: ExprId) -> Result<ExprId> {
        let row = self.dst.expression(id);
        let kind = match row.kind {
            E::Local(local) => E::Local(local),
            E::Field { base, member } => E::Field { base: self.copy_path(base)?, member },
            E::Swizzle { base, lanes, count } => E::Swizzle {
                base: self.copy_path(base)?,
                lanes,
                count,
            },
            E::Index { base, index, count } => {
                let base = self.copy_path(base)?;
                let index = if let Some(bits) = access::constant_index(&self.dst, index) {
                    let ty = self.dst.expression(index).type_id;
                    let literal = match self.dst.kind(ty) {
                        ProgramType::Scalar(ProgramScalar::Uint) => ProgramLiteral::Uint(bits),
                        _ => ProgramLiteral::Sint(bits as i32),
                    };
                    self.emit(E::Literal(literal), ty, None)?
                } else {
                    let E::Local(slot) = self.dst.expression(index).kind else {
                        unreachable!("captured index")
                    };
                    self.local(slot)?
                };
                E::Index { base, index, count }
            }
            _ => unreachable!("checked writable path"),
        };
        self.emit(kind, row.type_id, row.runtime_operand.into())
    }

    /// Evaluate dynamic subscripts left to right, then freeze their values.
    /// A multi-lane destination shares the same captured address.
    fn destination(&mut self, id: ExprId, scope: Scope, out: &mut Vec<S>) -> Result<Destination> {
        let expr = self.src.expression(id);
        let (base, lanes) = match expr.kind {
            E::Swizzle { base, lanes, count } if count > 1 => (base, Some((lanes, count))),
            _ => (id, None),
        };
        Ok(Destination {
            path: self.lvalue(base, scope, out)?,
            lanes,
            ty: expr.type_id,
        })
    }

    /// Take one read of the entire inout argument.
    fn input(&mut self, target: &Destination) -> Result<ExprId> {
        let base = self.copy_path(target.path)?;
        if let Some((lanes, count)) = target.lanes {
            self.emit(E::Swizzle { base, lanes, count }, target.ty, None)
        } else {
            Ok(base)
        }
    }

    /// Project a value from the already completed call.
    fn member(&mut self, result: LocalId, index: u32, ty: TypeId) -> Result<ExprId> {
        let base = self.local(result)?;
        self.emit(E::Field { base, member: MemberIndex { index } }, ty, None)
    }

    /// A single writable lane is supported by every backend.
    fn component(&mut self, base: ExprId, lane: u8, ty: TypeId) -> Result<ExprId> {
        self.emit(E::Swizzle { base, lanes: [lane, 0, 0, 0], count: 1 }, ty, None)
    }

    /// Copy one argument out in lane order. The normal store pass adds
    /// guards for every dynamic or out-of-bounds destination.
    fn copy_out(&mut self, result: LocalId, index: u32, target: Destination, out: &mut Vec<S>) -> Result<()> {
        if let Some((lanes, width)) = target.lanes {
            let ProgramType::Vector { scalar, .. } = self.dst.kind(target.ty) else {
                unreachable!()
            };
            let position = self
                .dst
                .types
                .iter()
                .position(|t| t.kind == ProgramType::Scalar(scalar))
                .expect("checked scalar");
            let ty = TypeId { index: count(position)? };
            for i in 0..width {
                let path = if i + 1 == width { target.path } else { self.copy_path(target.path)? };
                let destination = self.component(path, lanes[i as usize], ty)?;
                let field = self.member(result, index, target.ty)?;
                let value = self.component(field, i, ty)?;
                push(out, S::Store { destination, value })?;
            }
        } else {
            let value = self.member(result, index, target.ty)?;
            push(out, S::Store { destination: target.path, value })?;
        }
        Ok(())
    }

    /// All argument evaluation precedes the one invocation. A discard
    /// suppresses every subsequent store. Surviving aliased destinations
    /// observe left-to-right copy-out, so the last argument wins.
    pub(super) fn output_call(&mut self, function: FunctionId, args: OperandSpan, scope: Scope) -> Result<(Vec<S>, Option<ExprId>)> {
        let f = &self.signatures[function.index as usize];
        let mut out = Vec::new();
        let mut inputs = Vec::new();
        let mut destinations = Vec::new();
        for (i, &id) in self.src.arguments(args).iter().enumerate() {
            let value = if f.outputs.writes(i) {
                let target = self.destination(id, scope, &mut out)?;
                let value = if f.outputs.reads(i) { Some(self.input(&target)?) } else { None };
                push(&mut destinations, target)?;
                value
            } else {
                let (before, value) = self.expression(id, scope)?;
                extend(&mut out, before)?;
                Some(value)
            };
            if let Some(mut value) = value {
                if !matches!(self.dst.result(value), ProgramType::Texture { .. }) {
                    let saved = self.snapshot(value, &mut out)?;
                    value = self.local(saved)?;
                }
                push(&mut inputs, value)?;
            }
        }
        let args = self.arguments(inputs)?;
        let ty = self.src.functions[function.index as usize].result_type;
        let call = self.emit(E::Call { function, args }, ty, None)?;
        let result = self.snapshot(call, &mut out)?;
        let has_value = f.result.ty != super::super::ir::Ty::Void;
        for (i, target) in destinations.into_iter().enumerate() {
            self.copy_out(result, u32::from(has_value) + i as u32, target, &mut out)?;
        }
        let value = if has_value {
            let ProgramType::Struct { fields, .. } = self.dst.kind(ty) else {
                unreachable!()
            };
            Some(self.member(result, 0, self.dst.members(fields)[0].type_id)?)
        } else {
            None
        };
        Ok((out, value))
    }
}
