//! Storage and transfer rules independent of device format support.
//! No native alignment, allocation overhead or sampler state enters this layout.

use super::{GpuTextureFormat, GpuTextureDesc, GpuTextureDimension, GpuTextureRegion, GpuImageLayout};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE, NC_E_INVALID_TAG};

/// Numeric interpretation at the texture or attachment boundary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuTextureClass {
    /// Floating point, normalized or compressed color.
    Float,
    /// Signed integer color.
    Sint,
    /// Unsigned integer color.
    Uint,
    /// Depth only. Sampling can read depth or compare against it.
    Depth,
    /// Packed depth and stencil. Only depth is exposed to a sampler.
    DepthStencil,
    /// Stencil renderbuffer, never a sampled texture.
    Stencil,
}

/// Properties of the logical encoding and the ES 3.0 core format tables.
/// These do not imply that a device can realize a particular usage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuTextureFormatInfo {
    /// Scalar family or depth/stencil aspects.
    pub class: GpuTextureClass,
    /// Color channels, or one component per depth and stencil aspect.
    pub components: u8,
    /// Texel width and height of one indivisible storage block.
    pub block: [u32; 2],
    /// Bytes per block, including packed padding and shared exponents.
    pub bytes: u8,
    /// RGB channels use the sRGB transfer function. Alpha stays linear.
    pub srgb: bool,
    /// ES core permits linear filtering of color samples. Comparison
    /// filtering of depth requires separate sampler and device checks.
    pub filterable: bool,
    /// ES core permits this color encoding as a render attachment.
    pub color_renderable: bool,
}

impl GpuTextureFormatInfo {
    /// True for the 4x4 ETC2 and EAC encodings.
    pub fn compressed(self) -> bool {
        self.block != [1, 1]
    }

    /// Byte count of one block row and number of rows in a slice.
    /// The widest u32 row of 16-byte texels still fits in u64.
    fn rows(self, w: u32, h: u32) -> (u64, u64) {
        (
            u64::from(w.div_ceil(self.block[0])) * u64::from(self.bytes),
            u64::from(h.div_ceil(self.block[1])),
        )
    }
}

