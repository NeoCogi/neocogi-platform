//! The public mesh owns its data. The device needs only local authentication
//! and the ability to revoke live meshes after final synchronization.
use super::*;

/// An entry is present from shell construction until release or shutdown.
/// Only the owning device can obtain a payload from a borrowed COM address.
type Entries<B> = HashMap<usize, Weak<Payload<B>>>;

/// Exclusive device access serializes insertions. A provider can still drop
/// arbitrary mesh owners during a call, so removals need a separate borrow.
pub(crate) struct Registry<B: NativeResources> {
    /// Neither side of the index keeps the other alive.
    entries: Rc<RefCell<Entries<B>>>,
    /// Exercise rollback before allocating a public shell.
    #[cfg(test)]
    fail_next: bool,
}

impl<B: NativeResources> Default for Registry<B> {
    fn default() -> Self {
        Self {
            entries: Rc::default(),
            #[cfg(test)]
            fail_next: false,
        }
    }
}

/// The shell and device can each take the mesh exactly once. A pending or
/// revoked shell has no mesh. The address is obtained locally from ComBox.
pub(crate) struct Payload<B: NativeResources> {
    /// Zero only during construction, before the index entry exists.
    address: Cell<usize>,
    /// Ordinary reads and edits are limited to one callback-free operation.
    mesh: RefCell<Option<Geometry<B>>>,
}

impl<B: NativeResources> Payload<B> {
    /// Never invoke a provider or drop displaced native storage in this scope.
    /// No mesh reference escapes into a recorded command.
    pub(crate) fn with<T>(&self, apply: impl FnOnce(&mut Geometry<B>) -> Result<T, NcStatus>) -> Result<T, NcStatus> {
        apply(self.mesh.borrow_mut().as_mut().ok_or(NC_E_DROPPED)?)
    }
}

#[com_object(persist=false,interfaces(IGpuGeometry),ownership=exclusive)]
/// Exclusive COM owner. Only the device can inspect or edit the mesh.
struct GeometryHandle<B: NativeResources> {
    /// Compatibility information, never used to authenticate the object.
    identity: DriverIdentity,
    /// Weak back-link allows an unrevoked owner to unlink itself.
    registry: Weak<RefCell<Entries<B>>>,
    /// The only permanent strong reference to the revocable mesh.
    payload: Rc<Payload<B>>,
}

impl<B: NativeResources> IGpuGeometry for GeometryHandle<B> {}
impl<B: NativeResources> IRenderDriverBound for GeometryHandle<B> {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}

impl<B: NativeResources> Drop for GeometryHandle<B> {
    fn drop(&mut self) {
        if let Some(registry) = self.registry.upgrade() {
            let address = self.payload.address.get();
            let mut entries = registry.borrow_mut();
            if entries.get(&address).is_some_and(|weak| weak.as_ptr() == Rc::as_ptr(&self.payload)) {
                entries.remove(&address);
            }
        }
        // Native deletion can reenter the provider and drop a second mesh.
        let mesh = self.payload.mesh.take();
        drop(mesh);
    }
}

/// Charge the complete mesh allocation (including the two Rc counters),
/// the shell fields and one logical index row. As with other registrations,
/// allocator overhead and unused hash capacity are outside the byte quota.
pub(super) const fn metadata<B: NativeResources>() -> usize {
    size_of::<Payload<B>>() + 2 * size_of::<usize>() + size_of::<GeometryHandle<B>>() + size_of::<(usize, Weak<Payload<B>>)>()
}

impl<B: NativeResources> Registry<B> {
    /// Reserve both allocations before irreversible native issue. A failed
    /// upload drops the unpublished owner and unlinks its empty entry. No
    /// allocation, provider call or table access remains at publication.
    pub(crate) fn prepare(&mut self, identity: DriverIdentity) -> Result<impl FnOnce(Geometry<B>) -> ComBox<IGpuGeometryAbi> + use<B>, NcStatus> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_next) {
            return Err(NC_E_OUT_OF_MEMORY);
        }
        self.entries.borrow_mut().try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let payload = Rc::new(Payload {
            address: Cell::new(0),
            mesh: RefCell::new(None),
        });
        let owner: ComBox<IGpuGeometryAbi> = ComBox::try_new(GeometryHandle {
            identity,
            registry: Rc::downgrade(&self.entries),
            payload: payload.clone(),
        })?;
        let address = owner.as_com_ref().as_raw().object as usize;
        payload.address.set(address);
        // Live COM allocations have distinct object addresses. Unlike a queued
        // slot, a dead owner cannot leave an entry awaiting collection.
        let old = self.entries.borrow_mut().insert(address, Rc::downgrade(&payload));
        debug_assert!(old.is_none());
        Ok(move |mesh| {
            payload.mesh.replace(Some(mesh));
            owner
        })
    }

    /// The returned observer must be released before selection or destruction.
    pub(crate) fn get(&self, handle: ComRef<'_, IGpuGeometryAbi>) -> Result<Rc<Payload<B>>, NcStatus> {
        let key = handle.as_raw().object as usize;
        self.entries.borrow().get(&key).and_then(Weak::upgrade).ok_or(RENDER_E_OWNER)
    }

    /// Device shutdown has synchronized native work. Detach first so a nested
    /// release can remove another payload without borrowing the iterator.
    pub(crate) fn revoke(&mut self) {
        for weak in self.entries.take().into_values() {
            if let Some(payload) = weak.upgrade() {
                let mesh = payload.mesh.take();
                drop(mesh);
            }
        }
    }

    /// Passive bound on live registrations for release and rollback tests.
    #[cfg(test)]
    pub(crate) fn occupied(&self) -> usize {
        self.entries.borrow().len()
    }

    /// Check that repeated create/drop at one live owner reuses the map.
    #[cfg(test)]
    pub(crate) fn capacity(&self) -> usize {
        self.entries.borrow().capacity()
    }

    /// Inject one failed reservation before exposure to the driver.
    #[cfg(test)]
    pub(crate) fn fail_next_reservation(&mut self) {
        self.fail_next = true;
    }
}
