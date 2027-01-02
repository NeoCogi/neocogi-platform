//! One lexical walk for both text languages. Native spellings and generated
//! entry adapters are selected statically with the writer's dialect.
use super::Context;
use crate::gpu::{compiler::CompileError, semantics::*};
use neocogi_platform_contracts::render::shader::{access, ir::*};
use ProgramExprKind as E;
use ProgramStatement as S;
use std::fmt::Write;

/// Bounded output owns the first failure; formatting never silently truncates successful code.
struct Output {
    /// Complete initialized output prefix; never exported after failure.
    text: String,
    /// Maximum code bytes after subtracting the selected entry name.
    limit: usize,
    /// First quota/allocation error is retained across formatting calls.
    error: Option<CompileError>,
}
impl Write for Output {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if self.error.is_some() {
            return Err(std::fmt::Error);
        }
        let Some(size) = self.text.len().checked_add(s.len()).filter(|n| *n <= self.limit) else {
            self.error = Some(CompileError::Limit);
            return Err(std::fmt::Error);
        };
        if size > self.text.capacity() {
            let capacity = size.max(self.text.capacity().saturating_mul(2)).min(self.limit);
            if self.text.try_reserve_exact(capacity - self.text.len()).is_err() {
                self.error = Some(CompileError::Allocation);
                return Err(std::fmt::Error);
            }
        }
        self.text.push_str(s);
        Ok(())
    }
}

/// A dialect owns the target-specific declarations and expressions.
/// Operands passed as strings have already been lowered in evaluation order.
pub(in crate::gpu::backends) trait Dialect {
    /// Select native image syntax at monomorphization time.
    const GLSL: bool;
    /// Mutable declaration prefix, including any separating space.
    const MUTABLE: &'static str;
    /// Immutable declaration prefix, including any separating space.
    const IMMUTABLE: &'static str;
    /// Infinite loop header. The condition is emitted inside on each iteration.
    const LOOP: &'static str;
    /// Suffix marking a concrete floating point literal.
    const FLOAT: &'static str;
    /// Resource name including all target-specific linkage constraints.
    fn resource_name(&self, resource: ProgramResource) -> String;
    /// Native scalar spelling.
    fn scalar(&self, s: Scalar) -> &'static str;
    /// Value type in constructor position.
    fn ty(&self, t: &Ty) -> String;
    /// A variable or field with explicit type.
    fn decl(&self, t: &Ty, name: &str) -> String;
    /// Zero initializer for a value type.
    fn zero(&self, t: &Ty) -> String;
    /// Preserve the operand's bits when changing signedness.
    fn bitcast(ty: String) -> String;
    /// Emit version information, type and resource declarations and entry IO.
    fn preamble(&mut self, entry: ProgramFunction);
    /// Finish the module with any required helpers and wrappers.
    fn finish(&mut self, entry: ProgramFunction);
    /// Open a function using original symbol ordinals.
    fn signature(&mut self, f: ProgramFunction, entry: bool);
    /// Concrete signed literal including the minimum representable value.
    fn signed(v: i32) -> String;
    /// Native operand for an already guarded dynamic subscript.
    fn subscript(value: String, count: u32) -> String;
    /// Lower a scalar or vector logical negation.
    fn negate_bool(value: String, ty: &Ty) -> String;
    /// Preserve runtime evaluation of the designated operand after expansion.
    fn runtime(&mut self, value: String, ty: &Ty) -> String;
    /// Shift an integer scalar or vector with count masking.
    fn shift(&mut self, op: Binary, left: String, right: String, value: &Ty, count: &Ty) -> String;
    /// Native operation for target-specific cases before ordinary promotion.
    fn special(&mut self, op: Binary, left: &str, right: &str, a: &Ty, b: &Ty, result: &Ty) -> Option<String>;
    /// Lower eager selection, texture operations and mathematical functions.
    fn intrinsic(&mut self, op: Builtin, args: &[ExprId], ty: &Ty, values: Vec<String>) -> String;
}

