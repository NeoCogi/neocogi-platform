//! Immutable storage versions and reusable device-local append storage.

use super::*;

impl<B: NativeResources> BufferVersion<B> {
    /// A dependent CPU operation must observe successful completion first.
    pub(crate) fn ready(&self) -> Result<(), NcStatus> {
        match &self.contents {
            Contents::Ready | Contents::Captured => Ok(()),
            Contents::Submitted(outcome) => outcome.get().copied().unwrap_or(Err(RENDER_E_BUSY)),
        }
    }
    /// Completion and maintenance both retain the exact generation. The
    /// first terminal observation wins even if a failed wait is retried.
    pub(crate) fn complete_write(&self, outcome: Result<(), NcStatus>) {
        let Contents::Submitted(result) = &self.contents else {
            unreachable!("ordered destination")
        };
        let _ = result.set(outcome);
    }
    /// Start one linear version. Install native storage before publication.
    pub(super) fn linear(core: &Rc<B::Core>, key: ContentKey, role: LinearRole, bytes: VersionBytes) -> Self {
        Self {
            core: core.clone(),
            key,
            role,
            contents: Contents::Ready,
            upload: RefCell::default(),
            bytes,
            native: NativeSlot::default(),
        }
    }
}
/// Validate the initialization policy before external callbacks.
pub(crate) fn check_initial(update: GpuTextureUpdate, supplied: bool) -> Result<(), NcStatus> {
    match (update, supplied) {
        (GpuTextureUpdate::Static, true) | (GpuTextureUpdate::Dynamic | GpuTextureUpdate::Streamed, _) => Ok(()),
        (GpuTextureUpdate::Device, false) => Err(RENDER_E_UNSUPPORTED),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// All input bindings must observe the same type, including transient
/// inputs whose public allocation must succeed before advancing a cursor.
/// Once published the binding is permanent. Only writable destinations
/// replace their current version through a shared input projection.
pub(crate) struct BufferBinding<B: NativeResources>(std::cell::OnceCell<RefCell<BufferObject<B>>>);

impl<B: NativeResources> BufferBinding<B> {
    /// Both the public base and its typed projections use the current physical
    /// buffer. A replacement always stays on the same core.
    pub(super) fn belongs_to(&self, core: &Rc<B::Core>) -> Result<bool, NcStatus> {
        let value = self.0.get().ok_or(RENDER_E_STATE)?.try_borrow().map_err(|_| RENDER_E_BUSY)?;
        Ok(Rc::ptr_eq(&value.current.core, core))
    }

    /// Ordinary buffers are complete before the COM object is issued.
    pub(crate) fn ready(value: BufferObject<B>) -> Rc<Self> {
        Rc::new(Self(RefCell::new(value).into()))
    }

    /// Only published owners can reach an input or recording.
    pub(crate) fn read(&self) -> std::cell::Ref<'_, BufferObject<B>> {
        self.0.get().expect("published buffer").borrow()
    }

    /// The device holds the exclusive writable projection during transfer.
    pub(crate) fn edit(&self) -> std::cell::RefMut<'_, BufferObject<B>> {
        self.0.get().expect("published buffer").borrow_mut()
    }
}

/// Logical slice and current storage. Only the writable projection can replace it.
pub(crate) struct BufferObject<B: NativeResources> {
    /// Public length and permitted shader bindings.
    pub(crate) desc: GpuBufferDesc,
    /// Physical start within a shared upload, zero for persistent allocations.
    pub(crate) base: u64,
    /// Snapshots independently retain this revision.
    pub(crate) current: Rc<BufferVersion<B>>,
}
impl<B: NativeResources> BufferObject<B> {
    /// Reserve all bytes before consulting an external provider.
    pub(crate) fn create(core: &Rc<B::Core>, key: ContentKey, desc: GpuBufferDesc, source: Option<ComRef<'_, IGpuDataSourceAbi>>) -> Result<Self, NcStatus> {
        let len = desc.checked_len()?;
        if desc.byte_len > B::max_buffer_bytes(core) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let data = match source {
            Some(source) => {
                let mut bytes = zeroed(len)?;
                if source.byte_count().into_result()? != desc.byte_len {
                    return Err(NC_E_INVALID_ARG);
                }
                read_bytes(source, &mut bytes)?;
                VersionBytes::initial(bytes)
            }
            None => VersionBytes::Device { len, initial: None },
        };
        let current = Rc::new(BufferVersion::linear(core, key, LinearRole::Buffer(desc.usage), data));
        Ok(Self { desc, base: 0, current })
    }

    /// Check readiness before exposing the logical extent to a binding.
    pub(crate) fn initialized(&self) -> Result<GpuBufferDesc, NcStatus> {
        self.current.ready()?;
        Ok(self.desc)
    }

