//! Persistent public buffers and fixed reusable upload slots.
//!
//! A slot can be rewritten only when neither a recorded snapshot nor a concrete
//! prepared/submitted native owner retains it. Transfers copy bytes synchronously.
//! Callers never receive a pointer, borrow or mapping into the buffer's storage.

use super::*;
use neocogi_com_sdk::NcOutputWriter;

use storage::{Shadow, Version};
#[cfg(test)]
use storage::STREAM_SLOTS;

/// Fixed initialized CPU contents retained for native realization and refresh.
/// Capacity never changes after construction; synchronous transfers need no alignment shim.
pub struct UploadBytes {
    /// Logical bytes, initially zero and never resized.
    bytes: Vec<u8>,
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
            Self::Owned(_) => Err(RENDER_E_PERMISSION),
        }
    }
}
impl<B: NativeResources> BufferVersion<B> {
    /// Coalesce all patches since the native copy was last refreshed. Captured
    /// CPU revisions can be discarded without ever reaching the driver.
    pub(super) fn changed_range(&mut self, key: ContentKey, range: std::ops::Range<usize>) {
        #[cfg(any(feature = "glow", feature = "webgl"))]
        self.native.clear_uniforms();
        self.key = key;
        self.mark_dirty(range);
    }

    /// Start one charged linear version. The driver installs its native
    /// allocation before registration for buffers and geometry indices.
    pub(super) fn linear(
        domain: &ResourceGroup<B>,
        key: ContentKey,
        role: LinearRole,
        update: GpuBufferUpdate,
        bytes: VersionBytes,
        charge: Rc<ByteCharge>,
    ) -> Self {
        Self {
            core: domain.target.core.clone(),
            key,
            role,
            update,
            dirty: Cell::new(None),
            bytes,
            native: NativeSlot::default(),
            _charge: charge,
        }
    }
}
impl<B: NativeResources> Version for BufferVersion<B> {
    const LINEAR: bool = true;
    fn key(&self) -> ContentKey {
        self.key
    }
    fn native_idle(&self) -> bool {
        self.native.idle()
    }
    fn contents(&self) -> Result<&[u8], NcStatus> {
        Ok(self.bytes.as_slice())
    }
    fn writable(&mut self) -> Result<&mut [u8], NcStatus> {
        self.bytes.writable()
    }
    fn spare(&self, charge: Rc<ByteCharge>) -> Result<Self, NcStatus> {
        Ok(Self {
            core: self.core.clone(),
            key: self.key,
            role: self.role,
            update: self.update,
            dirty: Cell::new(None),
            native: NativeSlot::default(),
            _charge: charge,
            bytes: VersionBytes::Upload(UploadBytes::new(self.bytes.len())?),
        })
    }
    fn changed(&mut self, key: ContentKey) {
        self.changed_range(key, 0..self.bytes.len());
    }
}
impl<B: NativeResources> Version for TextureVersion<B> {
    const LINEAR: bool = false;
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
            #[cfg(feature = "extended-rendering")]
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
pub(super) fn initial_bytes<B: NativeResources>(
    domain: &ResourceGroup<B>,
    len: usize,
    reservation: usize,
    update: GpuBufferUpdate,
    source: Option<ComRef<'_, IGpuDataSourceAbi>>,
) -> Result<(VersionBytes, Rc<ByteCharge>), NcStatus> {
    let charge = Rc::new(domain.account.bytes(reservation)?);
    let mut data = UploadBytes::new(len)?;
    if let Some(source) = source {
        let actual = source.byte_count().into_result()?;
        domain.ensure_open()?;
        if actual != len as u64 {
            return Err(NC_E_INVALID_ARG);
        }
        read_bytes(Some(domain), source, data.bytes_mut())?;
    }
    let bytes = if update == GpuBufferUpdate::Static || (cfg!(feature = "extended-rendering") && update == GpuBufferUpdate::Device) {
        VersionBytes::Owned(data.bytes)
    } else {
        VersionBytes::Upload(data)
    };
    Ok((bytes, charge))
}

/// Validate the initialization policy before external callbacks.
pub(crate) fn check_initial(update: GpuBufferUpdate, supplied: bool) -> Result<(), NcStatus> {
    match (update, supplied) {
        (GpuBufferUpdate::Static, true) | (GpuBufferUpdate::Dynamic | GpuBufferUpdate::Streamed, _) => Ok(()),
        (GpuBufferUpdate::Device, false) => Err(RENDER_E_UNSUPPORTED),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// One persistent driver-created resource with bounded reusable physical backing.
pub(crate) struct BufferObject<B: NativeResources> {
    /// Public authority ends with this object, not with retained snapshots.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// Immutable shape and creation/update policy.
    info: GpuBufferDesc,
    /// A weak transaction link blocks new uses until end, cancellation or drop.
    #[cfg(feature = "extended-rendering")]
    pub(super) mapping: Weak<mapping::Link>,
    /// Dynamic edits have one authoritative image independent of pinned snapshots.
    shadow: Option<Shadow>,
    /// Immutable captures and their fixed native storage.
    storage: VersionedStorage<BufferVersion<B>>,
    /// Public resource admission is independent of each slot's retained byte receipt.
    _owner: ResourceCharge,
}

impl<B: NativeResources> BufferObject<B> {
    /// Only unpublished slots may be passed to the driver's reservation path.
    pub(crate) fn slots(&self) -> &[Rc<BufferVersion<B>>] {
        self.storage.slots()
    }

    /// Creates all upload capacity and logical reservations before publishing an owner.
    pub(crate) fn create(
        domain: &Rc<ResourceGroup<B>>,
        key: ContentKey,
        desc: GpuBufferDesc,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> Result<Self, NcStatus> {
        domain.ensure_open()?;
        let len = desc.checked_len()?;
        #[cfg(feature = "extended-rendering")]
        if desc.update == GpuBufferUpdate::Device {
            if source.is_some() {
                return Err(NC_E_INVALID_ARG);
            }
            if desc.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK) {
                if !B::transform_feedback(&domain.target.core) {
                    return Err(RENDER_E_UNSUPPORTED);
                }
                if !domain.permissions.allow_feedback {
                    return Err(RENDER_E_PERMISSION);
                }
            }
        } else {
            check_initial(desc.update, source.is_some())?;
        }
        #[cfg(not(feature = "extended-rendering"))]
        check_initial(desc.update, source.is_some())?;
        let owner = domain.account.resource()?;
        let mut shadow = if desc.update == GpuBufferUpdate::Dynamic {
            Some(Shadow::new(&domain.account, key, len, source.is_some())?)
        } else {
            None
        };
        let storage = VersionedStorage::new(
            desc.update,
            len,
            || {
                let (bytes, charge) = initial_bytes(domain, len, len, desc.update, source)?;
                Ok(BufferVersion::linear(domain, key, LinearRole::Buffer(desc.usage), desc.update, bytes, charge))
            },
            &domain.account,
        )?;
        if let Some(shadow) = shadow.as_mut().filter(|_| source.is_some()) {
            shadow.initialize(storage.capture().bytes.as_slice());
        }
        Ok(Self {
            domain: domain.clone(),
            info: desc,
            shadow,
            storage,
            #[cfg(feature = "extended-rendering")]
            mapping: Weak::new(),
            _owner: owner,
        })
    }
    /// A completed capture is immutable Device storage. Only the explicit
    /// transfer permission can make these bytes available for a later read.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn feedback(domain: &Rc<ResourceGroup<B>>, key: ContentKey, data: &crate::gpu::feedback::Data) -> Result<Self, NcStatus> {
        data.authorize(domain)?;
        let len = data.bytes.len();
        if len == 0 {
            return Err(neocogi_com_sdk::NC_E_NOT_FOUND);
        }
        let owner = domain.account.resource()?;
        let charge = Rc::new(domain.account.bytes(len)?);
        let mut bytes = zeroed(len)?;
        bytes.copy_from_slice(&data.bytes);
        let mut usage = GpuBufferUsage::VERTEX;
        if domain.permissions.allow_transfers {
            usage = usage | GpuBufferUsage::COPY_SRC;
        }
        let update = GpuBufferUpdate::Device;
        let info = GpuBufferDesc { usage, update, byte_len: len as u64 };
        let version = BufferVersion::linear(domain, key, LinearRole::Buffer(usage), update, VersionBytes::Owned(bytes), charge);
        Ok(Self {
            domain: domain.clone(),
            info,
            shadow: None,
            storage: VersionedStorage::immutable(Rc::new(version)),
            mapping: Weak::new(),
            _owner: owner,
        })
    }
    /// Old captures stay valid. New uses must wait for an outstanding map.
    pub(super) fn ensure_unmapped(&self) -> Result<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        if self.mapping.upgrade().is_some_and(|link| link.active()) {
            self.domain.ensure_open()?;
            return Err(RENDER_E_BUSY);
        }
        Ok(())
    }

    /// Copy only the revision identity, even during a map commit or teardown.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn content_key(&self) -> ContentKey {
        self.shadow.as_ref().map_or_else(|| self.storage.capture().key, Shadow::key)
    }

