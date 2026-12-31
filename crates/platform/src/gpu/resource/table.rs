//! Device-local handles. Final release sends just a slot number. Only the
//! exclusive device may unlink the slot and destroy its payload.
use super::{attachment::ImageStorage, *};
use std::{marker::PhantomData, num::NonZeroUsize, sync::mpsc};

#[cfg(test)]
mod tests;

/// Distinguish recoverable table growth failures from COM allocation.
#[cfg(test)]
#[derive(Clone, Copy, PartialEq)]
enum Reservation {
    /// Space for a new public address.
    Address,
    /// Space for a stable row.
    Slot,
}

/// One generation owned by the concrete shell or by private storage pins.
/// Saved observers may compare identity and liveness. Only this module
/// promotes an observer, just long enough to read the committed slot.
pub(crate) struct Handle<I> {
    /// Claimed before construction and never reused until this drop is received.
    slot: u32,
    /// The channel can outlive its receiver without retaining device resources.
    sender: mpsc::Sender<u32>,
    /// Separate families even when their payloads have identical types.
    interface: PhantomData<I>,
}

impl<I> Drop for Handle<I> {
    fn drop(&mut self) {
        // A disconnected table destroys all its rows directly during teardown.
        let _ = self.sender.send(self.slot);
    }
}

/// A slot stays out of the free list from preparation through receipt of its release.
enum Slot<I, T> {
    /// Construction may fail or be cancelled. No address or payload exists yet.
    Reserved,
    /// Intrusive free list. Reclaiming a row requires no allocation.
    Vacant {
        /// Previous head when this row was detached.
        next: Option<u32>,
    },
    /// Never owns the issuing shell.
    Occupied {
        /// Canonical COM address, absent for private storage.
        object: Option<NonZeroUsize>,
        /// Authenticates a saved observer after address or slot reuse.
        owner: Weak<Handle<I>>,
        /// Owned only by the device until reclamation or teardown.
        value: T,
    },
}

/// A single exclusive operation may collect while preparing its candidate.
/// It must finish or cancel before preparing another in the same table.
pub(crate) struct Pending<I, O = ComBox<I>> {
    /// Unpublished public shell or private storage pin.
    object: O,
    /// Authenticates the reserved row at commit even across intervening collection.
    handle: Rc<Handle<I>>,
    /// Taken from the locally constructed shell, without a virtual call.
    address: Option<NonZeroUsize>,
}

impl<I, O> Pending<I, O> {
    /// Frame and view state can remember the generation before delivery.
    pub(crate) fn observer(&self) -> Weak<Handle<I>> {
        Rc::downgrade(&self.handle)
    }
}

/// Slot numbers are stable within one family on one device only.
pub(crate) struct Table<I, T> {
    /// Drop the receiver before rows so late sends cannot reach a dying table.
    receiver: mpsc::Receiver<u32>,
    /// Cloned into each new generation. The channel carries only slot numbers.
    sender: mpsc::Sender<u32>,
    /// First message consumed by a pending check, ahead of all unread messages.
    first: Option<u32>,
    /// Direct arguments authenticate by canonical address in this table.
    by_object: HashMap<NonZeroUsize, u32>,
    /// Stable indices, including queued rows and linked vacancies.
    slots: Vec<Slot<I, T>>,
    /// Most recently detached slot, reused before appending.
    free: Option<u32>,
    /// Hint for consecutive commands on the last published view or page.
    /// May name a vacancy or be out of range until first publication.
    recent: u32,
    /// Detect overlapping creation operations. Cancellation expires this
    /// witness automatically, including on early return from a callback.
    preparing: Weak<Handle<I>>,
    /// Exercise recoverable admission failures before native issue.
    #[cfg(test)]
    fail: Option<Reservation>,
}

impl<I, T> Default for Table<I, T> {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            receiver,
            sender,
            first: None,
            by_object: HashMap::new(),
            slots: Vec::new(),
            free: None,
            recent: 0,
            #[cfg(test)]
            fail: None,
            preparing: Weak::new(),
        }
    }
}

