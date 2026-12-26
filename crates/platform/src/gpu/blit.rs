//! Fully checked offscreen color operations. The physical output is always
//! new, even when the source and old destination share a storage identity.
use super::abi::*;
#[cfg(not(feature = "wgpu"))]
mod nearest;
#[cfg(not(feature = "wgpu"))]
pub(crate) use nearest::DepthBlit;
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

/// The destination starts with a typed clear or a previous revision.
pub(crate) struct ColorInit<I> {
    /// Physical encoding of this destination and all its revisions.
    pub(crate) format: GpuTextureFormat,
    /// Class-checked initialization, including safe defaults for DontCare.
    pub(crate) clear: GpuClearColor,
    /// Full-size immutable image for Load and partial destination preservation.
    pub(crate) previous: Option<Rc<I>>,
}

/// One physical image can hold two independently initialized aspects.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Aspects {
    /// Use the depth component of the image.
    pub(crate) depth: bool,
    /// Use the low eight stencil bits.
    pub(crate) stencil: bool,
}

impl Aspects {
    /// Whether the pass must retain an image for either aspect.
    pub(crate) fn any(self) -> bool {
        self.depth || self.stencil
    }
}

/// Host depth and stencil initialization is independent of the first occupied color.
pub(crate) struct DepthInit<I> {
    /// Exact logical depth precision used to build the native pass.
    pub(crate) format: GpuTextureFormat,
    /// Safe default for DontCare, ignored by a load.
    pub(crate) clear: f32,
    /// The default is zero. Only the low eight bits are significant.
    pub(crate) stencil: u8,
    /// Copy from previous only for these aspects. Initialize the rest.
    pub(crate) load: Aspects,
    /// Whole equal-size copies use the existing load path. A regional
    /// transfer first preserves or initializes the rest of the plane.
    #[cfg(not(feature = "wgpu"))]
    pub(crate) region: Option<DepthBlit<I>>,
    /// Load pins a different physical image until the copy retires.
    pub(crate) previous: Option<Rc<I>>,
}

/// The physical allocation request built after validating every aspect.
pub(crate) struct PassInit<I> {
    /// Common sample count for all selected aspects.
    pub(crate) samples: u32,
    /// Indexed by fragment output, including holes.
    pub(crate) colors: Colors<ColorInit<I>>,
    /// A depth-only pass has this field and an empty color array.
    pub(crate) depth: Option<DepthInit<I>>,
}

/// Strong references to every candidate. Preserve discarded images until
/// the driver has finished accessing the whole framebuffer.
pub(crate) struct PassImages<I> {
    /// Private color versions indexed by shader location.
    pub(crate) colors: Images<I>,
    /// Private depth version, independent of color locations.
    pub(crate) depth: Option<Rc<I>>,
}
impl<I> Default for PassImages<I> {
    fn default() -> Self {
        Self { colors: Default::default(), depth: None }
    }
}

/// Native depth destination paired with its exact initialization request.
pub(crate) struct DepthTarget<I> {
    /// Fresh writable image.
    pub(crate) image: Rc<I>,
    /// Clear value or prior physical source.
    pub(crate) init: DepthInit<I>,
}

/// One allocation per occupied location and an independent depth target.
/// The ordinary frame path uses the first occupied image for dimensions.
pub(crate) struct AttachmentSet<I> {
    /// Native rasterization sample count.
    pub(crate) samples: u32,
    /// Images remain private until the entire pass succeeds.
    pub(crate) images: Images<I>,
    /// Additional color planes for drivers that use multisampled textures.
    /// GL binds renderbuffers owned by the framebuffer instead.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(crate) multisampled: Images<I>,
    /// Same occupied slots as images. Loads pin the previous revisions.
    pub(crate) init: Colors<ColorInit<I>>,
    /// Optional depth, including when no color is present.
    pub(crate) depth: Option<DepthTarget<I>>,
}
impl<I> AttachmentSet<I> {
    /// Allocate before executing any host clear or copy.
    pub(crate) fn new(request: PassInit<I>, mut allocate: impl FnMut(GpuTextureFormat, u32) -> Result<Rc<I>, String>) -> Result<(Rc<I>, Self), String> {
        let init = request.colors;
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        let mut multisampled: Images<I> = Default::default();
        let mut images: Images<I> = Default::default();
        for (slot, op) in init.iter().enumerate() {
            if let Some(op) = op {
                images[slot] = Some(allocate(op.format, 1)?);
                #[cfg(any(feature = "vulkan", feature = "wgpu"))]
                if request.samples > 1 {
                    multisampled[slot] = Some(allocate(op.format, request.samples)?);
                }
            }
        }
        let depth = match request.depth {
            Some(init) => Some(DepthTarget {
                image: allocate(init.format, request.samples)?,
                init,
            }),
            None => None,
        };
        let first = images
            .iter()
            .flatten()
            .next()
            .or_else(|| depth.as_ref().map(|d| &d.image))
            .ok_or("empty target")?
            .clone();
        Ok((
            first,
            Self {
                samples: request.samples,
                images,
                init,
                depth,
                #[cfg(any(feature = "vulkan", feature = "wgpu"))]
                multisampled,
            },
        ))
    }

