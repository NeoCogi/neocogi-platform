//! Writable parameters have source-level value-result semantics. Callees
//! receive immutable inputs, update private locals and return a normal
//! structure. The optimizer rewrites every call before writer admission.
use super::*;
use ProgramExprKind as E;
use ProgramStatement as S;

mod assignment;
pub(super) use assignment::validate_assignments;

impl Outputs {
    /// Read a single helper qualifier after the ordinary parameter type.
    /// Entry bindings and texture arguments remain input-only.
    pub(super) fn parameter<'b, 's>(&mut self, kind: &str, slot: usize, p: &'b [Node<'s>]) -> Result<&'b [Node<'s>], Diagnostic> {
        let Some([mode]) = p.get(2).and_then(|a| a.list().ok()) else { return Ok(p) };
        let Ok(mode @ ("out" | "inout")) = mode.atom() else { return Ok(p) };
        if slot >= 16 || kind != "fn" || p.len() != 3 || p[1].atom().ok().and_then(texture_type).is_some() {
            return Err(p[2].error("out and inout are only valid on unbound helper value parameters"));
        }
        self.writable |= 1 << slot;
        if mode == "out" {
            self.out |= 1 << slot;
        }
        Ok(&p[..2])
    }

    /// The immutable input prefix omits pure outputs. Inout parameters
    /// have an inaccessible input and a separately named mutable copy.
    pub(super) fn reorder(self, params: Vec<Local>) -> Vec<Local> {
        if self.writable == 0 {
            return params;
        }
        let mut locals = Vec::with_capacity(params.len() * 2);
        for (i, p) in params.iter().enumerate() {
            if self.reads(i) {
                let mut local = p.clone();
                if self.writes(i) {
                    local.name = format!("$input{i}");
                }
                locals.push(local);
            }
        }
        for (i, p) in params.into_iter().enumerate() {
            if self.writes(i) {
                locals.push(Local { mutable: true, ..p });
            }
        }
        locals
    }
}

impl Module {
    /// One private type per writable helper fits the existing structure
    /// domain because functions and named structures share the declaration
    /// limit. Members retain value types but carry no interface bindings.
    pub(super) fn output_structures(&mut self) -> Result<(), CheckError> {
        for i in 0..self.functions.len() {
            let f = &mut self.functions[i];
            if f.outputs.writable == 0 {
                continue;
            }
            let mut fields = Vec::new();
            if f.result.ty != Ty::Void {
                fields.push(f.result.clone());
            }
            for (j, param) in f.params.iter().enumerate() {
                if f.outputs.writes(j) {
                    fields.push(param.clone());
                }
            }
            let structure = self.structures.len();
            f.outputs.structure = Some(structure);
            let offset = f.offset;
            self.structures.push(Structure { name: format!("$outputs{i}"), fields });
            if self.layout(&Ty::Struct(structure)).1 > 65536 {
                return Err(Diagnostic {
                    offset,
                    message: "helper result and output values exceed 64 KiB".into(),
                }
                .into());
            }
        }
        Ok(())
    }
}

impl Checker<'_, '_> {
    /// Ordinary assignments require a single path. At a call, a final
    /// swizzle with distinct components also admits ordered scalar stores.
    pub(super) fn destination(&mut self, arg: &Operand) -> Result<bool, CheckError> {
        if let E::Swizzle { base, lanes, count } = self.arena.rows.expression(arg.id).kind
            && count > 1
        {
            let mut used = 0u8;
            for &lane in &lanes[..count as usize] {
                if used & (1 << lane) != 0 {
                    return Ok(false);
                }
                used |= 1 << lane;
            }
            self.arena.ty(&Ty::Scalar(arg.ty.scalar().unwrap()))?;
            return Ok(self.writable(&Operand { id: base, ty: arg.ty.clone() }));
        }
        Ok(self.writable(arg))
    }

    /// Only inout values are copied in. Pure outputs have a declaration
    /// but require definite assignment before every read and normal exit.
    pub(super) fn output_locals(&mut self) -> Result<Vec<S>, CheckError> {
        let f = &self.module.functions[self.function];
        let mut body = Vec::new();
        for (i, param) in f.params.iter().enumerate() {
            if !f.outputs.writes(i) {
                continue;
            }
            let initializer = if f.outputs.reads(i) {
                let input = self.local(f.outputs.input(i));
                Some(self.emit(param.ty.clone(), E::Local(input), None)?.id)
            } else {
                None
            };
            let local = self.local(f.outputs.local(f.params.len(), i));
            arena::push(&mut body, S::Let { local, initializer: initializer.into() })?;
        }
        Ok(body)
    }

    /// Evaluate the normal return expression first. Every output is
    /// read at that exit, including an implicit return from a void helper.
    pub(super) fn return_statement(&mut self, value: Option<ExprId>) -> Result<S, CheckError> {
        let f = &self.module.functions[self.function];
        let Some(structure) = f.outputs.structure else {
            return Ok(S::Return(value.into()));
        };
        let mut values = Vec::new();
        values.extend(value);
        for (i, param) in f.params.iter().enumerate() {
            if f.outputs.writes(i) {
                let local = self.local(f.outputs.local(f.params.len(), i));
                values.push(self.emit(param.ty.clone(), E::Local(local), None)?.id);
            }
        }
        let count = arena::count(values.len())?;
        let first = arena::append(&mut self.arena.rows.operands, values)?;
        let result = self.emit(Ty::Struct(structure), E::Construct(OperandSpan { first, count }), None)?;
        Ok(S::Return(Some(result.id).into()))
    }
}
