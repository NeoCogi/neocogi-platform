//! Resolve source declarations and build one typed generation in source order.
//! Validation finishes for every declaration before optimization or selection.
use super::ir::*;
use super::decimal::decimal;
use super::{
    arena, CompileError, Diagnostic,
    arithmetic::{self, Facts, UNKNOWN},
    syntax::{Node, Value, SUBSCRIPT},
};
use neocogi_platform_contracts::render::{
    shader::{ast::ProgramTables, ir::*},
    shader::{IoLocation, IoShape, ShaderScalar, ShaderQualifier},
};

/// Reject nonportable or colliding source names before backend-specific escaping.
fn name(node: &Node<'_>) -> Result<String, Diagnostic> {
    let value = node.atom()?;
    if value.len() > 128
        || value.is_empty()
        || !(value.as_bytes()[0].is_ascii_alphabetic() || value.starts_with('_'))
        || !value.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return Err(node.error("identifier must start with a letter or underscore and contain at most 128 ASCII letters, digits, or underscores"));
    }
    Ok(value.into())
}
/// Exact arity diagnostics name the syntax form at fault.
fn arity(node: &Node<'_>, values: &[Node<'_>], n: usize) -> Result<(), Diagnostic> {
    if values.len() != n {
        Err(node.error(format!("expected {n} elements, found {}", values.len())))
    } else {
        Ok(())
    }
}
/// Type names have explicit scalar families, with short floating-point vector/matrix spellings.
pub(crate) fn type_name(value: &str) -> Option<Ty> {
    use Scalar::*;
    Some(match value {
        "f32" => Ty::Scalar(Float),
        "i32" => Ty::Scalar(Sint),
        "u32" => Ty::Scalar(Uint),
        "bool" => Ty::Scalar(Bool),
        "void" => Ty::Void,
        _ => {
            let (family, tail) = if let Some(t) = value.strip_prefix("uvec") {
                (Uint, t)
            } else if let Some(t) = value.strip_prefix("ivec") {
                (Sint, t)
            } else if let Some(t) = value.strip_prefix("bvec") {
                (Bool, t)
            } else if let Some(t) = value.strip_prefix("vec") {
                (Float, t)
            } else {
                let t = value.strip_prefix("mat")?;
                let (c, r) = t.split_once('x').unwrap_or((t, t));
                let (c, r): (u8, u8) = (c.parse().ok()?, r.parse().ok()?);
                return ((2..=4).contains(&c) && (2..=4).contains(&r)).then_some(Ty::Matrix(c, r));
            };
            let n = tail.parse::<u8>().ok()?;
            if !(2..=4).contains(&n) {
                return None;
            }
            Ty::Vector(family, n)
        }
    })
}
impl Module {
    /// A value read as an atom must be distinguishable from a literal
    /// and from the type in a three-element zero-initialized declaration.
    fn check_value_name(&self, node: &Node<'_>) -> Result<(), Diagnostic> {
        let id = node.atom()?;
        if matches!(id, "true" | "false") || type_name(id).is_some() || self.structures.iter().any(|s| s.name == id) {
            return Err(node.error("reserved value name"));
        }
        Ok(())
    }