impl GpuTextureFormat {
    /// Look up one of the 65 canonical encodings. An unrecognized wire
    /// discriminant has no implicit byte count or numeric type.
    pub fn info(self) -> Result<GpuTextureFormatInfo, NcStatus> {
        use GpuTextureClass::*;
        // ES 3.0 tables 3.13, 3.14 and 3.19. Columns are class, component
        // count, block side, bytes, sRGB, linear filtering and color rendering.
        let (class, components, side, bytes, srgb, filterable, color_renderable) = match self {
            Self::R8Unorm => (Float, 1, 1, 1, false, true, true),
            Self::Rg8Unorm => (Float, 2, 1, 2, false, true, true),
            Self::Rgb8Unorm => (Float, 3, 1, 3, false, true, true),
            Self::Rgba8Unorm => (Float, 4, 1, 4, false, true, true),
            Self::R8Snorm => (Float, 1, 1, 1, false, true, false),
            Self::Rg8Snorm => (Float, 2, 1, 2, false, true, false),
            Self::Rgb8Snorm => (Float, 3, 1, 3, false, true, false),
            Self::Rgba8Snorm => (Float, 4, 1, 4, false, true, false),
            Self::Rgb8Srgb => (Float, 3, 1, 3, true, true, false),
            Self::Rgba8Srgb => (Float, 4, 1, 4, true, true, true),
            Self::Rgb565Unorm => (Float, 3, 1, 2, false, true, true),
            Self::Rgba4Unorm => (Float, 4, 1, 2, false, true, true),
            Self::Rgb5A1Unorm => (Float, 4, 1, 2, false, true, true),
            Self::Rgb10A2Unorm => (Float, 4, 1, 4, false, true, true),
            Self::Rgb10A2Uint => (Uint, 4, 1, 4, false, false, true),
            Self::R11G11B10Float => (Float, 3, 1, 4, false, true, false),
            Self::Rgb9E5Float => (Float, 3, 1, 4, false, true, false),
            Self::R8Sint => (Sint, 1, 1, 1, false, false, true),
            Self::R8Uint => (Uint, 1, 1, 1, false, false, true),
            Self::R16Sint => (Sint, 1, 1, 2, false, false, true),
            Self::R16Uint => (Uint, 1, 1, 2, false, false, true),
            Self::R16Float => (Float, 1, 1, 2, false, true, false),
            Self::R32Sint => (Sint, 1, 1, 4, false, false, true),
            Self::R32Uint => (Uint, 1, 1, 4, false, false, true),
            Self::R32Float => (Float, 1, 1, 4, false, false, false),
            Self::Rg8Sint => (Sint, 2, 1, 2, false, false, true),
            Self::Rg8Uint => (Uint, 2, 1, 2, false, false, true),
            Self::Rg16Sint => (Sint, 2, 1, 4, false, false, true),
            Self::Rg16Uint => (Uint, 2, 1, 4, false, false, true),
            Self::Rg16Float => (Float, 2, 1, 4, false, true, false),
            Self::Rg32Sint => (Sint, 2, 1, 8, false, false, true),
            Self::Rg32Uint => (Uint, 2, 1, 8, false, false, true),
            Self::Rg32Float => (Float, 2, 1, 8, false, false, false),
            Self::Rgb8Sint => (Sint, 3, 1, 3, false, false, false),
            Self::Rgb8Uint => (Uint, 3, 1, 3, false, false, false),
            Self::Rgb16Sint => (Sint, 3, 1, 6, false, false, false),
            Self::Rgb16Uint => (Uint, 3, 1, 6, false, false, false),
            Self::Rgb16Float => (Float, 3, 1, 6, false, true, false),
            Self::Rgb32Sint => (Sint, 3, 1, 12, false, false, false),
            Self::Rgb32Uint => (Uint, 3, 1, 12, false, false, false),
            Self::Rgb32Float => (Float, 3, 1, 12, false, false, false),
            Self::Rgba8Sint => (Sint, 4, 1, 4, false, false, true),
            Self::Rgba8Uint => (Uint, 4, 1, 4, false, false, true),
            Self::Rgba16Sint => (Sint, 4, 1, 8, false, false, true),
            Self::Rgba16Uint => (Uint, 4, 1, 8, false, false, true),
            Self::Rgba16Float => (Float, 4, 1, 8, false, true, false),
            Self::Rgba32Sint => (Sint, 4, 1, 16, false, false, true),
            Self::Rgba32Uint => (Uint, 4, 1, 16, false, false, true),
            Self::Rgba32Float => (Float, 4, 1, 16, false, false, false),
            Self::Depth16Unorm => (Depth, 1, 1, 2, false, false, false),
            Self::Depth24Unorm => (Depth, 1, 1, 4, false, false, false),
            Self::Depth32Float => (Depth, 1, 1, 4, false, false, false),
            Self::Depth24Stencil8 => (DepthStencil, 2, 1, 4, false, false, false),
            Self::Depth32FloatStencil8 => (DepthStencil, 2, 1, 8, false, false, false),
            Self::EacR11Unorm => (Float, 1, 4, 8, false, true, false),
            Self::EacR11Snorm => (Float, 1, 4, 8, false, true, false),
            Self::EacRg11Unorm => (Float, 2, 4, 16, false, true, false),
            Self::EacRg11Snorm => (Float, 2, 4, 16, false, true, false),
            Self::Etc2Rgb8Unorm => (Float, 3, 4, 8, false, true, false),
            Self::Etc2Rgb8Srgb => (Float, 3, 4, 8, true, true, false),
            Self::Etc2Rgb8A1Unorm => (Float, 4, 4, 8, false, true, false),
            Self::Etc2Rgb8A1Srgb => (Float, 4, 4, 8, true, true, false),
            Self::Etc2Rgba8Unorm => (Float, 4, 4, 16, false, true, false),
            Self::Etc2Rgba8Srgb => (Float, 4, 4, 16, true, true, false),
            Self::Stencil8 => (Stencil, 1, 1, 1, false, false, false),
            _ => return Err(NC_E_INVALID_TAG),
        };
        Ok(GpuTextureFormatInfo {
            class,
            components,
            block: [side; 2],
            bytes,
            srgb,
            filterable,
            color_renderable,
        })
    }
}