/// All state is local to one compilation. D holds only native helper data.
pub(in crate::gpu::backends) struct Writer<'a, D> {
    /// Borrowed checked input and its derived type cache.
    pub(in crate::gpu::backends) m: &'a Context<'a>,
    /// Target-specific helper requirements. In ES300-only builds this is
    /// a zero-sized dialect marker with no helper collections to read.
    #[cfg_attr(not(any(test, feature = "test-support", feature = "wgpu")), allow(dead_code))]
    pub(in crate::gpu::backends) dialect: D,
    /// Bounded output, preserving the earliest failure.
    out: Output,
    /// Numbering resets at each function.
    temp: usize,
    /// First local in the current contiguous range.
    base: u32,
    /// Captured declaration paths, indexed relative to base.
    aliases: Vec<Option<ReadPath>>,
}
/// Proven bounds are shared by text reads and writes; constant cases emit no branch.
#[derive(Clone)]
enum Bounds {
    /// Every projection is statically in range.
    Always,
    /// At least one projection is statically out of range.
    Never,
    /// Captured scalar indices supply a runtime conjunction.
    Dynamic(String),
}
/// A declaration-rooted text expression can select its leaf without intermediate aggregate temporaries.
#[derive(Clone)]
struct ReadPath {
    /// Native access expression, evaluated only when bounds permit.
    value: String,
    /// Bounds for the complete chain, including immutable aliases.
    bounds: Bounds,
    /// Uniforms and immutable snapshots cannot change between declaration and use.
    stable: bool,
}