impl<I, T> Table<I, T> {
    /// Simulate the first fallible reservation of a public object.
    #[cfg(test)]
    pub(crate) fn fail_next_reservation(&mut self) {
        self.fail = Some(Reservation::Address);
    }

    /// Inject a failure only when this growth point is actually reached.
    #[cfg(test)]
    fn reserving(&mut self, point: Reservation) -> Result<(), NcStatus> {
        if self.fail == Some(point) {
            self.fail = None;
            return Err(NC_E_OUT_OF_MEMORY);
        }
        Ok(())
    }

    /// Claim a row before constructing the shell. Only one candidate may
    /// spend the reserved address capacity. Collection can free other rows
    /// during a callback, but this row stays reserved until commit or release.
    fn reserve(&mut self, public: bool) -> Result<Rc<Handle<I>>, NcStatus> {
        assert!(self.preparing.strong_count() == 0, "overlapping publications");
        if public {
            #[cfg(test)]
            self.reserving(Reservation::Address)?;
            self.by_object.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        }
        let slot = if let Some(index) = self.free {
            let row = &mut self.slots[index as usize];
            let Slot::Vacant { next } = *row else { unreachable!() };
            self.free = next;
            *row = Slot::Reserved;
            index
        } else {
            let index = u32::try_from(self.slots.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
            #[cfg(test)]
            self.reserving(Reservation::Slot)?;
            self.slots.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            self.slots.push(Slot::Reserved);
            index
        };
        let handle = Rc::new(Handle {
            slot,
            sender: self.sender.clone(),
            interface: PhantomData,
        });
        self.preparing = Rc::downgrade(&handle);
        Ok(handle)
    }

    /// Publish in the claimed row after the last fallible operation.
    pub(crate) fn commit<O>(&mut self, pending: Pending<I, O>, value: T) -> O {
        let Pending { object, handle, address } = pending;
        assert!(self.preparing.as_ptr() == Rc::as_ptr(&handle));
        let index = handle.slot;
        let row = &mut self.slots[index as usize];
        assert!(matches!(row, Slot::Reserved));
        *row = Slot::Occupied {
            object: address,
            owner: std::mem::take(&mut self.preparing),
            value,
        };
        if let Some(key) = address {
            debug_assert!(self.by_object.len() < self.by_object.capacity());
            // An expired predecessor remains in its own row until dequeued.
            self.by_object.insert(key, index);
            self.recent = index;
        }
        object
    }

    /// Direct lookup never invokes a foreign method or promotes an owner.
    #[inline]
    fn lookup(&self, key: usize) -> Result<u32, NcStatus> {
        let address = NonZeroUsize::new(key).ok_or(RENDER_E_OWNER)?;
        // Stable slots can be reused in any order. Authenticate the hint
        // and a map hit identically, including after address recycling.
        let matches = |index: u32| {
            matches!(self.slots.get(index as usize),
                Some(Slot::Occupied { object: Some(actual), owner, .. }) if *actual == address && owner.strong_count() != 0)
        };
        if matches(self.recent) {
            return Ok(self.recent);
        }
        self.by_object.get(&address).copied().filter(|&i| matches(i)).ok_or(RENDER_E_OWNER)
    }

    /// Drop the temporary strong reference before returning even a borrowed
    /// payload. An equal index on another device conveys no authority.
    fn observed(&self, key: &Weak<Handle<I>>) -> Result<u32, NcStatus> {
        let index = key.upgrade().ok_or(NC_E_DROPPED)?.slot;
        match self.slots.get(index as usize) {
            Some(Slot::Occupied { owner, .. }) if owner.ptr_eq(key) => Ok(index),
            _ => Err(NC_E_DROPPED),
        }
    }

    /// A checked index remains occupied for the duration of this borrow.
    fn value(&self, index: u32) -> &T {
        let Slot::Occupied { value, .. } = &self.slots[index as usize] else {
            unreachable!()
        };
        value
    }

    /// Used only after authentication or under an existing storage pin.
    fn value_mut(&mut self, index: u32) -> &mut T {
        let Slot::Occupied { value, .. } = &mut self.slots[index as usize] else {
            unreachable!()
        };
        value
    }

    /// Authenticate a saved selection at its point of use.
    pub(crate) fn resolve(&self, key: &Weak<Handle<I>>) -> Result<&T, NcStatus> {
        Ok(self.value(self.observed(key)?))
    }

    /// Revalidate the original generation before mutating its resources.
    pub(crate) fn resolve_mut(&mut self, key: &Weak<Handle<I>>) -> Result<&mut T, NcStatus> {
        Ok(self.value_mut(self.observed(key)?))
    }

    /// Check for queued work without losing or reordering the first message.
    pub(crate) fn has_releases(&mut self) -> bool {
        if self.first.is_none() {
            self.first = self.receiver.try_recv().ok();
        }
        self.first.is_some()
    }

    /// Drain through any reentrant final releases in the same family.
    pub(crate) fn drain(&mut self) {
        self.drain_with(|_| {});
    }

    /// Detach before hooks, writer sealing or native destruction. An old
    /// object's address may already map to a different live generation.
    pub(super) fn drain_with(&mut self, mut before_drop: impl FnMut(&T)) {
        while let Some(index) = self.first.take().or_else(|| self.receiver.try_recv().ok()) {
            let slot = &mut self.slots[index as usize];
            match slot {
                Slot::Reserved => {} // Cancelled before publication.
                Slot::Occupied { owner, .. } if owner.strong_count() == 0 => {}
                _ => panic!("unexpected slot release"),
            }
            let released = std::mem::replace(slot, Slot::Vacant { next: self.free });
            self.free = Some(index);
            let Slot::Occupied { object, value, .. } = released else {
                continue;
            };
            if let Some(address) = object
                && self.by_object.get(&address) == Some(&index)
            {
                self.by_object.remove(&address);
            }
            before_drop(&value);
            drop(value);
        }
    }

    /// Test instrumentation follows ordinary direct authentication.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn contains(&self, key: usize) -> bool {
        self.lookup(key).is_ok()
    }

