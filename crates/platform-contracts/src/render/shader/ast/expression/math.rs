//! Extended arithmetic signatures shared by the source checker and V3 reader.
//! All are eager, derivative-free operations in either stage with no required
//! constant arguments. Operand zero crosses a runtime boundary so literal-only
//! subexpressions obey the same domain rules as ordinary shader values.
use super::{I, S, T, lanes};

/// Keep the spelling, closed writer key and ABI conversion together. Unknown
/// wire tags must fail before a writer sees them.
macro_rules! operations {
    ($( $op:ident => $name:literal, )*) => {
        /// Extended arithmetic with a scalar, vector or matrix result.
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum Math {
            $(#[doc = concat!("The `", $name, "` operation.")] $op,)*
        }
        impl Math {
            /// Operations in declaration order for signature tests.
            pub const ALL: &'static [Self] = &[$(Self::$op,)*];
            /// Both source languages use the GLSL ES spellings.
            pub fn parse(name: &str) -> Option<Self> {
                match name { $($name => Some(Self::$op),)* _ => None }
            }
            /// Name emitted for a native GLSL ES call.
            pub fn name(self) -> &'static str {
                match self { $(Self::$op => $name,)* }
            }
            /// Convert a checked operation to its V3 wire tag.
            pub fn tag(self) -> I {
                match self { $(Self::$op => I::$op,)* }
            }
            /// Select only an operation with a known extended signature.
            pub fn from_tag(tag: I) -> Option<Self> {
                match tag { $(I::$op => Some(Self::$op),)* _ => None }
            }
        }
    }
}
operations! {
    Radians => "radians",
    Degrees => "degrees",
    Sinh => "sinh",
    Cosh => "cosh",
    Tanh => "tanh",
    Asinh => "asinh",
    Acosh => "acosh",
    Atanh => "atanh",
    Sign => "sign",
    RoundEven => "roundEven",
    Mod => "mod",
    Step => "step",
    Smoothstep => "smoothstep",
    IsNan => "isnan",
    IsInf => "isinf",
    FaceForward => "faceforward",
    Refract => "refract",
    MatrixCompMult => "matrixCompMult",
    OuterProduct => "outerProduct",
    Transpose => "transpose",
    Determinant => "determinant",
    Inverse => "inverse",
    FloatBitsToInt => "floatBitsToInt",
    FloatBitsToUint => "floatBitsToUint",
    IntBitsToFloat => "intBitsToFloat",
    UintBitsToFloat => "uintBitsToFloat",
    PackSnorm2x16 => "packSnorm2x16",
    PackUnorm2x16 => "packUnorm2x16",
    PackHalf2x16 => "packHalf2x16",
    UnpackSnorm2x16 => "unpackSnorm2x16",
    UnpackUnorm2x16 => "unpackUnorm2x16",
    UnpackHalf2x16 => "unpackHalf2x16",
}

/// Compute the native value layout. Uniform blocks apply std140 separately.
fn matrix(columns: u8, rows: u8) -> T {
    T::Matrix {
        columns,
        rows,
        column_stride: if rows == 2 { 8 } else { 16 },
    }
}

/// All floating-point generic types, excluding matrices.
fn float(t: T) -> bool {
    t.width().is_some() && t.component() == Some(S::Float)
}

impl Math {
    /// Resolve one overload on previously admitted value types. Vector
    /// broadcasts are restricted to the specific scalar positions below.
    pub fn result(self, args: &[T]) -> Option<T> {
        use Math::*;
        let f = T::Scalar(S::Float);
        let u = T::Scalar(S::Uint);
        let a = *args.first()?;
        let cast = |from, to| (args.len() == 1 && a.component() == Some(from)).then_some(lanes(to, a.width()?));
        let square = matches!(a, T::Matrix{columns,rows,..} if rows == columns);
        match self {
            Radians | Degrees | Sinh | Cosh | Tanh | Asinh | Acosh | Atanh | RoundEven => (args.len() == 1 && float(a)).then_some(a),
            Sign => (args.len() == 1 && (float(a) || matches!(a, T::Scalar(S::Sint) | T::Vector { scalar: S::Sint, .. }))).then_some(a),
            Mod => (args.len() == 2 && float(a) && (args[1] == a || args[1] == f)).then_some(a),
            Step | Smoothstep => {
                let x = *args.last()?;
                let edges = if self == Step { 1 } else { 2 };
                (args.len() == edges + 1 && float(x) && (a == x || a == f) && args[..edges].iter().all(|&t| t == a)).then_some(x)
            }
            IsNan | IsInf => (args.len() == 1 && float(a)).then_some(lanes(S::Bool, a.width()?)),
            FaceForward => (float(a) && args == [a, a, a]).then_some(a),
            Refract => (float(a) && args == [a, a, f]).then_some(a),
            MatrixCompMult => (matches!(a, T::Matrix { .. }) && args == [a, a]).then_some(a),
            OuterProduct => match args {
                [T::Vector { scalar: S::Float, lanes: rows }, T::Vector { scalar: S::Float, lanes: columns }] => Some(matrix(*columns, *rows)),
                _ => None,
            },
            Transpose => match args {
                [T::Matrix { columns, rows, .. }] => Some(matrix(*rows, *columns)),
                _ => None,
            },
            Determinant => (args.len() == 1 && square).then_some(f),
            Inverse => (args.len() == 1 && square).then_some(a),
            FloatBitsToInt => cast(S::Float, S::Sint),
            FloatBitsToUint => cast(S::Float, S::Uint),
            IntBitsToFloat => cast(S::Sint, S::Float),
            UintBitsToFloat => cast(S::Uint, S::Float),
            PackSnorm2x16 | PackUnorm2x16 | PackHalf2x16 => (args == [lanes(S::Float, 2)]).then_some(u),
            UnpackSnorm2x16 | UnpackUnorm2x16 | UnpackHalf2x16 => (args == [u]).then_some(lanes(S::Float, 2)),
        }
    }
}
