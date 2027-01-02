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

/// Every public owner starts with a complete slice. Only writable
/// destinations replace the current version during a transfer.
pub(crate) struct BufferBinding<B: NativeResources>(RefCell<BufferObject<B>>);

impl<B: NativeResources> BufferBinding<B> {
    /// Both the public base and its typed projections use the current physical
    /// buffer. A replacement always stays on the same core.
    pub(super) fn belongs_to(&self, core: &Rc<B::Core>) -> Result<bool, NcStatus> {
        let value = self.0.try_borrow().map_err(|_| RENDER_E_BUSY)?;
        Ok(Rc::ptr_eq(&value.current.core, core))
    }

    /// Build the weak binding from an initialized buffer.
    pub(crate) fn ready(value: BufferObject<B>) -> Rc<Self> {
        Rc::new(Self(RefCell::new(value)))
    }

    /// Only published owners can reach an input or recording.
    pub(crate) fn read(&self) -> std::cell::Ref<'_, BufferObject<B>> {
        self.0.borrow()
    }

    /// The device holds the exclusive writable projection during transfer.
    pub(crate) fn edit(&self) -> std::cell::RefMut<'_, BufferObject<B>> {
        self.0.borrow_mut()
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

    /// The private owner and native reservation already exist. A zero
    /// base restarts idle or new storage, dropping any abandoned prefix.
    fn append_at(&self, base: usize, input: &[u8]) {
        let VersionBytes::Transient { data, len, .. } = &self.bytes else { unreachable!("append storage") };
        let mut bytes = data.cursor();
        bytes.resize(base, 0);
        bytes.extend_from_slice(input);
        len.set(bytes.len());
        if base == 0 {
            self.upload.replace(UploadState::Open);
        }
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
    /// Allocate the complete owner before advancing the cursor. Only a
    /// successful reservation can displace a slot or change its prefix.
    pub(crate) fn append(
        &mut self,
        desc: GpuBufferDesc,
        data: &[u8],
        reserve: impl FnOnce(&BufferVersion<B>) -> Result<(), NcStatus>,
    ) -> Result<ComBox<ITransientGpuBufferAbi>, NcStatus> {
        let current = &mut self.appends[0];
        let limit = append_limit::<B>(&current.core);
        let minimum = data.len().checked_next_multiple_of(4).filter(|n| *n <= limit).ok_or(NC_E_OUT_OF_RANGE)?;
        let capacity = current.capacity();
        let open = Rc::get_mut(current).is_none() && matches!(*current.upload.borrow(), UploadState::Open);
        if open {
            let alignment = if desc.usage.contains(GpuBufferUsage::UNIFORM) { crate::gpu::UNIFORM_ALIGNMENT as usize } else { 4 };
            let base = current.byte_len().checked_next_multiple_of(alignment).ok_or(NC_E_OUT_OF_RANGE)?;
            if base.checked_add(minimum).ok_or(NC_E_OUT_OF_RANGE)? <= capacity {
                let input = BufferObject { desc, base: base as u64, current: current.clone() };
                let public = self.issue::<ITransientGpuBufferAbi>(desc, BufferBinding::ready(input))?;
                self.appends[0].append_at(base, data);
                return Ok(public);
            }
        }

        // A sealed buffer may be pinned by a replayable block even when the
        // queue is empty. In that case replace the least recent slot if all
        // three are busy. No pending operation ever sees overwritten storage.
        let grow = open; // A live open prefix reached this point only if it ran out of room.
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
        let replacement = if idle.is_none() || size < target {
            Some(BufferVersion::scratch(&self.appends[index].core, key, target)?)
        } else {
            // No logical or native reader can observe this unused identity
            // if owner allocation fails. The bytes and cursor stay intact.
            Rc::get_mut(&mut self.appends[index]).expect("idle append slot").key = key;
            None
        };
        let current = replacement.as_ref().unwrap_or(&self.appends[index]).clone();
        let public = self.issue::<ITransientGpuBufferAbi>(desc, BufferBinding::ready(BufferObject { desc, base: 0, current }))?;
        if let Some(replacement) = replacement {
            reserve(&replacement)?;
            let VersionBytes::Transient { data, .. } = &self.appends[index].bytes else { unreachable!("append storage") };
            data.displace();
            self.appends[index] = replacement;
        }
        self.appends[..=index].rotate_right(1);
        self.appends[0].append_at(0, data);
        Ok(public)
    }
}

#[cfg(test)]
mod tests;
