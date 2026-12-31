//! A sampled export stays a native image. Only an authorized copy needs
//! canonical bytes for the existing unaligned, versioned transfer path.
use super::*;
use crate::gpu::{readback::PixelRead, resource::Payload};
use std::rc::Weak;

impl Operation<'_> {
    /// Both endpoints and the requested boxes have passed ordinary
    /// authorization and layout validation. Reuse the host rectangle
    /// reader so channel packing and row orientation remain identical.
    pub(super) fn import_read(&self, desc: GpuTextureDesc, edit: &mut layout::Edit) -> Result<PixelRead, NcStatus> {
        let (region, layout) = match self {
            Self::ReadTexture(_, region, layout) => (*region, *layout),
            Self::Pack(_, region, _, _) => (*region, edit.packed_source()?),
            Self::Texture(Some(_), _, region) => (region.src, edit.packed_source()?),
            _ => return Err(RENDER_E_PERMISSION),
        };
        if region.mip != 0 || region.z != 0 || region.depth != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let rect = Rect {
            x: region.x as i32,
            y: region.y as i32,
            width: region.width as i32,
            height: region.height as i32,
        };
        PixelRead::color(desc.size(), desc.format, rect, layout)
    }
}

/// Tightly packed source pixels needed to construct a private destination.
pub(super) struct Source {
    /// Only active source pixels, never pitch padding.
    pub(super) bytes: Vec<u8>,
}

/// Retain one read across retries on this device. A browser can only
/// observe the fence on a later event loop turn. No destination version,
/// public handle or future write authority is retained.
pub(in crate::gpu::endpoint) struct Staging<B: NativeResources, F> {
    /// Release the proof before its physical source and staging memory.
    fence: Option<F>,
    /// Retain the native image until the read completes.
    version: Rc<TextureVersion<B>>,
    /// Recording a draw can pin the same version independently. Only the
    /// actual public import can authorize a retry or keep the result wanted.
    /// A failed wait clears this binding. Only retirement is then legal.
    source: Option<Weak<Payload<crate::gpu::resource::TextureObject<B>>>>,

    /// Match all four coordinates before reusing a pending copy.
    rect: Rect,
    /// Already reserved at issue, including storage for the eventual map.
    data: Source,
}

impl<B: NativeResources, F: Fence> Staging<B, F> {
    /// A wait error leaves completion uncertain. Keep the proof until a successful poll.
    fn wait(&mut self, timeout: u64) -> Result<bool, RenderError> {
        self.fence.as_mut().ok_or(RENDER_E_BACKEND)?.wait(timeout).map_err(|error| {
            self.source = None;
            failure(error)
        })
    }

    /// Reclaim abandoned reads after completion.
    pub(in crate::gpu::endpoint) fn collect(slot: &mut Option<Self>) {
        if let Some(old) = slot
            && old.source.as_ref().is_none_or(|s| s.strong_count() == 0)
            && matches!(old.wait(0), Ok(true))
        {
            *slot = None;
        }
    }

    /// Retry only the source read. Revalidate the requested destination on each call.
    pub(super) fn copy<D: Driver<B, Fence = F>>(
        slot: &mut Option<Self>,
        driver: &mut D,

        version: &Rc<TextureVersion<B>>,
        source: Weak<Payload<crate::gpu::resource::TextureObject<B>>>,
        read: PixelRead,
    ) -> Result<Source, RenderError> {
        if let Some(old) = slot
            && (old.source.as_ref().is_none_or(|s| s.strong_count() == 0 || !s.ptr_eq(&source)) || !Rc::ptr_eq(&old.version, version) || old.rect != read.rect)
        {
            // Distinct requests never receive the earlier bytes. Do not
            // accumulate outstanding private readbacks under repeated retries.
            // Supersession is permanent even if the old read is still in
            // flight and its original public import remains live.
            old.source = None;
            if !old.wait(0)? {
                return Err(RENDER_E_BUSY.into());
            }
            *slot = None;
        }
        if slot.is_none() {
            let data = Source { bytes: zeroed(read.len)? };
            let image = version.imported_image().ok_or(RENDER_E_PERMISSION)?;
            let pending = slot.insert(Self {
                fence: None,
                version: version.clone(),
                source: Some(source),

                rect: read.rect,
                data,
            });
            match private_read(driver, image, read) {
                batch::Issue::Submitted(fence) => pending.fence = Some(fence),
                batch::Issue::Rejected(error) => {
                    *slot = None;
                    return Err(error);
                }
                batch::Issue::Failed(error, proof) => {
                    pending.source = None;
                    pending.fence = proof;
                    return Err(error);
                }
            }
        }
        // Bound the native wait. Never spin on a browser's main thread.
        if !slot.as_mut().expect("read issued or matched").wait(D::COPY_WAIT_NS)? {
            return Err(RENDER_E_BUSY.into());
        }
        let mut pending = slot.take().expect("completion observed");
        pending
            .fence
            .as_mut()
            .expect("observed proof")
            .resolve_pixels(&mut pending.data.bytes)
            .map_err(failure)?;
        Ok(pending.data)
    }
}
