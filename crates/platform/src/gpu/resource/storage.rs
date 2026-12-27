//! Device-owned version selection for linear buffers, pixels and geometry indices.
//! Logical registrations never pin a physical slot. Captures and driver work do.
use super::*;
use std::ops::Range;

/// Identifies the exact contents, including after reuse of the same native allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ContentKey {
    /// Allocated once for this logical storage on the issuing device.
    pub(crate) storage: u64,
    /// Incremented only when a complete edit becomes visible.
    pub(crate) revision: u64,
}

/// A version owns its CPU bytes, native realization and an independent byte charge.
pub(super) trait Version: Sized {
    /// Linear buffers (including validated indices) reserve their entire ring up front.
    /// Textures retain their independent lazy preserving-copy policy.
    const LINEAR: bool;
    /// Current contents and resource identity.
    fn key(&self) -> ContentKey;
    /// A recording may have gone away before its native resources retired.
    fn native_idle(&self) -> bool;
    /// Immutable CPU source for preserving an earlier revision.
    fn contents(&self) -> Result<&[u8], NcStatus>;
    /// A spare must reserve the same backing capacity as the initial
    /// version, including any format conversion at native upload.
    fn slot_bytes(&self) -> Result<usize, NcStatus> {
        Ok(self.contents()?.len())
    }
    /// Obtain all authoring bytes under exclusive ownership.
    fn writable(&mut self) -> Result<&mut [u8], NcStatus>;
    /// Build an independently charged zeroed candidate with identical metadata.
    fn spare(&self, charge: Rc<ByteCharge>) -> Result<Self, NcStatus>;
    /// Publish the new identity and invalidate any cached native contents.
    fn changed(&mut self, key: ContentKey);
}

/// Complete storage for a single logical resource. Only the device can advance it.
pub(super) struct VersionedStorage<T> {
    /// Application policy, independent of how the bytes are bound for drawing.
    update: GpuBufferUpdate,
    /// All slot metadata is reserved before the first provider read.
    slots: Vec<Rc<T>>,
    /// Index of the last successfully committed revision.
    current: usize,
    /// A device-authored head can have at most two older revisions. A weak
    /// receipt observes both logical captures and native retirement packets
    /// without keeping either one alive or preventing storage reclamation.
    #[cfg(feature = "extended-rendering")]
    previous: [Weak<ByteCharge>; STREAM_SLOTS - 1],
}

/// Two queued frames and one writer. A streamed resource pays for all three up front.
pub(super) const STREAM_SLOTS: usize = 3;

/// Charge the complete streamed ring before invoking a data provider. Each
/// spare needs its own receipt so that pins can retire independently.
#[inline(never)]
fn reserve_spares(account: &Rc<Account>, len: usize) -> Result<[Rc<ByteCharge>; STREAM_SLOTS - 1], NcStatus> {
    Ok([Rc::new(account.bytes(len)?), Rc::new(account.bytes(len)?)])
}

impl<T: Version> VersionedStorage<T> {
    /// Reserve all CPU-authored linear slots before reading any caller bytes.
    pub(super) fn new(update: GpuBufferUpdate, len: usize, build: impl FnOnce() -> Result<T, NcStatus>, account: &Rc<Account>) -> Result<Self, NcStatus> {
        let capacity = match update {
            GpuBufferUpdate::Static => 1,
            GpuBufferUpdate::Dynamic if T::LINEAR => STREAM_SLOTS,
            GpuBufferUpdate::Dynamic => 2,
            GpuBufferUpdate::Streamed => STREAM_SLOTS,
            #[cfg(feature = "extended-rendering")]
            GpuBufferUpdate::Device => 1,
            _ => return Err(NC_E_INVALID_ARG),
        };
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let charges = if capacity == STREAM_SLOTS {
            Some(reserve_spares(account, len)?)
        } else {
            None
        };
        slots.push(Rc::new(build()?));
        if let Some(charges) = charges {
            for charge in charges {
                slots.push(Rc::new(slots[0].spare(charge)?));
            }
        }
        Ok(Self {
            update,
            slots,
            current: 0,
            #[cfg(feature = "extended-rendering")]
            previous: Default::default(),
        })
    }

    /// Imported native storage is read-only and needs no CPU backing.
    pub(super) fn immutable(value: Rc<T>) -> Self {
        Self {
            update: GpuBufferUpdate::Static,
            slots: vec![value],
            current: 0,
            #[cfg(feature = "extended-rendering")]
            previous: Default::default(),
        }
    }

    /// Physical capacity, exposed only to preallocate backend stores before registration.
    pub(super) fn slots(&self) -> &[Rc<T>] {
        &self.slots
    }

    /// The immutable snapshot corresponding to the last successful edit.
    pub(super) fn capture(&self) -> &Rc<T> {
        &self.slots[self.current]
    }