    /// High water mark including cancelled, queued and reusable rows.
    #[cfg(test)]
    pub(crate) fn slot_count(&self) -> usize {
        self.slots.len()
    }

    /// Count occupied slots, including any still queued for cleanup.
    #[cfg(test)]
    pub(crate) fn occupied(&self) -> usize {
        self.slots.iter().filter(|s| matches!(s, Slot::Occupied { .. })).count()
    }
}

impl<I: ComInterface, T> Table<I, T> {
    /// Validate a locally created shell before committing any native work.
    fn candidate<O>(&self, handle: Rc<Handle<I>>, object: O, key: usize) -> Result<Pending<I, O>, NcStatus> {
        let address = NonZeroUsize::new(key).ok_or(RENDER_E_OWNER)?;
        if self.lookup(key).is_ok() {
            return Err(RENDER_E_OWNER);
        }
        Ok(Pending { object, handle, address: Some(address) })
    }

    /// Publish a ready payload without any intervening drain or callback.
    /// Callers needing capacity before a source read or native issue use
    /// explicit preparation and commit instead.
    pub(crate) fn insert(&mut self, value: T, make: impl FnOnce(Rc<Handle<I>>) -> Result<ComBox<I>, NcStatus>) -> Result<ComBox<I>, NcStatus> {
        let pending = self.prepare(make)?;
        Ok(self.commit(pending, value))
    }

    /// Failed construction releases the reserved slot through the same channel.
    pub(crate) fn prepare(&mut self, make: impl FnOnce(Rc<Handle<I>>) -> Result<ComBox<I>, NcStatus>) -> Result<Pending<I>, NcStatus> {
        let handle = self.reserve(true)?;
        let object = make(handle.clone())?;
        let address = object.as_com_ref().as_raw().object as usize;
        self.candidate(handle, object, address)
    }

