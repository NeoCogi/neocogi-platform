//! WGSL source and helpers, independent of native WGPU activation.

use super::writer::traversal::{Writer, Dialect};
use crate::render::{compiler::CompileError, semantics::*};
use neocogi_platform_contracts::render::shader::{ast::ProgramView, ir::*, ShaderQualifier};
use neocogi_platform_contracts::render::abi::GpuShaderStage;

use std::collections::BTreeSet;

#[cfg(feature = "extended-rendering")]
#[path = "interstage.rs"]
mod interstage;
#[cfg(feature = "extended-rendering")]
#[path = "math.rs"]
mod math;
/// Native helpers must be ordered by semantic type, independently of
/// the order of first use or the allocation order of checked rows.
#[derive(Default)]
struct Wgsl {
    /// Empty for the ordinary direct stage signature.
    #[cfg(feature = "extended-rendering")]
    layout: crate::render::compiler::variant::Layout,
    /// WGSL shift operators and types used by the selected functions, in deterministic order.
    shift_helpers: BTreeSet<(Binary, Ty)>,
    /// Typed WGSL identities required after expansion of selected functions.
    runtime_helpers: BTreeSet<Ty>,
    /// Emit each binary16 helper once, only for programs which use it.
    #[cfg(feature = "extended-rendering")]
    pack_half: bool,
    /// Unpack works independently of pack on downlevel adapters.
    #[cfg(feature = "extended-rendering")]
    unpack_half: bool,
}