    /// Allocate only logical metadata. Only a fully encoded native write
    /// can publish this private version. Preservation reads the old head.
    pub(crate) fn replacement(&self, written: usize) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let old = &self.current;
        let len = self.desc.byte_len as usize;
        if written != len {
            old.ready()?;
        }
        let mut version = BufferVersion::linear(&old.core, old.key.next()?, old.role, VersionBytes::Device { len, initial: None });
        version.contents = Contents::Submitted(Default::default());
        Ok(Rc::new(version))
    }

    /// Give the written prefix its own immutable identity. Sharing the
    /// existing allocation bypasses initialization, even on the first draw.
    pub(crate) fn captured(core: &Rc<B::Core>, key: ContentKey, byte_len: u64, native: Rc<B::Buffer>) -> Result<Self, NcStatus> {
        let desc = GpuBufferDesc { byte_len, usage: GpuBufferUsage::VERTEX };
        let bytes = VersionBytes::Device { len: desc.checked_len()?, initial: None };
        let mut version = BufferVersion::linear(core, key, LinearRole::Buffer(desc.usage), bytes);
        version.contents = Contents::Captured;
        version.native.realize(|| Ok(native)).map_err(|_| RENDER_E_BACKEND)?;
        Ok(Self { desc, base: 0, current: Rc::new(version) })
    }

    /// Publish only after successful issue. Existing consumers own their revisions.
    pub(crate) fn install_copy(&mut self, value: Rc<BufferVersion<B>>) {
        self.current = value;
    }
}

impl<B: NativeResources> BufferVersion<B> {
    /// Initialized logical extent of this backing, excluding spare append
    /// capacity and driver padding. Individual bindings can be smaller.
    pub fn byte_len(&self) -> usize {
        self.bytes.len()
    }

    /// Borrow only data that has yet to be consumed or remains authored.
    /// A resident public revision must be read through its native allocation.
    pub(crate) fn input(&self) -> Option<InputBytes<'_>> {
        match &self.bytes {
            VersionBytes::Transient { data, len, .. } => {
                let pin = data.pin()?;
                (pin.len() == len.get()).then_some(InputBytes::Pinned(pin))
            }
            VersionBytes::Device { initial, .. } => Some(InputBytes::Pinned(initial.as_ref()?.pin()?)),
        }
    }

    /// Only a first-use write can require upload bytes.
    pub(crate) fn upload_bytes(&self) -> Result<InputBytes<'_>, String> {
        self.input().ok_or_else(|| "no buffer initialization pending".into())
    }

    /// Initial logical zeros require no application-sized byte array.
    pub(crate) fn zero_initial(&self) -> bool {
        matches!(self.bytes, VersionBytes::Device { initial: None, .. } ) && matches!(self.contents, Contents::Ready)
    }

    /// Share the upload owner with a tentative submission without pinning its bytes.
    pub(crate) fn initial(&self) -> Option<&InitialData> {
        match &self.bytes {
            VersionBytes::Device { initial, .. } => initial.as_ref(),
            VersionBytes::Transient { data, .. } => Some(data),
        }
    }

    /// A synchronous upload or an accepted Vulkan submission owns the bytes.
    #[cfg(not(feature = "wgpu"))]
    pub(crate) fn commit_input(&self) {
        if let Some(initial) = self.initial() {
            initial.commit();
        }
    }

    /// Local reads of an initialized prefix cannot keep a borrowed slice.
    #[cfg(test)]
    pub(crate) fn with_prefix<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        let bytes = self.input().expect("expected a pending upload");
        read(&bytes)
    }

    /// First consumption freezes the exact prefix without moving the vector.
    pub(crate) fn seal(&self) {
        if self.transient() && matches!(*self.upload.borrow(), UploadState::Open) {
            self.upload.replace(UploadState::Dirty(0, self.byte_len()));
        }
    }

    /// Spare capacity belongs to the pool even after consumption.
    pub(crate) fn capacity(&self) -> usize {
        match &self.bytes {
            VersionBytes::Transient { capacity, .. } => *capacity,
            bytes => bytes.len(),
        }
    }

    /// Proven idle storage starts a fresh generation. An abandoned prefix
    /// may still have data if it never reached the driver.
    fn restart(&mut self, key: ContentKey, input: &[u8]) {
        let VersionBytes::Transient { data, len, .. } = &self.bytes else { unreachable!("append storage") };
        let mut bytes = data.cursor();
        bytes.clear();
        bytes.extend_from_slice(input);
        len.set(input.len());
        *self.upload.get_mut() = UploadState::Open;
        self.key = key;
    }
}

/// All append starts and native copy footprints must fit the device's word-aligned extent.
fn append_limit<B: NativeResources>(core: &B::Core) -> usize {
    B::max_buffer_bytes(core).min(MAX_BUFFER_BYTES as u64) as usize & !3
}