    /// Commit the mapped interval and any whole-buffer invalidation as one revision.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn commit_map(&mut self, info: GpuMapInfo, edited: bool, data: &[u8]) -> Result<(), NcStatus> {
        let range = self.range(info.offset, data.len())?;
        let changed = if info.invalidate == GpuInvalidate::Buffer {
            0..self.info.byte_len as usize
        } else {
            range.clone()
        };
        self.patch(changed, edited, |bytes| {
            if info.invalidate == GpuInvalidate::Buffer {
                bytes.fill(0);
            }
            bytes[range].copy_from_slice(data);
        })
    }
    /// Dynamic writes touch only the CPU shadow. Streamed replacements
    /// clear omitted bytes, with no preliminary clear for a full overwrite.
    fn patch(&mut self, changed: std::ops::Range<usize>, edited: bool, apply: impl FnOnce(&mut [u8])) -> Result<(), NcStatus> {
        if let Some(shadow) = &mut self.shadow {
            shadow.patch(changed, apply)
        } else {
            self.storage
                .patch_with(&self.domain.account, edited, changed.len() == self.info.byte_len as usize, apply)
        }
    }

    /// CPU reads never require a free GPU slot.
    pub(super) fn contents(&self) -> &[u8] {
        self.shadow.as_ref().map_or_else(|| self.storage.capture().bytes.as_slice(), Shadow::contents)
    }

    /// Capture the current linear revision after verifying liveness and map state.
    pub(crate) fn linear(&mut self) -> Result<&Rc<BufferVersion<B>>, NcStatus> {
        self.domain.ensure_open()?;
        self.ensure_unmapped()?;
        if let Some(shadow) = &mut self.shadow {
            shadow.capture(&mut self.storage)?;
        }
        Ok(self.storage.capture())
    }
    /// Tests can inspect the committed bytes after revocation without
    /// reopening the public read path or keeping the slot busy.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn committed_bytes(&self) -> Vec<u8> {
        self.contents().to_vec()
    }
    /// Checks the complete byte interval before mutation or output publication.
    fn range(&self, offset: u64, len: usize) -> Result<std::ops::Range<usize>, NcStatus> {
        let first = usize::try_from(offset).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let capacity = self.info.byte_len as usize;
        let end = first.checked_add(len).filter(|end| *end <= capacity).ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(first..end)
    }

    /// Logical shape and write policy, validated at creation.
    pub(crate) fn info(&self) -> GpuBufferDesc {
        self.info
    }

    /// Build an isolated, complete replacement. The staged copy is exact
    /// even when a native transfer would require aligned ends. Never hand
    /// this private data to encoder reads, maps or uploads.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn copy_candidate(
        &self,
        written: usize,
        write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>,
    ) -> Result<(usize, Rc<BufferVersion<B>>), NcStatus> {
        let (slot, key) = self.storage.reserve_device()?;
        let len = self.info.byte_len as usize;
        let charge = Rc::new(self.domain.account.bytes(len)?);
        let mut bytes = zeroed(len)?;
        if written != len {
            bytes.copy_from_slice(self.storage.capture().bytes.as_slice());
        }
        write(&mut bytes)?;
        Ok((
            slot,
            Rc::new(BufferVersion::linear(
                &self.domain,
                key,
                LinearRole::Buffer(self.info.usage),
                GpuBufferUpdate::Device,
                VersionBytes::Owned(bytes),
                charge,
            )),
        ))
    }
    /// A successful ordered submission is the sole commit point.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn install_copy(&mut self, slot: usize, previous: &BufferVersion<B>, value: Rc<BufferVersion<B>>) {
        self.storage.install_device(slot, &previous._charge, value);
    }

    /// Write only an idle CPU version. The next native use refreshes it.
    pub(crate) fn write_bytes(&mut self, offset: u64, data: &[u8]) -> Result<(), NcStatus> {
        if self.info.update == GpuBufferUpdate::Static
            || (cfg!(feature = "extended-rendering") && self.info.update == GpuBufferUpdate::Device)
            || !self.domain.permissions.write_resources
        {
            return Err(RENDER_E_PERMISSION);
        }
        let range = self.range(offset, data.len())?;
        if data.is_empty() {
            return Ok(());
        }
        self.patch(range.clone(), true, |bytes| bytes[range].copy_from_slice(data))?;
        #[cfg(any(test, feature = "test-support"))]
        if self.info.usage.contains(GpuBufferUsage::UNIFORM) {
            crate::gpu::testing::uniform_uploaded(data.len());
        }
        Ok(())
    }
    /// Copy CPU bytes synchronously with all validation before the first output write.
    pub(crate) fn read_bytes(&self, mut output: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        if self.info.update == GpuBufferUpdate::Device {
            return Err(RENDER_E_PERMISSION);
        }
        let range = self.range(output.offset(), output.capacity())?;
        let bytes = self.contents();
        output.extend_from_slice(&bytes[range])
    }
}

#[cfg(test)]
mod tests;
