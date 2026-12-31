//! Nearest copies of immutable offscreen depth and stencil planes.
//! Whole-image transfers use the existing native Load implementation.
use super::*;
use crate::gpu::blit::check_rect;

/// Select precisely the aspects exposed by the surface. A packed transfer
/// must copy both components and requires both of them to be valid.
pub(in crate::gpu::endpoint) fn plane<B: NativeResources>(
    target: &attachment::Target<B>,
    point: GpuAttachmentPoint,
) -> Result<(&attachment::Selection<B>, Aspects), NcStatus> {
    let aspects = Aspects {
        depth: matches!(target.info.depth, ComOption::Some(_)),
        stencil: matches!(target.info.stencil, ComOption::Some(_)),
    };
    let expected = match (aspects.depth, aspects.stencil) {
        (true, true) => GpuAttachmentPoint::DepthStencil,
        (true, false) => GpuAttachmentPoint::Depth,
        (false, true) => GpuAttachmentPoint::Stencil,
        (false, false) => return Err(NC_E_INVALID_ARG),
    };
    if point != expected {
        return Err(NC_E_INVALID_ARG);
    }
    Ok((target.depth.as_ref().ok_or(NC_E_INVALID_ARG)?, aspects))
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Derive prior aspect loads from committed or transaction-local heads.
    pub(in crate::gpu::endpoint) fn depth_init(
        &self,
        heads: &impl attachment::Heads<B>,
        from: &attachment::Target<B>,
        to: &attachment::Target<B>,
        blit: GpuBlit,
    ) -> Result<(DepthInit<B::Image>, Aspects), RenderError> {
        if blit.filter != GpuFilter::Nearest || blit.src != blit.dst {
            return Err(NC_E_INVALID_ARG.into());
        }
        let (source, aspects) = plane(from, blit.src)?;
        let (destination, _) = plane(to, blit.dst)?;
        let src_storage = heads.contents(&source.storage)?;
        let dst_storage = heads.contents(&destination.storage)?;
        let format = src_storage.desc.texture.format;
        if format != dst_storage.desc.texture.format {
            return Err(NC_E_INVALID_ARG.into());
        }
        let src_plane = &src_storage.planes[source.plane];
        let dst_plane = &dst_storage.planes[destination.plane];
        let size = dst_plane.size;
        let a = blit.src_rect;
        let b = blit.dst_rect;
        check_rect(a, src_plane.size)?;
        check_rect(b, size)?;
        if std::ptr::eq(src_plane, dst_plane) && a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height {
            return Err(NC_E_INVALID_ARG.into());
        }
        if src_plane.stored != aspects {
            return Err(NC_E_NOT_FOUND.into());
        }
        let image = src_plane.image.clone().ok_or(NC_E_NOT_FOUND)?;
        let full = |r: Rect, s: Size| r.width == s.width && r.height == s.height;
        let whole = !blit.flip_x && !blit.flip_y && src_plane.size == size && full(a, size) && full(b, size);
        if !whole && !self.sampled_formats.attachment(format).is_some_and(|v| v.depth_blit_regions) {
            return Err(RENDER_E_UNSUPPORTED.into());
        }
        let mut init = DepthInit {
            format,
            clear: 1.,
            stencil: 0,
            previous: None,
            load: Aspects::default(),
            #[cfg(not(feature = "wgpu"))]
            region: None,
        };
        if whole {
            init.load = aspects;
            init.previous = Some(image);
        } else {
            #[cfg(feature = "wgpu")]
            return Err(RENDER_E_UNSUPPORTED.into());
            #[cfg(not(feature = "wgpu"))]
            {
                // Preserve only stored aspects outside the copied rectangle.
                // Default-initialize any uncovered discarded component.
                if !full(b, size) {
                    init.load = dst_plane.stored;
                    init.previous = dst_plane.image.clone();
                }
                init.region = Some(crate::gpu::blit::DepthBlit::new(image, blit)?);
            }
        }
        Ok((init, aspects))
    }
}