    /// Shared COM clones together own one private handle.
    pub(crate) fn prepare_shared(&mut self, make: impl FnOnce(Rc<Handle<I>>) -> Result<ComArc<I>, NcStatus>) -> Result<Pending<I, ComArc<I>>, NcStatus> {
        let handle = self.reserve(true)?;
        let object = make(handle.clone())?;
        let address = object.as_raw().object as usize;
        self.candidate(handle, object, address)
    }

    /// Read a live direct argument.
    pub(crate) fn get(&self, handle: ComRef<'_, I>) -> Result<&T, NcStatus> {
        Ok(self.value(self.lookup(handle.as_raw().object as usize)?))
    }

    /// Mutate only the supplied local object's current row.
    pub(crate) fn get_mut(&mut self, handle: ComRef<'_, I>) -> Result<&mut T, NcStatus> {
        Ok(self.value_mut(self.lookup(handle.as_raw().object as usize)?))
    }

    /// Remember identity without keeping a public owner alive.
    #[inline]
    pub(crate) fn observe(&self, handle: ComRef<'_, I>) -> Result<Weak<Handle<I>>, NcStatus> {
        self.get_with_observer(handle).map(|(_, owner)| owner)
    }

    /// Validate a direct argument once at bind time. Only the weak
    /// identity can outlive this borrow. Resolve it again at each draw,
    /// after the last callback that might have released the owner.
    #[inline]
    pub(crate) fn get_with_observer(&self, handle: ComRef<'_, I>) -> Result<(&T, Weak<Handle<I>>), NcStatus> {
        let index = self.lookup(handle.as_raw().object as usize)?;
        let Slot::Occupied { owner, value, .. } = &self.slots[index as usize] else {
            unreachable!()
        };
        Ok((value, owner.clone()))
    }
}

impl Handle<ImageStorage> {
    /// Private pins can address their row directly after publication.
    pub(super) fn index(&self) -> u32 {
        self.slot
    }
}

impl<T> Table<ImageStorage, T> {
    /// Private storage has no public address or COM object.
    pub(super) fn prepare_storage(&mut self) -> Result<Pending<ImageStorage, Rc<Handle<ImageStorage>>>, NcStatus> {
        let handle = self.reserve(false)?;
        Ok(Pending {
            object: handle.clone(),
            handle,
            address: None,
        })
    }

    /// Check both the issuing table and generation before staging or editing.
    pub(super) fn storage(&self, pin: &Rc<Handle<ImageStorage>>) -> Result<&T, NcStatus> {
        match self.slots.get(pin.index() as usize) {
            Some(Slot::Occupied { owner, .. }) if owner.as_ptr() == Rc::as_ptr(pin) => Ok(self.value(pin.index())),
            _ => Err(RENDER_E_OWNER),
        }
    }

    /// The caller authenticated this storage before issue. Its retained pin
    /// guarantees the same physical row until publication is complete.
    pub(super) fn pinned_mut(&mut self, pin: &Rc<Handle<ImageStorage>>) -> &mut T {
        debug_assert!(self.storage(pin).is_ok());
        self.value_mut(pin.index())
    }
}

#[cfg(test)]
impl<T> Table<IGpuBufferPageAbi, T> {
    /// Simulate recycling an expired address while preserving the new
    /// page's actual generation for the recorder regression.
    pub(crate) fn reuse_address(&mut self, expired: usize, replacement: ComRef<'_, IGpuBufferPageAbi>) {
        let address = replacement.as_raw().object as usize;
        let i = self.lookup(address).unwrap();
        self.by_object.remove(&NonZeroUsize::new(address).unwrap());
        let Slot::Occupied { object, .. } = &mut self.slots[i as usize] else {
            unreachable!()
        };
        *object = NonZeroUsize::new(expired);
        assert!(self.by_object.insert(object.unwrap(), i).is_none());
        assert!(self.contains(expired));
    }
}
