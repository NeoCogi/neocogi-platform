//! Build mip levels in application-owned memory before an immutable upload.
use super::abi::*;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use GpuTextureFormat as F;

/// The ten normalized color formats have exact public encoders. Both
/// RGB and RGBA sRGB can be averaged in linear light on the staging path.
fn supported(format: F) -> bool {
    matches!(
        format,
        F::R8Unorm
            | F::Rg8Unorm
            | F::Rgb8Unorm
            | F::Rgba8Unorm
            | F::Rgb8Srgb
            | F::Rgba8Srgb
            | F::Rgb565Unorm
            | F::Rgba4Unorm
            | F::Rgb5A1Unorm
            | F::Rgb10A2Unorm
    )
}

/// Validate the requested nonempty interval of generated levels.
fn validate(desc: GpuTextureDesc, base: u32, last: u32) -> Result<(), NcStatus> {
    if last <= base {
        return Err(NC_E_INVALID_ARG);
    }
    desc.level(last)?;
    if !supported(desc.format) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(())
}

/// Source indices with nonzero coverage and integer overlap lengths.
/// In units of 1/output_count a source cell is output_count units wide.
/// A 5 to 2 reduction therefore gives weights [2,2,1] and [1,2,2].
/// Unchanged dimensions visit precisely one cell, including array layers.
fn weights(index: u32, input_count: u32, output_count: u32) -> impl Iterator<Item = (usize, f64)> {
    let span = u64::from(input_count);
    let cell = u64::from(output_count);
    let left = u64::from(index) * span;
    let right = left + span;
    (left / cell..right.div_ceil(cell)).map(move |i| {
        let overlap = right.min((i + 1) * cell) - left.max(i * cell);
        (i as usize, overlap as f64)
    })
}

/// Packed 16-bit colors have red in the high bits. RGB10_A2 and
/// byte channels start with red in the low bits of the first word.
fn decode(format: F, pixel: &[u8], srgb: bool) -> [f64; 4] {
    let mut word = [0; 4];
    word[..pixel.len()].copy_from_slice(pixel);
    let word = u32::from_le_bytes(word);
    let lane = |offset: u32, mask: u32| f64::from((word >> offset) & mask) / f64::from(mask);
    let mut color = match format {
        F::Rgb565Unorm => [lane(11, 31), lane(5, 63), lane(0, 31), 1.0],
        F::Rgba4Unorm => [lane(12, 15), lane(8, 15), lane(4, 15), lane(0, 15)],
        F::Rgb5A1Unorm => [lane(11, 31), lane(6, 31), lane(1, 31), lane(0, 1)],
        F::Rgb10A2Unorm => [lane(0, 1023), lane(10, 1023), lane(20, 1023), lane(30, 3)],
        _ => [lane(0, 255), lane(8, 255), lane(16, 255), lane(24, 255)],
    };
    if srgb {
        for v in &mut color[..3] {
            *v = if *v <= 0.04045 { *v / 12.92 } else { ((*v + 0.055) / 1.055).powf(2.4) };
        }
    }
    color
}

/// Average every covered source texel by its geometric contribution.
/// This keeps odd boundaries and reduces spatial Z only for a volume.
/// All strides and the complete payload were checked at admission.
fn average(format: F, src: GpuTextureLevel, dst: GpuTextureLevel, pixels: &[u8], position: [u32; 3]) -> [f32; 4] {
    let [x, y, z] = position;
    let n = usize::from(src.info.bytes);
    let mut result = [0.0; 4];
    let mut total = 0.0;
    for (k, wz) in weights(z, src.extent[2], dst.extent[2]) {
        for (j, wy) in weights(y, src.extent[1], dst.extent[1]) {
            let row = k * src.slice as usize + j * src.row as usize;
            for (i, wx) in weights(x, src.extent[0], dst.extent[0]) {
                let start = row + i * n;
                let color = decode(format, &pixels[start..start + n], src.info.srgb);
                let weight = wx * wy * wz;
                for (v, c) in result.iter_mut().zip(color) {
                    *v += c * weight;
                }
                total += weight;
            }
        }
    }
    // encode_pixels applies the forward sRGB transfer once, excluding alpha.
    result.map(|v| (v / total) as f32)
}

