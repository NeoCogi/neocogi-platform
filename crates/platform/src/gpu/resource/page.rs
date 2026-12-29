//! Append-only pages. The writer owns the allocation while open. Draws may
//! retain its identity immediately but the driver sees bytes only after seal.
use super::*;
use buffer::{LinearStorage, UploadBytes};
use neocogi_com_sdk::NcOutputWriter;

/// A registered page pins exactly one epoch, independently of the parent handle.
pub(crate) struct Page<B: NativeResources> {
    /// Stable even after another destination version is published.
    pub(crate) version: Rc<BufferVersion<B>>,
    /// Capacity and allowed operations, inherited at registration.
    pub(crate) desc: GpuBufferDesc,
    /// Repeated snapshots count separately against the resource limit.
    _owner: ResourceCharge,
}

/// Sole owner of open bytes. One-way transfer to a captured version on seal
/// requires a OnceCell because an earlier draw may already reference that version.
struct Writer<B: NativeResources> {
    /// References the same epoch as every recorded draw.
    version: Rc<BufferVersion<B>>,
    /// Length is the initialized prefix. Capacity was reserved at creation.
    bytes: UploadBytes,
}
/// Empty in workloads with immutable resources only.
pub(crate) struct Writers<B: NativeResources>(HashMap<ContentKey, Writer<B>>);
impl<B: NativeResources> Writers<B> {
    /// No heap storage until the first open.
    pub(super) fn new() -> Self {
        Self(HashMap::new())
    }
    /// Reserve before modifying a slot or registering an index owner.
    pub(super) fn reserve(&mut self) -> Result<(), NcStatus> {
        self.0.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)
    }
    /// Move an idle allocation into the writer. The initial private index set
    /// may already occupy a prefix. Public acquisitions always start empty.
    pub(super) fn open(&mut self, storage: &mut LinearStorage<B>, slot: usize, prefix: usize) {
        let version = &mut storage.slots[slot];
        let value = Rc::get_mut(version).expect("unpublished or idle");
        let mut bytes = match std::mem::replace(&mut value.bytes, VersionBytes::Page(Default::default())) {
            VersionBytes::Upload(bytes) => bytes,
            VersionBytes::Page(cell) => cell.into_inner().expect("idle pages are sealed"),
            VersionBytes::Owned(_) => unreachable!("immutable data"),
        };
        bytes.bytes.truncate(prefix);
        let previous = self.0.insert(value.key, Writer { version: version.clone(), bytes });
        debug_assert!(previous.is_none());
        storage.current = slot;
    }
    /// Immutable CPU access includes appends made after the preceding draw.
    pub(crate) fn bytes<'a>(&'a self, version: &'a BufferVersion<B>) -> &'a [u8] {
        self.0.get(&version.key).map_or_else(|| version.bytes.as_slice(), |w| w.bytes.bytes())
    }
    /// One initialized interval, with all earlier intervals frozen in place.
    pub(super) fn active(&mut self, key: ContentKey) -> Option<&mut Vec<u8>> {
        self.0.get_mut(&key).map(|w| &mut w.bytes.bytes)
    }
    /// The submission path can skip immutable command traversal.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// No allocation or copy. Duplicate seals and immutable snapshots are inert.
    pub(crate) fn seal(&mut self, key: ContentKey) {
        let Some(Writer { version, bytes }) = self.0.remove(&key) else { return };
        let VersionBytes::Page(cell) = &version.bytes else {
            unreachable!("open slot")
        };
        let len = bytes.bytes.len();
        assert!(cell.set(bytes).is_ok(), "a page can be sealed only once");
        version.dirty.set((len != 0).then_some((0, len)));
    }
    /// Validate the entire append before modifying bytes, including any gap.
    pub(crate) fn append(&mut self, page: &Page<B>, data: &[u8]) -> Result<GpuBufferRange, NcStatus> {
        if page.desc.memory != GpuMemory::Upload {
            return Err(RENDER_E_PERMISSION);
        }
        if data.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        let bytes = self.active(page.version.key).ok_or(RENDER_E_STATE)?;
        let uniform = page.desc.usage.contains(GpuBufferUsage::UNIFORM);
        let offset = bytes
            .len()
            .checked_next_multiple_of(if uniform { crate::gpu::UNIFORM_ALIGNMENT as usize } else { 4 })
            .ok_or(NC_E_OUT_OF_RANGE)?;
        if offset.checked_add(data.len()).is_none_or(|n| n > page.desc.byte_len as usize) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        bytes.resize(offset, 0);
        bytes.extend_from_slice(data);
        #[cfg(any(test, feature = "test-support"))]
        if uniform {
            crate::gpu::testing::uniform_uploaded(data.len());
        }
        Ok(GpuBufferRange {
            offset: offset as u64,
            byte_len: data.len() as u64,
        })
    }
    /// Capacity is never a substitute for the initialized prefix in span checks.
    pub(crate) fn info(&self, page: &Page<B>) -> GpuPageInfo {
        GpuPageInfo {
            capacity: page.desc.byte_len,
            initialized: self.bytes(&page.version).len() as u64,
            usage: page.desc.usage,
            memory: page.desc.memory,
            sealed: !self.0.contains_key(&page.version.key),
        }
    }
    /// Synchronous reads are limited to CPU-authored pages. GPU results use receipts.
    pub(crate) fn read(&self, page: &Page<B>, range: GpuBufferRange, mut output: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        if page.desc.memory != GpuMemory::Upload && page.version.reusable() {
            return Err(RENDER_E_PERMISSION);
        }
        if range.byte_len == 0 || output.offset() != 0 || output.capacity() as u64 != range.byte_len {
            return Err(NC_E_INVALID_ARG);
        }
        let bytes = self.bytes(&page.version);
        let end = range
            .offset
            .checked_add(range.byte_len)
            .filter(|n| *n <= bytes.len() as u64)
            .ok_or(NC_E_OUT_OF_RANGE)?;
        output.extend_from_slice(&bytes[range.offset as usize..end as usize])
    }
}
impl<B: NativeResources> Page<B> {
    /// Give existing validators the actual readable byte count.
    pub(crate) fn initialized(&self, writers: &Writers<B>) -> Result<GpuBufferDesc, NcStatus> {
        self.version.ready()?;
        Ok(GpuBufferDesc {
            byte_len: writers.bytes(&self.version).len() as u64,
            ..self.desc
        })
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Authenticate a live allocation without consulting the caller.
    pub(crate) fn buffer(&self, handle: ComRef<'_, IGpuBufferAbi>) -> Result<&BufferObject<B>, NcStatus> {
        self.buffers.get(handle)
    }
    /// Ordered transfers can replace the selected destination.
    pub(crate) fn buffer_mut(&mut self, handle: ComRef<'_, IGpuBufferAbi>) -> Result<&mut BufferObject<B>, NcStatus> {
        self.buffers.get_mut(handle)
    }
    /// Reserve every fallible registration before rotating the selected epoch.
    pub(crate) fn register_page(
        &mut self,
        identity: DriverIdentity,
        account: &Rc<Account>,
        handle: ComRef<'_, IGpuBufferAbi>,
        upload: bool,
    ) -> Result<ComBox<IGpuBufferPageAbi>, NcStatus> {
        if self.has_dropped_resources() {
            self.remove_dropped_handles()
        }
        let buffer = self.buffers.get_mut(handle)?;
        let desc = buffer.info();
        if upload != (desc.memory == GpuMemory::Upload) {
            return Err(RENDER_E_PERMISSION);
        }
        let owner = account.resource()?;
        self.pages.reserve()?;
        let lifetime = self.pages.registration();
        let marker = Rc::downgrade(&lifetime);
        let page: ComBox<IGpuBufferPageAbi> = ComBox::try_new(PageHandle { identity, _lifetime: lifetime })?;
        if upload {
            self.writers.reserve()?;
            let storage = &mut buffer.storage;
            let (slot, old) = storage.fresh(false)?;
            fetch::discard(&mut self.converted, old);
            self.writers.open(storage, slot, 0);
        }
        let value = Page {
            version: buffer.storage.capture().clone(),
            desc,
            _owner: owner,
        };
        self.pages.install(page.as_com_ref().as_raw().object as usize, marker, value);
        Ok(page)
    }
}