/// Byte coordinates of a checked transfer between canonical texture
/// storage and a pitched image. Only `row_data` bytes of each row move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuTextureFootprint {
    /// Byte offset of the first block in the canonical texture.
    pub texture_offset: u64,
    /// Distance between full block rows in the texture's selected mip.
    pub texture_row_bytes: u64,
    /// Distance between adjacent slices of the selected mip.
    pub texture_slice_bytes: u64,
    /// Active byte count in one transferred row.
    pub row_data: u64,
    /// Number of block rows to copy in each slice.
    pub rows: u32,
    /// Exclusive end of the final active row in the pitched image.
    pub image_end: u64,
}

/// Tight layout of one mip in a validated canonical payload. Each
/// image slice starts at `offset + z * slice`. Block rows use `row`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuTextureLevel {
    /// Encoded storage unit.
    pub info: GpuTextureFormatInfo,
    /// Level size in texels, including layers or depth.
    pub extent: [u32; 3],
    /// Byte offset relative to the start of the complete texture.
    pub offset: u64,
    /// Tight stride from row to row.
    pub row: u64,
    /// Byte distance between adjacent slices.
    pub slice: u64,
    /// End of the complete chain, used for quota checks.
    pub total: u64,
}

impl GpuTextureLevel {
    /// Borrow the complete level from a tight constructor payload,
    /// including every layer, face or volume slice. Reject size mismatches
    /// even when the requested level would fit a shorter buffer.
    pub fn bytes(self, payload: &[u8]) -> Result<&[u8], NcStatus> {
        if payload.len() as u64 != self.total {
            return Err(NC_E_INVALID_ARG);
        }
        let end = self
            .slice
            .checked_mul(u64::from(self.extent[2]))
            .and_then(|size| self.offset.checked_add(size))
            .filter(|end| *end <= self.total)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(&payload[self.offset as usize..end as usize])
    }
}

