//! Persistent public buffers and fixed reusable upload slots.
//!
//! A slot can be rewritten only when neither a recorded snapshot nor a concrete
//! prepared/submitted native owner retains it. Transfers copy bytes synchronously.
//! Callers never receive a pointer, borrow or mapping into the buffer's storage.

use super::*;

use storage::Version;

/// Fixed initialized CPU contents retained for native realization and refresh.
/// Capacity never changes after construction; synchronous transfers need no alignment shim.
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
    fn writable(&mut self) -> Result<&mut [u8], NcStatus> {
        match self {
            Self::Upload(data) => Ok(data.bytes_mut()),
            Self::Owned(_) | Self::Page { .. } => Err(RENDER_E_PERMISSION),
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
    /// Start one charged linear version. The driver installs its native
    /// allocation before registration for buffers and geometry indices.
    pub(super) fn linear(core: &Rc<B::Core>, key: ContentKey, role: LinearRole, reusable: bool, bytes: VersionBytes, charge: Rc<ByteCharge>) -> Self {
        Self {
            core: core.clone(),
            key,
            role,
            reusable,
            contents: Contents::Ready,
            dirty: Cell::new(None),
            bytes,
            native: NativeSlot::default(),
            _charge: charge,
        }
    }
}
impl<B: NativeResources> Version for TextureVersion<B> {
    fn slot_bytes(&self) -> Result<usize, NcStatus> {
        texture::slot_bytes(self.desc, self.contents()?.len())
    }
    fn key(&self) -> ContentKey {
        self.key
    }
    fn native_idle(&self) -> bool {
        self.native.idle()
    }
    fn contents(&self) -> Result<&[u8], NcStatus> {
        self.pixels().ok_or(RENDER_E_PERMISSION)
    }
    fn writable(&mut self) -> Result<&mut [u8], NcStatus> {
        match &mut self.contents {
            TextureContents::Pixels(bytes) => bytes.writable(),
            TextureContents::Imported { .. } => Err(RENDER_E_PERMISSION),
            TextureContents::Levels { .. } | TextureContents::Packed(_) => Err(RENDER_E_PERMISSION),
        }
    }
    fn spare(&self, charge: Rc<ByteCharge>) -> Result<Self, NcStatus> {
        let bytes = UploadBytes::new(self.contents()?.len())?;
        Ok(Self {
            core: self.core.clone(),
            key: self.key,
            desc: self.desc,
            dirty: Cell::new(false),
            native: NativeSlot::default(),
            charge,
            contents: TextureContents::Pixels(VersionBytes::Upload(bytes)),
        })
    }
    fn changed(&mut self, key: ContentKey) {
        self.key = key;
        *self.dirty.get_mut() = true;
    }
}

/// Reserve the full slot before invoking any provider. Only the logical
/// bytes are read, even for expanded native images. A mutable allocation
/// may start from a complete payload or entirely initialized zeroes.
pub(super) fn initial_bytes(
    account: &Rc<Account>,
    len: usize,
    reservation: usize,
    update: GpuTextureUpdate,
    source: Option<ComRef<'_, IGpuDataSourceAbi>>,
) -> Result<(VersionBytes, Rc<ByteCharge>), NcStatus> {
    let charge = Rc::new(account.bytes(reservation)?);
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
    Ok((bytes, charge))
}

/// Validate the initialization policy before external callbacks.
pub(crate) fn check_initial(update: GpuTextureUpdate, supplied: bool) -> Result<(), NcStatus> {
    match (update, supplied) {
        (GpuTextureUpdate::Static, true) | (GpuTextureUpdate::Dynamic | GpuTextureUpdate::Streamed, _) => Ok(()),
        (GpuTextureUpdate::Device, false) => Err(RENDER_E_UNSUPPORTED),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// Every backing has its own lifetime and budget receipt. Only the device can
/// select another generation. Neither a draw nor a COM handle can mutate a slot.
pub(super) struct LinearStorage<B: NativeResources> {
    /// Immutable capacity. Reuse also requires the native allocation to be idle.
    pub(super) slots: Vec<Rc<BufferVersion<B>>>,
    /// Last committed destination or selected index set.
    pub(super) current: usize,
    /// Unique across every slot of this logical allocation, including failed copies.
    revision: u64,
    /// Payload limit per epoch, excluding padding for the backend.
    pub(super) len: usize,
}

/// Public immutable inputs, including read-only results already on the host.
#[derive(Clone, Copy)]
pub(crate) enum BufferSource<'a> {
    /// Read each caller-supplied chunk once after admission.
    Data(ComRef<'a, IGpuDataSourceAbi>),
    /// Completed transform feedback copied to its own immutable allocation.
    Feedback(&'a [u8]),
}

/// A single construction call. Native admission may retire private work
/// before reserving bytes. The account never retains a driver or a callback.
pub(crate) struct Creation<'a> {
    /// The public or internal account selected by the endpoint.
    pub(crate) account: &'a Rc<Account>,
    /// Logical bytes, physical bytes and whether a queue record is needed.
    pub(crate) admit: &'a mut dyn FnMut(usize, usize, bool) -> Result<(), NcStatus>,
}
impl Creation<'_> {
    /// Geometry metadata can itself encounter the byte limit before the
    /// final size of the private index allocation is known.
    pub(super) fn metadata(&mut self, logical: usize, physical: usize) -> Result<ByteCharge, NcStatus> {
        (self.admit)(logical, physical, false)?;
        self.account.backing(logical, physical)
    }
}

impl<B: NativeResources> LinearStorage<B> {
    /// Allocate every page before consulting an external source.
    pub(super) fn new(
        core: &Rc<B::Core>,
        creation: &mut Creation<'_>,
        key: ContentKey,
        role: LinearRole,
        len: usize,
        reusable: bool,
    ) -> Result<Self, NcStatus> {
        if len == 0 || len > MAX_BUFFER_BYTES {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let uniform = matches!(role, LinearRole::Buffer(u) if u.contains(GpuBufferUsage::UNIFORM));
        let count = if reusable { 3 } else { 1 };
        let physical = Account::linear_size(len, uniform, matches!(role, LinearRole::Readback))?;
        (creation.admit)(
            len.checked_mul(count).ok_or(NC_E_OUT_OF_RANGE)?,
            physical.checked_mul(count).ok_or(NC_E_OUT_OF_RANGE)?,
            !reusable,
        )?;
        let mut slots = Vec::new();
        slots.try_reserve_exact(count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        for _ in 0..count {
            let charge = Rc::new(creation.account.backing(len, physical)?);
            let bytes = VersionBytes::Upload(UploadBytes::new(len)?);
            slots.push(Rc::new(BufferVersion::linear(core, key, role, reusable, bytes, charge)));
        }
        Ok(Self { slots, current: 0, revision: 0, len })
    }

    /// Construction-only initialization, before native realization or capture.
    pub(super) fn initial(&mut self) -> &mut [u8] {
        Rc::get_mut(&mut self.slots[0])
            .expect("unpublished")
            .bytes
            .writable()
            .expect("initial allocation")
    }

    /// Select only idle pages. A private index selection and a copy destination
    /// must preserve their previous value through all fallible preparation.
    pub(super) fn fresh(&mut self, preserve: bool) -> Result<(usize, ContentKey), NcStatus> {
        let slot = self
            .slots
            .iter()
            .enumerate()
            .position(|(i, v)| (!preserve || i != self.current) && Rc::strong_count(v) == 1 && Rc::weak_count(v) == 0 && v.native.idle())
            .ok_or(RENDER_E_BUSY)?;
        let v = Rc::get_mut(&mut self.slots[slot]).expect("exclusive idle slot");
        self.revision = self.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let old = v.key;
        v.key.revision = self.revision;
        #[cfg(any(feature = "glow", feature = "webgl"))]
        v.native.clear_uniforms();
        *v.dirty.get_mut() = None;
        Ok((slot, old))
    }
    /// Pin the selected contents for recording or transfer.
    pub(super) fn capture(&self) -> &Rc<BufferVersion<B>> {
        &self.slots[self.current]
    }
}

/// One fixed allocation. A page may outlive this registration.
pub(crate) struct BufferObject<B: NativeResources> {
    /// Shape and access rights checked before allocation.
    info: GpuBufferDesc,
    /// CPU and native storage shared by snapshots of this buffer.
    pub(super) storage: LinearStorage<B>,
    /// Bounds the number of public allocation handles.
    _owner: ResourceCharge,
}
impl<B: NativeResources> BufferObject<B> {
    /// All slots are realized before publication.
    pub(crate) fn slots(&self) -> &[Rc<BufferVersion<B>>] {
        &self.storage.slots
    }
    /// Validate access, reserve storage, then copy immutable input exactly once.
    pub(crate) fn create(
        core: &Rc<B::Core>,
        creation: &mut Creation<'_>,
        key: ContentKey,
        desc: GpuBufferDesc,
        source: Option<BufferSource<'_>>,
    ) -> Result<Self, NcStatus> {
        let len = desc.checked_len()?;
        let feedback = desc.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK);
        let reusable = desc.memory != GpuMemory::Device || feedback || desc.usage.contains(GpuBufferUsage::COPY_DST);
        if reusable == source.is_some() {
            return Err(NC_E_INVALID_ARG);
        }
        if feedback {
            if !B::transform_feedback(core) {
                return Err(RENDER_E_UNSUPPORTED);
            }
            if creation.account.limits.feedback_bytes == 0 {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        let owner = creation.account.resource()?;
        let role = if desc.memory == GpuMemory::Readback {
            LinearRole::Readback
        } else {
            LinearRole::Buffer(desc.usage)
        };
        let mut storage = LinearStorage::new(core, creation, key, role, len, reusable)?;
        match source {
            Some(BufferSource::Data(source)) => {
                if source.byte_count().into_result()? != desc.byte_len {
                    return Err(NC_E_INVALID_ARG);
                }
                read_bytes(source, storage.initial())?;
            }
            Some(BufferSource::Feedback(bytes)) if bytes.len() == len => storage.initial().copy_from_slice(bytes),
            Some(BufferSource::Feedback(_)) => return Err(NC_E_INVALID_ARG),
            None => {}
        }
        Ok(Self { info: desc, storage, _owner: owner })
    }
    /// Logical identity is shared by all epochs.
    pub(crate) fn content_key(&self) -> ContentKey {
        self.storage.capture().key
    }
    /// Uploads have independent writers, never a global current value.
    pub(crate) fn linear(&self) -> Result<&Rc<BufferVersion<B>>, NcStatus> {
        if self.info.memory == GpuMemory::Upload {
            return Err(RENDER_E_PERMISSION);
        }
        Ok(self.storage.capture())
    }
    /// Original allocation descriptor.
    pub(crate) fn info(&self) -> GpuBufferDesc {
        self.info
    }
    /// Materialize a complete candidate in idle backing without changing the head.
    pub(crate) fn copy_candidate(
        &mut self,
        written: usize,
        write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>,
    ) -> Result<(usize, Rc<BufferVersion<B>>), NcStatus> {
        if !self.info.usage.contains(GpuBufferUsage::COPY_DST) && !self.info.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK) {
            return Err(RENDER_E_PERMISSION);
        }
        if written != self.storage.len {
            self.storage.capture().ready()?;
        }
        let (slot, _) = self.storage.fresh(true)?;
        let current = self.storage.capture().clone();
        let value = Rc::get_mut(&mut self.storage.slots[slot]).expect("idle destination");
        let bytes = value.bytes.writable()?;
        if written != bytes.len() {
            bytes.copy_from_slice(current.bytes.as_slice())
        }
        write(bytes)?;
        value.contents = Contents::Submitted(Default::default());
        *value.dirty.get_mut() = Some((0, self.storage.len));
        Ok((slot, self.storage.slots[slot].clone()))
    }
    /// Publish only after a successful ordered submission.
    pub(crate) fn install_copy(&mut self, slot: usize, previous: &BufferVersion<B>, value: Rc<BufferVersion<B>>) {
        debug_assert_eq!(previous.key, self.content_key());
        debug_assert!(Rc::ptr_eq(&value, &self.storage.slots[slot]));
        self.storage.current = slot;
    }
}

#[cfg(test)]
mod tests;
