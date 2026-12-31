//! Assemble a complete immutable texture only when the host exports a
//! multi-plane attachment. Rendering, host blits and individual pixel
//! reads keep using the original native D2 images.
use super::*;
use crate::gpu::{
    native::Fence,
    readback::PixelRead,
    resource::{
        Payload, zeroed,
        attachment::{Contents, Snapshot},
    },
};
use std::ops::Range;
use neocogi_com_sdk::NC_E_OUT_OF_RANGE;

/// Bound native staging independently of the canonical image limit.
/// Sixteen 4 MiB transfers cover at most another 64 MiB. Most planes
/// need one read. A narrow integer or heavily padded row may need more.
const BATCH: usize = 16;
const CHUNK: usize = MAX_IMAGE_BYTES / BATCH;

/// One pending strip. Its proof must retire before the physical source.
struct Strip<B: NativeResources, F> {
    /// Never use partially written bytes before observing this proof.
    fence: Option<F>,
    /// Keep the physical source if a later pass replaces this plane.
    _image: Rc<B::Image>,
    /// Exact destination interval in canonical mip-major order.
    bytes: Range<usize>,
}

/// One device-wide pending export prevents unbounded host scratch.
/// A changed revision cannot continue an old export. The browser may
/// need several event-loop turns for a large array or volume.
pub(in crate::gpu::endpoint) struct Export<B: NativeResources, F> {
    /// None after a wait failure or abandonment. Only retirement remains.
    owner: Option<Weak<Payload<crate::gpu::resource::attachment::Attachment<B>>>>,
    /// First unissued plane and row.
    plane: usize,
    /// Row within `plane`, reset on each plane boundary.
    row: usize,
    /// In-flight strips addressing disjoint intervals in `snapshot`.
    pending: Vec<Strip<B, F>>,
    /// Complete canonical payload, still private while a strip is pending.
    snapshot: Snapshot,
}

impl<B: NativeResources, F: Fence> Export<B, F> {
    /// Skip mapping abandoned strips. A wait error does not prove retirement.
    pub(in crate::gpu::endpoint) fn collect(slot: &mut Option<Self>, resources: &ResourceManager<B>) {
        let Some(old) = slot else { return };
        let current = old
            .owner
            .as_ref()
            .and_then(|handle| handle.upgrade())
            .and_then(|id| resources.images.contents(&id.read()).ok().map(|head| head.key));
        if current == Some(old.snapshot.key) {
            return;
        }
        // Dropping the public handle or writing any plane supersedes the
        // whole read, even when the client never asks for another export.
        old.owner = None;
        old.pending.retain_mut(|strip| strip.fence.as_mut().is_none_or(|f| f.wait(0) != Ok(true)));
        if old.pending.is_empty() {
            *slot = None;
        }
    }

    /// Issue a bounded batch. Keep a record of each success even when
    /// allocating or submitting a subsequent strip fails.
    fn issue<D: Driver<B, Fence = F>>(&mut self, driver: &mut D, contents: &Contents<B>) -> Result<(), NcStatus> {
        while self.pending.len() < BATCH && self.plane < contents.planes.len() {
            let plane = &contents.planes[self.plane];
            let image = plane.image.as_ref().ok_or(NC_E_NOT_FOUND)?;
            let size = plane.size;
            let format = self.snapshot.desc.format;
            let width = size.width as usize;
            let row = width * usize::from(format.info()?.bytes);
            // Worst case is two RGBA32 rows on WebGL or a row padded
            // to 256 bytes on wgpu. Check the exact cost before issue.
            let rows = (CHUNK / (width * 32).max(256)).min(size.height as usize - self.row);
            if rows == 0 {
                return Err(NC_E_OUT_OF_RANGE);
            }
            let rect = Rect {
                x: 0,
                y: self.row as i32,
                width: size.width,
                height: rows as i32,
            };
            let layout = GpuImageLayout::tightly_packed(row as u64, rows as u32)?;
            let read = PixelRead::color(size, format, rect, layout)?;
            let start = plane.offset + row * self.row;
            if D::readback_bytes(read)? > CHUNK || start + read.len > self.snapshot.bytes.len() {
                return Err(NC_E_OUT_OF_RANGE);
            }
            self.pending.push(Strip {
                fence: None,
                _image: image.clone(),
                bytes: start..start + read.len,
            });
            let strip = self.pending.last_mut().expect("reserved strip");
            match transfer::private_read(driver, image, read) {
                batch::Issue::Submitted(fence) => strip.fence = Some(fence),
                batch::Issue::Rejected(error) => {
                    self.pending.pop();
                    return Err(error.status);
                }
                batch::Issue::Failed(error, proof) => {
                    strip.fence = proof;
                    return Err(error.status);
                }
            }
            self.row += rows;
            if self.row == size.height as usize {
                self.plane += 1;
                self.row = 0;
            }
        }
        Ok(())
    }