/// Lower a borrowed program with an exact upper bound on code bytes.
pub(crate) fn emit(
    view: ProgramView<'_>,
    limit: usize,
    layout: crate::render::compiler::variant::Layout,
) -> Result<crate::render::compiler::Emission, CompileError> {
    let code = neocogi_platform_contracts::render::shader::ShaderCode::Wgsl(encode(view, limit, layout)?);
    let names = Vec::new();
    Ok(crate::render::compiler::Emission { code, names })
}
/// Encode only after the selected arena has passed structural and semantic checks.
fn encode(view: ProgramView<'_>, limit: usize, _layout: crate::render::compiler::variant::Layout) -> Result<String, CompileError> {
    #[cfg(feature = "extended-rendering")]
    {
        // WGSL supports integer loads and size queries. It has no
        // sampler overload for a signed or unsigned color texture.
        for id in 0..view.tables().resources.len() {
            if let Some(info) = view.sampled_texture(id as u32)
                && info.uses_sample
                && matches!(
                    info.sampled.sample,
                    crate::render::abi::GpuSampleType::Sint | crate::render::abi::GpuSampleType::Uint
                )
            {
                return Err(CompileError::Invalid("WGSL integer textures require load or dimensions".into()));
            }
        }
        validate_depth_reads(view.tables())?;
        if view.writes_builtin(ProgramBuiltinIo::PointSize) {
            return Err(CompileError::Invalid("WGSL vertex shaders cannot output point_size".into()));
        }
        if view.reads_builtin(ProgramBuiltinIo::PointCoord) {
            return Err(CompileError::Invalid("WGSL fragment shaders cannot read point_coord".into()));
        }
    }
    let wgsl = Wgsl {
        #[cfg(feature = "extended-rendering")]
        layout: _layout,
        ..Default::default()
    };
    Writer::emit(&super::writer::Context::new(view)?, limit, wgsl)
}
impl Dialect for Writer<'_, Wgsl> {
    const GLSL: bool = false;
    const MUTABLE: &'static str = "var ";
    const IMMUTABLE: &'static str = "let ";
    const LOOP: &'static str = "loop {";
    const FLOAT: &'static str = "f";
    fn signed(v: i32) -> String {
        // The sign is parsed separately, so the magnitude of MIN cannot carry an i suffix.
        if v == i32::MIN { "i32(-2147483648)".into() } else { format!("{v}i") }
    }
    fn bitcast(ty: String) -> String {
        format!("bitcast<{ty}>")
    }
    fn subscript(value: String, count: u32) -> String {
        // WGSL validates folded subscripts even in a branch that cannot run.
        // Only the native operand is bounded. The original capture still decides
        // whether to load or store, so out-of-range accesses never hit an edge.
        // All indexable IR shapes have at least one element.
        format!("min(u32({value}), {}u)", count - 1)
    }
    fn negate_bool(value: String, _: &Ty) -> String {
        format!("(!{value})")
    }
    fn resource_name(&self, r: ProgramResource) -> String {
        format!("nc_r{}", r.symbol_ordinal)
    }
    fn scalar(&self, s: Scalar) -> &'static str {
        match s {
            Scalar::Float => "f32",
            Scalar::Sint => "i32",
            Scalar::Uint => "u32",
            Scalar::Bool => "bool",
        }
    }
    fn ty(&self, t: &Ty) -> String {
        match t {
            Ty::Scalar(s) => self.scalar(*s).into(),
            Ty::Vector(s, n) => {
                format!("vec{n}<{}>", self.scalar(*s))
            }
            Ty::Matrix(c, r) => {
                format!("mat{c}x{r}<f32>")
            }
            Ty::Array(t, n) => {
                format!("array<{}, {n}>", self.ty(t))
            }
            Ty::Struct(i) => format!("nc_s{i}"),
            Ty::Void => "void".into(),
            Ty::Texture(..) => unreachable!("opaque image type cannot be emitted as a value"),
        }
    }

    fn decl(&self, t: &Ty, name: &str) -> String {
        format!("{name}: {}", self.ty(t))
    }
    fn zero(&self, t: &Ty) -> String {
        format!("{}()", self.ty(t))
    }
    fn preamble(&mut self, _entry: ProgramFunction) {
        for ty in &self.m.rows.types {
            let ProgramType::Struct { symbol_ordinal: i, .. } = ty.kind else {
                continue;
            };
            self.line(format!("struct nc_s{i} {{"));
            for (j, field) in self.m.members(i as usize).iter().enumerate() {
                let declaration = self.decl(self.m.ty(field.type_id), &format!("m{j}"));
                let binding = self.m.field(field.type_id, field.binding.into()).binding;
                #[cfg(feature = "extended-rendering")]
                let binding = if self.wrapped() { None } else { binding };
                self.line(format!("{}{declaration},", Self::attribute(&binding)));
            }
            self.line("}");
        }
        #[cfg(feature = "extended-rendering")]
        if self.m.has_textures() || self.m.view.reads_builtin(ProgramBuiltinIo::DepthRange) {
            let group = if self.m.view.header().stage == GpuShaderStage::Vertex { 1 } else { 3 };
            let slot = crate::gpu::resource::metadata::SLOT;
            self.line("struct NcMetadata { levels: array<vec4<u32>,4>, swizzle: array<vec4<u32>,4>, depth: vec4<f32>, }");
            self.line(format!("@group({group}) @binding({slot}) var<uniform> nc_meta: NcMetadata;"));
        }
        #[cfg(feature = "extended-rendering")]
        if self.m.has_textures() {
            self.channel_functions();
        }
        for &r in self.m.bindings() {
            let i = r.symbol_ordinal;
            let name = self.resource_name(r);
            let ty = self.m.ty(r.type_id);
            let group = if r.stage == GpuShaderStage::Vertex { 0 } else { 2 };
            if let Ty::Texture(sampled, _) = ty {
                let scalar = self.scalar(super::writer::sample_scalar(*sampled));
                let dimension = if cfg!(feature = "extended-rendering") {
                    use crate::render::abi::GpuTextureDimension as D;
                    match sampled.dimension {
                        D::D3 => "3d",
                        D::D2Array => "2d_array",
                        D::Cube => "cube",
                        _ => "2d",
                    }
                } else {
                    "2d"
                };
                use crate::render::abi::GpuSampleType as S;
                let texture = match sampled.sample {
                    S::Shadow | S::Depth => format!("texture_depth_{dimension}"),
                    _ => format!("texture_{dimension}<{scalar}>"),
                };
                let sampler = if sampled.sample == S::Shadow { "sampler_comparison" } else { "sampler" };
                self.line(format!(
                    "@group({group}) @binding({}) var {name}: {texture};\n@group({group}) @binding({}) var nc_sampler{i}: {sampler};",
                    r.slot * 2,
                    r.slot * 2 + 1
                ));
            } else {
                self.line(format!("@group({}) @binding({}) var<uniform> {name}: {};", group + 1, r.slot, self.ty(ty)));
            }
        }
    }
    fn finish(&mut self, _entry: ProgramFunction) {
        #[cfg(feature = "extended-rendering")]
        if self.wrapped() {
            self.entry_wrapper(_entry);
        }
        #[cfg(feature = "extended-rendering")]
        if self.dialect.pack_half {
            self.line(include_str!("pack_half.wgsl"));
        }
        #[cfg(feature = "extended-rendering")]
        if self.dialect.unpack_half {
            self.line(include_str!("unpack_half.wgsl"));
        }
        for value in std::mem::take(&mut self.dialect.runtime_helpers) {
            let ty = self.ty(&value);
            let name = self.runtime_name(&value);
            self.line(format!("fn {name}(x: {ty}) -> {ty} {{ return x; }}"));
        }
        for (op, value) in std::mem::take(&mut self.dialect.shift_helpers) {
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
    fn signature(&mut self, f: ProgramFunction, entry: bool) {
        #[cfg(feature = "extended-rendering")]
        let entry = entry && !self.wrapped();
        let index = f.symbol_ordinal;
        let attr = |binding: &Option<Binding>| if entry { Self::attribute(binding) } else { String::new() };
        let params = self.parameters(f, attr);
        let decoration = if !entry {
            ""
        } else if self.m.view.header().stage == GpuShaderStage::Vertex {
            "@vertex "
        } else {
            "@fragment "
        };
        let result = self.m.field(f.result_type, f.result_binding.into());
        let result = if result.ty == Ty::Void {
            String::new()
        } else {
            format!(" -> {}{}", attr(&result.binding), self.ty(&result.ty))
        };
        self.line(format!("{decoration}fn nc_f{index}({params}){result} {{"));
    }
    fn runtime(&mut self, value: String, ty: &Ty) -> String {
        self.dialect.runtime_helpers.insert(ty.clone());
        format!("{}({value})", self.runtime_name(ty))
    }
    fn shift(&mut self, op: Binary, left: String, right: String, value: &Ty, _: &Ty) -> String {
        // Runtime parameters permit defined bit discard even after expansion.
        let name = self.shift_name(op, value);
        self.dialect.shift_helpers.insert((op, value.clone()));
        format!("{name}({left}, {right})")
    }
    fn special(&mut self, op: Binary, left: &str, right: &str, a: &Ty, b: &Ty, result: &Ty) -> Option<String> {
        if op == Binary::Divide
            && let Ty::Matrix(columns, _) = *result
        {
            // WGSL has no matrix division. Rebuild by columns after capturing once.
            let left = self.snapshot(a, left);
            let right = self.snapshot(b, right);
            let columns = (0..columns).map(|i| format!("{left}[{i}] / {right}")).collect::<Vec<_>>();
            Some(format!("{}({})", self.ty(result), columns.join(", ")))
        } else {
            None
        }
    }
    fn intrinsic(&mut self, op: Builtin, args: &[ExprId], ty: &Ty, a: Vec<String>) -> String {
        use Builtin::*;
        if let Texture(op) = op {
            return self.texture(op, args, ty, &a);
        }
        #[cfg(feature = "extended-rendering")]
        let mut a = a;
        #[cfg(feature = "extended-rendering")]
        {
            if op == Mix && self.m.result(args[2]).scalar() == Some(Scalar::Bool) {
                return format!("select({}, {}, {})", a[0], a[1], a[2]);
            }
            if ty.lanes() > 1 && matches!(op, Min | Max | Clamp | Mix) {
                // WGSL comparisons require equal widths. The scalar bounds
                // of clamp are admitted as a pair by the signature checker.
                for (value, id) in a.iter_mut().zip(args).skip(1) {
                    if self.m.result(*id).lanes() == 1 {
                        *value = format!("{}({value})", self.ty(ty));
                    }
                }
            }
            if self.m.result(args[0]).lanes() == 1 {
                match op {
                    Dot => return format!("({} * {})", a[0], a[1]),
                    Normalize => return format!("sign({})", a[0]),
                    Reflect => return format!("reflect(vec2<f32>({}, 0.0), vec2<f32>({}, 0.0)).x", a[0], a[1]),
                    _ => {}
                }
            }
        }
        if op == Select {
            return format!("select({}, {}, {})", a[0], a[1], a[2]);
        }
        let name = match op {
            #[cfg(feature = "extended-rendering")]
            Math(op) => return self.math(op, args, ty, a),
            #[cfg(feature = "extended-rendering")]
            Modf => {
                let value = self.inferred(format!("modf({})", a[0]));
                return format!("{}({value}.fract, {value}.whole)", self.ty(ty));
            }
            Abs => "abs",
            Min => "min",
            Max => "max",
            Clamp => "clamp",
            Floor => "floor",
            Ceil => "ceil",
            Fract => "fract",
            Round => "round",
            Trunc => "trunc",
            Sqrt => "sqrt",
            InverseSqrt => "inverseSqrt",
            Sin => "sin",
            Cos => "cos",
            Tan => "tan",
            Asin => "asin",
            Acos => "acos",
            Atan => "atan",
            Atan2 => "atan2",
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
            Dpdx => "dpdx",
            Dpdy => "dpdy",
            Fwidth => "fwidth",
            All => "all",
            Any => "any",
            _ => unreachable!(),
        };
        format!("{name}({})", a.join(", "))
    }
}
impl Writer<'_, Wgsl> {
    /// Interface qualifiers are emitted only on WGSL entry parameters and structure members.
    fn attribute(binding: &Option<Binding>) -> String {
        match binding {
            Some(Binding::Builtin(b)) => format!(
                "@builtin({}) ",
                match b {
                    BuiltinIo::Position => "position",
                    BuiltinIo::VertexIndex => "vertex_index",
                    BuiltinIo::InstanceIndex => "instance_index",
                    BuiltinIo::FrontFacing => "front_facing",
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::FragDepth => "frag_depth",
                    // Unused structure members can carry declarations for a
                    // different entry. The selected entry was checked in encode.
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::PointSize | BuiltinIo::PointCoord | BuiltinIo::DepthRange => return String::new(),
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
}

/// WGSL has no depth gradient or bias overload. Its explicit comparison
/// level is fixed to zero and raw depth takes an integer level. Keep an
/// exact subset without silently changing the source's LOD calculation.
#[cfg(feature = "extended-rendering")]
fn validate_depth_reads(rows: &neocogi_platform_contracts::render::shader::ast::ProgramTables) -> Result<(), CompileError> {
    use crate::render::abi::GpuSampleType as S;
    for expr in &rows.expressions {
        let ProgramExprKind::Builtin { op, args } = expr.kind else { continue };
        let Some(TextureOp::Sample { lod, comparison, .. }) = TextureOp::from_tag(op) else {
            continue;
        };
        let ids = rows.arguments(args);
        let ProgramType::Texture { sampled, .. } = rows.result(ids[0]) else {
            unreachable!("validated texture")
        };
        if !matches!(sampled.sample, S::Depth | S::Shadow) || lod == TextureLod::Implicit {
            continue;
        }
        if lod == TextureLod::Level
            && let ProgramExprKind::Literal(ProgramLiteral::Float(bits)) = rows.expression(ids[2 + usize::from(comparison)]).kind
        {
            let value = f32::from_bits(bits);
            if value == 0.0 || (!comparison && value.fract() == 0.0 && (i32::MIN as f32..i32::MAX as f32).contains(&value)) {
                continue;
            }
        }
        return Err(CompileError::Invalid(
            "WGSL depth sampling requires implicit LOD, a literal integer depth level or comparison level zero".into(),
        ));
    }
    Ok(())
}
