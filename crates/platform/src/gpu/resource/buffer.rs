//! Immutable storage versions and reusable device-local append storage.

use super::*;

/// CPU storage for authoring and refresh. Appends clear and refill the same
/// vector when exclusive. Growth starts a different backing for later slices.
pub struct UploadBytes {
    /// Logical bytes, initialized prefix within a fixed allocation.
    pub(super) bytes: Vec<u8>,
}
impl UploadBytes {
    /// Reserves and initializes the complete logical capacity before publication.
    pub(crate) fn new(len: usize) -> Result<Self, NcStatus> {
        Ok(Self { bytes: zeroed(len)? })
    }
    /// Borrows the published CPU representation.
    pub(crate) fn bytes(&self) -> &[u8] {
        &self.bytes
    }
    /// Exclusivity follows from having no logical or concrete native owners.
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl VersionBytes {
    /// Only CPU-updatable allocations carry authoring storage.
    pub(super) fn writable(&mut self) -> Result<&mut [u8], NcStatus> {
        match self {
            Self::Upload(data) => Ok(data.bytes_mut()),
            Self::Device { .. } | Self::Owned(_) | Self::Transient(_) => Err(RENDER_E_PERMISSION),
        }
    }
}
impl<B: NativeResources> BufferVersion<B> {
    /// A dependent CPU operation must observe successful completion first.
    pub(crate) fn ready(&self) -> Result<(), NcStatus> {
        match &self.contents {
            Contents::Ready => Ok(()),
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
/// Reserve the full slot before invoking any provider. Only the logical
/// bytes are read, even for expanded native images. A mutable allocation
/// may start from a complete payload or entirely initialized zeroes.
pub(super) fn initial_bytes(len: usize, update: GpuTextureUpdate, source: Option<ComRef<'_, IGpuDataSourceAbi>>) -> Result<VersionBytes, NcStatus> {
    let mut data = UploadBytes::new(len)?;
    if let Some(source) = source {
        let actual = source.byte_count().into_result()?;
        if actual != len as u64 {
            return Err(NC_E_INVALID_ARG);
        }
        read_bytes(source, data.bytes_mut())?;
    }
    let bytes = if matches!(update, GpuTextureUpdate::Static | GpuTextureUpdate::Device) {
        VersionBytes::Owned(data.bytes)
    } else {
        VersionBytes::Upload(data)
    };
    Ok(bytes)
}

/// Validate the initialization policy before external callbacks.
pub(crate) fn check_initial(update: GpuTextureUpdate, supplied: bool) -> Result<(), NcStatus> {
    match (update, supplied) {
        (GpuTextureUpdate::Static, true) | (GpuTextureUpdate::Dynamic | GpuTextureUpdate::Streamed, _) => Ok(()),
        (GpuTextureUpdate::Device, false) => Err(RENDER_E_UNSUPPORTED),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// Public immutable inputs, including read-only results already on the host.
#[derive(Clone, Copy)]
pub(crate) enum BufferSource<'a> {
    /// Read each caller-supplied chunk once after admission.
    Data(ComRef<'a, IGpuDataSourceAbi>),
    /// Completed transform feedback copied to its own immutable allocation.
    Feedback(&'a [u8]),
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
    pub(crate) fn create(core: &Rc<B::Core>, key: ContentKey, desc: GpuBufferDesc, source: Option<BufferSource<'_>>, device: bool) -> Result<Self, NcStatus> {
        let len = desc.checked_len()?;
        if desc.byte_len > B::max_buffer_bytes(core) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if device && source.is_none() {
            let version = BufferVersion::linear(core, key, LinearRole::Buffer(desc.usage), VersionBytes::Device { len, initial: None });
            return Ok(Self { desc, base: 0, current: Rc::new(version) });
        }
        let mut bytes = zeroed(len)?;
        match source {
            Some(BufferSource::Data(source)) => {
                if source.byte_count().into_result()? != desc.byte_len {
                    return Err(NC_E_INVALID_ARG);
                }
                read_bytes(source, &mut bytes)?;
            }
            Some(BufferSource::Feedback(data)) if data.len() == len => bytes.copy_from_slice(data),
            Some(BufferSource::Feedback(_)) => return Err(NC_E_INVALID_ARG),
            None => {}
        }
        let data = if device {
            VersionBytes::Device { len, initial: Some(InitialData::new(bytes)) }
        } else {
            VersionBytes::Owned(bytes)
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

    /// Make a private, narrowly scoped patch available to a native copy.
    pub(crate) fn patch(&self, bytes: Vec<u8>) -> Rc<BufferVersion<B>> {
        BufferVersion::patch(&self.current.core, self.current.key, bytes)
    }

    /// Build an independent version. A full overwrite never needs to read the
    /// previous generation and can recover a failed or still pending buffer.
    pub(crate) fn copy_candidate(&self, written: usize, preserved: Option<Vec<u8>>, write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let old = &self.current;
        let key = old.key.next()?;
        let len = self.desc.byte_len as usize;
        if written != len {
            old.ready()?;
        }
        let mut data = match preserved {
            Some(data) => data,
            None => {
                let mut bytes = zeroed(len)?;
                if written != len {
                    bytes.copy_from_slice(old.bytes.as_slice());
                }
                bytes
            }
        };
        write(&mut data)?;
        let bytes = if matches!(old.bytes, VersionBytes::Device { .. }) {
            VersionBytes::Device { len, initial: Some(InitialData::new(data)) }
        } else {
            VersionBytes::Owned(data)
        };
        let mut version = BufferVersion::linear(&old.core, key, old.role, bytes);
        version.contents = Contents::Submitted(Default::default());
        Ok(Rc::new(version))
    }
    /// Publish only after successful issue. Existing consumers own their revisions.
    pub(crate) fn install_copy(&mut self, value: Rc<BufferVersion<B>>) {
        // An accepted image pack can bypass a tentative host upload entirely.
        if let Some(initial) = value.initial() {
            initial.commit();
        }
        self.current = value;
    }
}

impl<B: NativeResources> BufferVersion<B> {
    /// An encoded patch never enters resource registration or binding caches.
    pub(crate) fn patch(core: &Rc<B::Core>, key: ContentKey, bytes: Vec<u8>) -> Rc<Self> {
        Rc::new(Self::linear(core, key, LinearRole::Buffer(GpuBufferUsage::NONE), VersionBytes::Owned(bytes)))
    }

    /// Initialized logical extent of this backing, excluding spare append
    /// capacity and driver padding. Individual bindings can be smaller.
    pub fn byte_len(&self) -> usize {
        if let UploadState::Open(bytes) = &*self.upload.borrow() {
            return bytes.bytes.len();
        }
        self.bytes.len()
    }

    /// Borrow only data that has yet to be consumed or remains authored.
    /// A resident public revision must be read through its native allocation.
    pub(crate) fn input(&self) -> Option<InputBytes<'_>> {
        match &self.bytes {
            VersionBytes::Device { initial, .. } => Some(InputBytes::Pinned(initial.as_ref()?.pin()?)),
            _ => Some(InputBytes::Borrowed(self.bytes.as_slice())),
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

    /// Return the commit handle only for a pending immutable payload.
    pub(crate) fn initial(&self) -> Option<&InitialData> {
        match &self.bytes {
            VersionBytes::Device { initial, .. } => initial.as_ref(),
            _ => None,
        }
    }

    /// A synchronous upload or an accepted Vulkan submission owns the bytes.
    #[cfg(not(feature = "wgpu"))]
    pub(crate) fn commit_input(&self) {
        if let Some(initial) = self.initial() {
            initial.commit();
        }
    }

    /// Use available input before considering a private read. Open append
    /// bytes stay editable if validation subsequently rejects the operation.
    pub(crate) fn copy_input(&self, range: std::ops::Range<usize>, dst: &mut [u8]) -> bool {
        if self.zero_initial() {
            dst.fill(0);
        } else if let UploadState::Open(data) = &*self.upload.borrow() {
            dst.copy_from_slice(&data.bytes[range]);
        } else if let Some(data) = self.input() {
            dst.copy_from_slice(&data[range]);
        } else {
            return false;
        }
        true
    }

    /// Local reads of an initialized prefix cannot keep a borrowed slice.
    pub(crate) fn with_prefix<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        match &*self.upload.borrow() {
            UploadState::Open(bytes) => read(bytes.bytes()),
            _ => read(self.bytes.as_slice()),
        }
    }

    /// First consumption moves the allocation once. Later consumers use
    /// immutable native bytes without borrowing the open state.
    pub(crate) fn seal(&self) {
        let VersionBytes::Transient(sealed) = &self.bytes else { return };
        if sealed.get().is_some() {
            return;
        }
        let UploadState::Open(bytes) = self.upload.take() else {
            unreachable!("missing open allocation")
        };
        let len = bytes.bytes.len();
        assert!(sealed.set(bytes).is_ok(), "one publication per version");
        if len != 0 {
            self.upload.replace(UploadState::Dirty(0, len));
        }
    }
}


impl<B: NativeResources> BufferVersion<B> {
    /// Reserve the whole append capacity on first native use. Bindings and copies
    /// are always checked against the initialized slice, never this spare capacity.
    pub(crate) fn capacity(&self) -> usize {
        match &self.bytes {
            VersionBytes::Transient(sealed) => {
                let capacity = match sealed.get() {
                    Some(upload) => upload.bytes.capacity(),
                    None => match &*self.upload.borrow() {
                        UploadState::Open(upload) => upload.bytes.capacity(),
                        _ => unreachable!("unsealed append storage"),
                    },
                };
                capacity.min(append_limit::<B>(&self.core))
            }
            bytes => bytes.len(),
        }
    }

    /// No logical or native reader remains. Move the published vector back into the cursor
    /// and assign a fresh identity before reusing any cached native storage.
    fn restart(&mut self, key: ContentKey, data: &[u8]) {
        let VersionBytes::Transient(sealed) = &mut self.bytes else { unreachable!("append storage") };
        let state = self.upload.get_mut();
        if let Some(upload) = sealed.take() {
            *state = UploadState::Open(upload);
        }
        let UploadState::Open(upload) = state else { unreachable!("open append storage") };
        upload.bytes.clear();
        upload.bytes.extend_from_slice(data);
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
    /// Reserve empty storage. The empty published slice lets each backend
    /// allocate its native peer without uploading any uninitialized bytes.
    pub(super) fn scratch(core: &Rc<B::Core>, key: ContentKey, capacity: usize) -> Result<Rc<Self>, NcStatus> {
        if capacity > append_limit::<B>(core) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(capacity).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let role = LinearRole::Buffer(GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM);
        let empty = VersionBytes::Transient(std::cell::OnceCell::from(UploadBytes { bytes }));
        Ok(Rc::new(Self::linear(core, key, role, empty)))
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Extend the current open prefix or start another one at offset zero.
    /// Only the latter path inspects the other two slots. No reservation
    /// failure can change the current cursor or invalidate an older slice.
    pub(crate) fn append(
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
        if Rc::get_mut(current).is_none() && let UploadState::Open(upload) = &mut *current.upload.borrow_mut() {
            let bytes = &mut upload.bytes;
            let alignment = if desc.usage.contains(GpuBufferUsage::UNIFORM) { crate::gpu::UNIFORM_ALIGNMENT as usize } else { 4 };
            let base = bytes.len().checked_next_multiple_of(alignment).ok_or(NC_E_OUT_OF_RANGE)?;
            let end = base.checked_add(minimum).ok_or(NC_E_OUT_OF_RANGE)?;
            if end <= capacity {
                bytes.resize(base, 0);
                bytes.extend_from_slice(data);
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
