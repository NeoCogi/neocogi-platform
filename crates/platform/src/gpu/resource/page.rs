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

/// Open writers and a free list share a vector. Old pages keep a
/// sealed allocation, so a recycled position cannot refer to them.
enum Writer<B: NativeResources> {
    /// Reused before the vector is allowed to grow.
    Free(Option<usize>),
    /// Pins the generation while draws may still append to its prefix.
    Open {
        /// Immutable identity shared with all recorded ranges.
        version: Rc<BufferVersion<B>>,
        /// Fixed capacity allocated with the buffer.
        bytes: UploadBytes,
    },
}
/// Only the resource manager can mutate the open bytes. The single
/// publication cell lets earlier immutable draws observe the final prefix.
pub(crate) struct Writers<B: NativeResources> {
    /// One slot per simultaneously open page at the high water mark.
    slots: Vec<Writer<B>>,
    /// Head of the singly linked list of reusable positions.
    free: Option<usize>,
    /// Skip command traversal when all writers are closed.
    open: usize,
}
impl<B: NativeResources> Writers<B> {
    /// No allocation until the first open.
    pub(super) fn new() -> Self {
        Self { slots: Vec::new(), free: None, open: 0 }
    }
    /// Reserve before modifying a slot or registering an index owner.
    pub(super) fn reserve(&mut self) -> Result<(), NcStatus> {
        if self.free.is_none() {
            self.slots.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        }
        Ok(())
    }
    /// Move an idle allocation into its writer. A private index generation
    /// can have a complete first set. Public acquisitions start empty.
    pub(super) fn open(&mut self, storage: &mut LinearStorage<B>, slot: usize, prefix: usize) {
        let writer = self.free.unwrap_or(self.slots.len());
        let version = &mut storage.slots[slot];
        let value = Rc::get_mut(version).expect("unpublished or idle");
        let mut bytes = match std::mem::replace(&mut value.bytes, VersionBytes::Page { writer, sealed: Default::default() }) {
            VersionBytes::Upload(bytes) => bytes,
            VersionBytes::Page { sealed, .. } => sealed.into_inner().expect("idle pages are sealed"),
            VersionBytes::Owned(_) => unreachable!("immutable data"),
        };
        bytes.bytes.truncate(prefix);
        let item = Writer::Open { version: version.clone(), bytes };
        if let Some(index) = self.free {
            let Writer::Free(next) = std::mem::replace(&mut self.slots[index], item) else {
                unreachable!("vacant position")
            };
            self.free = next;
        } else {
            self.slots.push(item);
        }
        self.open += 1;
        storage.current = slot;
    }
    /// An occupied publication cell takes precedence over any later writer
    /// that reused the same index, including during replay.
    fn position(version: &BufferVersion<B>) -> Option<usize> {
        match &version.bytes {
            VersionBytes::Page { writer, sealed } if sealed.get().is_none() => Some(*writer),
            _ => None,
        }
    }
    /// CPU reads see the initialized prefix, including later appends.
    pub(crate) fn bytes<'a>(&'a self, version: &'a BufferVersion<B>) -> &'a [u8] {
        let Some(i) = Self::position(version) else { return version.bytes.as_slice() };
        let Writer::Open { bytes, .. } = &self.slots[i] else {
            unreachable!("open page")
        };
        bytes.bytes()
    }
    /// Expose the single writer only for an open generation.
    pub(super) fn active(&mut self, version: &BufferVersion<B>) -> Option<&mut Vec<u8>> {
        let Writer::Open { bytes, .. } = &mut self.slots[Self::position(version)?] else {
            unreachable!("open page")
        };
        Some(&mut bytes.bytes)
    }
    /// No work for immutable or sealed submissions.
    pub(crate) fn is_empty(&self) -> bool {
        self.open == 0
    }
    /// Move the allocation to the shared generation without copying.
    /// Duplicate seals are inert and cannot affect a reused position.
    pub(crate) fn seal(&mut self, value: &BufferVersion<B>) {
        let Some(i) = Self::position(value) else { return };
        let Writer::Open { version, bytes } = std::mem::replace(&mut self.slots[i], Writer::Free(self.free)) else {
            unreachable!("open page")
        };
        debug_assert!(std::ptr::eq(value, version.as_ref()));
        let VersionBytes::Page { sealed, .. } = &version.bytes else {
            unreachable!("open page")
        };
        let len = bytes.bytes.len();
        assert!(sealed.set(bytes).is_ok(), "one publication");
        version.dirty.set((len != 0).then_some((0, len)));
        self.free = Some(i);
        self.open -= 1;
    }
    /// Validate the entire append before modifying bytes, including any gap.
    pub(crate) fn append(&mut self, page: &Page<B>, data: &[u8]) -> Result<GpuBufferRange, NcStatus> {
        if page.desc.memory != GpuMemory::Upload {
            return Err(RENDER_E_PERMISSION);
        }
        if data.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        let bytes = self.active(&page.version).ok_or(RENDER_E_STATE)?;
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
            sealed: Self::position(&page.version).is_none(),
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