    /// Keep a pending strip in the batch until a successful wait. Mapping
    /// consumes the native result once. The range need not be sequential.
    fn advance<D: Driver<B, Fence = F>>(&mut self, driver: &mut D, contents: &Contents<B>) -> Result<(), NcStatus> {
        while !self.pending.is_empty() || self.plane < contents.planes.len() {
            if self.pending.is_empty() {
                self.issue(driver, contents)?;
            }
            while let Some(strip) = self.pending.last_mut() {
                if !strip
                    .fence
                    .as_mut()
                    .ok_or(RENDER_E_BACKEND)?
                    .wait(D::COPY_WAIT_NS)
                    .map_err(|_| RENDER_E_BACKEND)?
                {
                    return Err(RENDER_E_BUSY);
                }
                let mut strip = self.pending.pop().expect("signalled strip");
                strip
                    .fence
                    .as_mut()
                    .expect("observed proof")
                    .resolve_pixels(&mut self.snapshot.bytes[strip.bytes])
                    .map_err(|_| RENDER_E_BACKEND)?;
            }
        }
        Ok(())
    }

    /// Reject partially defined images before reading any bytes. Repeated
    /// exports of a live revision share one immutable payload. A held copy
    /// blocks a fourth distinct snapshot until one of the three expires.
    pub(super) fn complete<D: Driver<B, Fence = F>>(
        slot: &mut Option<Self>,
        driver: &mut D,
        contents: &mut Contents<B>,
        owner: Weak<Payload<crate::gpu::resource::attachment::Attachment<B>>>,
        desc: GpuTextureDesc,
    ) -> Result<Rc<Snapshot>, NcStatus> {
        if contents.planes.iter().any(|p| p.image.is_none()) {
            return Err(NC_E_NOT_FOUND);
        }
        if let Some(head) = contents.snapshots.iter().filter_map(Weak::upgrade).find(|v| v.key == contents.key) {
            return Ok(head);
        }
        // Serialize only requests that need fresh work. Another
        // attachment may still export a cached or single native image.
        if slot
            .as_ref()
            .is_some_and(|old| old.snapshot.key != contents.key || old.owner.as_ref().is_none_or(|o| !o.ptr_eq(&owner)))
        {
            return Err(RENDER_E_BUSY);
        }
        let target = contents.snapshots.iter().position(|v| v.strong_count() == 0).ok_or(RENDER_E_BUSY)?;
        if slot.is_none() {
            let mut pending = Vec::new();
            pending.try_reserve_exact(BATCH).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            *slot = Some(Self {
                owner: Some(owner),
                plane: 0,
                row: 0,
                pending,
                snapshot: Snapshot {
                    key: contents.key,
                    desc,
                    bytes: zeroed(desc.texture_bytes(MAX_IMAGE_BYTES as u64)? as usize)?,
                },
            });
        }
        let current = slot.as_mut().expect("pending or new export");
        if let Err(status) = current.advance(driver, contents) {
            if status != RENDER_E_BUSY {
                current.owner = None;
            }
            return Err(status);
        }
        let snapshot = Rc::new(slot.take().expect("completed export").snapshot);
        contents.snapshots[target] = Rc::downgrade(&snapshot);
        Ok(snapshot)
    }
}
