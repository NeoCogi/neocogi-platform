//! Bind immutable texture arguments at each call. No target receives a
//! sampler local, a dynamic selector or a helper with opaque parameters.
use super::*;

impl Scope {
    /// A local may appear well past the sixteen parameter positions.
    pub(super) fn is_texture(self, id: LocalId) -> bool {
        let offset = id.index - self.source.first.index;
        offset < 16 && self.textures & (1 << offset) != 0
    }

    /// Rank of an opaque parameter or count of omitted locals before a value.
    pub(super) fn preceding_textures(self, offset: u32) -> u32 {
        (u32::from(self.textures) & ((1 << offset.min(16)) - 1)).count_ones()
    }
}

impl Rewrite<'_> {
    /// Only formal parameters may carry texture types.
    pub(super) fn has_textures(&self, f: ProgramFunction) -> bool {
        self.src.declarations(f.locals)[..f.parameter_count as usize]
            .iter()
            .any(|p| matches!(self.src.kind(p.type_id), ProgramType::Texture { .. }))
    }

    /// Each active suffix needs a distinct earlier return in this body.
    /// Keep ordinary calls when that conservative bound would exhaust the
    /// available guards. A direct texture call also stays in the original
    /// helper so optional inlining cannot deepen a required expansion.
    pub(super) fn optional_expansion_fits(&self, f: ProgramFunction) -> bool {
        let start = f.expressions.first.index as usize;
        !self.template
            && !self
                .src
                .block(f.statements)
                .iter()
                .any(|s| matches!(*s, S::Call {function, ..} if self.has_textures(self.src.functions[function.index as usize])))
            && self.src.block(f.statements).iter().filter(|s| matches!(s, S::Return(_))).count() <= MAX_RETURN_GUARDS - self.return_guards
            && !self.src.expressions[start..][..f.expressions.count as usize]
                .iter()
                .any(|e| matches!(e.kind, E::Call { function, .. } if self.has_textures(self.src.functions[function.index as usize])))
    }

    /// Forwarding a texture keeps the original declaration and array element.
    pub(super) fn binding(&self, scope: Scope, local: LocalId) -> ResourceId {
        let rank = scope.preceding_textures(local.index - scope.source.first.index);
        self.bindings[scope.first_binding + rank as usize]
    }

    /// Texture arguments are side-effect-free references. Lower the remaining
    /// values with the normal left-to-right spill and early-return rules.
    /// Charge before descending, including nested calls in value arguments.
    pub(super) fn specialize(&mut self, f: ProgramFunction, args: &[ExprId], scope: Scope) -> Result<(Vec<S>, Option<ExprId>)> {
        let charge = cost(&f);
        if self.depth >= MAX_DEPTH || charge > self.remaining {
            return Err(CompileError::Invalid("texture helper exceeds the shader expansion limit".into()));
        }
        self.remaining -= charge;
        let first = self.bindings.len();
        let mut inputs = Vec::new();
        reserve(&mut inputs, args.len())?;
        for &id in args {
            if matches!(self.src.result(id), ProgramType::Texture { .. }) {
                let resource = match self.src.expression(id).kind {
                    E::Resource(r) => r,
                    E::Local(l) if scope.is_texture(l) => self.binding(scope, l),
                    _ => return Err(CompileError::Invalid("unresolved texture argument".into())),
                };
                push(&mut self.bindings, resource)?;
            } else {
                inputs.push(id);
            }
        }
        let mut out = Vec::new();
        let values = self.operands(&inputs, scope, &mut out)?;
        let value = self.expand(f, values, &mut out)?;
        self.bindings.truncate(first);
        Ok((out, value))
    }
}

/// A mandatory expansion cannot leave a call to a texture parameter
/// in the program when it hits either limit.
#[test]
fn texture_specialization_is_bounded() {
    use crate::render::compiler::{ir::Module, syntax};
    use std::fmt::Write;
    for (levels, fanout, valid) in [(MAX_DEPTH, 1, true), (MAX_DEPTH + 1, 1, false), (MAX_DEPTH, 4, false)] {
        let mut s = String::from(
            "(module (texture image fragment 0)
            (fn h0 ((t texture)) (returns vec4) (return (load t (ivec2 0))))",
        );
        for i in 1..levels {
            let previous = i - 1;
            write!(s, "(fn h{i} ((t texture)) (returns vec4)").unwrap();
            for j in 1..fanout {
                write!(s, "(let p{j} (h{previous} t))").unwrap();
            }
            write!(s, "(return (h{previous} t)))").unwrap();
        }
        write!(s, "(fragment fs () (returns vec4 (location 0)) (return (h{} image))))", levels - 1).unwrap();
        let checked = Module::validate(&syntax::parse(&s).unwrap()).unwrap();
        match run(&checked.rows) {
            Ok(_) => assert!(valid),
            Err(CompileError::Invalid(e)) => assert!(!valid && e.contains("expansion limit"), "{e}"),
            Err(e) => panic!("{e}"),
        }
    }
}

/// Long straight-line helpers are legal. Flat sequences of early returns
/// grow nested lexical guards and must stop before exhausting the stack.
#[test]
fn texture_specialization_bounds_nested_return_guards() {
    use crate::render::compiler::{ir::Module, select, syntax};
    for (guards, stores, valid) in [
        (MAX_RETURN_GUARDS, 0, true),
        (MAX_RETURN_GUARDS + 1, 0, false),
        (3000, 0, false),
        (0, 3000, true),
    ] {
        let prefix = "(if b (then (return v)))".repeat(guards);
        let tail = "(set w v)".repeat(stores);
        let s = format!(
            "(module (texture image fragment 0)
            (fn tap ((t texture) (b bool) (v vec4)) (returns vec4)
                (var w v) {prefix} {tail} (return (+ w (load t (ivec2 0)))))
            (fragment fs () (returns vec4 (location 0))
                (return (tap image false (vec4 0.0)))))"
        );
        let checked = Module::validate(&syntax::parse(&s).unwrap()).unwrap();
        match run(&checked.rows) {
            Ok(rows) => {
                assert!(valid);
                select::freeze(&rows, 1, GpuShaderStage::Fragment, "fs").unwrap().view().unwrap();
            }
            Err(CompileError::Invalid(e)) => assert!(!valid && e.contains("return guard limit"), "{e}"),
            Err(e) => panic!("{e}"),
        }
    }
}

/// A legal aggregate helper can always stay out of line when the
/// optimizer has insufficient guard capacity for another expansion.
#[test]
fn many_returns_keep_optional_aggregate_calls() {
    use crate::render::compiler::{ir::Module, select, syntax};
    let prefix = "(if b (then (return v)))".repeat(MAX_RETURN_GUARDS + 1);
    let s = format!(
        "(module (fn h ((m mat2) (b bool) (v vec4)) (returns vec4)
           {prefix} (return v))
         (fragment fs () (returns vec4 (location 0))
           (return (h (mat2 (vec2 0.0) (vec2 1.0)) false (vec4 0.0)))))"
    );
    let checked = Module::validate(&syntax::parse(&s).unwrap()).unwrap();
    assert!(cost(&checked.rows.functions[0]) < MAX_HELPER_COST);
    let rows = run(&checked.rows).unwrap();
    let program = select::freeze(&rows, 1, GpuShaderStage::Fragment, "fs").unwrap();
    assert_eq!(program.view().unwrap().header().function_count, 2);
}
