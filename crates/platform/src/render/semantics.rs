//! Semantic keys used for checked arithmetic and native type caches.
//! These hold no syntax, occurrences, renderer state or source names.
//! Scalar and operation ordering is stable even if arena allocation changes.
pub(crate) use neocogi_platform_contracts::render::shader::ast::{TextureLod, TextureOp};
use neocogi_platform_contracts::render::shader::{ast::ProgramTables, ir::*, IoLocation, IoShape, ShaderScalar, ShaderQualifier};

/// Scalar families are deliberately limited to portable 32-bit values and booleans.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) enum Scalar {
    /// IEEE 32-bit floating-point components; source literals must be finite.
    Float,
    /// Signed two-complement 32-bit integers.
    Sint,
    /// Unsigned 32-bit integers.
    Uint,
    /// Boolean values, excluded from uniform storage.
    Bool,
}
/// Concrete, finite value types; structures refer to prior declarations only.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(crate) enum Ty {
    /// One portable scalar value.
    Scalar(Scalar),
    /// Scalar family and lane count in 2..4.
    Vector(Scalar, u8),
    /// Column count and row count in 2..4, with f32 components.
    Matrix(u8, u8),
    /// Finite element type and fixed length in 1..4096.
    Array(Box<Ty>, u32),
    /// Index of a previously declared nonrecursive structure.
    Struct(usize),
    /// Absence of a helper result; never a storable value.
    Void,
    /// Number of contiguous pairs in the source declaration. A constant
    /// element reference preserves its declaration type until native emission.
    Texture(crate::render::abi::GpuSampledType, u32),
}
impl Ty {
    /// Component family, excluding composites and void.
    pub fn scalar(&self) -> Option<Scalar> {
        match self {
            Self::Scalar(s) | Self::Vector(s, _) => Some(*s),
            Self::Matrix(..) => Some(Scalar::Float),
            _ => None,
        }
    }
    /// Number of scalar/vector lanes; matrices and aggregates are not vectors.
    pub fn lanes(&self) -> u8 {
        match self {
            Self::Vector(_, n) => *n,
            _ => 1,
        }
    }
    /// Normalize one location declaration before splitting it into logical
    /// leaves. Source checking and native lowering use the same column order.
    pub(crate) fn location(&self, location: u32, qualifier: Option<ShaderQualifier>) -> Option<IoLocation> {
        let (element, elements) = match self {
            #[cfg(feature = "extended-rendering")]
            Self::Array(element, count) => (element.as_ref(), u8::try_from(*count).ok()?),
            _ => (self, 1),
        };
        let (scalar, components, columns) = match element {
            Self::Scalar(s) => (*s, 1, 1),
            Self::Vector(s, n) => (*s, *n, 1),
            #[cfg(feature = "extended-rendering")]
            Self::Matrix(c, r) => (Scalar::Float, *r, *c),
            _ => return None,
        };
        let (kind, default) = match scalar {
            Scalar::Float => (ShaderScalar::Float32, ShaderQualifier::PerspectiveCenter),
            Scalar::Sint => (ShaderScalar::Sint32, ShaderQualifier::Flat),
            Scalar::Uint => (ShaderScalar::Uint32, ShaderQualifier::Flat),
            Scalar::Bool => return None,
        };
        Some(IoLocation {
            location,
            first_location: location,
            columns,
            elements,
            shape: IoShape { kind, components },
            qualifier: qualifier.unwrap_or(default),
        })
    }

    /// Boolean shape used by SPIR-V comparisons and vector selection.
    #[cfg(feature = "vulkan")]
    pub fn boolean(&self) -> Ty {
        if self.lanes() == 1 {
            Ty::Scalar(Scalar::Bool)
        } else {
            Ty::Vector(Scalar::Bool, self.lanes())
        }
    }
}
/// An explicit location or one of the supported graphics builtins.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Binding {
    /// Normalized reflection validated when the location is declared.
    Location(IoLocation),
    /// Stage/direction/type-checked graphics builtin.
    Builtin(BuiltinIo),
}
/// Stage IO with exact required value types.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum BuiltinIo {
    /// Vertex clip output or fragment framebuffer-position input, always vec4.
    Position,
    /// Vertex input u32 index, including the native base vertex.
    VertexIndex,
    /// Vertex input u32 instance index.
    InstanceIndex,
    /// Fragment input bool with the renderer's canonical winding.
    FrontFacing,
    /// Fragment output replacing interpolated depth.
    #[cfg(feature = "extended-rendering")]
    FragDepth,
    /// Vertex float output specifying a point diameter in pixels.
    #[cfg(feature = "extended-rendering")]
    PointSize,
    /// Fragment vec2 input with a top-left origin inside the current point.
    #[cfg(feature = "extended-rendering")]
    PointCoord,
    /// Both stages can read the effective near, far and far minus near.
    #[cfg(feature = "extended-rendering")]
    DepthRange,
}
/// Literal bits avoid host Debug formatting and retain exact scalar type.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Literal {
    /// Finite f32 value, emitted with Display or exact binary bits.
    Float(f32),
    /// Exact signed integer bits.
    Sint(i32),
    /// Exact unsigned integer bits.
    Uint(u32),
    /// Explicit true or false, without numeric conversion.
    Bool(bool),
}
/// Unary operators are validated before emission.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Unary {
    /// Sign negation for floating-point or signed-integer scalars/vectors.
    Negate,
    /// Componentwise boolean negation.
    Not,
    /// Componentwise 32-bit integer complement.
    Complement,
}
/// Bits consumed from each unsigned shift-count lane by every 32-bit target.
pub(crate) const SHIFT_COUNT_MASK: u32 = u32::BITS - 1;