    /// Resolves a type, with bounded fixed-size arrays and no recursive structures.
    pub fn ty(&self, node: &Node<'_>) -> Result<Ty, Diagnostic> {
        if let Value::Atom(value) = &node.value {
            let value = value.as_ref();
            if let Some(ty) = type_name(value) {
                return Ok(ty);
            }
            return self
                .structures
                .iter()
                .position(|s| s.name == value)
                .map(Ty::Struct)
                .ok_or_else(|| node.error(format!("unknown type '{value:.80}'")));
        }
        let list = node.list()?;
        if list.first().and_then(|n| n.atom().ok()) != Some("array") {
            return Err(node.error("expected a type or (array TYPE COUNT)"));
        }
        arity(node, list, 3)?;
        let count = list[2].number()?;
        let base = self.ty(&list[1])?;
        if matches!(base, Ty::Array(..)) {
            return Err(node.error("GLSL ES 3.00 does not support arrays of arrays; use a structure element"));
        }
        if count == 0 || count > 4096 || base == Ty::Void {
            return Err(node.error("array length must be 1..4096 and element type must be a value"));
        }
        let ty = Ty::Array(Box::new(base), count);
        if self.layout(&ty).1 > 65536 {
            return Err(node.error("value type exceeds 64 KiB limit"));
        }
        Ok(ty)
    }
    /// Natural WGSL alignment and byte size. Portable uniforms additionally check std140 strides.
    pub fn layout(&self, ty: &Ty) -> (u32, u32) {
        let round = |n: u32, a: u32| n.div_ceil(a) * a;
        match ty {
            Ty::Scalar(_) => (4, 4),
            Ty::Vector(_, n) => (if *n == 2 { 8 } else { 16 }, u32::from(*n) * 4),
            Ty::Matrix(c, r) => {
                let (a, s) = self.layout(&Ty::Vector(Scalar::Float, *r));
                (a, u32::from(*c) * round(s, a))
            }
            Ty::Array(t, n) => {
                let (a, s) = self.layout(t);
                (a, round(s, a).saturating_mul(*n))
            }
            Ty::Struct(i) => {
                let (mut a, mut s) = (1, 0);
                for f in &self.structures[*i].fields {
                    let (fa, fs) = self.layout(&f.ty);
                    a = a.max(fa);
                    s = round(s, fa).saturating_add(fs);
                }
                (a, round(s, a))
            }
            Ty::Void | Ty::Texture(_) => (1, 0),
        }
    }
    /// Member byte offsets are derived from the same layout used for reflection and SPIR-V.
    pub fn offsets(&self, index: usize) -> Vec<u32> {
        let mut offset = 0u32;
        self.structures[index]
            .fields
            .iter()
            .map(|field| {
                let (a, s) = self.layout(&field.ty);
                offset = offset.div_ceil(a) * a;
                let result = offset;
                offset += s;
                result
            })
            .collect()
    }
    /// Validates identical WGSL/std140 member offsets and matrix/array strides recursively.
    fn uniform_type(&self, ty: &Ty, root: bool) -> bool {
        match ty {
            Ty::Scalar(s) | Ty::Vector(s, _) => *s != Scalar::Bool,
            Ty::Matrix(_, r) => *r >= 3,
            Ty::Array(base, _) => {
                let (a, s) = self.layout(base);
                self.uniform_type(base, false) && (s.div_ceil(a) * a).is_multiple_of(16)
            }
            Ty::Struct(i) => {
                let fields = &self.structures[*i].fields;
                let mut end = 0u32;
                for (field, offset) in fields.iter().zip(self.offsets(*i)) {
                    if !self.uniform_type(&field.ty, false) || field.binding.is_some() {
                        return false;
                    }
                    let (a, s) = self.layout(&field.ty);
                    let a = if matches!(field.ty, Ty::Array(..) | Ty::Struct(..)) { a.max(16) } else { a };
                    end = end.div_ceil(a) * a;
                    if offset != end {
                        return false;
                    }
                    end += s;
                    if matches!(field.ty, Ty::Struct(..)) {
                        end = end.div_ceil(16) * 16;
                    }
                }
                root || self.layout(ty).1.is_multiple_of(16)
            }
            _ => false,
        }
    }
    /// Parses declarations and validates all functions, including inactive entries/helpers.
    pub(super) fn validate(root: &Node<'_>) -> Result<Checked, CheckError> {
        let mut module = Self::default();

        let mut bodies = Vec::new();
        let limits = crate::render::shader::BindingLimits::profile(cfg!(feature = "extended-rendering"));
        let mut slots = [[0u16; 2]; 2];
        for node in &root.list()?[1..] {
            let values = node.list()?;
            if values.len() < 2 {
                return Err(node.error("incomplete declaration").into());
            }
            let kind = values[0].atom()?;
            let id = name(&values[1])?;
            if module.structures.iter().any(|s| s.name == id)
                || module.resources.iter().any(|r| r.name == id)
                || module.functions.iter().any(|f| f.name == id)
                || type_name(&id).is_some()
                || builtin(&id).is_some()
            {
                return Err(values[1].error("duplicate or reserved declaration name").into());
            }
            match kind {
                "struct" => {
                    // Otherwise (var copied true) would resolve the type
                    // ahead of the boolean initializer.
                    if matches!(id.as_str(), "true" | "false") || (cfg!(feature = "extended-rendering") && id == "texture") {
                        return Err(values[1].error("reserved value name").into());
                    }
                    if values.len() < 3 || values.len() > 66 {
                        return Err(node.error("structures require 1..64 fields").into());
                    }
                    let mut fields = Vec::new();
                    for field in &values[2..] {
                        let v = field.list()?;
                        if v.len() < 2 {
                            return Err(field.error("expected (FIELD TYPE [BINDING])").into());
                        }
                        let f = module.field(field, &v[0], &v[1], &v[2..])?;
                        if f.ty == Ty::Void || fields.iter().any(|old: &Field| old.name == f.name) {
                            return Err(field.error("duplicate field or void member").into());
                        }
                        if fields.iter().any(|old| match (&old.binding, &f.binding) {
                            (Some(Binding::Location(a)), Some(Binding::Location(b))) => {
                                a.location < b.location + b.count() && b.location < a.location + a.count()
                            }
                            (Some(Binding::Builtin(a)), Some(Binding::Builtin(b))) => a == b,
                            _ => false,
                        }) {
                            return Err(field.error("duplicate structure IO binding").into());
                        }
                        fields.push(f);
                    }
                    module.structures.push(Structure { name: id, fields });
                    if module.layout(&Ty::Struct(module.structures.len() - 1)).1 > 65536 {
                        return Err(node.error("structure exceeds 64 KiB value limit").into());
                    }
                }
                "uniform" | "texture" => {
                    module.check_value_name(&values[1])?;
                    let uniform = kind == "uniform";
                    let count = if cfg!(feature = "extended-rendering") && !uniform && values.len() == 5 {
                        values[4].number()?
                    } else {
                        arity(node, values, if uniform { 5 } else { 4 })?;
                        1
                    };
                    let ty = if uniform { module.ty(&values[2])? } else { Ty::Texture(count) };
                    let stage = parse_stage(&values[if uniform { 3 } else { 2 }])?;
                    let slot = values[if uniform { 4 } else { 3 }].number()?;
                    let mask = &mut slots[usize::from(stage == GpuShaderStage::Vertex)][usize::from(uniform)];
                    let limit = if uniform { limits.uniforms } else { limits.textures };
                    let bits =
                        crate::render::shader::BindingLimits::mask(slot, count, limit).ok_or_else(|| node.error("binding range outside the stage limit"))?;
                    if *mask & bits != 0 {
                        return Err(node.error("duplicate resource binding or slot outside the stage limit").into());
                    }
                    *mask |= bits;
                    if uniform && (!matches!(ty, Ty::Struct(_)) || !module.uniform_type(&ty, true) || module.layout(&ty).1 > 16384) {
                        return Err(node
                            .error("uniform requires a named structure with portable std140 layout and at most 16 KiB")
                            .into());
                    }
                    module.resources.push(Resource {
                        name: id,
                        ty,
                        stage,
                        slot,
                        offset: node.offset,
                    });
                }
                "fn" | "vertex" | "fragment" => {
                    if values.len() < 5 {
                        return Err(node.error("expected (fn NAME (PARAMETERS) (returns TYPE [BINDING]) BODY...)").into());
                    }
                    let mut params = Vec::new();
                    for parameter in values[2].list()? {
                        let p = parameter.list()?;
                        if p.len() < 2 {
                            return Err(parameter.error("expected (PARAMETER TYPE [BINDING])").into());
                        }
                        let field = if cfg!(feature = "extended-rendering") && p[1].atom().ok() == Some("texture") {
                            // A helper takes one statically resolved element. The length
                            // on a resource occurrence belongs to its declaration.
                            if kind != "fn" || p.len() != 2 {
                                return Err(parameter.error("a texture parameter must be an unbound helper input").into());
                            }
                            Field {
                                name: name(&p[0])?,
                                ty: Ty::Texture(1),
                                binding: None,
                                offset: parameter.offset,
                            }
                        } else {
                            module.field(parameter, &p[0], &p[1], &p[2..])?
                        };
                        if field.ty == Ty::Void || params.iter().any(|f: &Field| f.name == field.name) {
                            return Err(parameter.error("duplicate or void parameter").into());
                        }
                        params.push(field);
                    }
                    if params.len() > 16 {
                        return Err(node.error("function parameter limit is sixteen").into());
                    }
                    let result = values[3].list()?;
                    if result.len() < 2 || result[0].atom()? != "returns" {
                        return Err(values[3].error("expected (returns TYPE [BINDING])").into());
                    }
                    let result = module.field(&values[3], &result[0], &result[1], &result[2..])?;
                    let stage = if kind == "fn" { None } else { Some(parse_stage(&values[0])?) };
                    if stage.is_none() && (result.binding.is_some() || params.iter().any(|field| field.binding.is_some())) {
                        return Err(node.error("helper signatures cannot declare graphics IO bindings").into());
                    }
                    module.functions.push(Function {
                        name: id,
                        params,
                        result,
                        stage,
                        resources: Declarations::default(),
                        calls: Declarations::default(),
                        fragment_only: false,
                        offset: node.offset,
                    });
                    bodies.push((values[2].list()?, &values[4..]));
                }
                _ => return Err(values[0].error(format!("unsupported declaration '{kind:.80}'")).into()),
            }
            if module.structures.len() + module.resources.len() + module.functions.len() > MAX_DECLARATIONS {
                return Err(node.error("module declaration limit is 256").into());
            }
        }
        let mut arena = arena::Builder::all(&module)?;
        let mut metadata = Vec::new();
        arena::reserve(&mut metadata, bodies.len())?;
        for (i, (parameters, body)) in bodies.into_iter().enumerate() {
            // Later structures also reserve names, without permitting forward type references.
            for parameter in parameters {
                module.check_value_name(&parameter.list()?[0])?;
            }
            let start = arena.start()?;
            let mut checker = Checker::new(&module, i, &mut arena, start.base);
            #[cfg(feature = "shader-python")]
            let (statements, returned) = checker.function_body(body)?;
            #[cfg(not(feature = "shader-python"))]
            let (statements, returned) = checker.block(body)?;
            if module.functions[i].result.ty != Ty::Void && !returned {
                return Err(Diagnostic {
                    offset: module.functions[i].offset,
                    message: "not every function path returns a value".into(),
                }
                .into());
            }
            let Checker {
                locals, resources, calls, fragment_only, ..
            } = checker;
            let body = arena.statements(statements)?;
            arena.finish(i, &module.functions[i], &locals, start, body)?;
            metadata.push((resources, calls, fragment_only));
        }
        // Release the interner and the immutable signature borrow before
        // propagating transitive effects through the completed call graph.
        let rows = arena.into_rows();
        for (f, (resources, calls, fragment_only)) in module.functions.iter_mut().zip(metadata) {
            f.resources = resources;
            f.calls = calls;
            f.fragment_only = fragment_only;
        }
        // A bounded DFS rejects recursion and propagates resource/effect metadata once.
        let mut state = vec![0; module.functions.len()];
        for i in 0..module.functions.len() {
            module.resolve_calls(i, &mut state)?;
        }
        for (function, row) in module.functions.iter().zip(&rows.functions) {
            if !uniform_control(&module, &rows, row.body, false).0 {
                return Err(Diagnostic {
                    offset: function.offset,
                    message: "derivatives and implicit samples require unconditional control flow; use sample-level in conditional code".into(),
                }
                .into());
            }
            if let Some(stage) = function.stage {
                module.interface(function, stage)?;
                if function.fragment_only && stage != GpuShaderStage::Fragment {
                    return Err(Diagnostic {
                        offset: function.offset,
                        message: "derivatives and implicit texture sampling require fragment stage".into(),
                    }
                    .into());
                }
                for resource in function.resources.indices() {
                    let r = &module.resources[resource];
                    if r.stage != stage {
                        return Err(Diagnostic {
                            offset: r.offset,
                            message: "entry uses a resource from another stage".into(),
                        }
                        .into());
                    }
                }
            }
        }
        Ok(Checked { module, rows })
    }
    /// Resolves field attributes in one place for members, parameters, and results.
    fn field(&self, node: &Node<'_>, id: &Node<'_>, ty: &Node<'_>, attrs: &[Node<'_>]) -> Result<Field, Diagnostic> {
        use ShaderQualifier as Q;
        let mut location = None;
        let mut builtin = None;
        let mut qualifier = None;
        let ty = self.ty(ty)?;
        for attr in attrs {
            let a = attr.list()?;
            if a.is_empty() {
                return Err(attr.error("empty binding attribute"));
            }
            match a[0].atom()? {
                "location" => {
                    arity(attr, a, 2)?;
                    if location.is_some() || builtin.is_some() {
                        return Err(attr.error("duplicate IO binding"));
                    }
                    location = Some(a[1].number()?);
                }
                "builtin" => {
                    arity(attr, a, 2)?;
                    if location.is_some() || builtin.is_some() {
                        return Err(attr.error("duplicate IO binding"));
                    }
                    builtin = Some(match a[1].atom()? {
                        "position" => BuiltinIo::Position,
                        "vertex_index" => BuiltinIo::VertexIndex,
                        "instance_index" => BuiltinIo::InstanceIndex,
                        "front_facing" => BuiltinIo::FrontFacing,
                        _ => return Err(a[1].error("unsupported builtin")),
                    });
                }
                "interpolate" => {
                    if qualifier.is_some() {
                        return Err(attr.error("duplicate interpolation attribute"));
                    }
                    if !(2..=3).contains(&a.len()) {
                        return Err(attr.error("expected (interpolate MODE [SAMPLING])"));
                    }
                    qualifier = Some(match (a[1].atom()?, a.get(2).map(Node::atom).transpose()?) {
                        ("flat", None) => Q::Flat,
                        ("perspective", None | Some("center")) => Q::PerspectiveCenter,
                        ("perspective", Some("centroid")) => Q::PerspectiveCentroid,
                        _ => return Err(attr.error("unsupported interpolation or sampling")),
                    });
                }
                _ => return Err(attr.error("unknown IO attribute")),
            }
        }
        let binding = if let Some(location) = location {
            let value = ty
                .location(location, qualifier)
                .ok_or_else(|| node.error("unsupported graphics location type"))?;
            if !value.is_valid() || (!cfg!(feature = "extended-rendering") && location >= 16) {
                return Err(node.error("invalid location or integer interpolation"));
            }
            Some(Binding::Location(value))
        } else {
            if qualifier.is_some() {
                return Err(node.error("interpolation requires a location binding"));
            }
            if let Some(builtin) = builtin {
                let expected = match builtin {
                    BuiltinIo::Position => Ty::Vector(Scalar::Float, 4),
                    BuiltinIo::VertexIndex | BuiltinIo::InstanceIndex => Ty::Scalar(Scalar::Uint),
                    BuiltinIo::FrontFacing => Ty::Scalar(Scalar::Bool),
                };
                if ty != expected {
                    return Err(node.error("builtin has an invalid type"));
                }
            }
            builtin.map(Binding::Builtin)
        };
        Ok(Field {
            name: name(id)?,
            ty,
            binding,
            offset: node.offset,
        })
    }
    /// Recursion is forbidden; a callee's entry decoration is never callable.
    fn resolve_calls(&mut self, i: usize, state: &mut [u8]) -> Result<(), Diagnostic> {
        if state[i] == 2 {
            return Ok(());
        }
        if state[i] == 1 {
            return Err(Diagnostic {
                offset: self.functions[i].offset,
                message: "recursive function calls are unsupported".into(),
            });
        }
        state[i] = 1;
        for c in self.functions[i].calls.indices() {
            if self.functions[c].stage.is_some() {
                return Err(Diagnostic {
                    offset: self.functions[i].offset,
                    message: "entry points cannot be called as helpers".into(),
                });
            }
            self.resolve_calls(c, state)?;
            let resources = self.functions[c].resources;
            let fragment_only = self.functions[c].fragment_only;
            self.functions[i].resources.include(resources);
            self.functions[i].fragment_only |= fragment_only;
        }
        state[i] = 2;
        Ok(())
    }
    /// Validate every declaration without allocating or sorting a reflection
    /// table. Only the selected program needs individual location records.
    fn io(&self, fields: &[Field], stage: GpuShaderStage, input: bool) -> Result<bool, Diagnostic> {
        let mut locations = 0u64;
        let mut color = false;
        let mut builtins = [false; 4];
        let mut position = false;
        let mut pending: Vec<_> = fields.iter().collect();
        while let Some(field) = pending.pop() {
            let error = |m: &str| Diagnostic { offset: field.offset, message: m.into() };
            match &field.binding {
                Some(Binding::Location(value)) => {
                    if cfg!(feature = "extended-rendering") && value.location + value.count() > IoLocation::limit(stage, input) {
                        return Err(error("location exceeds stage limit"));
                    }
                    let mask = value.mask().ok_or_else(|| error("invalid location"))?;
                    if locations & mask != 0 {
                        return Err(error("duplicate entry location"));
                    }
                    locations |= mask;
                    color |= value.shape
                        == IoShape {
                            kind: ShaderScalar::Float32,
                            components: 4,
                        };
                }
                Some(Binding::Builtin(b)) => {
                    if std::mem::replace(&mut builtins[*b as usize], true) {
                        return Err(error("duplicate builtin"));
                    }
                    let valid = match b {
                        BuiltinIo::Position => {
                            position = true;
                            (stage == GpuShaderStage::Vertex && !input) || (stage == GpuShaderStage::Fragment && input)
                        }
                        BuiltinIo::VertexIndex | BuiltinIo::InstanceIndex => stage == GpuShaderStage::Vertex && input,
                        BuiltinIo::FrontFacing => stage == GpuShaderStage::Fragment && input,
                    };
                    if !valid {
                        return Err(error("builtin has an invalid stage or direction"));
                    }
                }
                None => match field.ty {
                    Ty::Struct(i) => {
                        let members = &self.structures[i].fields;
                        if members.iter().any(|member| member.binding.is_none()) {
                            return Err(error(
                                "entry IO structure members require direct location or builtin bindings; nested IO structures are unsupported",
                            ));
                        }
                        pending.extend(members.iter());
                    }
                    Ty::Void if !input => {}
                    _ => return Err(error("graphics IO requires explicit locations or builtins")),
                },
            }
        }
        Ok(input
            || if stage == GpuShaderStage::Vertex {
                position
            } else {
                locations == 1 && color && !position
            })
    }

    /// Require vertex position or the complete single-color fragment result.
    fn interface(&self, f: &Function, stage: GpuShaderStage) -> Result<(), Diagnostic> {
        self.io(&f.params, stage, true)?;
        if !self.io(std::slice::from_ref(&f.result), stage, false)? {
            return Err(Diagnostic {
                offset: f.offset,
                message: "vertex requires position; fragment requires exactly one vec4 color at location zero".into(),
            });
        }
        Ok(())
    }
}
/// Only graphics stages are admitted, with no compute/workgroup side channel.
fn parse_stage(node: &Node<'_>) -> Result<GpuShaderStage, Diagnostic> {
    match node.atom()? {
        "vertex" => Ok(GpuShaderStage::Vertex),
        "fragment" => Ok(GpuShaderStage::Fragment),
        _ => Err(node.error("stage must be vertex or fragment")),
    }
}

