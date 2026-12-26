//! Fully checked offscreen color operations. The physical output is always
//! new, even when the source and old destination share a storage identity.
use super::abi::*;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use std::rc::Rc;

/// Colors are always indexed by fragment location. Only physical
/// attachment arrays may compact the holes during native assembly.
pub(crate) type Colors<T> = [Option<T>; 4];
/// Private candidate images. Keep all four alive through the same receipt.
pub(crate) type Images<I> = Colors<Rc<I>>;
/// Bit i represents location i, regardless of input order.
pub(crate) fn color_mask<T>(colors: &Colors<T>) -> u8 {
    colors.iter().enumerate().fold(0, |mask, (i, value)| mask | (u8::from(value.is_some()) << i))
}

/// A pass may need the previous contents, a rectangular blit, or both.
pub(crate) struct ColorInit<I> {
    /// Physical encoding of this destination and all its revisions.
    pub(crate) format: GpuTextureFormat,
    /// Class-checked initialization, including safe defaults for DontCare.
    pub(crate) clear: GpuClearColor,
    /// Full-size immutable image for Load and partial destination preservation.
    pub(crate) previous: Option<Rc<I>>,
    /// Copy after initialization and before any client draw.
    pub(crate) blit: Option<Blit<I>>,
}

/// One allocation per occupied location. The ordinary output allocation
/// becomes the lowest occupied slot, even when slot zero is a hole.
pub(crate) struct ColorSet<I> {
    /// Images remain private until the entire pass succeeds.
    pub(crate) images: Images<I>,
    /// Same occupied slots as images. Loads pin the previous revisions.
    pub(crate) init: Colors<ColorInit<I>>,
}
impl<I> ColorSet<I> {
    /// Allocate all destinations in the selected physical formats. The
    /// first occupied image provides the shape to the common frame path.
    pub(crate) fn new(init: Colors<ColorInit<I>>, mut allocate: impl FnMut(GpuTextureFormat) -> Result<Rc<I>, String>) -> Result<(Rc<I>, Self), String> {
        let mut images: Images<I> = Default::default();
        for (slot, op) in init.iter().enumerate() {
            if let Some(op) = op {
                if op.blit.is_some() {
                    return Err("blits require one destination".into());
                }
                images[slot] = Some(allocate(op.format)?);
            }
        }
        let first = images.iter().flatten().next().ok_or("empty color target")?.clone();
        Ok((first, Self { images, init }))
    }

    /// Keep bit indices stable when the target has holes.
    #[cfg(not(feature = "wgpu"))]
    pub(crate) fn mask(&self) -> u8 {
        color_mask(&self.images)
    }

    /// Private outputs are only exposed to the submitting device.
    pub(crate) fn snapshots(set: Option<&Self>, single: &Rc<I>) -> Images<I> {
        set.map_or_else(|| [Some(single.clone()), None, None, None], |set| set.images.clone())
    }
}

/// One authenticated color image and checked transform.
pub(crate) struct Blit<I> {
    /// The exact source version visible to the host on acceptance.
    pub(crate) source: Rc<I>,
    /// Both rectangles have nonnegative origins and positive extents.
    pub(crate) region: GpuBlit,
}

/// Prove endpoint additions fit i32 before constructing driver coordinates.
fn check_rect(r: Rect, size: Size) -> Result<(), NcStatus> {
    if r.x < 0 || r.y < 0 || r.width <= 0 || r.height <= 0 {
        return Err(NC_E_INVALID_ARG);
    }
    if r.x > size.width - r.width || r.y > size.height - r.height {
        return Err(NC_E_OUT_OF_RANGE);
    }
    Ok(())
}

impl<I> ColorInit<I> {
    /// Aliasing is determined by the native snapshot, including surfaces
    /// constructed from the same host attachment. Disjoint self-blits read
    /// the old allocation while the driver writes a distinct destination.
    pub(crate) fn blit(source: Rc<I>, size: Size, previous: Option<Rc<I>>, dst: Size, region: GpuBlit) -> Result<Self, NcStatus> {
        if !matches!(region.src, GpuAttachmentPoint::Color(0..=3))
            || !matches!(region.dst, GpuAttachmentPoint::Color(0..=3))
            || !matches!(region.filter, GpuFilter::Nearest | GpuFilter::Linear)
        {
            return Err(NC_E_INVALID_ARG);
        }
        let a = region.src_rect;
        let b = region.dst_rect;
        check_rect(a, size)?;
        check_rect(b, dst)?;
        if previous.as_ref().is_some_and(|p| Rc::ptr_eq(&source, p))
            && a.x < b.x + b.width
            && b.x < a.x + a.width
            && a.y < b.y + b.height
            && b.y < a.y + a.height
        {
            return Err(NC_E_INVALID_ARG);
        }
        let full = b.width == dst.width && b.height == dst.height;
        Ok(ColorInit {
            format: GpuTextureFormat::Rgba8Unorm,
            clear: GpuClearColor::Float([0.; 4]),
            previous: if full { None } else { previous },
            blit: Some(Blit { source, region }),
        })
    }
}

impl<I> Blit<I> {
    /// Directed source edges. The destination always runs left to right,
    /// top to bottom. No negative sizes cross the public interface.
    pub(crate) fn source_edges(&self) -> [i32; 4] {
        let r = self.region.src_rect;
        let mut edges = [r.x, r.y, r.x + r.width, r.y + r.height];
        if self.region.flip_x {
            edges.swap(0, 2);
        }
        if self.region.flip_y {
            edges.swap(1, 3);
        }
        edges
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Exercise touching, overlapping and out-of-bounds regions, flags
    /// and full-overwrite elision before a driver is involved.
    #[test]
    fn blit_checks_edges_and_uses_the_exact_source_version() {
        let size = Size { width: 8, height: 4 };
        let r = Rect { x: 0, y: 0, width: 4, height: 4 };
        let full = Rect { width: 8, ..r };
        let region = GpuBlit {
            src: GpuAttachmentPoint::Color(0),
            dst: GpuAttachmentPoint::Color(0),
            src_rect: r,
            dst_rect: Rect { x: 4, ..r },
            flip_x: true,
            flip_y: true,
            filter: GpuFilter::Nearest,
        };
        let image = Rc::new(());
        let checked = |b| ColorInit::blit(image.clone(), size, Some(image.clone()), size, b);
        let op = checked(region).unwrap();
        assert!(Rc::ptr_eq(op.previous.as_ref().unwrap(), &image));
        assert_eq!(op.blit.unwrap().source_edges(), [4, 4, 0, 0]);
        for b in [
            GpuBlit { dst_rect: Rect { x: 3, ..r }, ..region },
            GpuBlit {
                dst: GpuAttachmentPoint::Stencil,
                ..region
            },
            GpuBlit {
                src: GpuAttachmentPoint::Color(4),
                ..region
            },
            GpuBlit { filter: GpuFilter(255), ..region },
        ] {
            assert_eq!(checked(b).err(), Some(NC_E_INVALID_ARG));
        }
        for bad in [
            Rect { height: 0, ..r },
            Rect { x: -1, ..r },
            Rect { width: i32::MAX, ..r },
            Rect { y: i32::MAX, ..r },
        ] {
            assert!(checked(GpuBlit { src_rect: bad, ..region }).is_err());
            assert!(checked(GpuBlit { dst_rect: bad, ..region }).is_err());
        }
        let op = ColorInit::blit(image.clone(), size, Some(Rc::new(())), size, GpuBlit { dst_rect: full, ..region }).unwrap();
        assert!(op.previous.is_none());
    }
}
