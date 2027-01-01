//! Convert typed source and destination selections into one bounded
//! copy of active rows or a validated mip chain. Handles and callbacks
//! do not enter the inner copy loops.
use super::*;
use crate::gpu::resource::{depth, mip};

/// The active region of either a complete image or a linear allocation.
#[derive(Clone, Copy)]
struct Address {
    /// Byte index of the first active block.
    first: usize,
    /// Stride to the next row of blocks.
    pitch: usize,
    /// Stride to the next slice or layer.
    slice: usize,
}

impl Address {
    /// The exclusive end was checked in u64. A pitch wider than usize
    /// cannot be used with a nonzero multiplier in a valid transfer.
    fn row(self, z: usize, y: usize, width: usize) -> Range<usize> {
        let first = self.first + z * self.slice + y * self.pitch;
        first..first + width
    }
    /// A contiguous buffer span needs no pitch.
    fn at(first: usize) -> Self {
        Self { first, pitch: 0, slice: 0 }
    }
    /// A region in a stored image uses the actual mip's row and slice strides.
    fn image(foot: GpuTextureFootprint) -> Self {
        Self {
            first: foot.texture_offset as usize,
            pitch: foot.texture_row_bytes as usize,
            slice: foot.texture_slice_bytes as usize,
        }
    }
    /// Validate the final active byte, including prefix and intermediate padding.
    fn buffer(layout: GpuImageLayout, foot: GpuTextureFootprint, capacity: usize) -> Result<Self, NcStatus> {
        if foot.image_end > capacity as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self {
            first: layout.offset as usize,
            pitch: layout.row_bytes as usize,
            slice: layout.slice_bytes as usize,
        })
    }
}

/// Bounded source and destination with identical active row counts and widths.
#[derive(Clone, Copy)]
pub(super) struct Rows {
    /// Read one immutable snapshot.
    src: Address,
    /// A readback or private replacement with independent pitches.
    dst: Address,
    /// Active bytes per row.
    width: usize,
    /// Number of block rows, independent of pixel height.
    height: usize,
    /// Consecutive layers, faces or Z slices.
    depth: usize,
    /// Only untyped buffer bytes can introduce invalid depth encodings.
    validate: Option<GpuTextureFormat>,
}
impl Rows {
    /// Both addresses were validated against this same extent.
    fn region(src: Address, dst: Address, foot: GpuTextureFootprint, region: GpuTextureRegion) -> Self {
        Self {
            src,
            dst,
            width: foot.row_data as usize,
            height: foot.rows as usize,
            depth: region.depth as usize,
            validate: None,
        }
    }
    /// The readback includes the final active byte and no tail padding.
    fn end(&self) -> usize {
        self.dst.row(self.depth - 1, self.height - 1, self.width).end
    }
}

/// The only writes possible after region validation.
#[derive(Clone, Copy)]
pub(super) enum Edit {
    /// Buffer and texture copies, packs, unpacks and readbacks.
    Copy(Rows),
    /// Replace all levels after base up to the inclusive last level.
    Mips(GpuTextureDesc, u32, u32),
}

impl Edit {
    /// A full overwrite covers all logical bytes regardless of the
    /// input pitch or the private alignment of the output allocation.
    pub(super) fn complete<B: NativeResources>(&self, dst: &Capture<B>) -> Result<bool, NcStatus> {
        Ok(self.buffer_write_len()? == dst.len()?)
    }