impl<'a, D> Writer<'a, D>
where
    Self: Dialect,
{
    /// Borrow the selected rows, visiting callee bodies before callers.
    pub(in crate::gpu::backends) fn emit(m: &'a Context<'a>, limit: usize, dialect: D) -> Result<String, CompileError> {
        let view = m.view;
        let mut w = Writer {
            m,
            dialect,
            out: Output { text: String::new(), limit, error: None },
            temp: 0,
            base: 0,
            aliases: Vec::new(),
        };
        let entry = m.rows.functions[view.header().entry.index as usize];
        w.preamble(entry);
        for (i, &f) in m.rows.functions.iter().enumerate() {
            // A later scratch allocation must never replace an earlier
            // quota failure in the preamble or a preceding helper.
            if let Some(error) = w.out.error.take() {
                return Err(error);
            }
            w.base = f.locals.first.index;
            w.temp = 0;
            w.aliases.clear();
            w.aliases.try_reserve_exact(f.locals.count as usize).map_err(|_| CompileError::Allocation)?;
            w.aliases.resize(f.locals.count as usize, None);
            w.signature(f, i == view.header().entry.index as usize);
            // GLSL requires a syntactic return even in a function that always
            // discards. This includes WGSL translated by wgpu's GL backend.
            // Keep the unreachable return outside the terminated WGSL block.
            let discard_only = view.uses_discard() && *m.ty(f.result_type) != Ty::Void && !m.rows.block(f.statements).iter().any(|s| matches!(s, S::Return(_)));
            if discard_only {
                w.line("if (true) {");
            }
            w.statements(f.body);
            if discard_only {
                w.line("}");
                w.line(format!("return {};", w.zero(m.ty(f.result_type))));
            }
            w.line("}");
        }
        if w.out.error.is_none() {
            w.finish(entry);
        }
        if let Some(error) = w.out.error { Err(error) } else { Ok(w.out.text) }
    }
    /// Use source ordinals for all declaration names, even after pruning.
    fn local(&self, id: LocalId) -> String {
        format!("v{}", self.m.rows.locals[id.index as usize].symbol_ordinal)
    }
    /// Spell the parameter prefix in declaration order.
    pub(in crate::gpu::backends) fn parameters(&self, f: ProgramFunction, attribute: impl Fn(&Option<Binding>) -> String) -> String {
        self.m
            .params(f)
            .enumerate()
            .map(|(i, p)| {
                let id = LocalId { index: f.locals.first.index + i as u32 };
                format!("{}{}", attribute(&p.binding), self.decl(&p.ty, &self.local(id)))
            })
            .collect::<Vec<_>>()
            .join(", ")
    }
    /// Writes a complete line; errors are retained in Output and checked before publication.
    pub(in crate::gpu::backends) fn line(&mut self, line: impl std::fmt::Display) {
        let _ = writeln!(self.out, "{line}");
    }
    /// A temporary declaration captures every argument once before a generated bounds branch.
    pub(in crate::gpu::backends) fn temporary(&mut self, t: &Ty, value: Option<&str>) -> String {
        let id = format!("nc_t{}", self.temp);
        self.temp += 1;
        let value = value.map_or_else(|| self.zero(t), str::to_owned);
        let declaration = self.decl(t, &id);

        self.line(format!("{}{declaration} = {value};", Self::MUTABLE));
        id
    }
    /// Capture reused operands once as immutable WGSL values; GLSL promotes the same local to SSA.
    pub(in crate::gpu::backends) fn snapshot(&mut self, t: &Ty, value: &str) -> String {
        let id = format!("nc_t{}", self.temp);
        self.temp += 1;
        self.immutable(t, &id, value);
        id
    }
    /// WGSL's predeclared modf result has no spellable type. Inference
    /// keeps the call single-evaluation before projecting both fields.
    #[cfg(any(feature = "wgpu", feature = "test-support", test))]
    pub(in crate::gpu::backends) fn inferred(&mut self, value: String) -> String {
        let id = format!("nc_t{}", self.temp);
        self.temp += 1;
        self.line(format!("let {id} = {value};"));
        id
    }
    /// Declare a typed immutable value using the target's local declaration syntax.
    fn immutable(&mut self, ty: &Ty, name: &str, value: &str) {
        let declaration = self.decl(ty, name);

        self.line(format!("{}{declaration} = {value};", Self::IMMUTABLE));
    }
    /// Emits remainder on unsigned lane magnitudes so ES300 never sees a signed
    /// negative operand and both languages compute a defined result for all inputs.
    fn signed_remainder(&mut self, ty: &Ty, left: &str, right: &str) -> String {
        let unsigned = if ty.lanes() == 1 {
            Ty::Scalar(Scalar::Uint)
        } else {
            Ty::Vector(Scalar::Uint, ty.lanes())
        };
        let u = self.ty(&unsigned);
        let i = self.ty(ty);
        // ES300 signed/unsigned constructors and WGSL bitcasts preserve the bits.

        let (to_unsigned, to_signed) = (Self::bitcast(u.clone()), Self::bitcast(i));
        let left = self.snapshot(&unsigned, &format!("{to_unsigned}({left})"));
        let right = self.snapshot(&unsigned, &format!("{to_unsigned}({right})"));
        // All-ones sign masks yield the unsigned magnitude under XOR and subtraction.
        // This retains the magnitude of i32::MIN exactly and never negates it as i32.
        let left_sign = self.snapshot(&unsigned, &format!("({u}(0u) - ({left} >> {u}(31u)))"));
        let right_sign = self.snapshot(&unsigned, &format!("({u}(0u) - ({right} >> {u}(31u)))"));
        let rem = self.snapshot(
            &unsigned,
            &format!("(({left} ^ {left_sign}) - {left_sign}) % max(({right} ^ {right_sign}) - {right_sign}, {u}(1u))"),
        );
        format!("{to_signed}(({rem} ^ {left_sign}) - {left_sign})")
    }

    /// Decorate the runtime operand only, leaving evaluation order intact.
    fn operand(&mut self, arg: ExprId, index: usize, runtime: Option<u8>) -> String {
        let value = self.expr(arg);
        if runtime.map(usize::from) == Some(index) {
            self.runtime(value, self.m.result(arg))
        } else {
            value
        }
    }
    /// GLSL ES and WGSL use the same shift tokens.
    pub(in crate::gpu::backends) fn shift_operator(op: Binary) -> &'static str {
        match op {
            Binary::ShiftLeft => "<<",
            Binary::ShiftRight => ">>",
            _ => unreachable!("shift operator"),
        }
    }
    /// Each component of the unsigned count receives the same low-bit mask.
    pub(in crate::gpu::backends) fn shift_mask(&self, count: &Ty) -> String {
        if count.lanes() == 1 {
            format!("{SHIFT_COUNT_MASK}u")
        } else {
            format!("{}({SHIFT_COUNT_MASK}u)", self.ty(count))
        }
    }

    /// Keep eager values separate from path aliases and preserve store order.
    fn statements(&mut self, statements: StatementSpan) {
        for &statement in self.m.rows.block(statements) {
            if self.out.error.is_some() {
                return;
            }
            match statement {
                S::Borrow { local, source } => {
                    if let Some(path) = self.read_path(source, true) {
                        self.aliases[(local.index - self.base) as usize] = Some(path);
                    } else {
                        let value = self.expr(source);
                        self.immutable(self.m.result(source), &self.local(local), &value);
                    }
                }
                S::Let { local, initializer } => {
                    let decl = self.m.rows.locals[local.index as usize];
                    let ty = self.m.ty(decl.type_id);
                    let value = match Option::<ExprId>::from(initializer) {
                        Some(e) if !decl.mutable => {
                            if let Some(path) = self.read_path(e, true) {
                                if path.stable {
                                    self.aliases[(local.index - self.base) as usize] = Some(path);
                                    continue;
                                }
                                self.read(path, ty)
                            } else {
                                self.expr(e)
                            }
                        }
                        Some(e) => self.expr(e),
                        None => self.zero(ty),
                    };
                    let prefix = if decl.mutable { Self::MUTABLE } else { Self::IMMUTABLE };
                    let name = self.decl(ty, &self.local(local));
                    self.line(format!("{prefix}{name} = {value};"));
                }
                S::Capture { local, value: expression } => {
                    let value = self.expr(expression);
                    self.immutable(self.m.result(expression), &self.local(local), &value);
                }
                S::Store { destination: target, value } => {
                    let value = self.expr(value);
                    let Some(path) = self.read_path(target, false) else {
                        debug_assert!(self.out.error.is_some());
                        return;
                    };
                    match path.bounds {
                        Bounds::Never => {}
                        Bounds::Always => self.line(format!("{} = {value};", path.value)),
                        Bounds::Dynamic(condition) => self.line(format!("if ({condition}) {{ {} = {value}; }}", path.value)),
                    }
                }
                S::Call { function, args } => {
                    // Native argument evaluation order is not portable. Each
                    // snapshot runs before any prefix of the next argument.
                    let i = self.m.rows.functions[function.index as usize].symbol_ordinal;
                    let mut values = Vec::new();
                    for &arg in self.m.rows.arguments(args) {
                        let value = self.expr(arg);
                        values.push(self.snapshot(self.m.result(arg), &value));
                    }
                    self.line(format!("nc_f{i}({});", values.join(", ")));
                }
                S::Discard => self.line("discard;"),
                S::Return(value) => {
                    let value = Option::<ExprId>::from(value).map(|e| self.expr(e));
                    self.line(format!("return{};", value.map_or(String::new(), |s| format!(" {s}"))));
                }
                S::If {
                    condition,
                    then_block: yes,
                    else_block: no,
                } => {
                    let c = self.expr(condition);
                    self.line(format!("if ({c}) {{"));
                    self.statements(yes);
                    if no.count != 0 {
                        self.line("} else {");
                        self.statements(no);
                    }
                    self.line("}");
                }
                S::While { condition, body } => {
                    self.line(Self::LOOP);
                    let c = self.expr(condition);
                    self.line(format!("if (!({c})) {{ break; }}"));
                    self.statements(body);
                    self.line("}");
                }
                S::Break => self.line("break;"),
                S::Continue => self.line("continue;"),
            }
        }
    }
    /// Index guards use unsigned comparisons to reject negatives and oversized indices together.
    /// Store indices have already been captured in typed IR.
    fn index(&mut self, index: ExprId, count: u32, snapshot: bool) -> (String, Bounds) {
        if let Some(index) = access::constant_index(self.m.rows, index) {
            return (format!("{index}u"), if index < count { Bounds::Always } else { Bounds::Never });
        }
        let value = self.expr(index);
        let value = if snapshot { self.snapshot(self.m.result(index), &value) } else { value };

        let cast = self.scalar(Scalar::Uint);
        let bounds = Bounds::Dynamic(format!("{cast}({value}) < {count}u"));
        let subscript = Self::subscript(value, count);
        (subscript, bounds)
    }
    /// Bounds compose without branches or comparisons for static projections.
    fn and_bounds(a: Bounds, b: Bounds) -> Bounds {
        match (a, b) {
            (Bounds::Never, _) | (_, Bounds::Never) => Bounds::Never,
            (Bounds::Always, other) | (other, Bounds::Always) => other,
            (Bounds::Dynamic(a), Bounds::Dynamic(b)) => Bounds::Dynamic(format!("({a}) && ({b})")),
        }
    }
    /// Capture every nested index before guarding one leaf access. Aliases reuse
    /// their declaration-time indices, including when the source index later changes.
    /// Prepared store paths can reuse their captured values directly.
    fn read_path(&mut self, expression: ExprId, snapshot_indices: bool) -> Option<ReadPath> {
        let (root, steps) = match access::steps(self.m.view, expression) {
            Ok(path) => path?,
            Err(_) => {
                self.out.error.get_or_insert(CompileError::Allocation);
                return None;
            }
        };
        let (mut result, mut parent) = match root {
            access::Root::Local(i) => {
                let local = self.m.rows.locals[i.index as usize];
                (
                    self.aliases[(i.index - self.base) as usize].clone().unwrap_or_else(|| ReadPath {
                        value: self.local(i),
                        bounds: Bounds::Always,
                        stable: !local.mutable,
                    }),
                    self.m.ty(local.type_id),
                )
            }
            access::Root::Uniform(i) => {
                let r = self.m.binding(i);
                (
                    ReadPath {
                        value: self.resource_name(r),
                        bounds: Bounds::Always,
                        stable: true,
                    },
                    self.m.ty(r.type_id),
                )
            }
        };
        for step in steps {
            match step {
                access::Step::Member { index, ty } => {
                    result.value = if matches!(parent, Ty::Struct(_)) {
                        format!("({}).m{index}", result.value)
                    } else {
                        format!("({}).{}", result.value, b"xyzw"[index as usize] as char)
                    };
                    parent = self.m.ty(ty);
                }
                access::Step::Index { value, count, ty } => {
                    let (index, bounds) = self.index(value, count, snapshot_indices);
                    result.bounds = Self::and_bounds(result.bounds, bounds);
                    result.value = format!("({})[{index}]", result.value);
                    parent = self.m.ty(ty);
                }
            }
        }
        Some(result)
    }
    /// Only the selected leaf gets a zero/result temporary when runtime bounds need one.
    fn read(&mut self, path: ReadPath, ty: &Ty) -> String {
        match path.bounds {
            Bounds::Always => path.value,
            Bounds::Never => self.zero(ty),
            Bounds::Dynamic(condition) => {
                let result = self.temporary(ty, None);
                self.line(format!("if ({condition}) {{ {result} = {}; }}", path.value));
                result
            }
        }
    }
    /// Swizzle spelling always uses one alphabet for both target languages.
    fn swizzle(lanes: &[u8]) -> String {
        lanes.iter().map(|i| b"xyzw"[*i as usize] as char).collect()
    }
    /// Emits pure expressions, materializing guards before any unsafe native indexing/load.
    fn expr(&mut self, id: ExprId) -> String {
        let ty = self.m.result(id);
        if let Some(path) = self.read_path(id, true) {
            return self.read(path, ty);
        }
        let e = self.m.rows.expression(id);
        let runtime = e.runtime_operand.into();
        match e.kind {
            E::Literal(l) => match Literal::from(l) {
                Literal::Float(v) => {
                    let mut spelling = v.to_string();
                    if !spelling.contains(['.', 'e', 'E']) {
                        spelling.push_str(".0");
                    }

                    spelling.push_str(Self::FLOAT);
                    spelling
                }
                Literal::Sint(v) => Self::signed(v),
                Literal::Uint(v) => format!("{v}u"),
                Literal::Bool(v) => v.to_string(),
            },
            E::Local(i) => self.local(i),
            E::Resource(i) => self.resource_name(self.m.binding(i)),
            E::Field { base, member } => format!("({}).m{}", self.expr(base), member.index),
            E::Swizzle { base, lanes, count } => format!("({}).{}", self.expr(base), Self::swizzle(&lanes[..count as usize])),
            E::Index { base, index, count } => {
                let base_value = self.expr(base);
                // A computed base may be expensive (including a helper call).
                // Evaluate it once, before index calls and the bounds branch.
                let base_value = self.snapshot(self.m.result(base), &base_value);
                let (index, bounds) = self.index(index, count, true);
                self.read(
                    ReadPath {
                        value: format!("({base_value})[{index}]"),
                        bounds,
                        stable: true,
                    },
                    ty,
                )
            }

            E::Unary { op, operand } => {
                let arg = self.expr(operand);
                match Unary::from_tag(op) {
                    Unary::Negate => format!("(- {arg})"),
                    Unary::Not => Self::negate_bool(arg, ty),
                    Unary::Complement => format!("(~{arg})"),
                }
            }
            E::Binary { op, left, right } if matches!(op, ProgramBinary::And | ProgramBinary::Or) => {
                let first = self.expr(left);
                let result = self.temporary(ty, Some(&first));
                let condition = if op == ProgramBinary::And { result.clone() } else { format!("!{result}") };
                self.line(format!("if ({condition}) {{"));
                let second = self.expr(right);
                self.line(format!("{result} = {second};"));
                self.line("}");
                result
            }

            E::Binary { op, left: a, right: b } => {
                let op = Binary::from_tag(op);
                if matches!(op, Binary::ShiftLeft | Binary::ShiftRight) {
                    let left = self.expr(a);
                    let right = self.expr(b);
                    return self.shift(op, left, right, self.m.result(a), self.m.result(b));
                }
                let mut left = self.operand(a, 0, runtime);
                let mut right = self.operand(b, 1, runtime);
                let a = self.m.result(a);
                let b = self.m.result(b);
                if let Some(value) = self.special(op, &left, &right, a, b, ty) {
                    return value;
                }
                if matches!(a, Ty::Scalar(_)) && b.lanes() > 1 {
                    left = format!("{}({left})", self.ty(b));
                }
                if matches!(b, Ty::Scalar(_)) && a.lanes() > 1 {
                    right = format!("{}({right})", self.ty(a));
                }
                if op == Binary::Remainder && ty.scalar() == Some(Scalar::Sint) {
                    self.signed_remainder(ty, &left, &right)
                } else {
                    format!(
                        "({left} {} {right})",
                        match op {
                            Binary::Add => "+",
                            Binary::Subtract => "-",
                            Binary::Multiply => "*",
                            Binary::Divide => "/",
                            Binary::Remainder => "%",
                            Binary::Equal => "==",
                            Binary::NotEqual => "!=",
                            Binary::Less => "<",
                            Binary::LessEqual => "<=",
                            Binary::Greater => ">",
                            Binary::GreaterEqual => ">=",
                            Binary::And => "&&",
                            Binary::Or => "||",
                            Binary::BitAnd => "&",
                            Binary::BitOr => "|",
                            Binary::Xor => "^",
                            Binary::ShiftLeft | Binary::ShiftRight => unreachable!("handled by shift lowering"),
                        }
                    )
                }
            }

            E::Construct(args) => {
                let args = self.operands(self.m.rows.arguments(args), runtime);
                format!("{}({})", self.ty(ty), args.join(", "))
            }
            E::Call { function, args } => {
                let i = self.m.rows.functions[function.index as usize].symbol_ordinal;
                let args = self.m.rows.arguments(args).iter().map(|&arg| self.expr(arg)).collect::<Vec<_>>();
                let call = format!("nc_f{i}({})", args.join(", "));
                // A helper can discard before the next operand executes. Keep
                // its call at this evaluation site, even for a guarded access.
                if self.m.view.uses_discard() { self.snapshot(ty, &call) } else { call }
            }
            E::Builtin { op, args } => {
                let args = self.m.rows.arguments(args);
                let values = self.operands(args, runtime);
                let value = self.intrinsic(Builtin::from_tag(op), args, ty, values);
                if self.m.view.uses_discard() && neocogi_platform_contracts::render::shader::ast::requires_uniform_control(op) {
                    self.snapshot(ty, &value)
                } else {
                    value
                }
            }
        }
    }
    /// Evaluate each argument once in source order before native conversion.
    fn operands(&mut self, args: &[ExprId], runtime: Option<u8>) -> Vec<String> {
        args.iter().enumerate().map(|(i, &arg)| self.operand(arg, i, runtime)).collect()
    }
}

