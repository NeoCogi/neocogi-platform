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
            Self::Owned(_) | Self::Transient(_) => Err(RENDER_E_PERMISSION),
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
    pub(crate) fn create(core: &Rc<B::Core>, key: ContentKey, desc: GpuBufferDesc, source: Option<BufferSource<'_>>) -> Result<Self, NcStatus> {
        let len = desc.checked_len()?;
        if desc.byte_len > B::max_buffer_bytes(core) {
            return Err(NC_E_OUT_OF_RANGE);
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
        let current = Rc::new(BufferVersion::linear(core, key, LinearRole::Buffer(desc.usage), VersionBytes::Owned(bytes)));
        Ok(Self { desc, base: 0, current })
    }

    /// Check readiness before exposing the logical extent to a binding.
    pub(crate) fn initialized(&self) -> Result<GpuBufferDesc, NcStatus> {
        self.current.ready()?;
        Ok(self.desc)
    }

    /// Build an independent version. A full overwrite never needs to read the
    /// previous generation and can recover a failed or still pending buffer.
    pub(crate) fn copy_candidate(&self, written: usize, write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let old = &self.current;
        let key = old.key.next()?;
        let len = self.desc.byte_len as usize;
        if written != len {
            old.ready()?;
        }
        let mut data = zeroed(len)?;
        if written != len {
            data.copy_from_slice(old.bytes.as_slice());
        }
        write(&mut data)?;
        let mut version = BufferVersion::linear(&old.core, key, old.role, VersionBytes::Owned(data));
        version.contents = Contents::Submitted(Default::default());
        Ok(Rc::new(version))
    }
    /// Publish only after successful issue. Existing consumers own their revisions.
    pub(crate) fn install_copy(&mut self, value: Rc<BufferVersion<B>>) {
        self.current = value;
    }
}

impl<B: NativeResources> BufferVersion<B> {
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

impl<B: NativeResources> ResourceManager<B> {
    /// Collect overlapping streams after submission retirement or before a
    /// restart. Prefer a realized store over a cancelled, CPU-only successor.
    pub(crate) fn retire_appends(&mut self) {
        if self.in_flight.is_empty() {
            return;
        }
        let mut spare = None;
        self.in_flight.retain_mut(|slot| {
            if !Rc::get_mut(slot).is_some_and(|v| v.native.idle()) {
                return true;
            }
            if spare.is_none() || slot.native.has_idle_store() {
                spare = Some(slot.clone());
            }
            false
        });
        let Some(spare) = spare else { return };
        let current = self.append.as_mut().expect("overlapping streams require a cursor");
        if Rc::get_mut(current).is_some_and(|v| v.native.idle()) {
            if !current.native.has_idle_store() && spare.native.has_idle_store() {
                *current = spare;
            }
        } else if matches!(*current.upload.borrow(), UploadState::Open(_)) {
            // Preserve the open prefix. Removing the spare above guaranteed room.
            self.in_flight.push(spare);
        } else {
            self.in_flight.push(std::mem::replace(current, spare));
        }
    }

    /// Append after shell reservation. A failed allocation cannot move the cursor.
    /// Growth leaves every preceding interval on its original backing.
    pub(crate) fn append(&mut self, core: &Rc<B::Core>, desc: GpuBufferDesc, data: &[u8]) -> Result<BufferObject<B>, NcStatus> {
        let limit = append_limit::<B>(core);
        let minimum = data.len().checked_next_multiple_of(4).filter(|n| *n <= limit).ok_or(NC_E_OUT_OF_RANGE)?;
        let mut hint = 4096;
        if let Some(current) = &mut self.append {
            let capacity = current.capacity();
            hint = capacity.saturating_mul(2);
            // Extending a live prefix never needs to inspect earlier streams.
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
            } else if minimum <= capacity {
                self.retire_appends();
                let current = self.append.as_mut().unwrap();
                if let Some(version) = Rc::get_mut(current).filter(|v| v.native.idle()) {
                    version.restart(next_content_key(&mut self.last_storage)?, data);
                    return Ok(BufferObject { desc, base: 0, current: current.clone() });
                }
                hint = capacity;
            }
        }
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(hint.max(minimum).min(limit))
            .or_else(|_| bytes.try_reserve_exact(minimum)).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        bytes.extend_from_slice(data);
        let role = LinearRole::Buffer(GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM);
        let mut version = BufferVersion::linear(core, self.content_key()?, role, VersionBytes::Transient(Default::default()));
        *version.upload.get_mut() = UploadState::Open(UploadBytes { bytes });
        if let Some(old) = &self.append && old.capacity() == version.capacity() {
            // Retaining a busy predecessor is optional. Real users already own
            // it if reservation fails. Weak observers preclude exclusive reuse.
            if Rc::weak_count(old) == 0 && self.in_flight.try_reserve(1).is_ok() {
                self.in_flight.push(old.clone());
            }
        } else {
            // Intermediate sizes have no place in the next stream, even if still in use.
            self.in_flight.clear();
        }
        let current = Rc::new(version);
        self.append = Some(current.clone());
        Ok(BufferObject { desc, base: 0, current })
    }
}

#[cfg(test)]
mod tests;