/// Initial byte capacity of each CPU vector and its matching native buffer.
pub(super) fn initial_capacity<B: NativeResources>(core: &B::Core) -> usize {
    4096.min(append_limit::<B>(core))
}

impl<B: NativeResources> BufferVersion<B> {
    /// Reserve an empty prefix and let the backend allocate its native
    /// peer without uploading any uninitialized bytes.
    pub(super) fn scratch(core: &Rc<B::Core>, key: ContentKey, capacity: usize) -> Result<Rc<Self>, NcStatus> {
        if capacity > append_limit::<B>(core) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(capacity).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let role = LinearRole::Buffer(GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM);
        let empty = VersionBytes::Transient { data: InitialData::pooled(bytes), len: Cell::new(0), capacity };
        Ok(Rc::new(Self::linear(core, key, role, empty)))
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Reserve the COM owner and its weak binding before moving the cursor.
    /// Failure cannot publish a partial slice. Only this path initializes
    /// a binding after allocating its handle.
    pub(crate) fn append(
        &mut self,
        desc: GpuBufferDesc,
        data: &[u8],
        reserve: impl FnOnce(&BufferVersion<B>) -> Result<(), NcStatus>,
    ) -> Result<ComBox<ITransientGpuBufferAbi>, NcStatus> {
        let binding = Rc::new(BufferBinding(std::cell::OnceCell::new()));
        let public = self.issue::<ITransientGpuBufferAbi>(desc, binding.clone())?;
        let input = self.append_slice(desc, data, reserve)?;
        assert!(binding.0.set(RefCell::new(input)).is_ok());
        Ok(public)
    }

    /// Extend the current open prefix or start another one at offset zero.
    /// Only the latter path inspects the other two slots. No reservation
    /// failure can change the current cursor or invalidate an older slice.
    fn append_slice(
        &mut self,
        desc: GpuBufferDesc,
        data: &[u8],
        reserve: impl FnOnce(&BufferVersion<B>) -> Result<(), NcStatus>,
    ) -> Result<BufferObject<B>, NcStatus> {
        let current = &mut self.appends[0];
        let limit = append_limit::<B>(&current.core);
        let minimum = data.len().checked_next_multiple_of(4).filter(|n| *n <= limit).ok_or(NC_E_OUT_OF_RANGE)?;
        let capacity = current.capacity();
        let mut grow = false;
        if Rc::get_mut(current).is_none() && matches!(*current.upload.borrow(), UploadState::Open) {
            let VersionBytes::Transient { data: scratch, len, .. } = &current.bytes else { unreachable!("append storage") };
            let mut bytes = scratch.cursor();
            let alignment = if desc.usage.contains(GpuBufferUsage::UNIFORM) { crate::gpu::UNIFORM_ALIGNMENT as usize } else { 4 };
            let base = bytes.len().checked_next_multiple_of(alignment).ok_or(NC_E_OUT_OF_RANGE)?;
            let end = base.checked_add(minimum).ok_or(NC_E_OUT_OF_RANGE)?;
            if end <= capacity {
                bytes.resize(base, 0);
                bytes.extend_from_slice(data);
                len.set(bytes.len());
                return Ok(BufferObject { desc, base: base as u64, current: current.clone() });
            }
            // Grow this slot as many times as needed within one recording.
            // Each prior prefix remains on the allocation its users captured.
            grow = true;
        }

        // A sealed buffer may be pinned by a replayable block even when the
        // queue is empty. In that case replace the least recent slot if all
        // three are busy. No pending operation ever sees overwritten storage.
        let idle = if grow {
            None
        } else {
            self.appends.iter_mut().position(|slot| Rc::get_mut(slot).is_some_and(|v| v.native.idle()))
        };
        let index = if grow { 0 } else { idle.unwrap_or(APPEND_BUFFER_COUNT - 1) };
        // Slot zero always holds the largest capacity. Catching up to
        // that size must not double it again when rotating to a peer.
        let size = self.appends[index].capacity();
        let target = if grow || minimum > capacity {
            capacity.saturating_mul(2).max(minimum).min(limit)
        } else {
            capacity
        };
        let key = self.content_key()?;
        if idle.is_none() || size < target {
            let replacement = BufferVersion::scratch(&self.appends[index].core, key, target)?;
            reserve(&replacement)?;
            // Only a fully reserved replacement can displace scratch.
            let VersionBytes::Transient { data, .. } = &self.appends[index].bytes else { unreachable!("append storage") };
            data.displace();
            self.appends[index] = replacement;
        }
        self.appends[..=index].rotate_right(1);
        let current = &mut self.appends[0];
        Rc::get_mut(current).expect("exclusive append slot").restart(key, data);
        Ok(BufferObject { desc, base: 0, current: current.clone() })
    }
}

#[cfg(test)]
mod tests;