/// Preserve source diagnostics for derivatives and implicit samples. Check
/// only after resolving forward calls, including helpers that will be inlined.
/// The syntax depth bound applies to this original, unexpanded generation.
fn uniform_control(m: &Module, t: &ProgramTables, body: StatementSpan, mut conditional: bool) -> (bool, bool) {
    use ProgramStatement::*;
    let mut exits = false;
    for &stmt in t.block(body) {
        let valid = |id| uniform_expression(m, t, id, conditional);
        let ok = match stmt {
            Let { initializer, .. } => Option::<ExprId>::from(initializer).is_none_or(valid),
            Return(value) => {
                exits = true;
                Option::<ExprId>::from(value).is_none_or(valid)
            }
            Borrow { source, .. } | Capture { value: source, .. } => valid(source),
            Store { destination, value } => valid(destination) && valid(value),
            If { condition, then_block, else_block } => {
                let (a, exits_a) = uniform_control(m, t, then_block, true);
                let (b, exits_b) = uniform_control(m, t, else_block, true);
                let ok = valid(condition) && a && b;
                conditional |= exits_a || exits_b;
                exits |= exits_a || exits_b;
                ok
            }
            While { condition, body } => {
                let (ok, exit) = uniform_control(m, t, body, true);
                conditional |= exit;
                exits |= exit;
                ok && uniform_expression(m, t, condition, true)
            }
            Break | Continue => true,
        };
        if !ok {
            return (false, exits);
        }
    }
    (true, exits)
}