impl<D> Writer<'_, D>
where
    Self: Dialect,
{
    /// One word per slot in each four-vector table. Bindings and
    /// selectors are constant even when the queried level is dynamic.
    fn texture_word(&self, slot: u32, swizzle: bool) -> String {
        let row = slot / 4;
        let column = slot % 4;
        if Self::GLSL {
            let name = crate::gpu::resource::metadata::gl_name(self.m.view.header().stage, row + 4 * u32::from(swizzle));
            format!("{name}[{column}]")
        } else {
            let field = if swizzle { "swizzle" } else { "levels" };
            format!("nc_meta.{field}[{row}][{column}]")
        }
    }

    /// Emit one swizzle overload per used scalar family. Integer inputs,
    /// including values above 2^24, never pass through floating point.
    pub(in crate::gpu::backends) fn channel_functions(&mut self) {
        for (scalar, suffix) in [(Scalar::Float, ""), (Scalar::Sint, "_i"), (Scalar::Uint, "_u")] {
            if !self
                .m
                .bindings()
                .iter()
                .any(|r| matches!(self.m.ty(r.type_id), Ty::Texture(sampled,_) if super::sample_scalar(*sampled)==scalar))
            {
                continue;
            }
            let v = self.ty(&Ty::Vector(scalar, 4));
            let s = self.scalar(scalar);
            let args = format!(
                "nc_channel{suffix}(v, p & 7u), nc_channel{suffix}(v, (p >> 3u) & 7u), nc_channel{suffix}(v, (p >> 6u) & 7u), nc_channel{suffix}(v, p >> 9u)"
            );
            if Self::GLSL {
                self.line(format!("{s} nc_channel{suffix}({v} v, uint c) {{ return c < 4u ? v[c & 3u] : {s}(c - 4u); }}"));
                self.line(format!("{v} nc_channels{suffix}({v} v, uint p) {{ return {v}({args}); }}"));
            } else {
                self.line(format!(
                    "fn nc_channel{suffix}(v: {v}, c: u32) -> {s} {{ return select(v[c & 3u], {s}(c & 1u), c >= 4u); }}"
                ));
                self.line(format!("fn nc_channels{suffix}(v: {v}, p: u32) -> {v} {{ return {v}({args}); }}"));
            }
        }
    }

    /// Sampling and successful fetches apply the same channel mapping.
    /// Only the valid branch passes its native read to this helper.
    fn channels(&self, _slot: u32, _ty: &Ty, read: String) -> String {
        {
            // A raw depth read is scalar in WGSL and occupies the
            // red component in ES. Neither form has channel selection.
            if _ty.lanes() == 1 {
                return if Self::GLSL { format!("{read}.x") } else { read };
            }
            let suffix = match _ty.scalar() {
                Some(Scalar::Sint) => "_i",
                Some(Scalar::Uint) => "_u",
                _ => "",
            };
            format!("nc_channels{suffix}({read}, {})", self.texture_word(_slot, true))
        }
    }

    /// Lower paired reads in source order. The optional integer level
    /// is checked before any native query. Coordinate and level arguments
    /// are each evaluated once even when the result is a typed zero.
    pub(in crate::gpu::backends) fn texture(&mut self, op: TextureOp, args: &[ExprId], ty: &Ty, a: &[String]) -> String {
        use TextureOp::*;
        let E::Resource(id) = self.m.rows.expression(args[0]).kind else {
            unreachable!()
        };
        let binding = self.m.binding(id);
        let i = binding.symbol_ordinal;
        let image = &a[0];
        let (width, array) = {
            let Ty::Texture(s, _) = self.m.result(args[0]) else {
                unreachable!("validated image")
            };
            (s.extent_width(), s.dimension == crate::render::abi::GpuTextureDimension::D2Array)
        };
        let (a, _offset) = if op.has_offset() {
            let (offset, args) = a.split_last().expect("checked offset");
            (args, Some(offset.as_str()))
        } else {
            (a, None)
        };
        if let Sample { lod, projected, comparison, .. } = op {
            // Array sampling rounds half layers explicitly, and projective
            // reads divide once before implicit derivative evaluation. Keep
            // explicit gradients untouched in the already projected basis.
            let mut reference = comparison.then(|| a[2].clone());
            let mut uv = if projected {
                let pos = self.m.result(args[1]);
                let p = self.snapshot(pos, &a[1]);
                let spatial = if width == 3 { "xyz" } else { "xy" };
                let q = if pos.lanes() == 4 { "w" } else { "z" };
                if let Some(r) = &mut reference {
                    *r = format!("({r} / {p}.{q})");
                }
                format!("({p}.{spatial} / {p}.{q})")
            } else if array {
                let p = self.snapshot(self.m.result(args[1]), &a[1]);
                if Self::GLSL {
                    format!("vec3({p}.xy, floor({p}.z + 0.5))")
                } else {
                    format!("{p}.xy, i32(clamp(floor({p}.z + 0.5), 0.0, f32(textureNumLayers({image}) - 1u)))")
                }
            } else {
                a[1].clone()
            };
            if let Some(reference) = reference {
                uv = if Self::GLSL {
                    let lanes = self.m.result(args[1]).lanes();
                    let n = if projected { 3 } else { lanes + 1 };
                    format!("vec{n}({uv}, {reference})")
                } else {
                    format!("{uv}, {reference}")
                };
            }
            let params = &a[2 + usize::from(comparison)..];
            let mut tail = String::new();
            let mut function = if Self::GLSL {
                "texture"
            } else if comparison {
                "textureSampleCompare"
            } else {
                "textureSample"
            }
            .to_owned();
            match lod {
                TextureLod::Level => {
                    function.push_str(if Self::GLSL { "Lod" } else { "Level" });
                    if Self::GLSL || !comparison {
                        if !Self::GLSL && ty.lanes() == 1 {
                            write!(tail, ", i32({})", params[0]).unwrap();
                        } else {
                            write!(tail, ", {}", params[0]).unwrap();
                        }
                    }
                }
                TextureLod::Grad => {
                    function.push_str("Grad");
                    write!(tail, ", {}, {}", params[0], params[1]).unwrap();
                }
                TextureLod::Bias if !Self::GLSL => function.push_str("Bias"),
                TextureLod::Implicit | TextureLod::Bias => {}
            }
            // GLSL takes the offset before a bias. WGSL puts it last.
            if Self::GLSL
                && let Some(offset) = _offset
            {
                function.push_str("Offset");
                write!(tail, ", {offset}").unwrap();
            }
            if lod == TextureLod::Bias {
                write!(tail, ", clamp({}, -2.0, 2.0)", params[0]).unwrap();
            }
            if !Self::GLSL
                && let Some(offset) = _offset
            {
                write!(tail, ", {offset}").unwrap();
            }
            let read = if Self::GLSL {
                format!("{function}({image}, {uv}{tail})")
            } else {
                format!("{function}({image}, nc_sampler{i}, {uv}{tail})")
            };
            if comparison {
                return read;
            }
            return self.channels(binding.slot, ty, read);
        }
        let op = if op == LoadOffset { Load } else { op };
        let coordinate = (op == Load).then(|| self.snapshot(self.m.result(args[1]), &a[1]));
        let lod = {
            let index = if op == Load { 2 } else { 1 };
            a.get(index).map(|v| self.temporary(self.m.result(args[index]), Some(v)))
        };
        let level = match lod.as_ref() {
            Some(value) if Self::GLSL => format!("int({value})"),
            Some(value) => format!("i32({value})"),
            None => String::from("0"),
        };
        let size = if Self::GLSL {
            format!("uvec{width}(textureSize({image}, {level}))")
        } else if array {
            format!("vec3<u32>(textureDimensions({image}, {level}), textureNumLayers({image}))")
        } else {
            format!("textureDimensions({image}, {level})")
        };
        if op == Dimensions && lod.is_none() {
            return size;
        }
        let result = self.temporary(ty, None);
        if let Some(value) = &lod {
            let count = self.texture_word(binding.slot, false);
            let cast = if Self::GLSL { "uint" } else { "u32" };
            self.line(format!("if ({cast}({value}) < {count}) {{"));
        }
        if let Some(coordinate) = coordinate {
            let (u, s) = if Self::GLSL {
                (format!("uvec{width}"), format!("ivec{width}"))
            } else {
                (format!("vec{width}<u32>"), format!("vec{width}<i32>"))
            };
            let unshifted = || {
                let valid = if Self::GLSL {
                    format!("all(lessThan({u}({coordinate}), {size}))")
                } else {
                    format!("all({u}({coordinate}) < {size})")
                };
                (valid, format!("{s}({coordinate})"))
            };
            let (all, position) = if let Some(offset) = _offset {
                // Shift the small bounds, never an unchecked coordinate.
                // Keep the layer in the comparison but leave it unshifted.
                let padded;
                let shift = if array {
                    padded = format!("{s}({offset}, 0)");
                    padded.as_str()
                } else {
                    offset
                };
                let p = format!("{s}({coordinate})");
                let unsigned = self.m.result(args[1]).scalar() == Some(Scalar::Uint);
                let valid = if Self::GLSL {
                    let high = if unsigned {
                        format!("all(lessThan({coordinate}, {u}(2147483648u))) && ")
                    } else {
                        String::new()
                    };
                    format!("{high}all(greaterThanEqual({p}, -{shift})) && all(lessThan({p}, {s}({size}) - {shift}))")
                } else {
                    let high = if unsigned {
                        format!("all({coordinate} < {u}(2147483648u)) && ")
                    } else {
                        String::new()
                    };
                    format!("{high}all({p} >= -{shift}) && all({p} < {s}({size}) - {shift})")
                };
                (valid, format!("{p} + {shift}"))
            } else {
                unshifted()
            };
            let load = if Self::GLSL {
                format!("texelFetch({image}, {position}, {level})")
            } else if array {
                format!("textureLoad({image}, ({position}).xy, i32({coordinate}.z), {level})")
            } else {
                format!("textureLoad({image}, {position}, {level})")
            };
            let read = self.channels(binding.slot, ty, load);
            self.line(format!("if ({all}) {{ {result} = {read}; }}"));
        } else {
            self.line(format!("{result} = {size};"));
        }
        if lod.is_some() {
            self.line("}");
        }
        result
    }
}
