//! WGSL arithmetic which differs from the GLSL ES surface.
use super::*;
use neocogi_platform_contracts::render::shader::ast::Math;

/// A minor of a 2x2, 3x3 or 4x4 column-major matrix. The cofactor
/// transpose here is intentional. Inverse column c, row r deletes
/// row c and column r from the source matrix.
fn cofactor(m: &str, n: u8, c: u8, r: u8) -> String {
    let cols = (0..n).filter(|&i| i != r);
    let rows = (0..n).filter(|&i| i != c);
    let sign = if (c + r).is_multiple_of(2) { "" } else { "-" };
    if n == 2 {
        return format!("{sign}{m}[{}][{}]", 1 - r, 1 - c);
    }
    let entries = cols.flat_map(|j| rows.clone().map(move |k| format!("{m}[{j}][{k}]"))).collect::<Vec<_>>();
    let d = n - 1;
    format!("{sign}determinant(mat{d}x{d}<f32>({}))", entries.join(", "))
}

impl Writer<'_, Wgsl> {
    /// Materialize repeated operands once. The generated matrix expressions
    /// have fixed size per operation and share the normal code budget.
    pub(super) fn math(&mut self, op: Math, args: &[ExprId], ty: &Ty, mut a: Vec<String>) -> String {
        use Math::*;
        let result = self.ty(ty);
        let input = self.m.result(args[0]);
        if matches!(op, Step | Smoothstep) && input.lanes() != ty.lanes() {
            for edge in &mut a[..args.len() - 1] {
                *edge = format!("{result}({edge})");
            }
        }
        let name = match op {
            Mod => {
                let x = self.snapshot(input, &a[0]);
                let y = self.snapshot(self.m.result(args[1]), &a[1]);
                return format!("({x} - {y} * floor({x} / {y}))");
            }
            IsNan | IsInf => {
                // Clear the sign, then compare exponent and significand as
                // integers. Vector comparisons return one boolean per lane.
                let u = match ty.lanes() {
                    1 => "u32".to_string(),
                    n => format!("vec{n}<u32>"),
                };
                let compare = if op == IsNan { ">" } else { "==" };
                return format!("((bitcast<{u}>({}) & {u}(0x7fffffffu)) {compare} {u}(0x7f800000u))", a[0]);
            }
            MatrixCompMult | OuterProduct => {
                let Ty::Matrix(columns, _) = *ty else { unreachable!() };
                let x = self.snapshot(input, &a[0]);
                let y = self.snapshot(self.m.result(args[1]), &a[1]);
                let columns = (0..columns)
                    .map(|c| match op {
                        OuterProduct => format!("{x} * {y}[{c}]"),
                        _ => format!("{x}[{c}] * {y}[{c}]"),
                    })
                    .collect::<Vec<_>>();
                return format!("{result}({})", columns.join(", "));
            }
            Inverse => {
                let Ty::Matrix(n, _) = *ty else { unreachable!() };
                let m = self.snapshot(input, &a[0]);
                let det = self.snapshot(&Ty::Scalar(Scalar::Float), &format!("determinant({m})"));
                let mut columns = Vec::new();
                for c in 0..n {
                    let entries = (0..n).map(|r| cofactor(&m, n, c, r)).collect::<Vec<_>>();
                    columns.push(format!("vec{n}<f32>({}) / {det}", entries.join(", ")));
                }
                return format!("{result}({})", columns.join(", "));
            }
            FloatBitsToInt | FloatBitsToUint | IntBitsToFloat | UintBitsToFloat => return format!("bitcast<{result}>({})", a[0]),
            // WGSL only exposes vector geometric functions. A zero second
            // component preserves the one-component dot product.
            FaceForward | Refract if ty.lanes() == 1 => {
                let (name, vectors) = if op == FaceForward { ("faceForward", 3) } else { ("refract", 2) };
                for x in &mut a[..vectors] {
                    *x = format!("vec2<f32>({x}, 0.0)");
                }
                return format!("{name}({}).x", a.join(", "));
            }
            FaceForward => "faceForward",
            RoundEven => "round",
            PackSnorm2x16 => "pack2x16snorm",
            PackUnorm2x16 => "pack2x16unorm",
            // Native half packing requires SHADER_F16_IN_F32 on wgpu.
            // The integer implementation works on downlevel adapters too.
            PackHalf2x16 => {
                self.dialect.pack_half = true;
                "nc_pack_halves"
            }
            UnpackSnorm2x16 => "unpack2x16snorm",
            UnpackUnorm2x16 => "unpack2x16unorm",
            UnpackHalf2x16 => {
                self.dialect.unpack_half = true;
                "nc_unpack_halves"
            }
            Radians | Degrees | Sinh | Cosh | Tanh | Asinh | Acosh | Atanh | Sign | Step | Smoothstep | Refract | Transpose | Determinant => op.name(),
        };
        format!("{name}({})", a.join(", "))
    }
}