/// Logical operators evaluate the right child conditionally. Intrinsic
/// arguments are eager and inherit the enclosing control context.
fn uniform_expression(m: &Module, t: &ProgramTables, id: ExprId, conditional: bool) -> bool {
    use ProgramExprKind::*;
    let valid = |id| uniform_expression(m, t, id, conditional);
    let arguments = |args| t.arguments(args).iter().copied().all(valid);
    match t.expression(id).kind {
        Local(_) | Resource(_) | Literal(_) => true,
        Unary { operand, .. } | Field { base: operand, .. } | Swizzle { base: operand, .. } => valid(operand),
        Index { base, index, .. } => valid(base) && valid(index),
        Binary { op, left, right } => valid(left) && uniform_expression(m, t, right, conditional || matches!(op, ProgramBinary::And | ProgramBinary::Or)),
        Construct(args) => arguments(args),
        Call { function, args } => (!conditional || !m.functions[function.index as usize].fragment_only) && arguments(args),
        Builtin { op, args } => {
            (!conditional
                || !matches!(
                    op,
                    ProgramBuiltin::Dpdx | ProgramBuiltin::Dpdy | ProgramBuiltin::Fwidth | ProgramBuiltin::Sample
                ))
                && arguments(args)
        }
    }
}

/// A complete source generation. Among other differences from a selected
/// snapshot, this includes unused declarations, forward calls, several stages
/// and stores whose dynamic operands have not been captured yet.
pub(super) struct Checked {
    /// Source-only names, diagnostic locations, call edges and stage facts.
    pub module: Module,
    /// Body and signature rows in original function order.
    pub rows: ProgramTables,
}

/// Keep source diagnostics distinct from fallible arena construction.
#[derive(Debug)]
pub(super) enum CheckError {
    /// Positioned rejection from the parser or type checker.
    Source(Diagnostic),
    /// Resource failure, never decorated as a syntax error.
    Build(CompileError),
}
impl From<Diagnostic> for CheckError {
    fn from(value: Diagnostic) -> Self {
        Self::Source(value)
    }
}
impl From<CompileError> for CheckError {
    fn from(value: CompileError) -> Self {
        Self::Build(value)
    }
}
impl CheckError {
    /// Preserve the existing compiler error categories and source formatting.
    pub(super) fn render(self, source: &str) -> CompileError {
        match self {
            Self::Source(d) => CompileError::Invalid(d.render(source)),
            Self::Build(e) => e,
        }
    }
}

/// Temporary checker value. Only the absolute ID enters an enclosing node.
/// The semantic type key avoids repeated lookups during overload resolution.
pub(super) struct Operand {
    /// Concrete type established when this child was checked.
    pub ty: Ty,
    /// Unique occurrence in this generation.
    id: ExprId,
}

/// Per-function lexical environment; metadata is moved into the function only on success.
struct Checker<'a, 'b> {
    /// Destination arena shared by the module's function checkers in order.
    arena: &'b mut arena::Builder<'a>,
    /// First absolute declaration ID of the function currently under construction.
    base: u32,
    /// Immutable declarations and resolved function signatures.
    module: &'a Module,
    /// Index of the function currently being checked.
    function: usize,
    /// One sorted list of declaration indices per scope. The original
    /// name lives in the local table only and shadowing stays lexical.
    scopes: Vec<Vec<usize>>,
    /// Stable local declarations accumulated across lexical scopes.
    locals: Vec<Local>,
    /// One fixed set per resolved local. Parameters and mutable locals remain unknown.
    facts: Vec<Facts>,
    /// Direct resources read while validating this body.
    resources: Declarations,
    /// Direct helper calls, resolved to module indices.
    calls: Declarations,
    /// Whether this body directly uses fragment-only operations.
    fragment_only: bool,
    /// Enclosing while depth; break/continue require a positive value.
    loops: usize,
}
/// Only the Python resolver may generate these prefix forms.
#[cfg(feature = "shader-python")]
fn is_parameter_copy(node: &Node<'_>) -> bool {
    node.list().ok().and_then(|items| items.first()).and_then(|word| word.atom().ok()) == Some("$copy")
}

