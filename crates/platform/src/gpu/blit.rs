//! Fully checked offscreen color operations. The physical output is always
//! new, even when the source and old destination share a storage identity.
use super::abi::*;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use std::rc::Rc;

/// A pass may need the previous contents, a rectangular blit, or both.
pub(crate) struct ColorInit<I> {
    /// Full-size immutable image for Load and partial destination preservation.
    pub(crate) previous: Option<Rc<I>>,
    /// Copy after initialization and before any client draw.
    pub(crate) blit: Option<Blit<I>>,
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
        if region.src != GpuAttachmentPoint::Color(0)
            || region.dst != GpuAttachmentPoint::Color(0)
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
                src: GpuAttachmentPoint::Color(1),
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