impl GpuTextureDesc {
    /// Check shape and level count before shifting. Only spatial axes
    /// shrink. Cube faces and array layers are preserved at every level.
    pub fn level_extent(self, mip: u32) -> Result<[u32; 3], NcStatus> {
        use GpuTextureDimension as D;
        let (w, h, z) = (self.width, self.height, self.depth_or_layers);
        if w == 0 || h == 0 || z == 0 || self.mip_count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let spatial = match self.dimension {
            D::D2 if z == 1 => w.max(h),
            D::Cube if z == 6 && w == h => w,
            D::D2Array => w.max(h),
            D::D3 => w.max(h).max(z),
            D::D2 | D::Cube => return Err(NC_E_INVALID_ARG),
            _ => return Err(NC_E_INVALID_TAG),
        };
        if mip >= self.mip_count || self.mip_count > u32::BITS - spatial.leading_zeros() {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(self.mip_extent(mip))
    }

    /// The caller has bounded the shift and validated each dimension.
    fn mip_extent(self, mip: u32) -> [u32; 3] {
        let shrink = |n: u32| (n >> mip).max(1);
        let z = self.depth_or_layers;
        [
            shrink(self.width),
            shrink(self.height),
            if self.dimension == GpuTextureDimension::D3 { shrink(z) } else { z },
        ]
    }

    /// Sum the complete canonical chain and select one level in at most
    /// 32 iterations. Reject incomplete cubes, packed depth on volumes,
    /// compressed volumes and stencil renderbuffer encodings up front.
    pub fn level(self, mip: u32) -> Result<GpuTextureLevel, NcStatus> {
        let extent = self.level_extent(mip)?;
        let info = self.format.info()?;
        use GpuTextureClass as C;
        if info.class == C::Stencil || (self.dimension == GpuTextureDimension::D3 && (info.compressed() || matches!(info.class, C::Depth | C::DepthStencil))) {
            return Err(NC_E_INVALID_ARG);
        }
        let mut level = GpuTextureLevel {
            info,
            extent,
            offset: 0,
            row: 0,
            slice: 0,
            total: 0,
        };
        for index in 0..self.mip_count {
            let [w, h, z] = self.mip_extent(index);
            let (row, rows) = info.rows(w, h);
            let slice = row.checked_mul(rows).ok_or(NC_E_OUT_OF_RANGE)?;
            if index == mip {
                level.offset = level.total;
                level.row = row;
                level.slice = slice;
            }
            level.total = slice
                .checked_mul(u64::from(z))
                .and_then(|size| level.total.checked_add(size))
                .ok_or(NC_E_OUT_OF_RANGE)?;
        }
        Ok(level)
    }

    /// Iterate through the validated payload in upload order. Check the
    /// complete chain before yielding the first row. No table allocation.
    pub fn levels(self) -> Result<impl ExactSizeIterator<Item = GpuTextureLevel>, NcStatus> {
        let mut current = self.level(0)?;
        Ok((0..self.mip_count).map(move |mip| {
            if mip > 0 {
                // All products and cumulative offsets were checked in level().
                current.offset += current.slice * u64::from(current.extent[2]);
                current.extent = self.mip_extent(mip);
                let (row, rows) = current.info.rows(current.extent[0], current.extent[1]);
                current.row = row;
                current.slice = row * rows;
            }
            current
        }))
    }

    /// Exact byte size of a tightly packed constructor payload. Caller
    /// supplies the lower of its own allowance and the device byte limit.
    pub fn texture_bytes(self, limit: u64) -> Result<u64, NcStatus> {
        let size = self.level(0)?.total;
        if size > limit {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(size)
    }

    /// Check one volume, including the exclusive transfer end. The last
    /// row needs no trailing padding. A partial compressed block is legal
    /// only at the right or bottom edge of the selected level.
    pub fn footprint(self, r: GpuTextureRegion, layout: GpuImageLayout) -> Result<GpuTextureFootprint, NcStatus> {
        let level = self.level(r.mip)?;
        let [w, h, z] = level.extent;
        let [bw, bh] = level.info.block;
        if r.width == 0 || r.height == 0 || r.depth == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let fits = |start: u32, n: u32, limit: u32, step: u32| {
            start.is_multiple_of(step) && start.checked_add(n).is_some_and(|end| end <= limit && (end == limit || n.is_multiple_of(step)))
        };
        if !fits(r.x, r.width, w, bw) || !fits(r.y, r.height, h, bh) || !fits(r.z, r.depth, z, 1) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let (row_data, rows) = level.info.rows(r.width, r.height);
        let pitch = layout.row_bytes.checked_mul(rows).ok_or(NC_E_OUT_OF_RANGE)?;
        if layout.row_bytes < row_data || layout.slice_bytes < pitch {
            return Err(NC_E_INVALID_ARG);
        }
        let image_end = u64::from(r.depth - 1)
            .checked_mul(layout.slice_bytes)
            .and_then(|n| n.checked_add(layout.offset))
            .and_then(|n| n.checked_add(pitch - layout.row_bytes))
            .and_then(|n| n.checked_add(row_data))
            .ok_or(NC_E_OUT_OF_RANGE)?;
        // Each contribution is within its containing slice or level and
        // their sum is strictly below the already checked chain length.
        let texture_offset = level.offset + u64::from(r.z) * level.slice + u64::from(r.y / bh) * level.row + u64::from(r.x / bw) * u64::from(level.info.bytes);
        Ok(GpuTextureFootprint {
            texture_offset,
            texture_row_bytes: level.row,
            texture_slice_bytes: level.slice,
            row_data,
            rows: rows as u32,
            image_end,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::abi::{GpuTextureUpdate, GpuTextureUsage};
    use GpuTextureDimension as D;
    use GpuTextureFormat as F;

    /// Small complete descriptor. Helpers validate shape independently
    /// from backend features and usage admission.
    fn image(format: F, dimension: D, w: u32, h: u32, z: u32, levels: u32) -> GpuTextureDesc {
        GpuTextureDesc {
            dimension,
            width: w,
            height: h,
            depth_or_layers: z,
            mip_count: levels,
            format,
            usage: GpuTextureUsage::SAMPLED,
            update: GpuTextureUpdate::Static,
        }
    }

    /// Expected texel or block byte counts in NCIDL order. Each plane
    /// is tested on all four dimension tags and all complete mips.
    #[test]
    fn formats_cover_every_tag_dimension_and_exact_byte_limit() {
        let expected = [
            1, 2, 3, 4, 1, 2, 3, 4, 3, 4, 2, 2, 2, 4, 4, 4, 4, 1, 1, 2, 2, 2, 4, 4, 4, 2, 2, 4, 4, 4, 8, 8, 8, 3, 3, 6, 6, 6, 12, 12, 12, 4, 4, 8, 8, 8, 16,
            16, 16, 2, 4, 4, 4, 8, 8, 8, 16, 16, 8, 8, 8, 8, 16, 16, 1,
        ];
        assert_eq!(expected.len(), F::Stencil8.0 as usize + 1);
        for tag in 0..=255 {
            let f = GpuTextureFormat(tag);
            let Some(&bytes) = expected.get(tag as usize) else {
                assert_eq!(f.info(), Err(NC_E_INVALID_TAG));
                continue;
            };
            let info = f.info().unwrap();
            assert_eq!(info.bytes, bytes);
            assert_eq!(info.compressed(), (54..64).contains(&tag));
            assert_eq!(
                info.srgb,
                matches!(f, F::Rgb8Srgb | F::Rgba8Srgb | F::Etc2Rgb8Srgb | F::Etc2Rgb8A1Srgb | F::Etc2Rgba8Srgb)
            );
            for (dim, slices) in [(D::D2, 1), (D::Cube, 6), (D::D3, 3), (D::D2Array, 3)] {
                let d = image(f, dim, 5, 5, slices, 3);
                if tag == 64 || (dim == D::D3 && tag >= 49) {
                    assert_eq!(d.texture_bytes(u64::MAX), Err(NC_E_INVALID_ARG));
                    continue;
                }
                let blocks = if dim == D::D3 {
                    25 * 3 + 4 + 1
                } else if info.compressed() {
                    6 * slices
                } else {
                    30 * slices
                };
                let size = u64::from(blocks) * u64::from(bytes);
                assert_eq!(d.texture_bytes(size), Ok(size), "{tag}");
                let payload = (0..size).map(|x| x as u8).collect::<Vec<_>>();
                let mut offset = 0;
                let levels = d.levels().unwrap();
                assert_eq!(levels.len(), 3);
                for (mip, level) in levels.enumerate() {
                    assert_eq!(level, d.level(mip as u32).unwrap());
                    assert_eq!(level.offset, offset);
                    assert_eq!(level.total, size);
                    assert_eq!(level.bytes(&payload[1..]), Err(NC_E_INVALID_ARG));
                    let bytes = level.bytes(&payload).unwrap();
                    assert_eq!(bytes[0], offset as u8);
                    offset += bytes.len() as u64;
                }
                assert_eq!(offset, size);
                assert_eq!(d.texture_bytes(size - 1), Err(NC_E_OUT_OF_RANGE));
                assert_eq!(d.level_extent(2), Ok([1, 1, if dim == D::D3 { 1 } else { slices }]));
                assert_eq!(d.level_extent(3), Err(NC_E_OUT_OF_RANGE));
            }
        }
    }

    /// Check spatial mip bounds, canonical level order, the final layer
    /// and the difference between row padding and the last active byte.
    #[test]
    fn volumes_arrays_and_pitched_images_have_independent_offsets() {
        let d = image(F::Rgba8Unorm, D::D3, 10, 6, 4, 4);
        let r = GpuTextureRegion {
            mip: 1,
            x: 0,
            y: 0,
            z: 0,
            width: 5,
            height: 3,
            depth: 2,
        };
        let layout = GpuImageLayout {
            offset: 8,
            row_bytes: 32,
            slice_bytes: 96,
        };
        assert_eq!(
            d.footprint(r, layout).unwrap(),
            GpuTextureFootprint {
                texture_offset: 960,
                texture_row_bytes: 20,
                texture_slice_bytes: 60,
                row_data: 20,
                rows: 3,
                image_end: 188
            }
        );
        let array = GpuTextureDesc { dimension: D::D2Array, ..d };
        let last = GpuTextureRegion {
            mip: 3,
            x: 0,
            y: 0,
            z: 3,
            width: 1,
            height: 1,
            depth: 1,
        };
        assert_eq!(
            array.footprint(last, layout).unwrap().texture_offset + 4,
            array.texture_bytes(u64::MAX).unwrap()
        );
        assert_eq!(d.footprint(last, layout), Err(NC_E_OUT_OF_RANGE));
        for bad in [
            GpuImageLayout { offset: u64::MAX, ..layout },
            GpuImageLayout { row_bytes: u64::MAX, ..layout },
            GpuImageLayout { slice_bytes: u64::MAX, ..layout },
            GpuImageLayout { row_bytes: 19, ..layout },
            GpuImageLayout { slice_bytes: 95, ..layout },
        ] {
            assert!(d.footprint(r, bad).is_err());
        }
        let cube = image(F::Rgba8Unorm, D::Cube, 256, 256, 6, 9);
        assert_eq!(cube.texture_bytes(u64::MAX), Ok(2_097_144));
        let huge = image(F::Rgba32Float, D::D3, u32::MAX, u32::MAX, u32::MAX, 32);
        assert_eq!(huge.level_extent(31), Ok([1, 1, 1]));
        assert_eq!(huge.texture_bytes(u64::MAX), Err(NC_E_OUT_OF_RANGE));
        for bad in [
            GpuTextureDesc { mip_count: 33, ..huge },
            GpuTextureDesc { width: 0, ..d },
            GpuTextureDesc { height: 0, ..d },
            GpuTextureDesc { depth_or_layers: 0, ..d },
            GpuTextureDesc { dimension: D::D2, ..d },
            GpuTextureDesc { height: 255, ..cube },
            GpuTextureDesc { depth_or_layers: 5, ..cube },
            GpuTextureDesc { dimension: GpuTextureDimension(255), ..d },
            GpuTextureDesc { mip_count: 0, ..cube },
            image(F::R8Unorm, D::D2Array, 1, 1, 64, 2),
        ] {
            assert!(bad.texture_bytes(u64::MAX).is_err());
        }
    }

    /// A partial block is addressable only at a mip edge. A pitch can be
    /// odd because the client format describes bytes, independent of DMA.
    #[test]
    fn block_edges_and_slice_pitch() {
        let d = image(F::Etc2Rgb8Unorm, D::D2Array, 7, 11, 2, 4);
        let layout = GpuImageLayout { offset: 1, row_bytes: 9, slice_bytes: 19 };
        let r = GpuTextureRegion {
            mip: 0,
            x: 4,
            y: 4,
            z: 0,
            width: 3,
            height: 7,
            depth: 2,
        };
        let p = d.footprint(r, layout).unwrap();
        assert_eq!((p.texture_offset, p.texture_slice_bytes, p.row_data, p.rows, p.image_end), (24, 48, 8, 2, 37));
        for bad in [
            GpuTextureRegion { x: 1, ..r },
            GpuTextureRegion { y: 3, ..r },
            GpuTextureRegion { width: 1, ..r },
            GpuTextureRegion { height: 6, ..r },
            GpuTextureRegion { width: 0, ..r },
            GpuTextureRegion { depth: 0, ..r },
            GpuTextureRegion { z: 1, ..r },
            GpuTextureRegion { x: u32::MAX - 3, ..r },
            GpuTextureRegion { height: u32::MAX, ..r },
        ] {
            assert!(d.footprint(bad, layout).is_err());
        }
    }
}
