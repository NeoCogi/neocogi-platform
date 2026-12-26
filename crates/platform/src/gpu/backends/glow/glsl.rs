//! OpenGL ES 3.00 source shared by native Glow and browser WebGL.

use super::writer::traversal::{Writer, Dialect};
use crate::render::{compiler::CompileError, semantics::*};
use neocogi_platform_contracts::render::shader::{ast::ProgramView, ir::*, ShaderQualifier};
use neocogi_platform_contracts::render::abi::GpuShaderStage;
use super::writer::Field;
/// GLSL uses logical names. Only the active subset of the link map matters.
struct Glsl {
    /// Selection never changes attributes, colors or built-ins.
    #[cfg(feature = "extended-rendering")]
    layout: crate::render::compiler::variant::Layout,
}

/// Stage-distinct block names are part of the compiler's native reflection contract.
pub(crate) fn block_name(r: &ProgramResource) -> String {
    crate::render::shader::Uniform::glsl_name(r.stage, r.slot)
}
/// Texture and implicit sampler become one native ES300 sampler.
pub(crate) fn texture_name(r: &ProgramResource) -> String {
    crate::render::shader::SampledTexture::glsl_name(r.stage, r.slot)
}

/// Lower a borrowed program with an exact upper bound on code bytes.
pub(crate) fn emit(
    view: ProgramView<'_>,
    limit: usize,
    _layout: crate::render::compiler::variant::Layout,
) -> Result<crate::render::compiler::Emission, CompileError> {
    let context = super::writer::Context::new(view)?;
    let code = neocogi_platform_contracts::render::shader::ShaderCode::GlslEs300(Writer::emit(
        &context,
        limit,
        Glsl {
            #[cfg(feature = "extended-rendering")]
            layout: _layout,
        },
    )?);
    let mut names = Vec::new();
    names.try_reserve_exact(context.bindings().len()).map_err(|_| CompileError::Allocation)?;
    for r in context.bindings() {
        let (kind, name) = if matches!(view.tables().kind(r.type_id), ProgramType::Texture { .. }) {
            (ShaderBindingKind::SampledTexture, texture_name(r))
        } else {
            (ShaderBindingKind::Uniform, block_name(r))
        };
        let mut bytes = [0; 64];
        bytes.get_mut(..name.len()).ok_or(CompileError::Limit)?.copy_from_slice(name.as_bytes());
        names.push(ShaderBindingName {
            stage: r.stage,
            slot: r.slot,
            kind,
            length: name.len() as u8,
            bytes,
        });
    }
    Ok(crate::render::compiler::Emission { code, names })
}
impl Dialect for Writer<'_, Glsl> {
    const GLSL: bool = true;
    const MUTABLE: &'static str = "";
    const IMMUTABLE: &'static str = "";
    const LOOP: &'static str = "while (true) {";
    const FLOAT: &'static str = "";
    fn signed(v: i32) -> String {
        v.to_string()
    }
    fn bitcast(ty: String) -> String {
        ty
    }
    fn subscript(value: String, _: u32) -> String {
        value
    }
    fn negate_bool(value: String, ty: &Ty) -> String {
        if ty.lanes() > 1 { format!("not({value})") } else { format!("(!{value})") }
    }
    fn resource_name(&self, r: ProgramResource) -> String {
        if matches!(self.m.rows.kind(r.type_id), ProgramType::Texture { .. }) {
            texture_name(&r)
        } else {
            format!("nc_u_{}_{}", r.stage.raw(), r.slot)
        }
    }
    fn scalar(&self, s: Scalar) -> &'static str {
        match s {
            Scalar::Float => "float",
            Scalar::Sint => "int",
            Scalar::Uint => "uint",
            Scalar::Bool => "bool",
        }
    }
    fn ty(&self, t: &Ty) -> String {
        match t {
            Ty::Scalar(s) => self.scalar(*s).into(),
            Ty::Vector(s, n) => {
                format!(
                    "{}{n}",
                    match s {
                        Scalar::Float => "vec",
                        Scalar::Sint => "ivec",
                        Scalar::Uint => "uvec",
                        Scalar::Bool => "bvec",
                    }
                )
            }
            Ty::Matrix(c, r) => {
                format!("mat{c}x{r}")
            }
            Ty::Array(t, n) => {
                format!("{}[{n}]", self.ty(t))
            }
            Ty::Struct(i) => format!("nc_s{i}"),
            Ty::Void => "void".into(),
            Ty::Texture(..) => unreachable!("opaque image type cannot be emitted as a value"),
        }
    }
    /// Variable/member declarations avoid invalid GLSL `T[N] name` syntax.
    fn decl(&self, t: &Ty, name: &str) -> String {
        match t {
            Ty::Array(base, n) => self.decl(base, &format!("{name}[{n}]")),
            _ => format!("{} {name}", self.ty(t)),
        }
    }
    /// Explicit zero values initialize all private state and out-of-range reads.
    fn zero(&self, t: &Ty) -> String {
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
                self.m.members(*i).iter().map(|f| self.zero(self.m.ty(f.type_id))).collect::<Vec<_>>().join(",")
            ),
            Ty::Void => String::new(),
            Ty::Texture(..) => unreachable!("opaque image has no zero initializer"),
        }
    }
    fn preamble(&mut self, entry: ProgramFunction) {
        self.line("#version 300 es\nprecision highp float;\nprecision highp int;");
        #[cfg(feature = "extended-rendering")]
        if self.dialect.layout.capture.as_ref().is_some_and(|capture| capture.extra_position.is_some()) {
            self.line("out highp vec4 nc_capture_position;");
        }

        for ty in &self.m.rows.types {
            let ProgramType::Struct { symbol_ordinal: i, .. } = ty.kind else {
                continue;
            };
            self.line(format!("struct nc_s{i} {{"));
            for (j, field) in self.m.members(i as usize).iter().enumerate() {
                let declaration = self.decl(self.m.ty(field.type_id), &format!("m{j}"));
                self.line(format!("{declaration};"));
            }
            self.line("};");
        }
        #[cfg(feature = "extended-rendering")]
        if self.m.has_textures() {
            for row in 0..8 {
                let name = crate::gpu::resource::metadata::gl_name(self.m.view.header().stage, row);
                self.line(format!("uniform highp uvec4 {name};"));
            }
            self.channel_functions();
        }
        for &r in self.m.bindings() {
            let name = self.resource_name(r);
            let ty = self.m.ty(r.type_id);
            if let Ty::Texture(sampled, _) = ty {
                let prefix = match super::writer::sample_scalar(*sampled) {
                    Scalar::Sint => "i",
                    Scalar::Uint => "u",
                    _ => "",
                };
                let precision = if cfg!(feature = "extended-rendering") { "highp " } else { "" };
                let dimension = if cfg!(feature = "extended-rendering") {
                    use crate::render::abi::GpuTextureDimension as D;
                    match sampled.dimension {
                        D::D3 => "3D",
                        D::D2Array => "2DArray",
                        D::Cube => "Cube",
                        _ => "2D",
                    }
                } else {
                    "2D"
                };
                let shadow = if sampled.sample == crate::render::abi::GpuSampleType::Shadow {
                    "Shadow"
                } else {
                    ""
                };
                self.line(format!("uniform {precision}{prefix}sampler{dimension}{shadow} {name};"));
            } else {
                self.line(format!("layout(std140) uniform {} {{ {} {name}; }};", block_name(&r), self.ty(ty)));
            }
        }
        self.interface_declarations(entry);
    }
    fn finish(&mut self, entry: ProgramFunction) {
        self.wrapper(entry);
    }
    fn signature(&mut self, f: ProgramFunction, _: bool) {
        let params = self.parameters(f, |_| String::new());
        self.line(format!("{} nc_f{}({params}) {{", self.ty(self.m.ty(f.result_type)), f.symbol_ordinal));
    }
    fn runtime(&mut self, value: String, _: &Ty) -> String {
        value
    }
    fn shift(&mut self, op: Binary, left: String, right: String, _: &Ty, count: &Ty) -> String {
        let operator = Self::shift_operator(op);
        let mask = self.shift_mask(count);
        format!("({left} {operator} ({right} & {mask}))")
    }
    fn special(&mut self, op: Binary, left: &str, right: &str, _: &Ty, _: &Ty, result: &Ty) -> Option<String> {
        if matches!(result, Ty::Vector(Scalar::Bool, _)) {
            Some(format!(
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
            ))
        } else {
            None
        }
    }
    fn intrinsic(&mut self, op: Builtin, args: &[ExprId], ty: &Ty, mut a: Vec<String>) -> String {
        use Builtin::*;
        if let Texture(op) = op {
            return self.texture(op, args, ty, &a);
        }
        if op == Select {
            // GLSL ternaries cover float, integer, and boolean selections. Materialize
            // each argument first to preserve eager evaluation and derivative uniformity.
            for (value, argument) in a.iter_mut().zip(args) {
                *value = self.snapshot(self.m.result(*argument), value);
            }
            if self.m.result(args[2]).lanes() == 1 {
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
            #[cfg(feature = "extended-rendering")]
            Math(op) => op.name(),
            #[cfg(feature = "extended-rendering")]
            Modf => {
                // Finish the native out write before reading the whole part.
                let input = self.m.result(args[0]);
                let whole = self.temporary(input, None);
                let fraction = self.snapshot(input, &format!("modf({}, {whole})", a[0]));
                return format!("{}({fraction}, {whole})", self.ty(ty));
            }
            Abs => "abs",
            Min => "min",
            Max => "max",
            Clamp => "clamp",
            Floor => "floor",
            Ceil => "ceil",
            Fract => "fract",
            Round => "roundEven",
            Trunc => "trunc",
            Sqrt => "sqrt",
            InverseSqrt => "inversesqrt",
            Sin => "sin",
            Cos => "cos",
            Tan => "tan",
            Asin => "asin",
            Acos => "acos",
            Atan => "atan",
            Atan2 => "atan",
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
            Dpdx => "dFdx",
            Dpdy => "dFdy",
            Fwidth => "fwidth",
            All => "all",
            Any => "any",
            _ => unreachable!(),
        };
        format!("{name}({})", a.join(", "))
    }
}
impl Writer<'_, Glsl> {
    /// Select before emitting either declarations or the matching stores.
    fn omitted(&self, _field: &Field, _input: bool) -> bool {
        #[cfg(feature = "extended-rendering")]
        if (self.m.view.header().stage == GpuShaderStage::Fragment) == _input
            && let Some(Binding::Location(v)) = &_field.binding
        {
            return self.dialect.layout.omits(v.location);
        }
        false
    }
    /// Recursively flattens structures to bound IO leaves, retaining their member path.
    fn leaves(&self, field: &Field, path: String, out: &mut Vec<(Field, String)>) {
        #[cfg(feature = "extended-rendering")]
        if let Some(children) = field.split() {
            for (j, child) in children.enumerate() {
                self.leaves(&child, format!("{path}[{j}]"), out);
            }
            return;
        }
        if field.binding.is_some() {
            out.push((field.clone(), path));
        } else if let Ty::Struct(i) = field.ty {
            for (j, f) in self.m.members(i).iter().enumerate() {
                self.leaves(&self.m.field(f.type_id, f.binding.into()), format!("{path}.m{j}"), out);
            }
        }
    }
    /// All ES300 locations use stage-independent varying names for native linker agreement.
    fn interface_declarations(&mut self, f: ProgramFunction) {
        let stage = self.m.view.header().stage;
        for input in [true, false] {
            let mut leaves = Vec::new();
            if input {
                for field in self.m.params(f) {
                    self.leaves(&field, String::new(), &mut leaves);
                }
            } else {
                self.leaves(&self.m.field(f.result_type, f.result_binding.into()), String::new(), &mut leaves);
            }
            for (field, _) in leaves {
                if self.omitted(&field, input) {
                    continue;
                }
                if let Some(Binding::Location(value)) = field.binding {
                    let n = value.location;
                    let vertex_input = stage == GpuShaderStage::Vertex && input;
                    let fragment_output = stage == GpuShaderStage::Fragment && !input;
                    let name = if vertex_input {
                        format!("nc_attribute{n}")
                    } else if fragment_output {
                        format!("nc_color{n}")
                    } else {
                        format!("nc_varying_{n}")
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
                #[cfg(feature = "extended-rendering")]
                BuiltinIo::FragDepth => "gl_FragDepth".into(),
                #[cfg(feature = "extended-rendering")]
                BuiltinIo::PointSize => "gl_PointSize".into(),
                #[cfg(feature = "extended-rendering")]
                BuiltinIo::PointCoord => "gl_PointCoord".into(),
                #[cfg(feature = "extended-rendering")]
                BuiltinIo::DepthRange => "vec3(gl_DepthRange.near, gl_DepthRange.far, gl_DepthRange.diff)".into(),
            },
            Binding::Location(value) => {
                let n = value.location;
                if stage == GpuShaderStage::Vertex && input {
                    format!("nc_attribute{n}")
                } else if stage == GpuShaderStage::Fragment && !input {
                    format!("nc_color{n}")
                } else {
                    format!("nc_varying_{n}")
                }
            }
        }
    }
    /// Standard main assembles arguments, calls the selected function, and converts clip space once.
    fn wrapper(&mut self, f: ProgramFunction) {
        let stage = self.m.view.header().stage;
        let index = f.symbol_ordinal;
        let result = self.m.field(f.result_type, f.result_binding.into());
        self.line("void main() {");
        for (i, param) in self.m.params(f).enumerate() {
            let name = format!("nc_arg{i}");
            self.line(format!("{} = {};", self.decl(&param.ty, &name), self.zero(&param.ty)));
            let mut leaves = Vec::new();
            self.leaves(&param, name, &mut leaves);
            for (leaf, path) in leaves {
                if self.omitted(&leaf, true) {
                    continue;
                }
                self.line(format!("{path} = {};", self.native_io(leaf.binding.as_ref().unwrap(), stage, true)));
            }
        }
        let args = (0..f.parameter_count).map(|i| format!("nc_arg{i}")).collect::<Vec<_>>().join(", ");
        if result.ty == Ty::Void {
            self.line(format!("nc_f{index}({args});"));
        } else {
            self.line(format!("{} nc_result = nc_f{index}({args});", self.ty(&result.ty)));
        }
        let mut leaves = Vec::new();
        self.leaves(&result, "nc_result".into(), &mut leaves);
        for (leaf, path) in leaves {
            if self.omitted(&leaf, false) {
                continue;
            }
            self.line(format!("{} = {path};", self.native_io(leaf.binding.as_ref().unwrap(), stage, false)));
        }
        if stage == GpuShaderStage::Vertex {
            if !cfg!(feature = "extended-rendering") || !self.m.view.writes_builtin(ProgramBuiltinIo::PointSize) {
                self.line("gl_PointSize = 1.0;");
            }
            // Transform feedback sees canonical clip values. Recovering z
            // after 2*z-w loses low bits, even for a perfectly finite vertex.
            #[cfg(feature = "extended-rendering")]
            if let Some(capture) = &self.dialect.layout.capture {
                if capture.only {
                    self.line("}");
                    return;
                }
                if capture.extra_position.is_some() {
                    self.line("nc_capture_position = gl_Position;");
                }
            }
            self.line("gl_Position.y = -gl_Position.y;\ngl_Position.z = 2.0 * gl_Position.z - gl_Position.w;");
        }
        self.line("}");
    }
}
