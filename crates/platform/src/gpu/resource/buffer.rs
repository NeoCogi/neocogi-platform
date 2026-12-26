//! Persistent public buffers and fixed reusable upload slots.
//!
//! A slot can be rewritten only when neither a recorded snapshot nor a concrete
//! prepared/submitted native owner retains it. Transfers copy bytes synchronously.
//! Callers never receive a pointer, borrow or mapping into the buffer's storage.

use super::*;
use neocogi_com_sdk::NcOutputWriter;

use storage::Version;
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
    /// Start one charged linear version. Realization on the GPU is lazy.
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
            dirty: Cell::new(false),
            bytes,
            native: NativeSlot::default(),
            _charge: charge,
        }
    }
}
impl<B: NativeResources> Version for BufferVersion<B> {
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
            dirty: Cell::new(false),
            native: NativeSlot::default(),
            _charge: charge,
            bytes: VersionBytes::Upload(UploadBytes::new(self.bytes.len())?),
        })
    }
    fn changed(&mut self, key: ContentKey) {
        self.key = key;
        *self.dirty.get_mut() = true;
    }
}
impl<B: NativeResources> Version for TextureVersion<B> {
    fn key(&self) -> ContentKey {
        self.key
    }
    fn native_idle(&self) -> bool {
        self.native.idle()
    }
    fn contents(&self) -> Result<&[u8], NcStatus> {
        Ok(self.pixels().ok_or(RENDER_E_PERMISSION)?.as_slice())
    }
    fn writable(&mut self) -> Result<&mut [u8], NcStatus> {
        match &mut self.contents {
            TextureContents::Pixels(bytes) => bytes.writable(),
            TextureContents::Imported { .. } => Err(RENDER_E_PERMISSION),
        }
    }
    fn spare(&self, charge: Rc<ByteCharge>) -> Result<Self, NcStatus> {
        let bytes = UploadBytes::new(self.contents()?.len())?;
        Ok(Self {
            core: self.core.clone(),
            key: self.key,
            desc: self.desc,
            update: self.update,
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

/// Select the native family once per logical resource. A storage ring never changes type.
enum Storage<B: NativeResources> {
    /// Linear bytes for shader and vertex input.
    Linear(VersionedStorage<BufferVersion<B>>),
    /// Formatted pixels or a read-only native image.
    Texture(VersionedStorage<TextureVersion<B>>),
}

/// One persistent driver-created resource with bounded reusable physical backing.
pub(crate) struct BufferObject<B: NativeResources> {
    /// Public authority ends with this object, not with retained snapshots.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// Immutable shape and creation/update policy.
    info: GpuBufferInfo,
    /// A weak transaction link blocks new uses until end, cancellation or drop.
    #[cfg(feature = "extended-rendering")]
    pub(super) mapping: Weak<mapping::Link>,
    /// Shared publication protocol for both resource families.
    storage: Storage<B>,
    /// Public resource admission is independent of each slot's retained byte receipt.
    _owner: ResourceCharge,
}

impl<B: NativeResources> BufferObject<B> {
    /// Creates all upload capacity and logical reservations before publishing an owner.
    pub(crate) fn create(
        domain: &Rc<ResourceGroup<B>>,
        key: ContentKey,
        desc: GpuBufferDesc,
        update: GpuBufferUpdate,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> Result<Self, NcStatus> {
        domain.ensure_open()?;
        let len = desc.byte_len()?;

        let owner = domain.account.resource()?;
        let initial = || -> Result<_, NcStatus> {
            let charge = Rc::new(domain.account.bytes(len)?);
            let mut data = UploadBytes::new(len)?;
            if let Some(source) = source {
                let actual = source.byte_count().into_result()?;
                domain.ensure_open()?;
                if actual != len as u64 {
                    return Err(NC_E_INVALID_ARG);
                }
                read_bytes(domain, source, len, |offset, chunk| {
                    data.bytes_mut()[offset..offset + chunk.len()].copy_from_slice(chunk)
                })?;
            }
            let bytes = if update == GpuBufferUpdate::Static {
                VersionBytes::Owned(data.bytes)
            } else {
                VersionBytes::Upload(data)
            };
            Ok((bytes, charge))
        };
        let storage = match desc.texture_info() {
            Some(info) => Storage::Texture(VersionedStorage::new(
                update,
                len,
                || {
                    let (bytes, charge) = initial()?;
                    Ok(TextureVersion {
                        core: domain.target.core.clone(),
                        key,
                        desc: info,
                        contents: TextureContents::Pixels(bytes),
                        native: NativeSlot::default(),
                        charge,
                        dirty: Cell::new(false),
                        update,
                    })
                },
                &domain.account,
            )?),
            None => {
                let role = match desc {
                    GpuBufferDesc::Vertex { .. } => LinearRole::Vertex,
                    GpuBufferDesc::Uniform { .. } => LinearRole::Uniform,
                    _ => return Err(NC_E_INVALID_ARG),
                };
                Storage::Linear(VersionedStorage::new(
                    update,
                    len,
                    || {
                        let (bytes, charge) = initial()?;
                        Ok(BufferVersion::linear(domain, key, role, update, bytes, charge))
                    },
                    &domain.account,
                )?)
            }
        };
        Ok(Self {
            domain: domain.clone(),
            info: GpuBufferInfo { desc, update },
            storage,
            #[cfg(feature = "extended-rendering")]
            mapping: Weak::new(),
            _owner: owner,
        })
    }
    /// Imports an immutable actual image into the same public buffer registry.
    pub(super) fn imported(domain: Rc<ResourceGroup<B>>, value: Rc<TextureVersion<B>>, owner: ResourceCharge) -> Self {
        let desc = GpuBufferDesc::Texture {
            size: value.desc.size,
            format: value.desc.format,
            mip_count: value.desc.mip_count,
        };
        Self {
            domain,
            info: GpuBufferInfo { desc, update: GpuBufferUpdate::Static },
            storage: Storage::Texture(VersionedStorage::immutable(value)),
            #[cfg(feature = "extended-rendering")]
            mapping: Weak::new(),
            _owner: owner,
        }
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

    /// Commit the mapped interval and any whole-buffer invalidation as one revision.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn commit_map(&mut self, info: GpuMapInfo, edited: bool, data: &[u8]) -> Result<(), NcStatus> {
        let range = self.range(info.offset, data.len())?;
        let Storage::Linear(storage) = &mut self.storage else {
            return Err(NC_E_INVALID_ARG);
        };
        storage.patch_with(&self.domain.account, edited, |bytes| {
            if info.invalidate == GpuInvalidate::Buffer {
                bytes.fill(0);
            }
            bytes[range].copy_from_slice(data);
        })
    }
    /// Captures only published linear storage; image roles reject.
    pub(crate) fn linear(&self) -> Result<&Rc<BufferVersion<B>>, NcStatus> {
        self.domain.ensure_open()?;
        self.ensure_unmapped()?;
        self.linear_slot()
    }
    /// Tests can inspect the committed bytes after revocation without
    /// reopening the public read path or keeping the slot busy.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn committed_bytes(&self) -> Vec<u8> {
        self.linear_slot().unwrap().bytes().as_slice().to_vec()
    }
    /// Inspect the active slot. Callers must check the group before capture.
    fn linear_slot(&self) -> Result<&Rc<BufferVersion<B>>, NcStatus> {
        match &self.storage {
            Storage::Linear(value) => Ok(value.capture()),
            Storage::Texture(_) => Err(NC_E_INVALID_ARG),
        }
    }
    /// Captures only published sampled pixels; linear roles reject.
    pub(crate) fn texture(&self) -> Result<&Rc<TextureVersion<B>>, NcStatus> {
        self.domain.ensure_open()?;
        match &self.storage {
            Storage::Texture(value) => Ok(value.capture()),
            Storage::Linear(_) => Err(NC_E_INVALID_ARG),
        }
    }
    /// Checks the complete byte interval before mutation or output publication.
    fn range(&self, offset: u64, len: usize) -> Result<std::ops::Range<usize>, NcStatus> {
        let first = usize::try_from(offset).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let capacity = self.info.desc.byte_len()?;
        let end = first.checked_add(len).filter(|end| *end <= capacity).ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(first..end)
    }

    /// Logical shape and write policy, validated at creation.
    pub(crate) fn info(&self) -> GpuBufferInfo {
        self.info
    }

    /// Write only an idle CPU version. The next native use refreshes it.
    pub(crate) fn write_bytes(&mut self, offset: u64, data: &[u8]) -> Result<(), NcStatus> {
        if self.info.update == GpuBufferUpdate::Static || !self.domain.permissions.write_resources {
            return Err(RENDER_E_PERMISSION);
        }
        let range = self.range(offset, data.len())?;
        if data.is_empty() {
            return Ok(());
        }
        let patch = |bytes: &mut [u8]| bytes[range].copy_from_slice(data);
        match &mut self.storage {
            Storage::Linear(storage) => storage.patch(&self.domain.account, patch)?,
            Storage::Texture(storage) => storage.patch(&self.domain.account, patch)?,
        }
        #[cfg(any(test, feature = "test-support"))]
        if matches!(self.info.desc, GpuBufferDesc::Uniform { .. }) {
            crate::gpu::testing::uniform_uploaded(data.len());
        }
        Ok(())
    }
    /// Copy CPU bytes synchronously with all validation before the first output write.
    pub(crate) fn read_bytes(&self, mut output: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let range = self.range(output.offset(), output.capacity())?;
        let bytes = match &self.storage {
            Storage::Linear(storage) => storage.capture().contents()?,
            Storage::Texture(storage) => storage.capture().contents()?,
        };
        output.extend_from_slice(&bytes[range])
    }
}

#[cfg(test)]
mod tests;
