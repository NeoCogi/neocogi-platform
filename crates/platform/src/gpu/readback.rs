//! Checked host layout shared by native color readback paths.
use super::abi::*;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

/// A single, nonempty RGBA8 rectangle. Native scratch rows may have a
/// different pitch. Only active bytes are ever exposed to a caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PixelRead {
    /// Top-left rectangle relative to the stored subresource.
    pub(crate) rect: Rect,
    /// Number of active bytes per row.
    pub(crate) row: usize,
    /// First result byte. The preceding bytes stay zero.
    offset: usize,
    /// Distance between output rows, normalized when there is only one.
    pitch: usize,
    /// Exclusive end of the final active row.
    pub(crate) len: usize,
}
impl PixelRead {
    /// Reuse the texture footprint checks, including slice pitch and
    /// checked additions, before any backend allocates staging storage.
    pub(crate) fn new(size: Size, rect: Rect, layout: GpuImageLayout) -> Result<Self, NcStatus> {
        if rect.x < 0 || rect.y < 0 || rect.width <= 0 || rect.height <= 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let region = GpuTextureRegion {
            mip: 0,
            x: rect.x as u32,
            y: rect.y as u32,
            z: 0,
            width: rect.width as u32,
            height: rect.height as u32,
            depth: 1,
        };
        let footprint = GpuAttachmentDesc::color(size).texture.footprint(region, layout)?;
        if footprint.image_end > MAX_IMAGE_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self {
            rect,
            row: footprint.row_data as usize,
            offset: layout.offset as usize,
            pitch: if rect.height == 1 { footprint.row_data } else { layout.row_bytes } as usize,
            len: footprint.image_end as usize,
        })
    }

    /// Byte count for native copies into a tightly packed allocation.
    #[cfg(any(test, not(feature = "wgpu")))]
    pub(crate) fn packed_len(self) -> usize {
        self.row * self.rect.height as usize
    }

    /// The device reserved and zeroed the result before submitting work.
    /// Skip native padding, even when both layouts use the same stride.
    pub(crate) fn pack(self, source: &[u8], stride: usize, dst: &mut [u8]) -> Result<(), String> {
        if stride < self.row || source.len() / stride < self.rect.height as usize || dst.len() != self.len {
            return Err("invalid native readback storage".into());
        }
        for (out, input) in dst[self.offset..].chunks_mut(self.pitch).zip(source.chunks_exact(stride)) {
            out[..self.row].copy_from_slice(&input[..self.row]);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Validate both the native staging interval and the exact caller view.
    #[test]
    fn readback_strips_native_padding_and_checks_the_entire_layout() {
        let size = Size { width: 3, height: 2 };
        let rect = Rect { x: 1, y: 0, width: 2, height: 2 };
        let layout = GpuImageLayout {
            offset: 3,
            row_bytes: 10,
            slice_bytes: 20,
        };
        let read = PixelRead::new(size, rect, layout).unwrap();
        assert_eq!((read.packed_len(), read.len), (16, 21));
        let mut result = [0; 21];
        let mut src = [222; 32];
        src[..8].fill(1);
        src[16..24].fill(2);
        read.pack(&src, 16, &mut result).unwrap();
        assert_eq!(result, [0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 2, 2, 2, 2, 2, 2, 2, 2]);
        assert!(read.pack(&src[..31], 16, &mut result).is_err());
        assert!(read.pack(&src, 7, &mut result).is_err());
        assert!(read.pack(&src, 16, &mut result[..20]).is_err());
        for rect in [
            Rect { x: -1, ..rect },
            Rect { height: 0, ..rect },
            Rect { x: i32::MAX, ..rect },
            Rect { width: 3, ..rect },
        ] {
            assert!(PixelRead::new(size, rect, layout).is_err());
        }
        for layout in [
            GpuImageLayout { offset: u64::MAX, ..layout },
            GpuImageLayout {
                offset: MAX_IMAGE_BYTES as u64 - 17,
                ..layout
            },
            GpuImageLayout { row_bytes: 7, ..layout },
            GpuImageLayout { slice_bytes: 19, ..layout },
        ] {
            assert!(PixelRead::new(size, rect, layout).is_err());
        }
        let single = PixelRead::new(
            size,
            Rect { height: 1, ..rect },
            GpuImageLayout {
                offset: 0,
                row_bytes: u64::MAX,
                slice_bytes: u64::MAX,
            },
        )
        .unwrap();
        let mut out = [0; 8];
        single.pack(&src[..8], 8, &mut out).unwrap();
        assert_eq!(out, [1; 8]);
    }
}
