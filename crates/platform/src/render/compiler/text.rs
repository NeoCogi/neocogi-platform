//! WGSL and GLSL ES 3.00 writers sharing structural traversal, not native source parsing.
use super::ir::*;
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
use super::access;
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
use super::CompileError;
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
use neocogi_platform_contracts::render::{abi::GpuShaderStage, shader::ShaderQualifier};
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl", feature = "vulkan"))]
use std::collections::BTreeSet;
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
use std::fmt::Write;

/// Stage-distinct block names are part of the compiler's native reflection contract.
pub(crate) fn block_name(r: &Resource) -> String {
    format!("nc_block_{}_{}", r.stage.raw(), r.slot)
}
/// Texture and implicit sampler become one native ES300 sampler.
pub(crate) fn texture_name(r: &Resource) -> String {
    format!("nc_texture_{}_{}", r.stage.raw(), r.slot)
}
/// Function closure in callee-before-caller order, independent of authored declaration order.
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl", feature = "vulkan"))]
pub(crate) fn reachable(m: &Module, index: usize) -> Vec<usize> {
    fn visit(m: &Module, i: usize, seen: &mut BTreeSet<usize>, out: &mut Vec<usize>) {
        if seen.insert(i) {
            for &c in &m.functions[i].calls {
                visit(m, c, seen, out);
            }
            out.push(i);
        }
    }
    let mut out = Vec::new();
    visit(m, index, &mut BTreeSet::new(), &mut out);
    out
}
/// Bounded output owns the first failure; formatting never silently truncates successful code.
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
struct Output {
    /// Complete initialized output prefix; never exported after failure.
    text: String,
    /// Maximum code bytes after subtracting the selected entry name.
    limit: usize,
    /// First quota/allocation error is retained across formatting calls.
    error: Option<CompileError>,
}
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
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
/// One selected writer with per-function temporary numbering.
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
struct Writer<'a> {
    /// One validated module; no text-language reparsing occurs.
    m: &'a Module,
    /// Selects the ES300 spelling and wrapper; false emits WGSL.
    gl: bool,
    /// Bounded output and its first failure.
    out: Output,
    /// Per-function counter for generated guarded-expression temporaries.
    temp: usize,
    /// Current function index for stable local and type lookup.
    function: usize,
    /// Immutable declaration aliases retain captured paths and indices instead of aggregate copies.
    aliases: Vec<Option<ReadPath>>,
    /// WGSL shift operators and types used by the selected functions, in deterministic order.
    shift_helpers: BTreeSet<(Binary, Ty)>,
    /// Typed WGSL identities required after expansion of selected functions.
    runtime_helpers: BTreeSet<Ty>,
}
/// Proven bounds are shared by text reads and writes; constant cases emit no branch.
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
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
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
#[derive(Clone)]
struct ReadPath {
    /// Native access expression, evaluated only when bounds permit.
    value: String,
    /// Bounds for the complete chain, including immutable aliases.
    bounds: Bounds,
    /// Uniforms and immutable snapshots cannot change between declaration and use.
    stable: bool,
}
/// Emits one complete bounded text artifact.
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
pub(crate) fn emit(m: &Module, index: usize, gl: bool, limit: usize) -> Result<String, CompileError> {
    let mut w = Writer {
        m,
        gl,
        out: Output { text: String::new(), limit, error: None },
        temp: 0,
        function: index,
        aliases: Vec::new(),
        shift_helpers: BTreeSet::new(),
        runtime_helpers: BTreeSet::new(),
    };
    w.module(index);
    if let Some(error) = w.out.error { Err(error) } else { Ok(w.out.text) }
}
#[cfg(any(test, feature = "wgpu", feature = "test-support", feature = "glow", feature = "webgl"))]
impl Writer<'_> {
    /// Anonymous GLSL block members occupy a single program namespace across
    /// independently compiled stages. WGSL bindings stay module-local.
    fn resource_name(&self, i: usize) -> String {
        let r = &self.m.resources[i];
        if !self.gl {
            format!("nc_r{i}")
        } else if r.ty == Ty::Texture {
            texture_name(r)
        } else {
            format!("nc_u_{}_{}", r.stage.raw(), r.slot)
        }
    }
    /// Scalar names use Display-based numeric formatting exclusively, including min-size builds.
    fn scalar(&self, s: Scalar) -> &'static str {
        match (self.gl, s) {
            (true, Scalar::Float) => "float",
            (true, Scalar::Sint) => "int",
            (true, Scalar::Uint) => "uint",
            (_, Scalar::Bool) => "bool",
            (_, Scalar::Float) => "f32",
            (_, Scalar::Sint) => "i32",
            (_, Scalar::Uint) => "u32",
        }
    }
    /// Type spelling in constructor position; declarations handle GLSL array suffixes separately.
    fn ty(&self, t: &Ty) -> String {
        match t {
            Ty::Scalar(s) => self.scalar(*s).into(),
            Ty::Vector(s, n) => {
                if self.gl {
                    format!(
                        "{}{n}",
                        match s {
                            Scalar::Float => "vec",
                            Scalar::Sint => "ivec",
                            Scalar::Uint => "uvec",
                            Scalar::Bool => "bvec",
                        }
                    )
                } else {
                    format!("vec{n}<{}>", self.scalar(*s))
                }
            }
            Ty::Matrix(c, r) => {
                if self.gl {
                    format!("mat{c}x{r}")
                } else {
                    format!("mat{c}x{r}<f32>")
                }
            }
            Ty::Array(t, n) => {
                if self.gl {
                    format!("{}[{n}]", self.ty(t))
                } else {
                    format!("array<{}, {n}>", self.ty(t))
                }
            }
            Ty::Struct(i) => format!("nc_s{i}"),
            Ty::Void => "void".into(),
            Ty::Texture => unreachable!("opaque image type cannot be emitted as a value"),
        }
    }
    /// Variable/member declarations avoid invalid GLSL `T[N] name` syntax.
    fn decl(&self, t: &Ty, name: &str) -> String {
        if !self.gl {
            return format!("{name}: {}", self.ty(t));
        }
        match t {
            Ty::Array(base, n) => self.decl(base, &format!("{name}[{n}]")),
            _ => format!("{} {name}", self.ty(t)),
        }
    }
    /// Explicit zero values initialize all private state and out-of-range reads.
    fn zero(&self, t: &Ty) -> String {
        if !self.gl {
            return format!("{}()", self.ty(t));
        }
        match t {
            Ty::Scalar(Scalar::Bool) => "false".into(),
            Ty::Scalar(Scalar::Uint) => "0u".into(),
            Ty::Scalar(Scalar::Sint) => "0".into(),
            Ty::Scalar(Scalar::Float) => "0.0".into(),
            Ty::Vector(s, _) => format!("{}({})", self.ty(t), self.zero(&Ty::Scalar(*s))),
            Ty::Matrix(..) => format!("{}(0.0)", self.ty(t)),
            Ty::Array(base, n) => format!("{}({})", self.ty(t), (0..*n).map(|_| self.zero(base)).collect::<Vec<_>>().join(",")),
            Ty::Struct(i) => format!(
                "{}({})",
                self.ty(t),
                self.m.structures[*i].fields.iter().map(|f| self.zero(&f.ty)).collect::<Vec<_>>().join(",")
            ),
            Ty::Void => String::new(),
            Ty::Texture => unreachable!("opaque image has no zero initializer"),
        }
    }
    /// Writes a complete line; errors are retained in Output and checked before publication.
    fn line(&mut self, line: impl std::fmt::Display) {
        let _ = writeln!(self.out, "{line}");
    }
    /// A temporary declaration captures every argument once before a generated bounds branch.
    fn temporary(&mut self, t: &Ty, value: Option<&str>) -> String {
        let id = format!("nc_t{}", self.temp);
        self.temp += 1;
        let value = value.map_or_else(|| self.zero(t), str::to_owned);
        let declaration = self.decl(t, &id);
        self.line(if self.gl {
            format!("{declaration} = {value};")
        } else {
            format!("var {declaration} = {value};")
        });
        id
    }
    /// Capture reused operands once as immutable WGSL values; GLSL promotes the same local to SSA.
    fn snapshot(&mut self, t: &Ty, value: &str) -> String {
        let id = format!("nc_t{}", self.temp);
        self.temp += 1;
        self.immutable(t, &id, value);
        id
    }
    /// Declare a typed immutable value using the target's local declaration syntax.
    fn immutable(&mut self, ty: &Ty, name: &str, value: &str) {
        let declaration = self.decl(ty, name);
        let qualifier = if self.gl { "" } else { "let " };
        self.line(format!("{qualifier}{declaration} = {value};"));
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
        let (to_unsigned, to_signed) = if self.gl {
            (u.clone(), i)
        } else {
            (format!("bitcast<{u}>"), format!("bitcast<{i}>"))
        };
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
    /// Interface qualifiers are emitted only on WGSL entry parameters and structure members.
    fn attribute(&self, binding: &Option<Binding>) -> String {
        match binding {
            Some(Binding::Builtin(b)) => format!(
                "@builtin({}) ",
                match b {
                    BuiltinIo::Position => "position",
                    BuiltinIo::VertexIndex => "vertex_index",
                    BuiltinIo::InstanceIndex => "instance_index",
                    BuiltinIo::FrontFacing => "front_facing",
                }
            ),
            Some(Binding::Location(value)) => {
                let qualifier = match value.qualifier {
                    ShaderQualifier::Flat => "flat",
                    ShaderQualifier::PerspectiveCenter => "perspective, center",
                    ShaderQualifier::PerspectiveCentroid => "perspective, centroid",
                    _ => unreachable!("validated qualifier"),
                };
                format!("@location({}) @interpolate({qualifier}) ", value.location)
            }
            None => String::new(),
        }
    }
    /// Mark the selected functions' concrete types, including expressions
    /// without named storage. Parameters already occupy the initial locals.
    /// Fields refer only to earlier structures, so one reverse pass closes
    /// the set even for a deeply shared type graph.
    fn referenced_structures(&self, functions: &[usize]) -> BTreeSet<usize> {
        let mut used = BTreeSet::new();
        /// Arrays can be the only reference to their element type.
        fn mark_type(ty: &Ty, used: &mut BTreeSet<usize>) {
            let mut ty = ty;
            while let Ty::Array(element, _) = ty {
                ty = element;
            }
            if let Ty::Struct(id) = ty {
                used.insert(*id);
            }
        }
        for &id in functions {
            let mut mark = |ty: &Ty| mark_type(ty, &mut used);
            let f = &self.m.functions[id];
            mark(&f.result.ty);
            for local in &f.locals {
                mark(&local.ty);
            }
            for &resource in &f.resources {
                mark(&self.m.resources[resource].ty);
            }
            visit_block(&f.body, &mut |e| mark(&e.ty));
        }
        for (id, structure) in self.m.structures.iter().enumerate().rev() {
            if used.contains(&id) {
                for field in &structure.fields {
                    mark_type(&field.ty, &mut used);
                }
            }
        }
        used
    }

    /// Emits structures, selected resources, reachable functions, and one native entry wrapper.
    fn module(&mut self, index: usize) {
        if self.gl {
            self.line("#version 300 es\nprecision highp float;\nprecision highp int;");
        }
        let functions = reachable(self.m, index);
        for i in self.referenced_structures(&functions) {
            let s = &self.m.structures[i];
            self.line(format!("struct nc_s{i} {{"));
            for (j, f) in s.fields.iter().enumerate() {
                let declaration = self.decl(&f.ty, &format!("m{j}"));
                self.line(if self.gl {
                    format!("{declaration};")
                } else {
                    format!("{}{declaration},", self.attribute(&f.binding))
                });
            }
            self.line(if self.gl { "};" } else { "}" });
        }
        let f = &self.m.functions[index];
        for &i in &f.resources {
            let r = &self.m.resources[i];
            let name = self.resource_name(i);
            let group = if r.stage == GpuShaderStage::Vertex { 0 } else { 2 };
            if r.ty == Ty::Texture {
                if self.gl {
                    self.line(format!("uniform sampler2D {name};"));
                } else {
                    self.line(format!(
                        "@group({group}) @binding({}) var {name}: texture_2d<f32>;\n@group({group}) @binding({}) var nc_sampler{i}: sampler;",
                        r.slot * 2,
                        r.slot * 2 + 1
                    ));
                }
            } else if self.gl {
                self.line(format!("layout(std140) uniform {} {{ {} {name}; }};", block_name(r), self.ty(&r.ty)));
            } else {
                self.line(format!("@group({}) @binding({}) var<uniform> {name}: {};", group + 1, r.slot, self.ty(&r.ty)));
            }
        }
        if self.gl {
            self.interface_declarations(index);
        }
        for i in functions {
            self.function(i, index);
        }
        if self.gl {
            self.wrapper(index);
        }
        for value in std::mem::take(&mut self.runtime_helpers) {
            let ty = self.ty(&value);
            let name = self.runtime_name(&value);
            self.line(format!("fn {name}(x: {ty}) -> {ty} {{ return x; }}"));
        }
        for (op, value) in std::mem::take(&mut self.shift_helpers) {
            let name = self.shift_name(op, &value);
            let count = match value {
                Ty::Scalar(_) => Ty::Scalar(Scalar::Uint),
                Ty::Vector(_, lanes) => Ty::Vector(Scalar::Uint, lanes),
                _ => unreachable!("validated integer shift type"),
            };
            let value = self.ty(&value);
            let count_type = self.ty(&count);
            let mask = self.shift_mask(&count);
            let operator = Self::shift_operator(op);
            self.line(format!(
                "fn {name}(value: {value}, count: {count_type}) -> {value} {{ return value {operator} (count & {mask}); }}"
            ));
        }
    }
    /// A private helper name is keyed by direction, integer signedness and lane width.
    fn shift_name(&self, op: Binary, value: &Ty) -> String {
        let direction = if op == Binary::ShiftLeft { "left" } else { "right" };
        let scalar = self.scalar(value.scalar().unwrap());
        format!("nc_shift_{direction}_{scalar}_{}", value.lanes())
    }
    /// Scalar, vector and matrix type spellings are distinct after stripping
    /// WGSL generic delimiters. No aggregate can require a runtime operand.
    fn runtime_name(&self, ty: &Ty) -> String {
        format!("nc_runtime_{}", self.ty(ty).replace(['<', '>'], ""))
    }

    /// A WGSL function argument crosses a runtime boundary even if an
    /// expanded helper supplies a literal. Preserve order and evaluate once.
    fn operand(&mut self, arg: &Expr, index: usize, runtime: Option<u8>) -> String {
        let value = self.expr(arg);
        if !self.gl && runtime.map(usize::from) == Some(index) {
            self.runtime_helpers.insert(arg.ty.clone());
            format!("{}({value})", self.runtime_name(&arg.ty))
        } else {
            value
        }
    }

    /// GLSL ES and WGSL use the same shift tokens.
    fn shift_operator(op: Binary) -> &'static str {
        match op {
            Binary::ShiftLeft => "<<",
            Binary::ShiftRight => ">>",
            _ => unreachable!("shift operator"),
        }
    }
    /// Each component of the unsigned count receives the same low-bit mask.
    fn shift_mask(&self, count: &Ty) -> String {
        if count.lanes() == 1 {
            format!("{SHIFT_COUNT_MASK}u")
        } else {
            format!("{}({SHIFT_COUNT_MASK}u)", self.ty(count))
        }
    }
    /// Helper signatures have no entry-only WGSL attributes.
    fn function(&mut self, index: usize, selected: usize) {
        self.function = index;
        self.temp = 0;
        let f = &self.m.functions[index];
        self.aliases = vec![None; f.locals.len()];
        let params = f
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                format!(
                    "{}{}",
                    if !self.gl && index == selected {
                        self.attribute(&p.binding)
                    } else {
                        String::new()
                    },
                    self.decl(&p.ty, &format!("v{i}"))
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        if self.gl {
            self.line(format!("{} nc_f{index}({params}) {{", self.ty(&f.result.ty)));
        } else {
            let decoration = if index == selected {
                if f.stage == Some(GpuShaderStage::Vertex) { "@vertex " } else { "@fragment " }
            } else {
                ""
            };
            let result = if f.result.ty == Ty::Void {
                String::new()
            } else {
                format!(
                    " -> {}{}",
                    if index == selected {
                        self.attribute(&f.result.binding)
                    } else {
                        String::new()
                    },
                    self.ty(&f.result.ty)
                )
            };
            // The selected entry shares the generated function namespace with its helpers.
            self.line(format!("{decoration}fn nc_f{index}({params}){result} {{"));
        }
        self.statements(&f.body);
        self.line("}");
    }
    /// Structured statements retain lexical scopes and loop re-evaluation of lowered expressions.
    fn statements(&mut self, statements: &[Stmt]) {
        for statement in statements {
            match statement {
                Stmt::Borrow(i, expression) => {
                    if let Some(path) = self.read_path(expression, true) {
                        self.aliases[*i] = Some(path);
                    } else {
                        let value = self.expr(expression);
                        let decl = self.decl(&expression.ty, &format!("v{i}"));
                        self.line(if self.gl {
                            format!("{decl} = {value};")
                        } else {
                            format!("let {decl} = {value};")
                        });
                    }
                }
                Stmt::Let(i, value) => {
                    let local = &self.m.functions[self.function].locals[*i];
                    if !local.mutable
                        && let Some(expression) = value
                        && let Some(path) = self.read_path(expression, true)
                    {
                        if path.stable {
                            self.aliases[*i] = Some(path);
                            continue;
                        }
                        let value = self.read(path, &local.ty);
                        let decl = self.decl(&local.ty, &format!("v{i}"));
                        self.line(if self.gl {
                            format!("{decl} = {value};")
                        } else {
                            format!("let {decl} = {value};")
                        });
                        continue;
                    }
                    let value = if let Some(e) = value { self.expr(e) } else { self.zero(&local.ty) };
                    let decl = self.decl(&local.ty, &format!("v{i}"));
                    self.line(if self.gl {
                        format!("{decl} = {value};")
                    } else {
                        format!("{} {decl} = {value};", if local.mutable { "var" } else { "let" })
                    });
                }
                Stmt::Capture(i, expression) => {
                    let value = self.expr(expression);
                    self.immutable(&expression.ty, &format!("v{i}"), &value);
                }
                Stmt::Store(target, value) => {
                    let value = self.expr(value);
                    let path = self.read_path(target, false).expect("validated writable local path");
                    match path.bounds {
                        Bounds::Never => {}
                        Bounds::Always => self.line(format!("{} = {value};", path.value)),
                        Bounds::Dynamic(condition) => self.line(format!("if ({condition}) {{ {} = {value}; }}", path.value)),
                    }
                }
                Stmt::Return(value) => {
                    let value = value.as_ref().map(|e| self.expr(e));
                    self.line(format!("return{};", value.map_or(String::new(), |s| format!(" {s}"))));
                }
                Stmt::If(condition, yes, no) => {
                    let c = self.expr(condition);
                    self.line(format!("if ({c}) {{"));
                    self.statements(yes);
                    if !no.is_empty() {
                        self.line("} else {");
                        self.statements(no);
                    }
                    self.line("}");
                }
                Stmt::While(condition, body) => {
                    self.line(if self.gl { "while (true) {" } else { "loop {" });
                    let c = self.expr(condition);
                    self.line(format!("if (!({c})) {{ break; }}"));
                    self.statements(body);
                    self.line("}");
                }
                Stmt::Break => self.line("break;"),
                Stmt::Continue => self.line("continue;"),
            }
        }
    }
    /// Index guards use unsigned comparisons to reject negatives and oversized indices together.
    /// Store indices have already been captured in typed IR.
    fn index(&mut self, index: &Expr, count: u32, snapshot: bool) -> (String, Bounds) {
        if let Some(index) = access::constant_index(index) {
            return (format!("{index}u"), if index < count { Bounds::Always } else { Bounds::Never });
        }
        let value = self.expr(index);
        let value = if snapshot { self.snapshot(&index.ty, &value) } else { value };
        let cast = if self.gl { "uint" } else { "u32" };
        let bounds = Bounds::Dynamic(format!("{cast}({value}) < {count}u"));
        // WGSL validates folded subscripts even in a branch that cannot run.
        // Only the native operand is bounded. The original capture still decides
        // whether to load or store, so out-of-range accesses never hit an edge.
        let subscript = if self.gl {
            value
        } else {
            // All indexable IR shapes have at least one element.
            format!("min(u32({value}), {}u)", count - 1)
        };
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
    fn read_path(&mut self, expression: &Expr, snapshot_indices: bool) -> Option<ReadPath> {
        let path = access::path(expression)?;
        let (mut result, mut parent) = match path.root {
            access::Root::Local(i) => (
                self.aliases[i].clone().unwrap_or_else(|| ReadPath {
                    value: format!("v{i}"),
                    bounds: Bounds::Always,
                    stable: !self.m.functions[self.function].locals[i].mutable,
                }),
                &self.m.functions[self.function].locals[i].ty,
            ),
            access::Root::Uniform(i) => (
                ReadPath {
                    value: self.resource_name(i),
                    bounds: Bounds::Always,
                    stable: true,
                },
                &self.m.resources[i].ty,
            ),
        };
        for step in path.steps {
            match step {
                access::Step::Member { index, ty } => {
                    result.value = if matches!(parent, Ty::Struct(_)) {
                        format!("({}).m{index}", result.value)
                    } else {
                        format!("({}).{}", result.value, b"xyzw"[index as usize] as char)
                    };
                    parent = ty;
                }
                access::Step::Index { value, count, ty } => {
                    let (index, bounds) = self.index(value, count, snapshot_indices);
                    result.bounds = Self::and_bounds(result.bounds, bounds);
                    result.value = format!("({})[{index}]", result.value);
                    parent = ty;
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
    fn expr(&mut self, e: &Expr) -> String {
        if let Some(path) = self.read_path(e, true) {
            return self.read(path, &e.ty);
        }
        match &e.kind {
            ExprKind::Literal(l) => match l {
                Literal::Float(v) => {
                    let mut spelling = v.to_string();
                    if !spelling.contains(['.', 'e', 'E']) {
                        spelling.push_str(".0");
                    }
                    // An unsuffixed WGSL literal would reintroduce an abstract type after IR resolution.
                    if !self.gl {
                        spelling.push('f');
                    }
                    spelling
                }
                Literal::Sint(v) if self.gl => v.to_string(),
                // WGSL parses the sign separately, so the positive magnitude of MIN cannot have an `i` suffix.
                Literal::Sint(i32::MIN) => "i32(-2147483648)".into(),
                Literal::Sint(v) => format!("{v}i"),
                Literal::Uint(v) => format!("{v}u"),
                Literal::Bool(v) => v.to_string(),
            },
            ExprKind::Local(i) => format!("v{i}"),
            ExprKind::Resource(i) => self.resource_name(*i),
            ExprKind::Field(base, i) => format!("({}).m{i}", self.expr(base)),
            ExprKind::Swizzle(base, lanes) => format!("({}).{}", self.expr(base), Self::swizzle(lanes)),
            ExprKind::Index(base, index, count) => {
                let base_value = self.expr(base);
                // A computed base may be expensive (including a helper call).
                // Evaluate it once, before index calls and the bounds branch.
                let base_value = self.snapshot(&base.ty, &base_value);
                let (index, bounds) = self.index(index, *count, true);
                self.read(
                    ReadPath {
                        value: format!("({base_value})[{index}]"),
                        bounds,
                        stable: true,
                    },
                    &e.ty,
                )
            }
            ExprKind::Unary(Unary::Not, a) if self.gl && a.ty.lanes() > 1 => format!("not({})", self.expr(a)),
            ExprKind::Unary(op, a) => format!(
                "({}{})",
                match op {
                    Unary::Negate => "- ", // Keep a signed literal from forming `--`.
                    Unary::Not => "!",
                    Unary::Complement => "~",
                },
                self.expr(a)
            ),
            ExprKind::Binary(op, left, right) if matches!(op, Binary::And | Binary::Or) => {
                let first = self.expr(left);
                let result = self.temporary(&e.ty, Some(&first));
                let condition = if *op == Binary::And { result.clone() } else { format!("!{result}") };
                self.line(format!("if ({condition}) {{"));
                let second = self.expr(right);
                self.line(format!("{result} = {second};"));
                self.line("}");
                result
            }
            ExprKind::Binary(op @ (Binary::ShiftLeft | Binary::ShiftRight), value, count) => {
                let left = self.expr(value);
                let right = self.expr(count);
                if self.gl {
                    let operator = Self::shift_operator(*op);
                    let mask = self.shift_mask(&count.ty);
                    format!("({left} {operator} ({right} & {mask}))")
                } else {
                    // WGSL function parameters are runtime expressions even for constant arguments.
                    // This permits defined bit discard without adding caller temporaries or moving operands.
                    let name = self.shift_name(*op, &value.ty);
                    self.shift_helpers.insert((*op, value.ty.clone()));
                    format!("{name}({left}, {right})")
                }
            }
            ExprKind::Binary(op, a, b) => {
                let mut left = self.operand(a, 0, e.runtime_operand);
                let mut right = self.operand(b, 1, e.runtime_operand);
                if self.gl && *op == Binary::Remainder && a.ty.scalar() == Some(Scalar::Float) {
                    // GLSL ES lacks floating remainder. Its expansion reuses both
                    // operands, so helper/texture expressions must be captured once.
                    left = self.snapshot(&a.ty, &left);
                    right = self.snapshot(&b.ty, &right);
                }
                if !self.gl
                    && *op == Binary::Divide
                    && let Ty::Matrix(columns, _) = e.ty
                {
                    // WGSL divides vectors by scalars, but has no matrix division.
                    // Capture operands once and rebuild the result by columns.
                    let left = self.snapshot(&a.ty, &left);
                    let right = self.snapshot(&b.ty, &right);
                    let columns = (0..columns).map(|i| format!("{left}[{i}] / {right}")).collect::<Vec<_>>();
                    return format!("{}({})", self.ty(&e.ty), columns.join(", "));
                }
                if matches!(a.ty, Ty::Scalar(_)) && b.ty.lanes() > 1 {
                    left = format!("{}({left})", self.ty(&b.ty));
                }
                if matches!(b.ty, Ty::Scalar(_)) && a.ty.lanes() > 1 {
                    right = format!("{}({right})", self.ty(&a.ty));
                }
                if *op == Binary::Remainder && e.ty.scalar() == Some(Scalar::Sint) {
                    self.signed_remainder(&e.ty, &left, &right)
                } else if self.gl && matches!(e.ty, Ty::Vector(Scalar::Bool, _)) {
                    format!(
                        "{}({left}, {right})",
                        match op {
                            Binary::Equal => "equal",
                            Binary::NotEqual => "notEqual",
                            Binary::Less => "lessThan",
                            Binary::LessEqual => "lessThanEqual",
                            Binary::Greater => "greaterThan",
                            Binary::GreaterEqual => "greaterThanEqual",
                            _ => unreachable!(),
                        }
                    )
                } else if self.gl && *op == Binary::Remainder && a.ty.scalar() == Some(Scalar::Float) {
                    format!("({left} - {right} * trunc({left} / {right}))")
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
            ExprKind::Construct(args) => {
                let args = args
                    .iter()
                    .enumerate()
                    .map(|(i, arg)| self.operand(arg, i, e.runtime_operand))
                    .collect::<Vec<_>>();
                format!("{}({})", self.ty(&e.ty), args.join(", "))
            }
            ExprKind::Call(i, args) => {
                let args = args.iter().map(|e| self.expr(e)).collect::<Vec<_>>();
                format!("nc_f{i}({})", args.join(", "))
            }
            ExprKind::Builtin(op, args) => self.intrinsic(*op, args, &e.ty, e.runtime_operand),
        }
    }
    /// Image operations use explicit mip zero and correct paired resource names.
    fn intrinsic(&mut self, op: Builtin, args: &[Expr], ty: &Ty, runtime: Option<u8>) -> String {
        use Builtin::*;
        let mut a = args.iter().enumerate().map(|(i, arg)| self.operand(arg, i, runtime)).collect::<Vec<_>>();
        if matches!(op, Sample | SampleLevel | Load | Dimensions) {
            let i = match args[0].kind {
                ExprKind::Resource(i) => i,
                _ => unreachable!(),
            };
            let image = a.remove(0);
            match op {
                Sample => {
                    return if self.gl {
                        format!("texture({image}, {})", a[0])
                    } else {
                        format!("textureSample({image}, nc_sampler{i}, {})", a[0])
                    };
                }
                SampleLevel => {
                    return if self.gl {
                        format!("textureLod({image}, {}, 0.0)", a[0])
                    } else {
                        format!("textureSampleLevel({image}, nc_sampler{i}, {}, 0.0)", a[0])
                    };
                }
                Dimensions => {
                    return if self.gl {
                        format!("uvec2(textureSize({image}, 0))")
                    } else {
                        format!("textureDimensions({image}, 0)")
                    };
                }
                Load => {
                    let coordinate = self.snapshot(&args[1].ty, &a[0]);
                    let result = self.temporary(ty, None);
                    let all = if self.gl {
                        format!("all(lessThan(uvec2({coordinate}), uvec2(textureSize({image}, 0))))")
                    } else {
                        format!("all(vec2<u32>({coordinate}) < textureDimensions({image}, 0))")
                    };
                    let load = if self.gl {
                        format!("texelFetch({image}, ivec2({coordinate}), 0)")
                    } else {
                        format!("textureLoad({image}, vec2<i32>({coordinate}), 0)")
                    };
                    self.line(format!("if ({all}) {{ {result} = {load}; }}"));
                    return result;
                }
                _ => unreachable!(),
            }
        }
        if op == Select {
            if !self.gl {
                return format!("select({}, {}, {})", a[0], a[1], a[2]);
            }
            // GLSL ternaries cover float, integer, and boolean selections. Materialize
            // each argument first to preserve eager evaluation and derivative uniformity.
            for (value, argument) in a.iter_mut().zip(args) {
                *value = self.snapshot(&argument.ty, value);
            }
            if args[2].ty.lanes() == 1 {
                return format!("({} ? {} : {})", a[2], a[1], a[0]);
            }
            let lanes = (0..ty.lanes())
                .map(|i| {
                    let lane = b"xyzw"[i as usize] as char;
                    format!("({}.{lane} ? {}.{lane} : {}.{lane})", a[2], a[1], a[0])
                })
                .collect::<Vec<_>>();
            return format!("{}({})", self.ty(ty), lanes.join(", "));
        }
        let name = match op {
            Abs => "abs",
            Min => "min",
            Max => "max",
            Clamp => "clamp",
            Floor => "floor",
            Ceil => "ceil",
            Fract => "fract",
            Round => {
                if self.gl {
                    "roundEven"
                } else {
                    "round"
                }
            }
            Trunc => "trunc",
            Sqrt => "sqrt",
            InverseSqrt => {
                if self.gl {
                    "inversesqrt"
                } else {
                    "inverseSqrt"
                }
            }
            Sin => "sin",
            Cos => "cos",
            Tan => "tan",
            Asin => "asin",
            Acos => "acos",
            Atan => "atan",
            Atan2 => {
                if self.gl {
                    "atan"
                } else {
                    "atan2"
                }
            }
            Exp => "exp",
            Exp2 => "exp2",
            Log => "log",
            Log2 => "log2",
            Pow => "pow",
            Dot => "dot",
            Cross => "cross",
            Normalize => "normalize",
            Length => "length",
            Distance => "distance",
            Reflect => "reflect",
            Mix => "mix",
            Dpdx => {
                if self.gl {
                    "dFdx"
                } else {
                    "dpdx"
                }
            }
            Dpdy => {
                if self.gl {
                    "dFdy"
                } else {
                    "dpdy"
                }
            }
            Fwidth => "fwidth",
            All => "all",
            Any => "any",
            _ => unreachable!(),
        };
        format!("{name}({})", a.join(", "))
    }
    /// Recursively flattens structures to bound IO leaves, retaining their member path.
    fn leaves(&self, field: &Field, path: String, out: &mut Vec<(Field, String)>) {
        if field.binding.is_some() {
            out.push((field.clone(), path));
        } else if let Ty::Struct(i) = field.ty {
            for (j, f) in self.m.structures[i].fields.iter().enumerate() {
                self.leaves(f, format!("{path}.m{j}"), out);
            }
        }
    }
    /// All ES300 locations use stage-independent varying names for native linker agreement.
    fn interface_declarations(&mut self, index: usize) {
        let f = &self.m.functions[index];
        let stage = f.stage.unwrap();
        for input in [true, false] {
            let mut leaves = Vec::new();
            let fields = if input { f.params.as_slice() } else { std::slice::from_ref(&f.result) };
            for field in fields {
                self.leaves(field, String::new(), &mut leaves);
            }
            for (field, _) in leaves {
                if let Some(Binding::Location(value)) = field.binding {
                    let n = value.location;
                    let vertex_input = stage == GpuShaderStage::Vertex && input;
                    let fragment_output = stage == GpuShaderStage::Fragment && !input;
                    let name = if vertex_input {
                        format!("nc_attribute{n}")
                    } else if fragment_output {
                        format!("nc_color{n}")
                    } else {
                        format!("nc_varying{n}")
                    };
                    let location = if vertex_input || fragment_output {
                        format!("layout(location={n}) ")
                    } else {
                        String::new()
                    };
                    let interpolation = if vertex_input || fragment_output {
                        ""
                    } else if value.qualifier == ShaderQualifier::Flat {
                        "flat "
                    } else if value.qualifier == ShaderQualifier::PerspectiveCentroid {
                        "centroid "
                    } else {
                        ""
                    };
                    self.line(format!(
                        "{location}{interpolation}{} {};",
                        if input { "in" } else { "out" },
                        self.decl(&field.ty, &name)
                    ));
                }
            }
        }
    }
    /// Converts builtin names without depending on textual epilogue substitutions.
    fn native_io(&self, binding: &Binding, stage: GpuShaderStage, input: bool) -> String {
        match binding {
            Binding::Builtin(b) => match b {
                BuiltinIo::Position => if input { "gl_FragCoord" } else { "gl_Position" }.into(),
                BuiltinIo::VertexIndex => "uint(gl_VertexID)".into(),
                BuiltinIo::InstanceIndex => "uint(gl_InstanceID)".into(),
                BuiltinIo::FrontFacing => "gl_FrontFacing".into(),
            },
            Binding::Location(value) => {
                let n = value.location;
                if stage == GpuShaderStage::Vertex && input {
                    format!("nc_attribute{n}")
                } else if stage == GpuShaderStage::Fragment && !input {
                    format!("nc_color{n}")
                } else {
                    format!("nc_varying{n}")
                }
            }
        }
    }
    /// Standard main assembles arguments, calls the selected function, and converts clip space once.
    fn wrapper(&mut self, index: usize) {
        let f = &self.m.functions[index];
        let stage = f.stage.unwrap();
        self.line("void main() {");
        for (i, param) in f.params.iter().enumerate() {
            let name = format!("nc_arg{i}");
            self.line(format!("{} = {};", self.decl(&param.ty, &name), self.zero(&param.ty)));
            let mut leaves = Vec::new();
            self.leaves(param, name, &mut leaves);
            for (leaf, path) in leaves {
                self.line(format!("{path} = {};", self.native_io(leaf.binding.as_ref().unwrap(), stage, true)));
            }
        }
        self.line(format!(
            "{} nc_result = nc_f{index}({});",
            self.ty(&f.result.ty),
            (0..f.params.len()).map(|i| format!("nc_arg{i}")).collect::<Vec<_>>().join(", ")
        ));
        let mut leaves = Vec::new();
        self.leaves(&f.result, "nc_result".into(), &mut leaves);
        for (leaf, path) in leaves {
            self.line(format!("{} = {path};", self.native_io(leaf.binding.as_ref().unwrap(), stage, false)));
        }
        if stage == GpuShaderStage::Vertex {
            self.line("gl_Position.y = -gl_Position.y;\ngl_Position.z = 2.0 * gl_Position.z - gl_Position.w;");
        }
        self.line("}");
    }
}
