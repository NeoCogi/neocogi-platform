//! Canonical depth images keep their public byte layout throughout
//! recording. Native transfer conversions operate on immutable captures.
use super::*;
use GpuTextureFormat as F;

/// The constructor and patch path validate active bytes before commit.
/// Unused bits must be zero. Float depth is normalized and finite.
pub(crate) fn validate(format: F, bytes: &[u8]) -> Result<(), NcStatus> {
    let depth = |x: [u8; 4]| (0.0..=1.0).contains(&f32::from_le_bytes(x));
    let valid = match format {
        F::Depth24Unorm => bytes.as_chunks::<4>().0.iter().all(|p| p[3] == 0),
        F::Depth32Float => bytes.as_chunks::<4>().0.iter().all(|p| depth(*p)),
        F::Depth32FloatStencil8 => bytes
            .as_chunks::<8>()
            .0
            .iter()
            .all(|&[a, b, c, d, _, e, f, g]| depth([a, b, c, d]) && [e, f, g] == [0; 3]),
        _ => true,
    };
    valid.then_some(()).ok_or(NC_E_INVALID_ARG)
}

/// Extra converted storage kept in the same receipt as the logical
/// version. Reuse and new mip selections use this same calculation.
pub(super) fn extra(_desc: GpuTextureDesc, _len: usize) -> Result<usize, NcStatus> {
    #[cfg(any(feature = "glow", feature = "webgl"))]
    if _desc.format == F::Depth24Unorm {
        return Ok(_len);
    }
    #[cfg(feature = "vulkan")]
    if matches!(_desc.format, F::Depth16Unorm | F::Depth24Stencil8 | F::Depth32FloatStencil8) {
        let size = planes(_desc)?.last().ok_or(NC_E_INVALID_ARG)?.1.end;
        if size > MAX_IMAGE_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if size != _len as u64 || _desc.format != F::Depth16Unorm {
            return Ok(size as usize);
        }
    }
    Ok(0)
}

/// GL normalizes all 32 input bits. Replicate the high eight bits in
/// the low byte to approximate d * (2^32-1) / (2^24-1) within one unit.
#[cfg(any(feature = "glow", feature = "webgl"))]
pub(super) fn normalized_words(input: &[u8]) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(input.len()).map_err(|e| e.to_string())?;
    for &[a, b, c, _] in input.as_chunks::<4>().0 {
        bytes.extend_from_slice(&[c, a, b, c]);
    }
    Ok(bytes)
}

/// Buffer offsets for one Vulkan copy per aspect. Depth and stencil
/// planes cover all layers of one mip each and are aligned independently.
#[cfg(feature = "vulkan")]
pub(crate) struct PlaneOffsets {
    /// Beginning of depth or ordinary color bytes.
    pub(crate) first: u64,
    /// A second copy is required for combined formats only.
    pub(crate) stencil: Option<u64>,
    /// One past the last byte actually transferred.
    pub(super) end: u64,
}

/// Select aligned aspect offsets from validated level footprints.
/// An admitted chain fits 64 MiB, so the widened byte counts and
/// at most three padding bytes per plane fit u64 without overflow.
#[cfg(feature = "vulkan")]
pub(crate) fn planes(desc: GpuTextureDesc) -> Result<impl Iterator<Item = (GpuTextureLevel, PlaneOffsets)>, NcStatus> {
    let levels = desc.levels()?;
    let mut end = 0u64;
    Ok(levels.map(move |level| {
        let len = level.slice * u64::from(level.extent[2]);
        let first = match level.info.class {
            GpuTextureClass::Depth | GpuTextureClass::DepthStencil => end.next_multiple_of(4),
            _ => level.offset,
        };
        let stencil = if level.info.class == GpuTextureClass::DepthStencil {
            let count = len / u64::from(level.info.bytes);
            let offset = first + count * 4;
            end = offset + count;
            Some(offset)
        } else {
            end = first + len;
            None
        };
        (level, PlaneOffsets { first, stencil, end })
    }))
}

/// Repack the two packed encodings and pad odd 16-bit mip boundaries.
/// The caller preallocated the exact size computed by `extra`.
#[cfg(feature = "vulkan")]
pub(super) fn split(desc: GpuTextureDesc, pixels: &[u8], len: usize) -> Result<Vec<u8>, String> {
    let mut bytes = zeroed(len).map_err(|e| e.to_string())?;
    for (level, offsets) in planes(desc).map_err(|e| e.to_string())? {
        let src = level.bytes(pixels).map_err(|e| e.to_string())?;
        let dst = &mut bytes[offsets.first as usize..offsets.end as usize];
        if let Some(stencil) = offsets.stencil {
            let (d, s) = dst.split_at_mut((stencil - offsets.first) as usize);
            for ((depth, stencil), p) in d.as_chunks_mut::<4>().0.iter_mut().zip(s).zip(src.chunks_exact(usize::from(level.info.bytes))) {
                if desc.format == F::Depth24Stencil8 {
                    depth[..3].copy_from_slice(&p[1..4]);
                    *stencil = p[0];
                } else {
                    depth.copy_from_slice(&p[..4]);
                    *stencil = p[4];
                }
            }
        } else {
            dst.copy_from_slice(src);
        }
    }
    Ok(bytes)
}

/// Padding on the odd first level precedes the second depth plane.
/// Each stencil plane is tightly packed even when the next level is not.
#[cfg(all(test, feature = "vulkan"))]
#[test]
fn depth_planes_match_staging_receipts_for_odd_mips() {
    for (format, payload, staging) in [(F::Depth16Unorm, 20, 22), (F::Depth24Stencil8, 40, 53), (F::Depth32FloatStencil8, 80, 53)] {
        let desc = GpuTextureDesc {
            mip_count: 2,
            ..GpuTextureDesc::sampled_2d(Size { width: 3, height: 3 }, format, GpuTextureUpdate::Dynamic)
        };
        let src = (0..payload as u8).collect::<Vec<_>>();
        assert_eq!(slot_bytes(desc, payload), Ok(payload + staging));
        let data = split(desc, &src, staging).unwrap();
        if format == F::Depth16Unorm {
            assert_eq!(data[..18], src[..18]);
            assert_eq!(data[18..], [0, 0, 18, 19]);
            assert_eq!(extra(GpuTextureDesc { mip_count: 1, ..desc }, 18), Ok(0));
        } else {
            let short = format == F::Depth24Stencil8;
            assert_eq!(data[0..4], if short { [1, 2, 3, 0] } else { [0, 1, 2, 3] });
            assert_eq!(
                data[36..45],
                if short {
                    [0, 4, 8, 12, 16, 20, 24, 28, 32]
                } else {
                    [4, 12, 20, 28, 36, 44, 52, 60, 68]
                }
            );
            assert_eq!(data[45..48], [0; 3]);
            assert_eq!(data[48..], if short { [37, 38, 39, 0, 36] } else { [72, 73, 74, 75, 76] });
        }
    }
}

/// Both endpoints and an asymmetric interior value exercise the
/// normalized conversion independent of the device's filtering rules.
#[cfg(all(test, feature = "glow"))]
#[test]
fn normalized_depth_preserves_endpoints_and_significant_bits() {
    assert_eq!(
        normalized_words(&[0, 0, 0, 0, 0x12, 0x34, 0x56, 0, 255, 255, 255, 0]).unwrap(),
        [0, 0, 0, 0, 0x56, 0x12, 0x34, 0x56, 255, 255, 255, 255]
    );
}
