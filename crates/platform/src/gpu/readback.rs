//! Checked host layout shared by native color readback paths.
use super::abi::*;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

/// A single requested window copy. Keep the native fence beside the
/// current submission until presentation and cleanup have both succeeded.
pub(crate) struct WindowCapture<F> {
    /// Validated rectangle with tightly packed, top-left RGBA8 output.
    pub(crate) read: PixelRead,
    /// Filled by the presenting backend after recording the copy.
    pub(crate) fence: Option<F>,
}

/// A single, nonempty color rectangle. Native scratch rows may have a
/// different pitch. Only active bytes are ever exposed to a caller.
#[derive(Clone, Copy, Debug)]
pub(crate) struct PixelRead {
    /// GL driver transfers can have more channels or bytes than the host.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) format: GpuTextureFormat,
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
    /// Read source rows in descending order for the default GL framebuffer.
    invert: bool,
    /// The native copy retains a BGRA presentation format.
    bgra: bool,
}
impl PixelRead {
    /// Reuse the texture footprint checks, including slice pitch and
    /// checked additions, before any backend allocates staging storage.
    pub(crate) fn new(size: Size, rect: Rect, layout: GpuImageLayout) -> Result<Self, NcStatus> {
        Self::color(size, GpuTextureFormat::Rgba8Unorm, rect, layout)
    }
    /// The application receives exact canonical texels regardless of the
    /// physical staging row alignment or GL transfer format.
    pub(crate) fn color(size: Size, format: GpuTextureFormat, rect: Rect, layout: GpuImageLayout) -> Result<Self, NcStatus> {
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
        let footprint = GpuTextureDesc::sampled_2d(size, format, GpuTextureUpdate::Device).footprint(region, layout)?;
        #[cfg(any(feature = "glow", feature = "webgl"))]
        {
            // GLES reads four native 32-bit integers for an integer texel.
            // Bound the PBO and the host result separately before allocation.
            let bytes = if format.info()?.class == GpuTextureClass::Float { 4 } else { 16 };
            if rect.width as u64 * rect.height as u64 > MAX_IMAGE_BYTES as u64 / bytes {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        if footprint.image_end > MAX_IMAGE_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self {
            #[cfg(any(feature = "glow", feature = "webgl"))]
            format,
            rect,
            row: footprint.row_data as usize,
            offset: layout.offset as usize,
            pitch: if rect.height == 1 { footprint.row_data } else { layout.row_bytes } as usize,
            len: footprint.image_end as usize,
            invert: false,
            bgra: false,
        })
    }

    /// Presentation readback always returns a tight result starting at byte zero.
    pub(crate) fn window(size: Size, rect: Rect) -> Result<Self, NcStatus> {
        if rect.width <= 0 || rect.height <= 0 {
            return Err(NC_E_INVALID_ARG);
        }
        Self::new(size, rect, GpuImageLayout::tightly_packed(rect.width as u64 * 4, rect.height as u32)?)
    }

    /// Convert the origin and the row traversal together, keeping offsets logical.
    #[cfg(any(test, feature = "glow", feature = "webgl"))]
    pub(crate) fn bottom_left(mut self, height: i32) -> Self {
        self.rect.y = height - self.rect.y - self.rect.height;
        self.invert = true;
        self
    }

    /// A raw BGRA transfer preserves stored RGB encoding and linear alpha.
    #[cfg(any(test, feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn blue_first(mut self) -> Self {
        self.bgra = true;
        self
    }

    /// Byte count for native copies into a tightly packed allocation.
    #[cfg(any(test, feature = "vulkan"))]
    pub(crate) fn packed_len(self) -> usize {
        self.row * self.rect.height as usize
    }

    /// Address one active logical row during GL component conversion.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn active_row(self, dst: &mut [u8], row: usize) -> &mut [u8] {
        let i = if self.invert { self.rect.height as usize - 1 - row } else { row };
        let start = self.offset + i * self.pitch;
        &mut dst[start..start + self.row]
    }

    /// The device reserved and zeroed the result before submitting work.
    /// Skip native padding, even when both layouts use the same stride.
    pub(crate) fn pack(self, source: &[u8], stride: usize, dst: &mut [u8]) -> Result<(), String> {
        if stride < self.row || source.len() / stride < self.rect.height as usize || dst.len() != self.len {
            return Err("invalid native readback storage".into());
        }
        let height = self.rect.height as usize;
        for (y, out) in dst[self.offset..].chunks_mut(self.pitch).enumerate() {
            let start = if self.invert { height - 1 - y } else { y } * stride;
            let active = &mut out[..self.row];
            active.copy_from_slice(&source[start..start + self.row]);
            if self.bgra {
                for pixel in active.as_chunks_mut::<4>().0 {
                    pixel.swap(0, 2);
                }
            }
        }
        Ok(())
    }
}