    /// Select a free history slot before allocating the next version. An
    /// independent native use can still hold its charge after CPU expiry.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn reserve_device(&self) -> Result<(usize, ContentKey), NcStatus> {
        if self.update != GpuBufferUpdate::Device {
            return Err(RENDER_E_PERMISSION);
        }
        let mut key = self.capture().key();
        key.revision = key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let slot = self.previous.iter().position(|charge| charge.strong_count() == 0).ok_or(RENDER_E_BUSY)?;
        Ok((slot, key))
    }

    /// Install the preallocated replacement only after acceptance. The queue
    /// pins the old version independently until native completion.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn install_device(&mut self, slot: usize, old: &Rc<ByteCharge>, version: Rc<T>) {
        debug_assert_eq!(self.update, GpuBufferUpdate::Device);
        debug_assert_eq!(self.previous[slot].strong_count(), 0);
        self.previous[slot] = Rc::downgrade(old);
        self.slots[0] = version;
    }

    /// Reuse the latest version first. A CPU capture and a native submission
    /// can independently keep the same slot busy.
    fn idle_slot(&self) -> Option<usize> {
        (self.current..self.slots.len()).chain(0..self.current).find(|&i| {
            let slot = &self.slots[i];
            Rc::strong_count(slot) == 1 && Rc::weak_count(slot) == 0 && slot.native_idle()
        })
    }

    /// Keep the fallible slot selection independent of the operation that writes the bytes.
    fn select(&mut self, account: &Rc<Account>) -> Result<(usize, ContentKey), NcStatus> {
        let streamed = match self.update {
            GpuBufferUpdate::Dynamic => false,
            GpuBufferUpdate::Streamed => true,
            _ => return Err(RENDER_E_PERMISSION),
        };
        let mut key = self.capture().key();
        key.revision = key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let slot = match self.idle_slot() {
            Some(i) => i,
            None if !T::LINEAR && !streamed && self.slots.len() == 1 => {
                let charge = Rc::new(account.bytes(self.capture().slot_bytes()?)?);
                let spare = self.capture().spare(charge)?;
                self.slots.push(Rc::new(spare));
                1
            }
            None => return Err(RENDER_E_BUSY),
        };
        Ok((slot, key))
    }

    /// Capacity and permissions are checked by the caller before entering.
    /// All fallible work precedes the infallible patch and revision change.
    pub(super) fn patch(&mut self, account: &Rc<Account>, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        self.patch_with(account, true, false, apply)
    }

    /// Range invalidation without an edit preserves the rest of a streamed
    /// buffer. A committed write starts a replacement on that same ring.
    pub(super) fn patch_with(&mut self, account: &Rc<Account>, edited: bool, replaces_all: bool, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        let (slot, key) = self.select(account)?;
        let streamed = edited && self.update == GpuBufferUpdate::Streamed;
        let preserve = if !replaces_all && !streamed && slot != self.current {
            Some(self.capture().clone())
        } else {
            None
        };
        let value = Rc::get_mut(&mut self.slots[slot]).ok_or(RENDER_E_BUSY)?;
        let dest = value.writable()?;
        if let Some(old) = preserve {
            dest.copy_from_slice(old.contents()?);
        } else if streamed && !replaces_all {
            dest.fill(0);
        }
        apply(dest);
        value.changed(key);
        self.current = slot;
        Ok(())
    }
}

/// Persistent editable image of a Dynamic linear buffer. Only the device
/// writes these bytes. Draws and transfers retain separate immutable slots.
pub(super) struct Shadow {
    /// The public capacity is fixed, even while all three captures are live.
    bytes: buffer::UploadBytes,
    /// Advances on every committed edit, including multiple edits between draws.
    key: ContentKey,
    /// Union of edits since each slot was last synchronized. An older slot
    /// may have missed several distinct edits across successive rotations.
    pending: [Range<usize>; STREAM_SLOTS],
    /// Only the logical owner retains the authoring allocation.
    _charge: ByteCharge,
}

impl Shadow {
    /// Reserve before calling a data provider. All physical slots start zeroed
    /// except slot zero, which receives the same initial data as the shadow.
    pub(super) fn new(account: &Rc<Account>, key: ContentKey, len: usize, supplied: bool) -> Result<Self, NcStatus> {
        let charge = account.bytes(len)?;
        let bytes = buffer::UploadBytes::new(len)?;
        let pending = std::array::from_fn(|i| 0..if supplied && i != 0 { len } else { 0 });
        Ok(Self { bytes, key, pending, _charge: charge })
    }

    /// Copy the validated provider payload once before publishing the handle.
    pub(super) fn initialize(&mut self, contents: &[u8]) {
        self.bytes.bytes_mut().copy_from_slice(contents);
    }

    /// Reads and mapping see committed writes even without a free physical slot.
    pub(super) fn contents(&self) -> &[u8] {
        self.bytes.bytes()
    }

    /// Conversion caches follow the current edit independently of draw captures.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn key(&self) -> ContentKey {
        self.key
    }

    /// Validate the next revision before allowing the infallible CPU edit.
    pub(super) fn patch(&mut self, range: Range<usize>, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        let next = self.key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        apply(self.bytes.bytes_mut());
        for old in &mut self.pending {
            if old.start == old.end {
                *old = range.clone();
            } else {
                old.start = old.start.min(range.start);
                old.end = old.end.max(range.end);
            }
        }
        self.key.revision = next;
        Ok(())
    }

    /// Freeze one revision on first consumption. A busy ring leaves all
    /// pending ranges intact. Repeated draws of the same revision share it.
    pub(super) fn capture<B: NativeResources>(&mut self, storage: &mut VersionedStorage<BufferVersion<B>>) -> Result<(), NcStatus> {
        if storage.capture().key == self.key {
            return Ok(());
        }
        let index = storage.idle_slot().ok_or(RENDER_E_BUSY)?;
        let value = Rc::get_mut(&mut storage.slots[index]).ok_or(RENDER_E_BUSY)?;
        let span = &mut self.pending[index];
        value.writable()?[span.clone()].copy_from_slice(&self.bytes.bytes()[span.clone()]);
        value.changed_range(self.key, span.clone());
        *span = 0..0;
        storage.current = index;
        Ok(())
    }
}