    /// Keep bit indices stable when the target has holes.
    #[cfg(not(feature = "wgpu"))]
    pub(crate) fn mask(&self) -> u8 {
        color_mask(&self.images)
    }

    /// Private outputs are only exposed to the submitting device.
    pub(crate) fn snapshots(set: Option<&Self>, single: &Rc<I>) -> PassImages<I> {
        match set {
            Some(set) => PassImages {
                colors: set.images.clone(),
                depth: set.depth.as_ref().map(|d| d.image.clone()),
            },
            None => PassImages {
                colors: [Some(single.clone()), None, None, None],
                depth: None,
            },
        }
    }
}

/// One authenticated image and checked transform.
pub(crate) struct Blit<I> {
    /// The exact source version visible to the host on acceptance.
    pub(crate) source: Rc<I>,
    /// Both rectangles have nonnegative origins and positive extents.
    pub(crate) region: GpuBlit,
}

/// Prove endpoint additions fit i32 before constructing driver coordinates.
pub(crate) fn check_rect(r: Rect, size: Size) -> Result<(), NcStatus> {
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
    pub(crate) fn blit(
        source: Rc<I>,
        size: Size,
        previous: Option<Rc<I>>,
        dst: Size,
        [from, format]: [GpuTextureFormat; 2],
        region: GpuBlit,
    ) -> Result<(Self, Blit<I>), NcStatus> {
        if !matches!(region.src, GpuAttachmentPoint::Color(0..=3))
            || !matches!(region.dst, GpuAttachmentPoint::Color(0..=3))
            || !matches!(region.filter, GpuFilter::Nearest | GpuFilter::Linear)
        {
            return Err(NC_E_INVALID_ARG);
        }
        // GLES allows conversion within a numeric class. Integer filtering
        // is undefined except for nearest. Only occupied color points reach here.
        let class = format.info()?.class;
        if from.info()?.class != class || (class != GpuTextureClass::Float && region.filter != GpuFilter::Nearest) {
            return Err(NC_E_INVALID_ARG);
        }
        let clear = match class {
            GpuTextureClass::Float => GpuClearColor::Float([0.; 4]),
            GpuTextureClass::Sint => GpuClearColor::Sint([0; 4]),
            GpuTextureClass::Uint => GpuClearColor::Uint([0; 4]),
            _ => return Err(NC_E_INVALID_ARG),
        };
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
        // The nearest path maps destination center i using
        // (i * src_len + floor(src_len / 2)) / dst_len. Every operation
        // must fit a shader u32 and every fragment center must be exact.
        for (src, dst, offset) in [(a.width, b.width, b.x), (a.height, b.height, b.y)] {
            let last = (dst as u64 - 1) * src as u64 + src as u64 / 2;
            if offset + dst > 1 << 23 || (region.filter == GpuFilter::Nearest && last > u32::MAX as u64) {
                return Err(RENDER_E_UNSUPPORTED);
            }
        }
        let full = b.width == dst.width && b.height == dst.height;
        Ok((
            ColorInit {
                format,
                clear,
                previous: if full { None } else { previous },
            },
            Blit { source, region },
        ))
    }
}

impl<I> Blit<I> {
    /// Three uvec4 uniforms shared by offscreen and presentation transfers.
    /// Keep full integer coordinates and flip flags until texel selection.
    pub(crate) fn uniforms(&self) -> Vec<u8> {
        let s = self.region.src_rect;
        let d = self.region.dst_rect;
        [
            s.x,
            s.y,
            s.width,
            s.height,
            d.x,
            d.y,
            d.width,
            d.height,
            i32::from(self.region.flip_x),
            i32::from(self.region.flip_y),
            i32::from(self.region.filter == GpuFilter::Linear),
            0,
        ]
        .into_iter()
        .flat_map(i32::to_le_bytes)
        .collect()
    }
}

