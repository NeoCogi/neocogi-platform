//! Allocation-free conversion to the canonical little-endian texture payload.
//! The component arrays are interleaved in R, G, B, A order as present.
//! Validate the entire input before touching the output, even for a bad
//! component at the end of a multi-pixel image.

use super::{GpuTextureClass as Class, GpuTextureFormat as F, GpuTextureFormatInfo};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

/// Borrowed components for an exact number of texels or compressed blocks.
#[derive(Clone, Copy, Debug)]
pub enum PixelSlice<'a> {
    /// Encoded unsigned normalized bytes, including already encoded sRGB.
    /// Packed normalized formats quantize each channel from its byte value.
    U8(&'a [u8]),
    /// Signed integer colors. Each lane must fit its destination width.
    I32(&'a [i32]),
    /// Unsigned integer colors, including RGB10_A2UI.
    U32(&'a [u32]),
    /// Linear floating colors or normalized depth. Normalized channels
    /// clamp before quantization. sRGB conversion excludes the alpha channel.
    F32(&'a [f32]),
    /// Normalized depth and stencil pairs for D24S8 and D32FS8.
    DepthStencil(&'a [(f32, u8)]),
    /// Whole ETC2 or EAC blocks in the format's defined byte order.
    Blocks(&'a [u8]),
}

/// Encode exactly `dst.len()` bytes. The caller chooses the region and
/// supplies tightly packed components. A size, type or range error leaves
/// `dst` unchanged. Stencil8 is a renderbuffer and has no texture payload.
pub fn encode_pixels(src: PixelSlice<'_>, format: F, dst: &mut [u8]) -> Result<(), NcStatus> {
    let info = format.info()?;
    let stride = usize::from(info.bytes);
    let lanes = usize::from(info.components);
    if !dst.len().is_multiple_of(stride) || info.class == Class::Stencil {
        return Err(NC_E_INVALID_ARG);
    }
    let count = dst.len() / stride;
    if info.compressed() {
        let PixelSlice::Blocks(bytes) = src else { return Err(NC_E_INVALID_ARG) };
        if bytes.len() != dst.len() {
            return Err(NC_E_INVALID_ARG);
        }
        dst.copy_from_slice(bytes);
        return Ok(());
    }
    let components = count.checked_mul(lanes).ok_or(NC_E_OUT_OF_RANGE)?;
    match src {
        PixelSlice::DepthStencil(values) if info.class == Class::DepthStencil && values.len() == count => {
            if values.iter().any(|(z, _)| !z.is_finite()) {
                return Err(NC_E_OUT_OF_RANGE);
            }
            for (&(z, s), out) in values.iter().zip(dst.chunks_exact_mut(stride)) {
                if format == F::Depth24Stencil8 {
                    out.copy_from_slice(&((unorm(z, 24) << 8) | u32::from(s)).to_le_bytes());
                } else {
                    out[..4].copy_from_slice(&z.clamp(0., 1.).to_le_bytes());
                    out[4..].copy_from_slice(&u32::from(s).to_le_bytes());
                }
            }
        }
        PixelSlice::I32(values) if info.class == Class::Sint && values.len() == components => {
            let n = stride / lanes;
            let shift = 32 - 8 * n;
            if values.iter().any(|&v| (v << shift) >> shift != v) {
                return Err(NC_E_OUT_OF_RANGE);
            }
            for (&v, out) in values.iter().zip(dst.chunks_exact_mut(n)) {
                out.copy_from_slice(&v.to_le_bytes()[..n]);
            }
        }
        PixelSlice::U32(values) if info.class == Class::Uint && values.len() == components => {
            if format == F::Rgb10A2Uint {
                let colors = values.as_chunks::<4>().0;
                if colors.iter().any(|&[r, g, b, a]| (r | g | b) > 1023 || a > 3) {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                for (&[r, g, b, a], out) in colors.iter().zip(dst.as_chunks_mut::<4>().0) {
                    *out = (r | g << 10 | b << 20 | a << 30).to_le_bytes();
                }
            } else {
                let n = stride / lanes;
                if values.iter().any(|&v| v > u32::MAX >> (32 - 8 * n)) {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                for (&v, out) in values.iter().zip(dst.chunks_exact_mut(n)) {
                    out.copy_from_slice(&v.to_le_bytes()[..n]);
                }
            }
        }
        PixelSlice::U8(values)
            if values.len() == components && matches!(format, F::R8Unorm | F::Rg8Unorm | F::Rgb8Unorm | F::Rgba8Unorm | F::Rgb8Srgb | F::Rgba8Srgb) =>
        {
            dst.copy_from_slice(values);
        }
        PixelSlice::U8(values) if values.len() == components && matches!(format, F::Rgb565Unorm | F::Rgba4Unorm | F::Rgb5A1Unorm | F::Rgb10A2Unorm) => {
            for (pixel, out) in values.chunks_exact(lanes).zip(dst.chunks_exact_mut(stride)) {
                let mut color = [0.0; 4];
                for (v, &byte) in color.iter_mut().zip(pixel) {
                    *v = f32::from(byte) / 255.;
                }
                encode_float(&color, format, info, out);
            }
        }
        PixelSlice::F32(values) if values.len() == components && matches!(info.class, Class::Float | Class::Depth) => {
            if !matches!(
                format,
                F::R16Float | F::Rg16Float | F::Rgb16Float | F::Rgba16Float | F::R32Float | F::Rg32Float | F::Rgb32Float | F::Rgba32Float | F::R11G11B10Float
            ) && values.iter().any(|v| !v.is_finite())
            {
                return Err(NC_E_OUT_OF_RANGE);
            }
            for (pixel, out) in values.chunks_exact(lanes).zip(dst.chunks_exact_mut(stride)) {
                encode_float(pixel, format, info, out);
            }
        }
        _ => return Err(NC_E_INVALID_ARG),
    }
    Ok(())
}

/// Binary64 holds the exact product for any binary32 input and at
/// most 24 bits of normalized precision. Round once on the final grid.
fn unorm(value: f32, bits: u32) -> u32 {
    (f64::from(value.clamp(0., 1.)) * f64::from((1u32 << bits) - 1)).round_ties_even() as u32
}

/// Encode one validated floating or normalized pixel. The packed formats
/// have distinct orders even when their total texel width is the same.
fn encode_float(v: &[f32], format: F, info: GpuTextureFormatInfo, dst: &mut [u8]) {
    let u = |lane: usize, bits| unorm(v[lane], bits);
    let packed = match format {
        F::Rgb565Unorm => u(0, 5) << 11 | u(1, 6) << 5 | u(2, 5),
        F::Rgba4Unorm => u(0, 4) << 12 | u(1, 4) << 8 | u(2, 4) << 4 | u(3, 4),
        F::Rgb5A1Unorm => u(0, 5) << 11 | u(1, 5) << 6 | u(2, 5) << 1 | u(3, 1),
        F::Rgb10A2Unorm => u(0, 10) | u(1, 10) << 10 | u(2, 10) << 20 | u(3, 2) << 30,
        F::R11G11B10Float => small_float(v[0], 6) | small_float(v[1], 6) << 11 | small_float(v[2], 5) << 22,
        F::Rgb9E5Float => shared_exponent(v),
        F::Depth16Unorm => u(0, 16),
        F::Depth24Unorm => u(0, 24),
        F::Depth32Float => v[0].clamp(0., 1.).to_bits(),
        F::R8Snorm | F::Rg8Snorm | F::Rgb8Snorm | F::Rgba8Snorm => {
            for (byte, &value) in dst.iter_mut().zip(v) {
                *byte = (f64::from(value.clamp(-1., 1.)) * 127.).round_ties_even() as i8 as u8;
            }
            return;
        }
        F::R16Float | F::Rg16Float | F::Rgb16Float | F::Rgba16Float => {
            for (out, &value) in dst.as_chunks_mut::<2>().0.iter_mut().zip(v) {
                *out = (small_float(value, 10) as u16).to_le_bytes();
            }
            return;
        }
        F::R32Float | F::Rg32Float | F::Rgb32Float | F::Rgba32Float => {
            for (out, &value) in dst.as_chunks_mut::<4>().0.iter_mut().zip(v) {
                *out = value.to_le_bytes();
            }
            return;
        }
        F::R8Unorm | F::Rg8Unorm | F::Rgb8Unorm | F::Rgba8Unorm | F::Rgb8Srgb | F::Rgba8Srgb => {
            for (i, (byte, &value)) in dst.iter_mut().zip(v).enumerate() {
                let linear = f64::from(value.clamp(0., 1.));
                let encoded = if info.srgb && i < 3 {
                    if linear <= 0.0031308 {
                        12.92 * linear
                    } else {
                        1.055 * linear.powf(1. / 2.4) - 0.055
                    }
                } else {
                    linear
                };
                *byte = (encoded * 255.).round_ties_even() as u8;
            }
            return;
        }
        _ => unreachable!("validated floating point or normalized pixel"),
    };
    dst.copy_from_slice(&packed.to_le_bytes()[..dst.len()]);
}

/// Round binary32 directly to an exponent with bias 15 and 10, 6 or 5
/// fraction bits. Only binary16 has a sign bit. Finite overflow saturates
/// for the unsigned encodings. No intermediate f16 rounding is involved.
fn small_float(v: f32, bits: u32) -> u32 {
    let signed = bits == 10;
    let sign = if signed { (v.to_bits() >> 16) & 0x8000 } else { 0 };
    let infinity = 31 << bits;
    if v.is_nan() {
        return sign | infinity | (1 << (bits - 1));
    }
    if !signed && v <= 0. {
        return 0;
    }
    if v.is_infinite() {
        return sign | infinity;
    }
    let magnitude = v.abs().to_bits();
    let e = (magnitude >> 23) as i32 - 127;
    let max = if signed { infinity } else { infinity - 1 };
    if e > 15 {
        return sign | max;
    }
    if e < -15 - bits as i32 {
        return sign;
    }
    // All surviving binary32 numbers have an implicit leading one.
    // Hold the exponent at -14 for subnormals and shift their leading
    // bit into the fraction. A carry can promote a subnormal to normal.
    let significand = 0x800000 | (magnitude & 0x7fffff);
    let shift = 23 - bits + (-14 - e).max(0) as u32;
    let midpoint = 1 << (shift - 1);
    let retained = significand >> shift;
    let rounded = (significand + midpoint - 1 + (retained & 1)) >> shift;
    let exponent = (e + 14).max(0) as u32;
    sign | ((exponent << bits) + rounded).min(max)
}

/// RGB9_E5 uses one exponent for all channels. Select it from the
/// brightest channel and re-evaluate all mantissas if it rounds to 512.
fn shared_exponent(v: &[f32]) -> u32 {
    let rgb = [v[0], v[1], v[2]].map(|x| f64::from(x.clamp(0., 65408.)));
    let high = rgb[0].max(rgb[1]).max(rgb[2]);
    // Clamping preserves negative zero. It has no sign in RGB9_E5
    // and must select the same exponent as three positive zeros.
    let mut e = ((high.abs().to_bits() >> 52) as i32 - 1023 + 16).clamp(0, 31);
    let mut scale = 2f64.powi(24 - e);
    if (high * scale).round() == 512. {
        scale *= 0.5;
        e += 1;
    }
    let [r, g, b] = rgb.map(|x| (x * scale).round() as u32);
    r | g << 9 | b << 18 | (e as u32) << 27
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Compare the actual memory order rather than host integer values.
    fn check(src: PixelSlice<'_>, format: F, expected: &[u8]) {
        let mut dst = vec![0x55; expected.len()];
        encode_pixels(src, format, &mut dst).unwrap();
        assert_eq!(dst, expected);
    }

    /// The R channel is high in the 16-bit formats but low in the
    /// 32-bit packed ones. sRGB encodes linear color independently of alpha.
    #[test]
    fn normalized_packing_and_transfer_functions() {
        use PixelSlice::*;
        check(U8(&[255, 0, 0, 0, 255, 0, 0, 0, 255]), F::Rgb565Unorm, &[0, 248, 224, 7, 31, 0]);
        check(U8(&[17, 34, 51, 68]), F::Rgba4Unorm, &[0x34, 0x12]);
        check(U8(&[255, 0, 255, 255]), F::Rgb5A1Unorm, &[63, 248]);
        check(F32(&[-0.1, 0.5, 1.2, 1.0]), F::Rgba8Unorm, &[0, 128, 255, 255]);
        check(F32(&[-1., 0., 0.5, 2.]), F::Rgba8Snorm, &[129, 0, 64, 127]);
        check(F32(&[0.0, 0.5, 1.0, 0.5]), F::Rgba8Srgb, &[0, 188, 255, 128]);
        check(U8(&[0, 188, 255, 128]), F::Rgba8Srgb, &[0, 188, 255, 128]);
        check(F32(&[0., 1., 0., 0.5]), F::Rgb10A2Unorm, &((1023u32 << 10) | (2 << 30)).to_le_bytes());
        check(U32(&[1, 2, 3, 3]), F::Rgb10A2Uint, &(1u32 | (2 << 10) | (3 << 20) | (3 << 30)).to_le_bytes());
        check(I32(&[-32768, 32767]), F::Rg16Sint, &[0, 128, 255, 127]);
        check(U32(&[42, u32::MAX]), F::Rg32Uint, &[42, 0, 0, 0, 255, 255, 255, 255]);
    }

    /// Depth24 without stencil occupies the low 24 bits. With stencil
    /// present, depth instead occupies the high bits of the packed word.
    #[test]
    fn depth_and_stencil_encodings_clear_reserved_bits() {
        use PixelSlice::*;
        check(F32(&[0.5]), F::Depth16Unorm, &[0, 128]);
        check(F32(&[0.5, 1.0]), F::Depth24Unorm, &[0, 0, 128, 0, 255, 255, 255, 0]);
        check(F32(&[2.0]), F::Depth32Float, &[0, 0, 128, 63]);
        check(DepthStencil(&[(0.5, 7)]), F::Depth24Stencil8, &[7, 0, 0, 128]);
        check(DepthStencil(&[(0.5, 173)]), F::Depth32FloatStencil8, &[0, 0, 0, 63, 173, 0, 0, 0]);
    }

    /// Decode the finite E5 values using their exact binary rationals.
    /// Every halfway and its binary32 neighbors must round directly to
    /// the nearest result, breaking exact ties toward an even significand.
    #[test]
    fn all_short_float_intervals() {
        for bits in [5, 6, 10] {
            let inf = 31u32 << bits;
            let decode = |raw: u32| {
                let e = (raw >> bits) as i32;
                let mantissa = raw & ((1 << bits) - 1);
                (u32::from(e != 0) as f32 + mantissa as f32 / (1 << bits) as f32) * 2f32.powi(e.max(1) - 15)
            };
            for raw in 0..inf {
                let v = decode(raw);
                assert_eq!(small_float(v, bits), raw);
                if bits == 10 {
                    assert_eq!(small_float(-v, bits), 0x8000 | raw);
                }
                let half = (v + decode(raw + 1)) * 0.5;
                let next = if bits == 10 { raw + 1 } else { (raw + 1).min(inf - 1) };
                assert_eq!(small_float(half.next_down(), bits), raw);
                assert_eq!(small_float(half, bits), if raw % 2 == 0 { raw } else { next });
                assert_eq!(small_float(half.next_up(), bits), next);
            }
            assert_eq!(small_float(f32::INFINITY, bits), inf);
            assert_eq!(small_float(f32::NEG_INFINITY, bits), if bits == 10 { 0xfc00 } else { 0 });
            assert_eq!(small_float(f32::MAX, bits), if bits == 10 { inf } else { inf - 1 });
            assert!(small_float(f32::NAN, bits) > inf);
        }
        check(PixelSlice::F32(&[-0.0, 1.0]), F::Rg16Float, &[0, 128, 0, 60]);
        check(PixelSlice::F32(&[-1., 1., 1.]), F::R11G11B10Float, &((15u32 << 17) | (15 << 27)).to_le_bytes());
        check(
            PixelSlice::F32(&[1., 0.5, 0.25]),
            F::Rgb9E5Float,
            &(256u32 | (128 << 9) | (64 << 18) | (16 << 27)).to_le_bytes(),
        );
        assert_eq!(shared_exponent(&[1.0f32.next_down(), 0., 0.]), (16 << 27) | 256);
        assert_eq!(shared_exponent(&[65408., f32::MAX, 65408.]), u32::MAX);
        check(PixelSlice::F32(&[-0.0; 3]), F::Rgb9E5Float, &[0; 4]);
        check(PixelSlice::F32(&[-0.0, 0.0, -2.0]), F::Rgb9E5Float, &[0; 4]);
        assert_eq!(shared_exponent(&[2f32.powi(-25), 0., -1.]), 1);
    }

    /// Cover every class and byte count through the public conversion
    /// function. Invalid capacity cannot partially initialize the output.
    #[test]
    fn all_formats_and_bad_final_components() {
        use PixelSlice::*;
        for tag in 0..F::Stencil8.0 {
            let format = F(tag);
            let info = format.info().unwrap();
            let n = info.components as usize;
            let stride = info.bytes as usize;
            let src = match info.class {
                Class::DepthStencil => DepthStencil(&[(0., 0)]),
                Class::Float if info.compressed() => Blocks(&[0; 16][..stride]),
                Class::Float | Class::Depth => F32(&[0.; 4][..n]),
                Class::Sint => I32(&[0; 4][..n]),
                Class::Uint => U32(&[0; 4][..n]),
                Class::Stencil => unreachable!(),
            };
            check(src, format, &[0; 16][..stride]);
            let mut bad = vec![7; stride - 1];
            assert!(encode_pixels(src, format, &mut bad).is_err());
            assert!(bad.iter().all(|&b| b == 7));
        }
        for (format, src) in [
            (F::Rgba8Uint, U32(&[1, 2, 3, 4, 5, 6, 7, 256])),
            (F::Rg16Sint, I32(&[1, 2, 3, -32769])),
            (F::Rgb10A2Uint, U32(&[0, 0, 0, 0, 0, 0, 0, 4])),
            (F::Depth24Stencil8, DepthStencil(&[(0., 0), (f32::NAN, 2)])),
            (F::Rg8Unorm, F32(&[0., 1., 0., 1., 0., 1., 0., f32::INFINITY])),
            (F::Rg8Uint, I32(&[1; 8])),
            (F::Stencil8, U8(&[0; 8])),
            (F(255), Blocks(&[0; 8])),
        ] {
            let mut dst = [42; 8];
            assert!(encode_pixels(src, format, &mut dst).is_err());
            assert_eq!(dst, [42; 8]);
        }
    }
}