    /// Qualified image transfers address integral RGBA8 texels. A stride
    /// that is never used cannot prevent a legal single-row transfer.
    pub(super) fn area<B: NativeResources>(&self, src: &Capture<B>, dst: &Capture<B>) -> Option<(ImageArea, usize, usize)> {
        let Self::Copy(rows) = self else { return None };
        let origin = |endpoint: &Capture<B>, address: Address| match endpoint {
            Capture::Texture(t) if t.fixed() => {
                let start = address.first / 4;
                Some(([(start % t.desc.width as usize) as u32, (start / t.desc.width as usize) as u32], 0))
            }
            Capture::Buffer(_, span) => Some(([0, 0], span.start + address.first)),
            _ => None,
        };
        let (from, offset) = origin(src, rows.src)?;
        let (to, target) = origin(dst, rows.dst)?;
        let pitch = match (src, dst) {
            (Capture::Buffer(..), Capture::Texture(_)) => rows.src.pitch,
            (Capture::Texture(_), Capture::Buffer(..)) => rows.dst.pitch,
            (Capture::Texture(_), Capture::Texture(_)) => rows.width,
            _ => return None,
        };
        let pitch = if rows.height == 1 { rows.width } else { pitch };
        if !offset.is_multiple_of(4) || !target.is_multiple_of(4) || !pitch.is_multiple_of(4) {
            return None;
        }
        let size = Size { width: (rows.width / 4) as i32, height: rows.height as i32 };
        Some((ImageArea { src: from, dst: to, size, pitch: pitch as u32 }, offset, target))
    }

    /// Convert a legacy or unaligned source to a tight patch without
    /// constructing the remainder of the physical destination on the host.
    pub(super) fn image_patch(&self, desc: GpuTextureDesc, input: &[u8]) -> Result<(ImageArea, Vec<u8>), NcStatus> {
        let Self::Copy(mut rows) = *self else { return Err(NC_E_INVALID_ARG) };
        let first = rows.dst.first / 4;
        let area = ImageArea {
            src: [0, 0],
            dst: [(first % desc.width as usize) as u32, (first / desc.width as usize) as u32],
            size: Size { width: (rows.width / 4) as i32, height: rows.height as i32 },
            pitch: rows.width as u32,
        };
        rows.dst = Address { first: 0, pitch: rows.width, slice: rows.width * rows.height };
        #[cfg(test)]
        CONVERSION_BYTES.update(|n| n + rows.width * rows.height);
        let mut bytes = zeroed(rows.width * rows.height)?;
        Self::Copy(rows).apply(input, &mut bytes)?;
        Ok((area, bytes))
    }

    /// Translate the validated source from logical to physical coordinates.
    /// Preserve all internal pitches but trim the unused prefix and tail.
    pub(super) fn rebase_linear(&mut self, base: usize) -> Result<Range<usize>, NcStatus> {
        let Self::Copy(rows) = self else { return Err(NC_E_INVALID_ARG) };
        let start = rows.src.first;
        let end = rows.src.row(rows.depth - 1, rows.height - 1, rows.width).end;
        rows.src.first = 0;
        Ok(base + start..base + end)
    }

    /// The full visible footprint of a read includes any leading and intermediate padding.
    pub(super) fn read_len(&self) -> Result<usize, NcStatus> {
        match self {
            Self::Copy(rows) => Ok(rows.end()),
            Self::Mips(..) => Err(NC_E_INVALID_ARG),
        }
    }
    /// Count only the bytes actually overwritten. Pitched copies must preserve gaps.
    pub(super) fn buffer_write_len(&self) -> Result<usize, NcStatus> {
        let Self::Copy(rows) = self else { return Err(NC_E_INVALID_ARG) };
        Ok(rows.width * rows.height * rows.depth)
    }
    /// Native import reads are tightly packed relative to the selection.
    /// Keep the validated destination pitches and replace only the source
    /// coordinates. Imports currently expose one two-dimensional subresource.
    pub(super) fn packed_source(&mut self) -> Result<GpuImageLayout, NcStatus> {
        let Self::Copy(rows) = self else { return Err(RENDER_E_PERMISSION) };
        if rows.depth != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let layout = GpuImageLayout::tightly_packed(rows.width as u64, rows.height as u32)?;
        rows.src = Address {
            first: 0,
            pitch: rows.width,
            slice: layout.slice_bytes as usize,
        };
        Ok(layout)
    }
    /// The caller installs a complete candidate only after all rows succeed.
    pub(super) fn apply(&self, source: &[u8], target: &mut [u8]) -> Result<(), NcStatus> {
        let rows = match self {
            Self::Mips(desc, base, last) => return mip::generate(*desc, *base, *last, target),
            Self::Copy(rows) => rows,
        };
        for z in 0..rows.depth {
            for y in 0..rows.height {
                let row = &source[rows.src.row(z, y, rows.width)];
                if let Some(format) = rows.validate {
                    depth::validate(format, row)?;
                }
                target[rows.dst.row(z, y, rows.width)].copy_from_slice(row);
            }
        }
        Ok(())
    }
}