/// Exercise the real host load path in the native frame lifecycle tests.
#[cfg(all(test, any(feature = "wgpu", feature = "vulkan")))]
pub(crate) fn load_rgba<I>(image: Rc<I>) -> PassInit<I> {
    PassInit {
        samples: 1,
        depth: None,
        colors: [
            Some(ColorInit {
                format: GpuTextureFormat::Rgba8Unorm,
                clear: GpuClearColor::Float([0.; 4]),
                previous: Some(image),
            }),
            None,
            None,
            None,
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numeric class is independent of the number of stored channels.
    /// Exercise every pair, including packed formats, on both filters.
    #[test]
    fn every_color_pair_uses_its_numeric_class() {
        let formats = || {
            (0..=GpuTextureFormat::Stencil8.0)
                .map(GpuTextureFormat)
                .filter(|f| f.info().unwrap().color_renderable)
        };
        let size = Size { width: 1, height: 1 };
        let rect = Rect { x: 0, y: 0, width: 1, height: 1 };
        for from in formats() {
            for to in formats() {
                let class = from.info().unwrap().class;
                for filter in [GpuFilter::Nearest, GpuFilter::Linear] {
                    let region = GpuBlit {
                        src: GpuAttachmentPoint::Color(3),
                        dst: GpuAttachmentPoint::Color(1),
                        src_rect: rect,
                        dst_rect: rect,
                        flip_x: false,
                        flip_y: true,
                        filter,
                    };
                    let allowed = class == to.info().unwrap().class && (filter == GpuFilter::Nearest || class == GpuTextureClass::Float);
                    let op = ColorInit::blit(Rc::new(()), size, None, size, [from, to], region);
                    if allowed {
                        let (op, _) = op.unwrap();
                        assert_eq!(op.format, to);
                        match (class, op.clear) {
                            (GpuTextureClass::Float, GpuClearColor::Float(v)) => assert_eq!(v, [0.; 4]),
                            (GpuTextureClass::Uint, GpuClearColor::Uint(v)) => assert_eq!(v, [0; 4]),
                            (GpuTextureClass::Sint, GpuClearColor::Sint(v)) => assert_eq!(v, [0; 4]),
                            _ => panic!("invalid initialization for {to:?}"),
                        }
                    } else {
                        assert_eq!(op.err(), Some(NC_E_INVALID_ARG));
                    }
                }
            }
        }
    }

    /// The largest numerator is (d - 1) * n + n / 2. The coordinate
    /// check is separate from the numerator and applies to both filters.
    #[test]
    fn nearest_math_rejects_overflow_before_recording() {
        let size = Size { width: (1 << 23) + 1, height: 1 };
        let check = |width, x, filter| {
            let region = GpuBlit {
                src: GpuAttachmentPoint::Color(0),
                dst: GpuAttachmentPoint::Color(0),
                src_rect: Rect { x: 0, y: 0, width, height: 1 },
                dst_rect: Rect { x, y: 0, width, height: 1 },
                flip_x: true,
                flip_y: false,
                filter,
            };
            ColorInit::blit(Rc::new(()), size, None, size, [GpuTextureFormat::Rgba8Unorm; 2], region).err()
        };
        assert_eq!(check(65536, 0, GpuFilter::Nearest), None);
        assert_eq!(check(65537, 0, GpuFilter::Nearest), Some(RENDER_E_UNSUPPORTED));
        assert_eq!(check(65537, 0, GpuFilter::Linear), None);
        for filter in [GpuFilter::Nearest, GpuFilter::Linear] {
            assert_eq!(check(1, (1 << 23) - 1, filter), None);
            assert_eq!(check(1, 1 << 23, filter), Some(RENDER_E_UNSUPPORTED));
        }
    }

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
        let checked = |b| ColorInit::blit(image.clone(), size, Some(image.clone()), size, [GpuTextureFormat::Rgba8Unorm; 2], b);
        let (op, draw) = checked(region).unwrap();
        assert!(Rc::ptr_eq(op.previous.as_ref().unwrap(), &image));
        assert_eq!(draw.uniforms()[32..], [1i32, 1, 0, 0].map(i32::to_le_bytes).concat());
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
        let (op, _) = ColorInit::blit(
            image.clone(),
            size,
            Some(Rc::new(())),
            size,
            [GpuTextureFormat::Rgba8Unorm; 2],
            GpuBlit { dst_rect: full, ..region },
        )
        .unwrap();
        assert!(op.previous.is_none());
    }
}
