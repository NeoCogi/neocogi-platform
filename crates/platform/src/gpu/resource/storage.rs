//! Device-owned texture version selection and shared content identities.
//! Logical registrations never pin a physical slot. Captures and driver work do.
use super::*;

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
    update: GpuTextureUpdate,
    /// All slot metadata is reserved before the first provider read.
    slots: Vec<Rc<T>>,
    /// Index of the last successfully committed revision.
    current: usize,
    /// A device-authored head can have at most two older revisions. A weak
    /// receipt observes both logical captures and native submission owners
    /// without keeping either one alive or preventing storage reclamation.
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
    /// Reserve required image slots before reading any caller bytes.
    pub(super) fn new(update: GpuTextureUpdate, len: usize, build: impl FnOnce() -> Result<T, NcStatus>, account: &Rc<Account>) -> Result<Self, NcStatus> {
        let capacity = match update {
            GpuTextureUpdate::Static => 1,
            GpuTextureUpdate::Dynamic => 2,
            GpuTextureUpdate::Streamed => STREAM_SLOTS,
            GpuTextureUpdate::Device => 1,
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
            previous: Default::default(),
        })
    }

    /// Imported native storage is read-only and needs no CPU backing.
    pub(super) fn immutable(value: Rc<T>) -> Self {
        Self {
            update: GpuTextureUpdate::Static,
            slots: vec![value],
            current: 0,
            previous: Default::default(),
        }
    }

    /// The immutable snapshot corresponding to the last successful edit.
    pub(super) fn capture(&self) -> &Rc<T> {
        &self.slots[self.current]
    }

    /// Select a free history slot before allocating the next version. An
    /// independent native use can still hold its charge after CPU expiry.
    pub(super) fn reserve_device(&self) -> Result<(usize, ContentKey), NcStatus> {
        if self.update != GpuTextureUpdate::Device {
            return Err(RENDER_E_PERMISSION);
        }
        let mut key = self.capture().key();
        key.revision = key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let slot = self.previous.iter().position(|charge| charge.strong_count() == 0).ok_or(RENDER_E_BUSY)?;
        Ok((slot, key))
    }

    /// A candidate that crossed the issue boundary occupies its history
    /// position until the last native owner retires. The head stays readable.
    pub(super) fn retain_device(&mut self, slot: usize, charge: &Rc<ByteCharge>) {
        debug_assert_eq!(self.update, GpuTextureUpdate::Device);
        debug_assert_eq!(self.previous[slot].strong_count(), 0);
        self.previous[slot] = Rc::downgrade(charge);
    }

    /// Install the preallocated replacement only after acceptance. The queue
    /// pins the old version independently until native completion.
    pub(super) fn install_device(&mut self, slot: usize, old: &Rc<ByteCharge>, version: Rc<T>) {
        self.retain_device(slot, old);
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

    /// Admission may have to retire native storage before this allocation.
    /// Recheck availability in select after the last provider callback.
    pub(super) fn spare_bytes(&self) -> Result<usize, NcStatus> {
        if self.update == GpuTextureUpdate::Dynamic && self.slots.len() == 1 && self.idle_slot().is_none() {
            self.capture().slot_bytes()
        } else {
            Ok(0)
        }
    }

    /// Keep the fallible slot selection independent of the operation that writes the bytes.
    fn select(&mut self, account: &Rc<Account>) -> Result<(usize, ContentKey), NcStatus> {
        let streamed = match self.update {
            GpuTextureUpdate::Dynamic => false,
            GpuTextureUpdate::Streamed => true,
            _ => return Err(RENDER_E_PERMISSION),
        };
        let mut key = self.capture().key();
        key.revision = key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let slot = match self.idle_slot() {
            Some(i) => i,
            None if !streamed && self.slots.len() == 1 => {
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
        let streamed = edited && self.update == GpuTextureUpdate::Streamed;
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
