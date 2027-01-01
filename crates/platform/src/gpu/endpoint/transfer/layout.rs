//! Validate logical bounds and translate once into physical GPU coordinates.
use super::*;

/// Only exact single-level color images have a common native copy encoding.
fn image<B: NativeResources>(capture: &Capture<B>, region: GpuTextureRegion, layout: GpuImageLayout) -> Result<u64, NcStatus> {
    let Capture::Texture(version) = capture else { return Err(NC_E_INVALID_ARG) };
    let foot = version.desc.footprint(region, layout)?;
    if version.desc.format != GpuTextureFormat::Rgba8Unorm {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(foot.image_end)
}

impl Operation<'_> {
    /// Return physical offsets, the active byte count and any image rectangle.
    /// The checked footprint includes intervening row gaps but leaves them unwritten.
    pub(super) fn layout<B: NativeResources>(
        &self, source: &Capture<B>, target: &Capture<B>, alignment: usize,
    ) -> Result<(usize, usize, usize, Option<ImageArea>), NcStatus> {
        let mut offset = 0;
        let mut to = 0;
        let mut src = [0, 0];
        let mut dst = [0, 0];
        let (r, pitch) = match (self, source, target) {
            (Self::Copy(distinct, _, r), Capture::Buffer(_, input), Capture::Buffer(_, output)) => {
                let a = interval(r.src_offset, r.byte_len, input.len() as u64)?;
                let b = interval(r.dst_offset, r.byte_len, output.len() as u64)?;
                if distinct.is_none() && a.start < b.end && b.start < a.end {
                    return Err(NC_E_INVALID_ARG);
                }
                offset = input.start + a.start;
                if ![offset, b.start, a.len()].into_iter().all(|v| v.is_multiple_of(alignment)) {
                    return Err(RENDER_E_UNSUPPORTED);
                }
                return Ok((offset, b.start, a.len(), None));
            }
            (Self::Texture(distinct, _, r), _, _) => {
                let (a, b) = (r.src, r.dst);
                if source.desc()?.format != target.desc()?.format || [a.width, a.height, a.depth] != [b.width, b.height, b.depth] {
                    return Err(NC_E_INVALID_ARG);
                }
                let pitch = u64::from(a.width) * 4;
                let tight = GpuImageLayout::tightly_packed(pitch, a.height)?;
                image(source, a, tight)?;
                image(target, b, tight)?;
                if distinct.is_none() && a.x.abs_diff(b.x) < a.width && a.y.abs_diff(b.y) < a.height {
                    return Err(NC_E_INVALID_ARG);
                }
                src = [a.x, a.y];
                dst = [b.x, b.y];
                (a, pitch)
            }
            (Self::Pack(_, r, _, layout), _, Capture::Buffer(_, span)) => {
                if image(source, *r, *layout)? > span.len() as u64 {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                to = layout.offset as usize;
                src = [r.x, r.y];
                (*r, layout.row_bytes)
            }
            (Self::Unpack(_, layout, _, r), Capture::Buffer(_, span), _) => {
                if image(target, *r, *layout)? > span.len() as u64 {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                offset = span.start + layout.offset as usize;
                dst = [r.x, r.y];
                (*r, layout.row_bytes)
            }
            _ => unreachable!("copy endpoints match the authorized operation"),
        };
        let pitch = if r.height == 1 { r.width * 4 } else { u32::try_from(pitch).map_err(|_| NC_E_OUT_OF_RANGE)? };
        if !offset.is_multiple_of(4) || !to.is_multiple_of(4) || !pitch.is_multiple_of(4) {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let size = Size { width: r.width as i32, height: r.height as i32 };
        Ok((offset, to, r.width as usize * r.height as usize * 4, Some(ImageArea { src, dst, size, pitch })))
    }
}
