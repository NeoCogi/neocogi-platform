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

/// A version owns its CPU bytes and native realization.
pub(super) trait Version: Sized {
    /// Current contents and resource identity.
    fn key(&self) -> ContentKey;
    /// A recording may have gone away before its native resources retired.
    fn native_idle(&self) -> bool;
    /// Immutable CPU source for preserving an earlier revision.
    fn contents(&self) -> Result<&[u8], NcStatus>;

    /// Obtain all authoring bytes under exclusive ownership.
    fn writable(&mut self) -> Result<&mut [u8], NcStatus>;
    /// Build a zeroed candidate with identical metadata.
    fn spare(&self) -> Result<Self, NcStatus>;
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
}

/// Two queued frames and one writer. A streamed resource pays for all three up front.
const STREAM_SLOTS: usize = 3;

impl<T: Version> VersionedStorage<T> {
    /// Reserve required image slots before reading any caller bytes.
    pub(super) fn new(update: GpuTextureUpdate, build: impl FnOnce() -> Result<T, NcStatus>) -> Result<Self, NcStatus> {
        let capacity = match update {
            GpuTextureUpdate::Static => 1,
            GpuTextureUpdate::Dynamic => 2,
            GpuTextureUpdate::Streamed => STREAM_SLOTS,
            GpuTextureUpdate::Device => 1,
            _ => return Err(NC_E_INVALID_ARG),
        };
        let mut slots = Vec::new();
        slots.try_reserve_exact(capacity).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        slots.push(Rc::new(build()?));
        if update == GpuTextureUpdate::Streamed {
            for _ in 1..STREAM_SLOTS {
                slots.push(Rc::new(slots[0].spare()?));
            }
        }
        Ok(Self { update, slots, current: 0 })
    }

    /// Imported native storage is read-only and needs no CPU backing.
    pub(super) fn immutable(value: Rc<T>) -> Self {
        Self {
            update: GpuTextureUpdate::Static,
            slots: vec![value],
            current: 0,
        }
    }

    /// The immutable snapshot corresponding to the last successful edit.
    pub(super) fn capture(&self) -> &Rc<T> {
        &self.slots[self.current]
    }

    /// Each transfer owns its candidate until queue completion. Existing
    /// readers retain the previous version through their own references.
    pub(super) fn next_device_key(&self) -> Result<ContentKey, NcStatus> {
        if self.update != GpuTextureUpdate::Device {
            return Err(RENDER_E_PERMISSION);
        }
        let mut key = self.capture().key();
        key.revision = key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(key)
    }

    /// Publish a complete replacement only after queue acceptance.
    pub(super) fn install_device(&mut self, version: Rc<T>) {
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
    fn select(&mut self) -> Result<(usize, ContentKey), NcStatus> {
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
                let spare = self.capture().spare()?;
                self.slots.push(Rc::new(spare));
                1
            }
            None => return Err(RENDER_E_BUSY),
        };
        Ok((slot, key))
    }

    /// Capacity and permissions are checked by the caller before entering.
    /// All fallible work precedes the infallible patch and revision change.
    pub(super) fn patch(&mut self, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        self.patch_with(true, false, apply)
    }

    /// Range invalidation without an edit preserves the rest of a streamed
    /// buffer. A committed write starts a replacement on that same ring.
    pub(super) fn patch_with(&mut self, edited: bool, replaces_all: bool, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        let (slot, key) = self.select()?;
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