/// Read the previous, already quantized level and write only the
/// requested destination range. Axis weights never cross a face.
/// The caller supplies the complete tightly packed mip chain. This validates
/// the full descriptor and buffer length before changing any bytes. Supported
/// formats are normalized 8-bit colors (including sRGB), RGB565, RGBA4,
/// RGB5_A1 and RGB10_A2. The base is excluded and the last level is inclusive.
pub fn generate(desc: GpuTextureDesc, base: u32, last: u32, bytes: &mut [u8]) -> Result<(), NcStatus> {
    validate(desc, base, last)?;
    desc.texture_bytes(bytes.len() as u64)?;
    let mut prev = desc.level(base)?;
    for level in base + 1..=last {
        let dst = desc.level(level)?;
        let (prefix, tail) = bytes.split_at_mut(dst.offset as usize);
        let source = &prefix[prev.offset as usize..];
        let n = usize::from(dst.info.bytes);
        let [width, height, depth] = dst.extent;
        let mut pixels = tail.chunks_exact_mut(n);
        for z in 0..depth {
            for y in 0..height {
                for x in 0..width {
                    let color = average(desc.format, prev, dst, source, [x, y, z]);
                    encode_pixels(
                        PixelSlice::F32(&color[..usize::from(dst.info.components)]),
                        desc.format,
                        pixels.next().ok_or(NC_E_OUT_OF_RANGE)?,
                    )?;
                }
            }
        }
        prev = dst;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn desc(format: F, width: i32, height: i32, mip_count: u32) -> GpuTextureDesc {
        GpuTextureDesc {
            usage: GpuTextureUsage::COPY_DST | GpuTextureUsage::SAMPLED,
            mip_count,
            ..GpuTextureDesc::sampled_2d(Size { width, height }, format, GpuTextureUpdate::Device)
        }
    }

    #[test]
    fn malformed_chain_leaves_application_bytes_untouched() {
        let mut data = [71; 7];
        let image = desc(F::R8Unorm, 5, 1, 3);
        for (base, last) in [(0, 2), (2, 1), (1, 1), (0, 3), (u32::MAX, 0)] {
            assert!(generate(image, base, last, &mut data).is_err());
            assert_eq!(data, [71; 7]);
        }
        assert_eq!(generate(desc(F::Depth16Unorm, 2, 2, 2), 0, 1, &mut data), Err(RENDER_E_UNSUPPORTED));
    }

    /// sRGB uses linear light for RGB and linear coverage for alpha.
    /// Odd widths share their middle source cell equally.
    #[test]
    fn odd_reductions_preserve_neighbours_and_linear_light() {
        let mut bytes = vec![0, 0, 255, 255, 255, 91, 92, 93];
        let image = desc(F::R8Unorm, 5, 1, 3);
        assert_eq!(validate(image, 0, 1), Ok(()));
        generate(image, 0, 1, &mut bytes).unwrap();
        assert_eq!(bytes, [0, 0, 255, 255, 255, 51, 255, 93]);
        generate(image, 1, 2, &mut bytes).unwrap();
        assert_eq!(bytes, [0, 0, 255, 255, 255, 51, 255, 153]);
        let mut bytes = [0, 0, 0, 0, 255, 255, 255, 255, 0, 0, 0, 0];
        generate(desc(F::Rgba8Srgb, 2, 1, 2), 0, 1, &mut bytes).unwrap();
        assert_eq!(bytes[8..], [188, 188, 188, 128]);
    }

    /// Every supported packed representation round-trips a deliberately
    /// asymmetric color. Cube faces and layers never contaminate each other.
    #[test]
    fn generate_each_normalized_format_in_isolated_layers_and_faces() {
        for f in (0..=F::Stencil8.0).map(F).filter(|f| supported(*f)) {
            let info = f.info().unwrap();
            let n = usize::from(info.bytes);
            for dimension in [GpuTextureDimension::D2Array, GpuTextureDimension::Cube] {
                let image = GpuTextureDesc {
                    dimension,
                    depth_or_layers: 6,
                    ..desc(f, 2, 2, 2)
                };
                let mut payload = Vec::new();
                let mut tail = Vec::new();
                for face in 0..6 {
                    let color = [face as f32 / 5.0, 0.33, 0.77, 0.9];
                    let mut pixel = vec![0; n];
                    encode_pixels(PixelSlice::F32(&color[..usize::from(info.components)]), f, &mut pixel).unwrap();
                    payload.extend(pixel.repeat(4));
                    tail.extend(pixel);
                }
                payload.resize(30 * n, 0);
                generate(image, 0, 1, &mut payload).unwrap();
                assert_eq!(&payload[24 * n..], tail, "{f:?} {dimension:?}");
            }
        }
    }

    /// A 3D texture shrinks in Z even when both other axes are one.
    #[test]
    fn reduce_all_volume_slices() {
        let image = GpuTextureDesc {
            dimension: GpuTextureDimension::D3,
            depth_or_layers: 5,
            ..desc(F::R8Unorm, 1, 1, 3)
        };
        let mut payload = [255, 255, 0, 0, 0, 1, 2, 3];
        generate(image, 0, 2, &mut payload).unwrap();
        assert_eq!(payload, [255, 255, 0, 0, 0, 204, 0, 102]);
    }
}
