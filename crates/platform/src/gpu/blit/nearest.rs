//! Exact nearest selection for regional depth and stencil transfers.
//! Native float coordinates can round across the selected boundary,
//! especially when magnifying a single texel at a large origin.
use super::*;
use neocogi_com_sdk::NC_E_OUT_OF_MEMORY;

/// Cap both hardware calls and the number of regions in one Vulkan command.
const MAX_REGIONS: usize = 4096;

/// Source edges have direction. Destination edges always increase.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Span {
    /// Source start and end, reversed for a flipped sequence.
    pub(crate) src: [i32; 2],
    /// Physical destination interval, end exclusive.
    pub(crate) dst: [i32; 2],
}

/// Each axis partitions the selected destination exactly once. The
/// Cartesian product is checked before allocating any native storage.
pub(crate) struct DepthBlit<I> {
    /// Immutable accepted source retained until retirement.
    pub(crate) source: Rc<I>,
    /// Absolute horizontal positions.
    x: Vec<Span>,
    /// Absolute vertical positions.
    y: Vec<Span>,
}
impl<I> DepthBlit<I> {
    /// Positive, in-bounds rectangles and format compatibility have
    /// already been established by the host.
    pub(crate) fn new(source: Rc<I>, region: GpuBlit) -> Result<Self, NcStatus> {
        let a = region.src_rect;
        let b = region.dst_rect;
        let x = spans(a.x, a.width, b.x, b.width, region.flip_x, MAX_REGIONS)?;
        let y = spans(a.y, a.height, b.y, b.height, region.flip_y, MAX_REGIONS / x.len())?;
        Ok(Self { source, x, y })
    }

    /// Emit disjoint rectangles in row order with no allocation during replay.
    pub(crate) fn regions(&self) -> impl ExactSizeIterator<Item = (Span, Span)> + '_ {
        let n = self.x.len();
        (0..n * self.y.len()).map(move |i| (self.x[i % n], self.y[i / n]))
    }
}

/// Collapse runs with unit stride or repeated texels. Native magnification
/// is limited to powers of two through 8x, keeping all centers on binary
/// fractions at least 1/16 from either edge. No native division decides
/// which side of a downsampling tie to use.
fn spans(src: i32, n: i32, dst: i32, len: i32, flip: bool, limit: usize) -> Result<Vec<Span>, NcStatus> {
    if src + n > 32768 || dst + len > 32768 {
        return Err(RENDER_E_UNSUPPORTED);
    }
    let sample = |at: i32| {
        let i = if flip { len - 1 - at } else { at };
        src + (i * n + n / 2) / len
    };
    let mut out = Vec::new();
    let mut i = 0;
    while i < len {
        if out.len() >= limit {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let first = sample(i);
        let step = if flip { -1 } else { 1 };
        let (width, count) = if len % n == 0 && matches!(len / n, 1 | 2 | 4 | 8) {
            (n, len)
        } else if i + 1 < len && sample(i + 1) == first {
            let count = [8, 4, 2].into_iter().find(|k| i + k <= len && sample(i + k - 1) == first).unwrap_or(1);
            (1, count)
        } else {
            let mut count = 1;
            while i + count < len && sample(i + count) == first + count * step {
                count += 1;
            }
            (count, count)
        };
        let start = first + i32::from(flip);
        out.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        out.push(Span {
            src: [start, start + width * step],
            dst: [dst + i, dst + i + count],
        });
        i += count;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Reconstruct the centers from the signed hardware endpoints.
    #[test]
    fn clipped_offsets_and_flips_choose_the_exact_pixel() {
        for n in 1..=49 {
            for len in 1..=64 {
                for flip in [false, true] {
                    let spans = spans(4096, n, 701, len, flip, MAX_REGIONS).unwrap();
                    let mut next = 701;
                    for Span { src: [a, b], dst: [c, d] } in spans {
                        assert_eq!(next, c);
                        assert!((d - c) <= 8 * (b - a).abs());
                        for j in c..d {
                            let i = if flip { len - 1 - (j - 701) } else { j - 701 };
                            let position = a as f32 + (j as f32 - c as f32 + 0.5) * (b - a) as f32 / (d - c) as f32;
                            assert_eq!(position.floor() as i32, 4096 + (2 * i + 1) * n / (2 * len));
                        }
                        next = d;
                    }
                    assert_eq!(next, 701 + len);
                }
            }
        }
    }

    /// Neither a large scale ratio nor many ambiguous ties can produce
    /// an unbounded Cartesian product on the physical device.
    #[test]
    fn bounded_region_product_is_checked_before_issue() {
        let point = GpuAttachmentPoint::Depth;
        let rect = |n| Rect { x: 0, y: 0, width: n, height: n };
        let blit = GpuBlit {
            src: point,
            dst: point,
            src_rect: rect(128),
            dst_rect: rect(64),
            flip_x: true,
            flip_y: false,
            filter: GpuFilter::Nearest,
        };
        assert_eq!(DepthBlit::new(Rc::new(()), blit).unwrap().regions().len(), MAX_REGIONS);
        for (src, dst) in [(130, 65), (1, 8192)] {
            assert!(matches!(
                DepthBlit::new(
                    Rc::new(()),
                    GpuBlit {
                        src_rect: rect(src),
                        dst_rect: rect(dst),
                        ..blit
                    }
                ),
                Err(RENDER_E_UNSUPPORTED)
            ));
        }
    }
}