/// Binary operators with backend-independent semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Binary {
    /// Numeric addition, including compatible matrices and scalar broadcasts.
    Add,
    /// Numeric subtraction, including compatible matrices and scalar broadcasts.
    Subtract,
    /// Componentwise numeric multiplication or dimension-checked matrix product.
    Multiply,
    /// Numeric quotient, with matrix/scalar division lowered by columns.
    Divide,
    /// Integer remainder using truncation. Signed lanes return zero for a zero
    /// divisor and for the minimum signed value with divisor minus one.
    Remainder,
    /// Componentwise equality, producing the corresponding boolean shape.
    Equal,
    /// Componentwise inequality, producing the corresponding boolean shape.
    NotEqual,
    /// Numeric componentwise ordering.
    Less,
    /// Numeric componentwise nonstrict ordering.
    LessEqual,
    /// Numeric componentwise reverse ordering.
    Greater,
    /// Numeric componentwise reverse nonstrict ordering.
    GreaterEqual,
    /// Scalar boolean conjunction with short-circuit evaluation.
    And,
    /// Scalar boolean disjunction with short-circuit evaluation.
    Or,
    /// Componentwise integer bit intersection.
    BitAnd,
    /// Componentwise integer bit union.
    BitOr,
    /// Componentwise integer exclusive bit union.
    Xor,
    /// Integer left shift discarding high bits, with a masked same-shaped unsigned count.
    ShiftLeft,
    /// Arithmetic signed or logical unsigned right shift with a masked count.
    ShiftRight,
}
/// Derive conversions from the closed set of compact operations. The
/// extended arithmetic table owns its own wire mapping and signatures.
macro_rules! builtins {
    ($( $(#[$doc:meta])* $op:ident, )*) => {
        /// Checked operations shared by the compiler and native writers.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub(crate) enum Builtin {
            $($(#[$doc])* $op,)*
            /// Paired image operation with its own operand and effect rules.
            Texture(TextureOp),
            /// A checked extended arithmetic operation.
            #[cfg(feature = "extended-rendering")]
            Math(neocogi_platform_contracts::render::shader::ast::Math),
            /// The only arithmetic intrinsic with an aggregate result.
            #[cfg(feature = "extended-rendering")]
            Modf,
        }
        impl From<Builtin> for ProgramBuiltin {
            fn from(op: Builtin) -> Self {
                match op {
                    Builtin::Texture(op) => op.tag(),
                    $(Builtin::$op => Self::$op,)*
                    #[cfg(feature = "extended-rendering")]
                    Builtin::Math(math) => math.tag(),
                    #[cfg(feature = "extended-rendering")]
                    Builtin::Modf => Self::Modf,
                }
            }
        }
        impl Builtin {
            /// Only used for a program already checked against this profile.
            pub(crate) fn from_tag(tag: ProgramBuiltin) -> Self {
                if let Some(op) = TextureOp::from_tag(tag) {
                    return Self::Texture(op);
                }
                match tag {
                    $(ProgramBuiltin::$op => Self::$op,)*
                    #[cfg(feature = "extended-rendering")]
                    ProgramBuiltin::Modf => Self::Modf,
                    #[cfg(feature = "extended-rendering")]
                    _ => Self::Math(neocogi_platform_contracts::render::shader::ast::Math::from_tag(tag).expect("checked arithmetic")),
                    #[cfg(not(feature = "extended-rendering"))]
                    _ => unreachable!("checked operation"),
                }
            }
        }
    }
}
builtins! {
    /// Absolute value for signed or floating-point values.
    Abs,
    /// Componentwise numeric minimum.
    Min,
    /// Componentwise numeric maximum.
    Max,
    /// Componentwise numeric lower/upper clamping.
    Clamp,
    /// Round f32 values toward negative infinity.
    Floor,
    /// Round f32 values toward positive infinity.
    Ceil,
    /// Fractional part relative to floor.
    Fract,
    /// Round f32 values to nearest with even ties.
    Round,
    /// Round f32 values toward zero.
    Trunc,
    /// Componentwise floating-point square root.
    Sqrt,
    /// Componentwise reciprocal square root.
    InverseSqrt,
    /// Componentwise sine in radians.
    Sin,
    /// Componentwise cosine in radians.
    Cos,
    /// Componentwise tangent in radians.
    Tan,
    /// Componentwise inverse sine.
    Asin,
    /// Componentwise inverse cosine.
    Acos,
    /// Componentwise inverse tangent.
    Atan,
    /// Two-argument componentwise inverse tangent.
    Atan2,
    /// Componentwise natural exponential.
    Exp,
    /// Componentwise base-two exponential.
    Exp2,
    /// Componentwise natural logarithm.
    Log,
    /// Componentwise base-two logarithm.
    Log2,
    /// Componentwise floating-point power.
    Pow,
    /// Floating-point vector dot product producing f32.
    Dot,
    /// Three-component floating-point vector cross product.
    Cross,
    /// Floating-point vector unit-direction operation.
    Normalize,
    /// Scalar/vector Euclidean length producing f32.
    Length,
    /// Distance between same-shaped floating-point vectors.
    Distance,
    /// Floating-point vector reflection about a supplied normal.
    Reflect,
    /// Componentwise floating-point linear interpolation.
    Mix,
    /// Eager scalar/vector selection controlled by scalar or vector booleans.
    Select,
    /// Canonical fragment X derivative.
    Dpdx,
    /// Canonical signed fragment Y derivative.
    Dpdy,
    /// Sum of absolute X/Y derivatives.
    Fwidth,
    /// Boolean-vector conjunction producing scalar bool.
    All,
    /// Boolean-vector disjunction producing scalar bool.
    Any,
}

/// Require an explicit case for every source operation, independent of its
/// Rust discriminant. Only admitted tags may be converted back to keys.
macro_rules! tags {
    ($(#[$attr:meta])* $old:ident,$new:ident,$($name:ident),+ $(,)?)=>{
        impl From<$old> for $new {
            fn from(tag:$old)->Self{match tag{$($old::$name=>$new::$name),+}}
        }
        impl $old {
            /// Only called on an internally generated or admitted tag.
            $(#[$attr])*
            pub(crate) fn from_tag(tag:$new)->Self{
                match tag{$($new::$name=>Self::$name),+, _=>unreachable!("checked discriminant")}
            }
        }
    }
}
tags!(Scalar, ProgramScalar, Float, Sint, Uint, Bool);
#[cfg(not(feature = "extended-rendering"))]
tags!(BuiltinIo, ProgramBuiltinIo, Position, VertexIndex, InstanceIndex, FrontFacing);
#[cfg(feature = "extended-rendering")]
tags!(
    BuiltinIo,
    ProgramBuiltinIo,
    Position,
    VertexIndex,
    InstanceIndex,
    FrontFacing,
    FragDepth,
    PointSize,
    PointCoord,
    DepthRange
);
tags!(Unary, ProgramUnary, Negate, Not, Complement);
tags!(
    Binary,
    ProgramBinary,
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Equal,
    NotEqual,
    Less,
    LessEqual,
    Greater,
    GreaterEqual,
    And,
    Or,
    BitAnd,
    BitOr,
    Xor,
    ShiftLeft,
    ShiftRight
);

/// Portable row type back to a semantic type key for arithmetic and native type caches.
/// Arrays contain no array elements, so at most one further lookup is needed.
pub(crate) fn semantic(t: &ProgramTables, id: TypeId) -> Ty {
    use ProgramType as T;
    match t.kind(id) {
        T::Scalar(s) => Ty::Scalar(Scalar::from_tag(s)),
        T::Vector { scalar, lanes } => Ty::Vector(Scalar::from_tag(scalar), lanes),
        T::Matrix { columns, rows, .. } => Ty::Matrix(columns, rows),
        T::Array { element_type, count, .. } => Ty::Array(Box::new(semantic(t, element_type)), count),
        T::Struct { symbol_ordinal, .. } => Ty::Struct(symbol_ordinal as usize),
        T::Void => Ty::Void,
        T::Texture { sampled, count } => Ty::Texture(sampled, count),
    }
}

impl From<Literal> for ProgramLiteral {
    fn from(value: Literal) -> Self {
        match value {
            Literal::Float(v) => Self::Float(v.to_bits()),
            Literal::Bool(v) => Self::Bool(v),
            Literal::Uint(v) => Self::Uint(v),
            Literal::Sint(v) => Self::Sint(v),
        }
    }
}
impl From<ProgramLiteral> for Literal {
    fn from(value: ProgramLiteral) -> Self {
        match value {
            ProgramLiteral::Float(v) => Self::Float(f32::from_bits(v)),
            ProgramLiteral::Bool(v) => Self::Bool(v),
            ProgramLiteral::Uint(v) => Self::Uint(v),
            ProgramLiteral::Sint(v) => Self::Sint(v),
        }
    }
}