/// Choose a renderable RGBA image with exactly the window's stored
/// channel precision and encoding. Opaque depth on wgpu stays on the
/// original window depth view. Vulkan supplies its exact physical format.
#[cfg(any(feature = "vulkan", feature = "wgpu"))]
pub(crate) fn window_intermediate<B: crate::gpu::native::NativeResources>(core: &B::Core, info: &mut GpuTargetInfo, depth: Option<GpuTextureFormat>) {
    use neocogi_com_sdk::ComOption;
    use GpuTargetFormat as T;
    use GpuTextureFormat as F;
    let size = info.size;
    // The private nearest blit computes (i * n + n / 2) in u32 on
    // both axes. With i = n - 1 the largest safe extent is 65536.
    if info.samples != 1 || !(1..=65536).contains(&size.width) || !(1..=65536).contains(&size.height) || info.window_capture != GpuSupport::Unsupported {
        return;
    }
    let color = match info.presentation {
        ComOption::Some(T::Bgra8Unorm | T::Texture(F::Rgba8Unorm)) => F::Rgba8Unorm,
        ComOption::Some(T::Bgra8Srgb | T::Texture(F::Rgba8Srgb)) => F::Rgba8Srgb,
        _ => return,
    };
    for format in [Some(color), depth].into_iter().flatten() {
        let Some(limits) = B::attachment_limits(core, format) else { return };
        let desc = GpuTextureDesc::sampled_2d(size, format, GpuTextureUpdate::Device);
        if desc.width > limits.extent[0] || desc.height > limits.extent[1] || desc.texture_bytes(MAX_IMAGE_BYTES as u64).is_err() {
            return;
        }
    }
    info.colors[0] = ComOption::Some(T::Texture(color));
    info.window_capture = GpuSupport::Emulated;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exact rendering precision and the full allocation limit take
    /// precedence over the size of an individual capture.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    #[test]
    fn intermediate_preserves_encoding_and_requires_a_bounded_full_image() {
        use crate::gpu::{
            resource::attachment::window_info,
            testing::{Backend, Core},
        };
        use GpuTargetFormat as T;
        use GpuTextureFormat as F;
        use neocogi_com_sdk::ComOption::Some as Selected;
        let core = Core::new();
        let size = Size { width: 4096, height: 4096 };
        for (color, selected) in [
            (T::Bgra8Unorm, F::Rgba8Unorm),
            (T::Bgra8Srgb, F::Rgba8Srgb),
            (T::Texture(F::Rgba8Unorm), F::Rgba8Unorm),
            (T::Texture(F::Rgba8Srgb), F::Rgba8Srgb),
        ] {
            let mut info = window_info(size, color, T::Depth24Plus, 1);
            window_intermediate::<Backend>(&core, &mut info, None);
            assert_eq!(info.window_capture, GpuSupport::Emulated);
            assert_eq!(info.presentation, Selected(color));
            assert_eq!(info.colors[0], Selected(T::Texture(selected)));
        }
        for mut info in [
            window_info(Size { width: 32768, height: 16384 }, T::Bgra8Unorm, T::Depth24Plus, 1),
            window_info(Size { width: 65537, height: 1 }, T::Bgra8Unorm, T::Depth24Plus, 1),
            window_info(Size { width: 1, height: 65537 }, T::Bgra8Unorm, T::Depth24Plus, 1),
            window_info(Size { height: 0, ..size }, T::Bgra8Unorm, T::Depth24Plus, 1),
            window_info(size, T::Bgra8Srgb, T::Depth24Plus, 4),
            window_info(size, T::Texture(F::Rgb10A2Unorm), T::Depth24Plus, 1),
        ] {
            let before = info;
            window_intermediate::<Backend>(&core, &mut info, None);
            assert_eq!(info, before);
        }
        let mut info = window_info(Size { width: 16384, height: 16384 }, T::Bgra8Unorm, T::Depth24Plus, 1);
        window_intermediate::<Backend>(&core, &mut info, Some(F::Depth32FloatStencil8));
        assert_eq!(info.window_capture, GpuSupport::Unsupported);
    }

    /// Keep cropped rows, channel order, stored midtones and alpha exact.
    #[test]
    fn capture_converts_only_native_row_and_channel_order() {
        let size = Size { width: 8, height: 7 };
        let rect = Rect { x: 4, y: 1, width: 1, height: 2 };
        let read = PixelRead::window(size, rect).unwrap();
        let src = [17, 127, 255, 30, 0, 0, 0, 0, 255, 63, 5, 190, 0, 0, 0, 0];
        let mut dst = [0; 8];
        read.blue_first().pack(&src, 8, &mut dst).unwrap();
        assert_eq!(dst, [255, 127, 17, 30, 5, 63, 255, 190]);
        let gl = read.bottom_left(size.height);
        assert_eq!(gl.rect.y, 4);
        gl.pack(&src, 8, &mut dst).unwrap();
        assert_eq!(dst, [255, 63, 5, 190, 17, 127, 255, 30]);
        assert!(PixelRead::window(size, Rect { width: 0, ..rect }).is_err());
        assert!(PixelRead::window(size, Rect { y: 6, ..rect }).is_err());
    }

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