impl<'a, 'b> Checker<'a, 'b> {
    /// Assign a distinct occurrence to every checked expression, retaining
    /// the runtime marker on the operation that established it.
    fn emit(&mut self, ty: Ty, kind: ProgramExprKind, runtime: Option<u8>) -> Result<Operand, CheckError> {
        let type_id = self.arena.ty(&ty)?;
        let row = ProgramExpression {
            type_id,
            kind,
            runtime_operand: runtime.into(),
        };
        let id = ExprId {
            index: arena::push(&mut self.arena.rows.expressions, row)?,
        };
        Ok(Operand { ty, id })
    }
    /// All argument children have already emitted their own nested lists.
    fn arguments(&mut self, args: &[Operand]) -> Result<OperandSpan, CheckError> {
        let slots = &mut self.arena.rows.operands;
        let first = arena::reserve(slots, args.len())?;
        slots.extend(args.iter().map(|a| a.id));
        Ok(OperandSpan { first, count: arena::count(args.len())? })
    }
    /// Source locals are capped at 1024 and cannot exceed the syntax budget.
    fn local(&self, index: usize) -> LocalId {
        LocalId { index: self.base + index as u32 }
    }
    /// Parameters start in the outer immutable scope.
    fn new(module: &'a Module, function: usize, arena: &'b mut arena::Builder<'a>, base: u32) -> Self {
        let f = &module.functions[function];
        let locals: Vec<_> = f
            .params
            .iter()
            .map(|p| Local {
                name: p.name.clone(),
                ty: p.ty.clone(),
                mutable: false,
            })
            .collect();
        let mut scope: Vec<_> = (0..locals.len()).collect();
        scope.sort_unstable_by_key(|&i| locals[i].name.as_str());
        Self {
            module,
            arena,
            base,
            function,
            scopes: vec![scope],
            facts: vec![UNKNOWN; locals.len()],
            locals,
            resources: Declarations::default(),
            calls: Declarations::default(),
            fragment_only: false,
            loops: 0,
        }
    }
    /// The Python frontend prefixes written parameter indices. Resolve them in a
    /// private outer scope before checking user declarations. The emitted sequence
    /// stays flat and uses the same local numbering as ordinary declarations.
    #[cfg(feature = "shader-python")]
    fn function_body(&mut self, mut nodes: &[Node<'_>]) -> Result<(Vec<ProgramStatement>, bool), CheckError> {
        if nodes.first().is_some_and(is_parameter_copy) {
            let mut statements = Vec::new();
            arena::reserve(&mut statements, nodes.len())?;
            self.scopes.push(Vec::new());
            while let Some(node) = nodes.first().filter(|node| is_parameter_copy(node)) {
                let copy = node.list()?;
                arity(node, copy, 2)?;
                let index = copy[1].number()? as usize;
                let param = self.module.functions[self.function]
                    .params
                    .get(index)
                    .ok_or_else(|| node.error("invalid parameter copy"))?;
                if cfg!(feature = "extended-rendering") && matches!(param.ty, Ty::Texture(_)) {
                    return Err(node.error("a texture parameter cannot be assigned").into());
                }
                let value = self.emit(param.ty.clone(), ProgramExprKind::Local(self.local(index)), None)?;
                let local = self.declare(&copy[1], param.name.clone(), param.ty.clone(), true, UNKNOWN)?;
                statements.push(ProgramStatement::Let {
                    local: self.local(local),
                    initializer: Some(value.id).into(),
                });
                nodes = &nodes[1..];
            }
            let (body, returned) = self.block(nodes)?;
            self.scopes.pop();
            statements.extend(body);
            return Ok((statements, returned));
        }
        self.block(nodes)
    }
    /// Publish only after initializer resolution so shadowing reads the outer value.
    fn declare(&mut self, node: &Node<'_>, id: String, ty: Ty, mutable: bool, facts: Facts) -> Result<usize, CheckError> {
        let scope = self.scopes.last_mut().unwrap();
        let position = scope.binary_search_by(|&i| self.locals[i].name.cmp(&id));
        if position.is_ok() || self.module.resources.iter().any(|r| r.name == id) {
            return Err(node.error("duplicate local or resource name").into());
        }
        if self.locals.len() >= 1024 {
            return Err(node.error("local variable limit exceeded").into());
        }
        let index = self.locals.len();
        arena::reserve(scope, 1)?;
        arena::reserve(&mut self.locals, 1)?;
        arena::reserve(&mut self.facts, 1)?;
        self.locals.push(Local { name: id, ty, mutable });
        self.facts.push(if mutable { UNKNOWN } else { facts });
        scope.insert(position.unwrap_err(), index);
        Ok(index)
    }
    /// A lexical block returns whether every live path exits this function.
    fn block(&mut self, nodes: &[Node<'_>]) -> Result<(Vec<ProgramStatement>, bool), CheckError> {
        self.scopes.push(Vec::new());
        let mut body = Vec::new();
        arena::reserve(&mut body, nodes.len())?;
        let mut returned = false;
        for node in nodes {
            if returned {
                return Err(node.error("unreachable statement after return").into());
            }
            let v = node.list()?;
            if v.is_empty() {
                return Err(node.error("empty statement").into());
            }
            let statement = match v[0].atom()? {
                "$pass" => {
                    arity(node, v, 1)?;
                    continue;
                }
                "let" | "var" | "$var" | "$typed-zero" => {
                    let mutable = v[0].atom()? != "let";
                    if !(3..=4).contains(&v.len()) {
                        return Err(node.error("expected (let NAME VALUE) or (var NAME TYPE [VALUE])").into());
                    }
                    let id = name(&v[1])?;
                    self.module.check_value_name(&v[1])?;
                    // Only public three-element S-expression var permits inference after a type miss.
                    let declared = match (v[0].atom()?, v.len()) {
                        ("$typed-zero", _) | (_, 4) => Some(self.module.ty(&v[2])?),
                        ("var", 3) => self.module.ty(&v[2]).ok(),
                        _ => None,
                    };
                    let initializer = if declared.is_some() { v.get(3) } else { Some(&v[2]) };
                    let (value, facts) = if let Some(initializer) = initializer {
                        let (expr, facts) = self.checked(initializer)?;
                        (Some(expr), facts)
                    } else {
                        (None, UNKNOWN)
                    };
                    let ty = declared.unwrap_or_else(|| value.as_ref().unwrap().ty.clone());
                    if matches!(ty, Ty::Void | Ty::Texture(_)) || value.as_ref().is_some_and(|e| e.ty != ty) {
                        return Err(node.error("local initializer type differs from declared type").into());
                    }
                    let index = self.declare(&v[1], id, ty, mutable, facts)?;
                    ProgramStatement::Let {
                        local: self.local(index),
                        initializer: value.map(|v| v.id).into(),
                    }
                }
                "set" => {
                    arity(node, v, 3)?;
                    let target = self.expr(&v[1])?;
                    if !self.writable(&target) {
                        return Err(v[1].error("assignment requires a mutable local lvalue").into());
                    }
                    let value = self.expr(&v[2])?;
                    if value.ty != target.ty {
                        return Err(v[2].error("assignment type mismatch").into());
                    }
                    ProgramStatement::Store { destination: target.id, value: value.id }
                }
                "return" => {
                    if v.len() > 2 {
                        return Err(node.error("return accepts at most one value").into());
                    }
                    let value = v.get(1).map(|n| self.expr(n)).transpose()?;
                    if value.as_ref().is_some_and(|e| matches!(e.ty, Ty::Void | Ty::Texture(_)))
                        || value.as_ref().map_or(&Ty::Void, |e| &e.ty) != &self.module.functions[self.function].result.ty
                    {
                        return Err(node.error("return type differs from function result").into());
                    }
                    returned = true;
                    ProgramStatement::Return(value.map(|v| v.id).into())
                }
                "if" => {
                    if v.len() < 3 || v.len() > 4 {
                        return Err(node.error("expected (if CONDITION (then BODY...) [(else BODY...)])").into());
                    }
                    let condition = self.condition(&v[1])?;
                    let then = v[2].list()?;
                    if then.first().and_then(|n| n.atom().ok()) != Some("then") {
                        return Err(v[2].error("expected (then ...)").into());
                    }
                    let (yes, yr) = self.block(&then[1..])?;
                    let (no, nr) = if let Some(n) = v.get(3) {
                        let values = n.list()?;
                        if values.first().and_then(|n| n.atom().ok()) != Some("else") {
                            return Err(n.error("expected (else ...)").into());
                        }
                        self.block(&values[1..])?
                    } else {
                        (Vec::new(), false)
                    };
                    returned = yr && nr;
                    ProgramStatement::If {
                        condition: condition.id,
                        then_block: self.arena.statements(yes)?,
                        else_block: self.arena.statements(no)?,
                    }
                }
                "while" => {
                    if v.len() < 3 {
                        return Err(node.error("expected (while CONDITION BODY...)").into());
                    }
                    let condition = self.condition(&v[1])?;
                    self.loops += 1;
                    let (body, _) = self.block(&v[2..])?;
                    self.loops -= 1;
                    ProgramStatement::While {
                        condition: condition.id,
                        body: self.arena.statements(body)?,
                    }
                }
                "break" | "continue" => {
                    arity(node, v, 1)?;
                    if self.loops == 0 {
                        return Err(node.error("loop control outside while").into());
                    }
                    if v[0].atom()? == "break" {
                        ProgramStatement::Break
                    } else {
                        ProgramStatement::Continue
                    }
                }
                other => return Err(v[0].error(format!("unsupported statement '{other:.80}'")).into()),
            };
            body.push(statement);
        }
        self.scopes.pop();
        Ok((body, returned))
    }
    /// Conditions are scalar booleans, never implicit numeric conversions.
    fn condition(&mut self, node: &Node<'_>) -> Result<Operand, CheckError> {
        let e = self.expr(node)?;
        if e.ty != Ty::Scalar(Scalar::Bool) {
            return Err(node.error("condition must be bool").into());
        }
        Ok(e)
    }
    /// Only mutable locals and nonduplicating component/member/index chains can be assigned.
    fn writable(&self, e: &Operand) -> bool {
        let mut id = e.id;
        loop {
            id = match self.arena.rows.expression(id).kind {
                ProgramExprKind::Local(l) => return self.locals[(l.index - self.base) as usize].mutable,
                ProgramExprKind::Field { base, .. } | ProgramExprKind::Index { base, .. } | ProgramExprKind::Swizzle { base, count: 1, .. } => base,
                _ => return false,
            };
        }
    }
    /// Resolves and type-checks expressions; unsupported operators fail here for all targets.
    fn expr(&mut self, node: &Node<'_>) -> Result<Operand, CheckError> {
        self.checked(node).map(|(expr, _)| expr)
    }

    /// Keep temporary lane facts only while checking an operation and its
    /// direct children. Diagnose failures at the original syntax node.
    fn checked(&mut self, node: &Node<'_>) -> Result<(Operand, Facts), CheckError> {
        use Scalar::*;
        if let Value::Atom(value) = &node.value {
            let value = value.as_ref();
            let literal = if value == "true" || value == "false" {
                Some(Literal::Bool(value == "true"))
            } else if value.as_bytes().first().is_some_and(|b| b.is_ascii_digit() || matches!(*b, b'-' | b'.' | b'+')) {
                Some(if let Some(v) = value.strip_suffix('u') {
                    Literal::Uint(v.parse().map_err(|_| node.error("invalid u32 literal"))?)
                } else if value.contains(['.', 'e', 'E']) {
                    let v = decimal(value).ok_or_else(|| node.error("invalid f32 literal"))?;
                    if !v.is_finite() {
                        return Err(node.error("f32 literal must be finite").into());
                    }
                    Literal::Float(v)
                } else {
                    Literal::Sint(value.parse().map_err(|_| node.error("invalid i32 literal"))?)
                })
            } else {
                None
            };
            if let Some(literal) = literal {
                let ty = Ty::Scalar(match literal {
                    Literal::Float(_) => Float,
                    Literal::Sint(_) => Sint,
                    Literal::Uint(_) => Uint,
                    Literal::Bool(_) => Bool,
                });
                return Ok((self.emit(ty, ProgramExprKind::Literal(literal.into()), None)?, [Some(literal); 4]));
            }
            for scope in self.scopes.iter().rev() {
                if let Ok(pos) = scope.binary_search_by(|&i| self.locals[i].name.as_str().cmp(value)) {
                    let i = scope[pos];
                    return Ok((
                        self.emit(self.locals[i].ty.clone(), ProgramExprKind::Local(self.local(i)), None)?,
                        self.facts[i],
                    ));
                }
            }
            if let Some(i) = self.module.resources.iter().position(|r| r.name == value) {
                if matches!(self.module.resources[i].ty, Ty::Texture(2..)) {
                    return Err(node.error("a texture array requires a constant element index").into());
                }
                self.resources.insert(i);
                return Ok((
                    self.emit(
                        self.module.resources[i].ty.clone(),
                        ProgramExprKind::Resource(ResourceId { index: i as u32, element: 0 }),
                        None,
                    )?,
                    UNKNOWN,
                ));
            }
            return Err(node.error(format!("unknown value '{value:.80}'")).into());
        }
        let v = node.list()?;
        if v.is_empty() {
            return Err(node.error("empty expression").into());
        }
        // Python calls are explicit, so a helper named `index` cannot be
        // mistaken for the tree's subscript operator. S-expression forms retain
        // their established operator/call spelling.
        let explicit_call = v[0].atom().ok() == Some("$call");
        let v = if explicit_call { &v[1..] } else { v };
        let Some(head) = v.first() else {
            return Err(node.error("call requires a callee").into());
        };
        let op = head.atom().ok();
        if !explicit_call && op == Some(".") {
            arity(node, v, 3)?;
            let (base, input) = self.checked(&v[1])?;
            let field = v[2].atom()?;
            let (ty, kind) = match base.ty {
                Ty::Struct(i) => {
                    let index = self.module.structures[i]
                        .fields
                        .iter()
                        .position(|f| f.name == field)
                        .ok_or_else(|| v[2].error("unknown structure field"))?;
                    (
                        self.module.structures[i].fields[index].ty.clone(),
                        ProgramExprKind::Field {
                            base: base.id,
                            member: MemberIndex { index: index as u32 },
                        },
                    )
                }
                Ty::Vector(s, n) => {
                    let mut lanes = [0; 4];
                    let mut width = 0usize;
                    let xyzw = field.bytes().all(|c| b"xyzw".contains(&c));
                    let alphabet = if xyzw { b"xyzw" } else { b"rgba" };
                    for c in field.bytes() {
                        let lane = alphabet.iter().position(|b| *b == c).ok_or_else(|| v[2].error("invalid vector swizzle"))? as u8;
                        if lane >= n {
                            return Err(v[2].error("swizzle component exceeds vector width").into());
                        }
                        if width < 4 {
                            lanes[width] = lane;
                        }
                        width += 1;
                    }
                    if width == 0 || width > 4 {
                        return Err(v[2].error("swizzle must have 1..4 components").into());
                    }
                    (
                        if width == 1 { Ty::Scalar(s) } else { Ty::Vector(s, width as u8) },
                        ProgramExprKind::Swizzle { base: base.id, lanes, count: width as u8 },
                    )
                }
                _ => return Err(v[1].error("member access requires a structure or vector").into()),
            };
            let mut facts = UNKNOWN;
            if let ProgramExprKind::Swizzle { lanes, count, .. } = kind {
                for (lane, &index) in facts.iter_mut().zip(&lanes[..count as usize]) {
                    *lane = input[usize::from(index)];
                }
                if count == 1 {
                    facts = [facts[0]; 4];
                }
            }
            return Ok((self.emit(ty, kind, None)?, facts));
        }
        if !explicit_call && op == Some(SUBSCRIPT) {
            arity(node, v, 3)?;
            #[cfg(feature = "extended-rendering")]
            if let Ok(name) = v[1].atom()
                && let Some((i, resource)) = self.module.resources.iter().enumerate().find(|(_, r)| r.name == name)
                && let Ty::Texture(count) = resource.ty
                && !self
                    .scopes
                    .iter()
                    .any(|scope| scope.binary_search_by(|&j| self.locals[j].name.as_str().cmp(name)).is_ok())
            {
                // Resolve the constant in the same lexical environment as
                // other expressions. Only the checked element survives in
                // the selected tree. Discard the temporary expression rows
                // and their operand lists together to avoid orphan nodes.
                let expressions = self.arena.rows.expressions.len();
                let operands = self.arena.rows.operands.len();
                let (index, facts) = self.checked(&v[2])?;
                // A swizzle can be known even when another lane evaluates
                // a call or reads a resource. Erasing that work would also
                // erase the corresponding stage and reachability checks.
                for expr in &self.arena.rows.expressions[expressions..] {
                    let constant = match expr.kind {
                        ProgramExprKind::Literal(_)
                        | ProgramExprKind::Construct(_)
                        | ProgramExprKind::Swizzle { .. }
                        | ProgramExprKind::Unary { .. }
                        | ProgramExprKind::Binary { .. } => true,
                        ProgramExprKind::Local(local) => {
                            let j = (local.index - self.base) as usize;
                            let lanes = usize::from(self.locals[j].ty.lanes());
                            self.facts[j][..lanes].iter().all(Option::is_some)
                        }
                        _ => false,
                    };
                    if !constant {
                        return Err(v[2].error("texture index must be a constant expression").into());
                    }
                }
                let element = match (&index.ty, facts[0]) {
                    (Ty::Scalar(Sint), Some(Literal::Sint(x))) if x >= 0 => x as u32,
                    (Ty::Scalar(Uint), Some(Literal::Uint(x))) => x,
                    _ => return Err(v[2].error("texture index must be a nonnegative integer constant").into()),
                };
                if element >= count {
                    return Err(v[2].error("texture index outside the declaration").into());
                }
                self.arena.rows.expressions.truncate(expressions);
                self.arena.rows.operands.truncate(operands);
                self.resources.insert(i);
                let id = ResourceId { index: i as u32, element };
                return Ok((self.emit(Ty::Texture(count), ProgramExprKind::Resource(id), None)?, UNKNOWN));
            }
            let base = self.expr(&v[1])?;
            let index = self.expr(&v[2])?;
            if !matches!(index.ty, Ty::Scalar(Uint | Sint)) {
                return Err(v[2].error("index must be i32 or u32").into());
            }
            let (ty, count) = match &base.ty {
                Ty::Array(t, n) => (t.as_ref().clone(), *n),
                Ty::Vector(s, n) => (Ty::Scalar(*s), u32::from(*n)),
                Ty::Matrix(c, r) => (Ty::Vector(Float, *r), u32::from(*c)),
                _ => return Err(v[1].error("index requires an array, vector, or matrix").into()),
            };
            return Ok((self.emit(ty, ProgramExprKind::Index { base: base.id, index: index.id, count }, None)?, UNKNOWN));
        }
        // No operation in the numeric domain consumes more than four
        // arguments. Still check every child of larger aggregates and calls.
        let mut inputs = [UNKNOWN; 4];
        let mut args = Vec::new();
        arena::reserve(&mut args, v.len() - 1)?;
        for (i, arg) in v[1..].iter().enumerate() {
            let (expr, facts) = self.checked(arg)?;
            if let Some(input) = inputs.get_mut(i) {
                *input = facts;
            }
            args.push(expr);
        }
        if !explicit_call && op == Some("$plus") {
            if args.len() != 1
                || !matches!(
                    args[0].ty,
                    Ty::Scalar(Float | Sint | Uint) | Ty::Vector(Float | Sint | Uint, _) | Ty::Matrix(..)
                )
            {
                return Err(node.error("unary + requires a numeric scalar, vector or matrix").into());
            }
            return Ok((args.into_iter().next().unwrap(), inputs[0]));
        }
        if !explicit_call && matches!(op, Some("-" | "!" | "~")) && args.len() == 1 {
            let arg = args.into_iter().next().unwrap();
            let operator = match op.unwrap() {
                "-" if matches!(arg.ty, Ty::Scalar(Float | Sint) | Ty::Vector(Float | Sint, _)) => Unary::Negate,
                "!" if arg.ty.scalar() == Some(Bool) => Unary::Not,
                "~" if matches!(arg.ty.scalar(), Some(Sint | Uint)) => Unary::Complement,
                _ => return Err(node.error("invalid unary operand type").into()),
            };
            let expr = self.emit(arg.ty, ProgramExprKind::Unary { op: operator.into(), operand: arg.id }, None)?;
            return Ok((expr, arithmetic::unary(operator, inputs[0])));
        }
        if op == Some("$array") {
            let Some(first) = args.first() else {
                return Err(node.error("array literal must contain at least one element").into());
            };
            let ty = Ty::Array(Box::new(first.ty.clone()), args.len() as u32);
            if args.len() > 4096 || matches!(first.ty, Ty::Array(..) | Ty::Void | Ty::Texture(_)) || self.module.layout(&ty).1 > 65536 {
                return Err(node.error("array literal exceeds the portable element or value-size limits").into());
            }
            validate_constructor(self.module, &ty, &args).map_err(|m| node.error(m))?;
            let span = self.arguments(&args)?;
            return Ok((self.emit(ty, ProgramExprKind::Construct(span), None)?, UNKNOWN));
        }
        if let Some(operator) = op.filter(|_| !explicit_call).and_then(binary) {
            if args.len() != 2 {
                return Err(node.error("binary operator requires two operands").into());
            }
            let mut it = args.into_iter();
            let a = it.next().unwrap();
            let b = it.next().unwrap();
            if op == Some("@") && !matches!(a.ty, Ty::Matrix(..)) && !matches!(b.ty, Ty::Matrix(..)) {
                return Err(node.error("@ requires a matrix operand").into());
            }
            let ty = binary_type(&self.arena.rows, operator, a.id, b.id).ok_or_else(|| {
                if operator == Binary::Remainder && [a.ty.scalar(), b.ty.scalar()].contains(&Some(Scalar::Float)) {
                    node.error("remainder requires integer operands")
                } else {
                    node.error("binary operand types do not match the operator")
                }
            })?;
            let (facts, runtime_operand) = arithmetic::binary(operator, &ty, inputs[0], inputs[1]).map_err(|m| node.error(m))?;
            return Ok((
                self.emit(
                    ty,
                    ProgramExprKind::Binary {
                        op: operator.into(),
                        left: a.id,
                        right: b.id,
                    },
                    runtime_operand,
                )?,
                facts,
            ));
        }
        let construct = if matches!(v[0].value, Value::List(_)) {
            Some(self.module.ty(&v[0])?)
        } else {
            op.and_then(type_name)
                .or_else(|| self.module.structures.iter().position(|s| Some(s.name.as_str()) == op).map(Ty::Struct))
        };
        if let Some(ty) = construct {
            validate_constructor(self.module, &ty, &args).map_err(|m| node.error(m))?;
            let (facts, runtime_operand) = arithmetic::construct(&ty, &args, &inputs).map_err(|m| node.error(m))?;
            let span = self.arguments(&args)?;
            return Ok((self.emit(ty, ProgramExprKind::Construct(span), runtime_operand)?, facts));
        }
        if let Some(intrinsic) = op.and_then(builtin) {
            let ty = intrinsic_type(intrinsic, &args, &self.arena.rows).ok_or_else(|| node.error(format!("invalid arguments to '{}'", op.unwrap())))?;
            if matches!(intrinsic, Builtin::Dpdx | Builtin::Dpdy | Builtin::Fwidth | Builtin::Sample) {
                self.fragment_only = true;
            }
            if matches!(intrinsic, Builtin::Sample | Builtin::SampleLevel | Builtin::Load | Builtin::Dimensions)
                && !matches!(
                    args.first().map(|a| self.arena.rows.expression(a.id).kind),
                    Some(ProgramExprKind::Resource(_) | ProgramExprKind::Local(_))
                )
            {
                return Err(node.error("image operations require a declared texture name").into());
            }
            let runtime_operand = arithmetic::intrinsic(intrinsic, &ty, &inputs);
            let span = self.arguments(&args)?;
            return Ok((
                self.emit(ty, ProgramExprKind::Builtin { op: intrinsic.into(), args: span }, runtime_operand)?,
                UNKNOWN,
            ));
        }
        if let Some(i) = self.module.functions.iter().position(|f| Some(f.name.as_str()) == op) {
            let f = &self.module.functions[i];
            if args.len() != f.params.len()
                || args.iter().zip(&f.params).any(|(a, p)| {
                    if cfg!(feature = "extended-rendering") && matches!(p.ty, Ty::Texture(_)) {
                        !matches!(a.ty, Ty::Texture(_))
                            || !matches!(self.arena.rows.expression(a.id).kind, ProgramExprKind::Resource(_) | ProgramExprKind::Local(_))
                    } else {
                        a.ty != p.ty
                    }
                })
            {
                return Err(node.error("function argument types or count differ from declaration").into());
            }
            if f.result.ty == Ty::Void {
                return Err(node.error("void function cannot be used as a value").into());
            }
            self.calls.insert(i);
            let span = self.arguments(&args)?;
            return Ok((
                self.emit(
                    f.result.ty.clone(),
                    ProgramExprKind::Call {
                        function: FunctionId { index: i as u32 },
                        args: span,
                    },
                    None,
                )?,
                UNKNOWN,
            ));
        }
        Err(node.error(format!("unknown operation '{:.80}'", op.unwrap_or("<list>"))).into())
    }
}
/// Maps syntax operators once, before backend selection.
fn binary(value: &str) -> Option<Binary> {
    use Binary::*;
    Some(match value {
        "+" => Add,
        "-" => Subtract,
        "*" | "@" => Multiply,
        "/" => Divide,
        "%" => Remainder,
        "==" => Equal,
        "!=" => NotEqual,
        "<" => Less,
        "<=" => LessEqual,
        ">" => Greater,
        ">=" => GreaterEqual,
        "&&" => And,
        "||" => Or,
        "&" => BitAnd,
        "|" => BitOr,
        "^" => Xor,
        "<<" => ShiftLeft,
        ">>" => ShiftRight,
        _ => return None,
    })
}
/// Component and matrix arithmetic has one authoritative signature checker.
fn binary_type(rows: &ProgramTables, op: Binary, a: ExprId, b: ExprId) -> Option<Ty> {
    let result = neocogi_platform_contracts::render::shader::ast::binary_type(op.into(), rows.result(a), rows.result(b))?;
    Some(match result {
        ProgramType::Scalar(s) => Ty::Scalar(Scalar::from_tag(s)),
        ProgramType::Vector { scalar, lanes } => Ty::Vector(Scalar::from_tag(scalar), lanes),
        ProgramType::Matrix { columns, rows, .. } => Ty::Matrix(columns, rows),
        _ => unreachable!("binary operation on non-numeric aggregate"),
    })
}
/// Constructors include explicit numeric conversions and aggregate initialization.
fn validate_constructor(module: &Module, ty: &Ty, args: &[Operand]) -> Result<(), &'static str> {
    use Ty::*;
    let valid = match ty {
        Scalar(s) => args.len() == 1 && matches!(args[0].ty, Scalar(_)) && ((*s == self::Scalar::Bool) == (args[0].ty.scalar() == Some(self::Scalar::Bool))),
        Vector(s, n) => {
            (args.len() == 1
                && args[0].ty.lanes() == *n
                && args[0].ty.scalar().is_some()
                && !matches!(args[0].ty, Matrix(..))
                && ((*s == self::Scalar::Bool) == (args[0].ty.scalar() == Some(self::Scalar::Bool))))
                || (args.iter().all(|a| matches!(a.ty, Scalar(_) | Vector(..)) && a.ty.scalar() == Some(*s))
                    && (args.iter().map(|a| u32::from(a.ty.lanes())).sum::<u32>() == u32::from(*n) || (args.len() == 1 && args[0].ty.lanes() == 1)))
        }
        Matrix(c, r) => args.len() == usize::from(*c) && args.iter().all(|a| a.ty == Vector(self::Scalar::Float, *r)),
        Array(t, n) => args.len() == *n as usize && args.iter().all(|a| &a.ty == t.as_ref()),
        Struct(i) => args.len() == module.structures[*i].fields.len() && args.iter().zip(&module.structures[*i].fields).all(|(a, f)| a.ty == f.ty),
        Void | Texture(_) => false,
    };
    if valid {
        Ok(())
    } else {
        Err("constructor arguments do not match the value type")
    }
}
/// Intrinsic spellings intentionally follow familiar WGSL names, with paired texture arguments implicit.
fn builtin(value: &str) -> Option<Builtin> {
    use Builtin::*;
    Some(match value {
        "abs" => Abs,
        "min" => Min,
        "max" => Max,
        "clamp" => Clamp,
        "floor" => Floor,
        "ceil" => Ceil,
        "fract" => Fract,
        "round" => Round,
        "trunc" => Trunc,
        "sqrt" => Sqrt,
        "inverseSqrt" | "inverse_sqrt" => InverseSqrt,
        "sin" => Sin,
        "cos" => Cos,
        "tan" => Tan,
        "asin" => Asin,
        "acos" => Acos,
        "atan" => Atan,
        "atan2" => Atan2,
        "exp" => Exp,
        "exp2" => Exp2,
        "log" => Log,
        "log2" => Log2,
        "pow" => Pow,
        "dot" => Dot,
        "cross" => Cross,
        "normalize" => Normalize,
        "length" => Length,
        "distance" => Distance,
        "reflect" => Reflect,
        "mix" => Mix,
        "select" => Select,
        "dpdx" | "dpdxFine" | "dpdxCoarse" => Dpdx,
        "dpdy" | "dpdyFine" | "dpdyCoarse" => Dpdy,
        "fwidth" | "fwidthFine" | "fwidthCoarse" => Fwidth,
        "sample" => Sample,
        "sample-level" | "sample_level" => SampleLevel,
        "load" => Load,
        "dimensions" => Dimensions,
        "all" => All,
        "any" => Any,
        _ => return None,
    })
}
/// Checks overloads without allocating backend state or accepting arbitrary native builtins.
fn intrinsic_type(op: Builtin, a: &[Operand], rows: &ProgramTables) -> Option<Ty> {
    use Builtin::*;
    use Scalar::*;
    let first = a.first()?;
    let t = &first.ty;
    let float = matches!(t, Ty::Scalar(Float) | Ty::Vector(Float, _));
    let numeric = matches!(t, Ty::Scalar(Float | Sint | Uint) | Ty::Vector(Float | Sint | Uint, _));
    let same = |n| a.len() == n && a.iter().all(|e| &e.ty == t);
    let valid = match op {
        Abs => a.len() == 1 && numeric && t.scalar() != Some(Uint),
        Min | Max => same(2) && numeric,
        Clamp => same(3) && numeric,
        Floor | Ceil | Fract | Round | Trunc | Sqrt | InverseSqrt | Sin | Cos | Tan | Asin | Acos | Atan | Exp | Exp2 | Log | Log2 | Dpdx | Dpdy | Fwidth => {
            a.len() == 1 && float
        }
        Atan2 | Pow => same(2) && float,
        Normalize => a.len() == 1 && matches!(t, Ty::Vector(Float, _)),
        Dot | Distance => same(2) && matches!(t, Ty::Vector(Float, _)),
        Cross => same(2) && t == &Ty::Vector(Float, 3),
        Length => a.len() == 1 && float,
        Reflect => same(2) && matches!(t, Ty::Vector(Float, _)),
        Mix => same(3) && float,
        Select => a.len() == 3 && a[1].ty == *t && matches!(t, Ty::Scalar(_) | Ty::Vector(..)) && (a[2].ty == Ty::Scalar(Bool) || a[2].ty == t.boolean()),
        All | Any => a.len() == 1 && matches!(t, Ty::Vector(Bool, _)),
        Sample => a.len() == 2 && matches!(t, Ty::Texture(_)) && a[1].ty == Ty::Vector(Float, 2),
        SampleLevel => {
            a.len() == 3
                && matches!(t, Ty::Texture(_))
                && a[1].ty == Ty::Vector(Float, 2)
                && matches!(rows.expression(a[2].id).kind,ProgramExprKind::Literal(ProgramLiteral::Float(v)) if f32::from_bits(v)==0.0)
        }
        Load => a.len() == 2 && matches!(t, Ty::Texture(_)) && matches!(a[1].ty, Ty::Vector(Sint | Uint, 2)),
        Dimensions => a.len() == 1 && matches!(t, Ty::Texture(_)),
    };
    if !valid {
        return None;
    }
    Some(match op {
        Dot | Distance | Length => Ty::Scalar(Float),
        All | Any => Ty::Scalar(Bool),
        Sample | SampleLevel | Load => Ty::Vector(Float, 4),
        Dimensions => Ty::Vector(Uint, 2),
        _ => t.clone(),
    })
}
