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
    /// Pin the exact native storage through completion or uncertain failure.
    version: Capture<B>,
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

    /// An exceptional conversion may need resident bytes. Ordinary GPU
    /// copies and public snapshots never use this single prerequisite slot.
    pub(super) fn linear<D: Driver<B, Fence = F>>(
        _slot: &mut Option<Self>, driver: &mut D, version: &Rc<BufferVersion<B>>, range: Range<usize>,
    ) -> Result<Vec<u8>, RenderError> {
        #[cfg(test)]
        CONVERSION_BYTES.update(|n| n + range.len());
        let mut bytes = zeroed(range.len())?;
        if version.copy_input(range.clone(), &mut bytes) {
            return Ok(bytes);
        }
        #[cfg(target_arch = "wasm32")]
        {
            // There is no event-loop turn to poll here. Only the ordered
            // extraction can stall, and an unrelated import stays retryable.
            driver.extract(version, range.start, &mut bytes)?;
            Ok(bytes)
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let at = range.start;
            Self::temporary(_slot, driver, Capture::Buffer(version.clone(), range), bytes, |d, state, len| {
                d.read_linear(state, version, at, len)?.ok_or_else(|| RENDER_E_BACKEND.into())
            })
        }
    }

    /// Preinstall all owners. A timeout or failed wait leaves the proof
    /// available for retirement only. A retry always recaptures its inputs.
    #[cfg(not(target_arch = "wasm32"))]
    fn temporary<D: Driver<B, Fence = F>>(
        slot: &mut Option<Self>, driver: &mut D, version: Capture<B>, bytes: Vec<u8>,
        read: impl FnOnce(&mut D, &mut IssueState, usize) -> Result<F, RenderError>,
    ) -> Result<Vec<u8>, RenderError> {
        if let Some(old) = slot {
            old.source = None;
            if !old.wait(0)? {
                return Err(RENDER_E_BUSY.into());
            }
        }
        let len = bytes.len();
        let pending = slot.insert(Self {
            fence: None, version, source: None, rect: Rect { x: 0, y: 0, width: 0, height: 0 }, data: Source { bytes },
        });
        let mut state = IssueState::default();
        match read(driver, &mut state, len) {
            Ok(proof) => pending.fence = Some(proof),
            Err(error) => {
                if state.attempted() {
                    pending.fence = driver.fence(&mut state).ok();
                } else {
                    *slot = None;
                }
                return Err(error);
            }
        }
        if !pending.wait(D::COPY_WAIT_NS)? {
            return Err(RENDER_E_BUSY.into());
        }
        let mut done = slot.take().expect("observed completion");
        done.fence.as_mut().expect("observed proof").resolve_pixels(&mut done.data.bytes).map_err(failure)?;
        Ok(done.data.bytes)
    }

    /// Convert a qualified image into a legacy format or byte layout.
    /// Only the requested rectangle crosses the GPU/CPU boundary.
    pub(super) fn pixels<D: Driver<B, Fence = F>>(
        _slot: &mut Option<Self>, driver: &mut D, version: &Rc<TextureVersion<B>>, read: PixelRead,
    ) -> Result<Source, RenderError> {
        #[cfg(test)]
        CONVERSION_BYTES.update(|n| n + read.len);
        let mut bytes = zeroed(read.len)?;
        if let Some(input) = version.initial().and_then(|data| data.pin()) {
            // A cold input can supply a private conversion without a GPU
            // round trip. The read layout is tight for a staged source.
            let pitch = version.desc.width as usize * 4;
            let first = read.rect.y as usize * pitch + read.rect.x as usize * 4;
            for (row, dst) in bytes.chunks_exact_mut(read.row).enumerate() {
                let offset = first + row * pitch;
                dst.copy_from_slice(&input[offset..offset + read.row]);
            }
            return Ok(Source { bytes });
        }
        if version.zero_image() {
            return Ok(Source { bytes });
        }
        let read_source = |driver: &mut D, state: &mut IssueState, _len: usize| {
            driver.prepare_image(state, version.clone())?;
            let image = version.physical().map_err(failure)?;
            driver.read_pixels(state, &image, read).map_err(failure)
        };
        #[cfg(not(target_arch = "wasm32"))]
        let bytes = Self::temporary(_slot, driver, Capture::Texture(version.clone()), bytes, read_source)?;
        #[cfg(target_arch = "wasm32")]
        let bytes = {
            // WebGL getBufferSubData orders the synchronous extraction
            // behind the PBO write. No polling or import-slot replacement.
            let mut proof = read_source(driver, &mut IssueState::default(), read.len)?;
            proof.resolve_pixels(&mut bytes).map_err(failure)?;
            bytes
        };
        Ok(Source { bytes })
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
            && (old.source.as_ref().is_none_or(|s| s.strong_count() == 0 || !s.ptr_eq(&source)) || !matches!(&old.version, Capture::Texture(v) if Rc::ptr_eq(v, version)) || old.rect != read.rect)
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
                version: Capture::Texture(version.clone()),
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