/// Ask the normal footprint validator to check alignment and bounds
/// using this level's own strides. No external layout is involved.
fn image(desc: GpuTextureDesc, r: GpuTextureRegion) -> Result<GpuTextureFootprint, NcStatus> {
    let level = desc.level(r.mip)?;
    desc.footprint(
        r,
        GpuImageLayout {
            offset: 0,
            row_bytes: level.row,
            slice_bytes: level.slice,
        },
    )
}

/// A same-sized pair intersects only if all three axes overlap and
/// both boxes belong to the same mip. Adjacent edges are legal.
fn intersects(a: GpuTextureRegion, b: GpuTextureRegion) -> bool {
    a.mip == b.mip && a.x.abs_diff(b.x) < a.width && a.y.abs_diff(b.y) < a.height && a.z.abs_diff(b.z) < a.depth
}

impl Operation<'_> {
    /// Validate all bounds before allocating a destination or issuing work.
    pub(super) fn edit<B: NativeResources>(&self, source: &Capture<B>, target: Option<&Capture<B>>) -> Result<Edit, NcStatus> {
        let dst = || target.ok_or(NC_E_INVALID_ARG);
        let rows = match *self {
            Self::Read(_, start, len) => {
                let src = interval(start, len, source.len()? as u64)?;
                Rows {
                    src: Address::at(src.start),
                    dst: Address::at(0),
                    width: src.len(),
                    height: 1,
                    depth: 1,
                    validate: None,
                }
            }
            Self::Copy(ref distinct, _, r) => {
                let src = interval(r.src_offset, r.byte_len, source.len()? as u64)?;
                let to = interval(r.dst_offset, r.byte_len, dst()?.len()? as u64)?;
                if distinct.is_none() && src.start < to.end && to.start < src.end {
                    return Err(NC_E_INVALID_ARG);
                }
                Rows {
                    src: Address::at(src.start),
                    dst: Address::at(to.start),
                    width: src.len(),
                    height: 1,
                    depth: 1,
                    validate: None,
                }
            }
            Self::ReadTexture(_, r, layout) | Self::Pack(_, r, _, layout) => {
                let foot = source.desc()?.footprint(r, layout)?;
                let capacity = match target {
                    Some(t) => t.len()?,
                    None => MAX_IMAGE_BYTES,
                };
                Rows::region(Address::image(foot), Address::buffer(layout, foot, capacity)?, foot, r)
            }
            Self::Unpack(_, layout, _, r) => {
                let desc = dst()?.desc()?;
                let foot = desc.footprint(r, layout)?;
                let mut rows = Rows::region(Address::buffer(layout, foot, source.len()?)?, Address::image(foot), foot, r);
                rows.validate = Some(desc.format);
                rows
            }
            Self::Texture(ref distinct, _, GpuTextureCopy { src, dst: to }) => {
                let from = source.desc()?;
                let into = dst()?.desc()?;
                if from.format != into.format || (src.width, src.height, src.depth) != (to.width, to.height, to.depth) {
                    return Err(NC_E_INVALID_ARG);
                }
                let a = image(from, src)?;
                let b = image(into, to)?;
                if distinct.is_none() && intersects(src, to) {
                    return Err(NC_E_INVALID_ARG);
                }
                Rows::region(Address::image(a), Address::image(b), a, src)
            }
            Self::Generate(_, base, last) => {
                let desc = source.desc()?;
                mip::validate(desc, base, last)?;
                return Ok(Edit::Mips(desc, base, last));
            }
        };
        Ok(Edit::Copy(rows))
    }
}
