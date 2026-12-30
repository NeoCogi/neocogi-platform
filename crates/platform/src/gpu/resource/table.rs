//! Device-local handles. Final release sends just a slot number. Only the
//! exclusive device may unlink the slot and destroy its payload.
use super::{attachment::ImageStorage, *};
use std::{cell::OnceCell, collections::VecDeque, marker::PhantomData, num::NonZeroUsize};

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
    /// Release capacity corresponding to the new row.
    Queue,
}

/// A destructor can run inside a provider callback with the device already
/// borrowed. Only the FIFO needs shared mutation, never the table or values.
#[derive(Default)]
struct Releases(RefCell<VecDeque<u32>>);

impl Releases {
    /// One outstanding message per assigned slot fits even if every remaining
    /// shell dies together. Vacant slots keep their reservation indefinitely.
    fn reserve(&self, needed: usize) -> Result<(), NcStatus> {
        let mut queue = self.0.borrow_mut();
        let additional = needed - queue.len();
        queue.try_reserve(additional).map_err(|_| NC_E_OUT_OF_MEMORY)
    }

    /// Final release cannot wait for a receiver or grow the allocation.
    fn send(&self, slot: u32) {
        let mut queue = self.0.borrow_mut();
        debug_assert!(queue.len() < queue.capacity());
        queue.push_back(slot);
    }

    /// End the borrow here, before cleanup can send another message.
    fn pop(&self) -> Option<u32> {
        self.0.borrow_mut().pop_front()
    }

    /// A publication can never require growth during final release.
    fn covers(&self, slots: usize) -> bool {
        self.0.borrow().capacity() >= slots
    }

    /// Check the fast path without consuming a release.
    #[inline]
    fn pending(&self) -> bool {
        !self.0.borrow().is_empty()
    }
}

/// One generation owned by the concrete shell or by private storage pins.
/// Saved observers may compare identity and liveness. Only this module
/// promotes an observer, just long enough to read the committed slot.
pub(crate) struct Handle<I> {
    /// Armed once at publication, after any intervening collection.
    slot: OnceCell<u32>,
    /// Late destruction cannot keep the queue or the device alive.
    sender: Weak<Releases>,
    /// Separate families even when their payloads have identical types.
    interface: PhantomData<fn() -> I>,
}

impl<I> Drop for Handle<I> {
    fn drop(&mut self) {
        if let Some(&slot) = self.slot.get()
            && let Some(queue) = self.sender.upgrade()
        {
            queue.send(slot);
        }
    }
}

/// A live or queued generation keeps its slot until detachment.
enum Slot<I, T> {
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
    /// Temporary second owner allows arming after the last fallible step.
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
    /// Disconnect senders before any payload destructor can call a provider.
    releases: Rc<Releases>,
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
        Self {
            releases: Rc::default(),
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

    /// Reserve at the prospective high water mark. Collection may free
    /// more slots. A second preparation in this table would spend the same
    /// reservation, so reject it before allocation or owner construction.
    fn unarmed(&mut self, public: bool) -> Result<Rc<Handle<I>>, NcStatus> {
        assert_eq!(self.preparing.strong_count(), 0, "overlapping publications");
        if public {
            #[cfg(test)]
            self.reserving(Reservation::Address)?;
            self.by_object.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        }
        if self.free.is_none() {
            u32::try_from(self.slots.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
            let needed = self.slots.len().checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
            #[cfg(test)]
            self.reserving(Reservation::Slot)?;
            self.slots.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            #[cfg(test)]
            self.reserving(Reservation::Queue)?;
            self.releases.reserve(needed)?;
        }
        let handle = Rc::new(Handle {
            slot: OnceCell::new(),
            sender: Rc::downgrade(&self.releases),
            interface: PhantomData,
        });
        self.preparing = Rc::downgrade(&handle);
        Ok(handle)
    }

    /// Infallible publication. Choose today's free head, since a source
    /// callback may have released an older row while the shell was pending.
    pub(crate) fn commit<O>(&mut self, pending: Pending<I, O>, value: T) -> O {
        let Pending { object, handle, address } = pending;
        // Only this table can have prepared this generation. Transfer its
        // weak identity into the row without acquiring another reference.
        assert_eq!(self.preparing.as_ptr(), Rc::as_ptr(&handle));
        debug_assert!(address.is_none() || self.by_object.len() < self.by_object.capacity());
        debug_assert!(self.releases.covers(self.slots.len() + usize::from(self.free.is_none())));
        let row = Slot::Occupied {
            object: address,
            owner: std::mem::take(&mut self.preparing),
            value,
        };
        let index = if let Some(i) = self.free {
            let slot = &mut self.slots[i as usize];
            let Slot::Vacant { next } = *slot else { unreachable!() };
            self.free = next;
            *slot = row;
            i
        } else {
            debug_assert!(self.slots.len() < self.slots.capacity());
            let i = self.slots.len() as u32;
            self.slots.push(row);
            i
        };
        if let Some(key) = address {
            // An expired predecessor remains in its own row until dequeued.
            self.by_object.insert(key, index);
            self.recent = index;
        }
        handle.slot.set(index).expect("pending handle was already published");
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
        let index = key.upgrade().and_then(|h| h.slot.get().copied()).ok_or(NC_E_DROPPED)?;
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

    /// Queued releases can affect admission even with a pending creation.
    pub(crate) fn has_releases(&self) -> bool {
        self.releases.pending()
    }

    /// Drain through any reentrant final releases in the same family.
    pub(crate) fn drain(&mut self) {
        self.drain_with(|_| {});
    }

    /// Detach before hooks, writer sealing or native destruction. An old
    /// object's address may already map to a different live generation.
    pub(super) fn drain_with(&mut self, mut before_drop: impl FnMut(&T)) {
        while let Some(index) = self.releases.pop() {
            let slot = &mut self.slots[index as usize];
            assert!(
                matches!(slot, Slot::Occupied { owner, .. } if owner.strong_count() == 0),
                "unexpected slot release"
            );
            let Slot::Occupied { object, value, .. } = std::mem::replace(slot, Slot::Vacant { next: self.free }) else {
                unreachable!("a slot sends once before reuse");
            };
            self.free = Some(index);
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

    /// Pending messages and stable slot high water without performing cleanup.
    #[cfg(test)]
    pub(crate) fn release_stats(&self) -> (usize, usize) {
        (self.releases.0.borrow().len(), self.slots.len())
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

    /// Prepare an exclusive shell, leaving the slot unassigned on error.
    pub(crate) fn prepare(&mut self, make: impl FnOnce(Rc<Handle<I>>) -> Result<ComBox<I>, NcStatus>) -> Result<Pending<I>, NcStatus> {
        let handle = self.unarmed(true)?;
        let object = make(handle.clone())?;
        let address = object.as_com_ref().as_raw().object as usize;
        self.candidate(handle, object, address)
    }

    /// Shared COM clones together own one private handle.
    pub(crate) fn prepare_shared(&mut self, make: impl FnOnce(Rc<Handle<I>>) -> Result<ComArc<I>, NcStatus>) -> Result<Pending<I, ComArc<I>>, NcStatus> {
        let handle = self.unarmed(true)?;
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
    /// Private pins are never exposed until their slot has been armed.
    pub(super) fn index(&self) -> u32 {
        *self.slot.get().expect("unpublished storage")
    }
}

impl<T> Table<ImageStorage, T> {
    /// Private storage has no public address or COM object.
    pub(super) fn prepare_storage(&mut self) -> Result<Pending<ImageStorage, Rc<Handle<ImageStorage>>>, NcStatus> {
        let handle = self.unarmed(false)?;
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
