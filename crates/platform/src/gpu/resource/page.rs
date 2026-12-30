//! A draw captures the version immediately. First use publishes its prefix
//! without copying. Only the owning upload page or private mesh can append.
use super::*;
use buffer::LinearStorage;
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

impl<B: NativeResources> LinearStorage<B> {
    /// Reuse the allocation in an unpublished or idle slot. Native capacity
    /// was reserved before opening, even for an empty public upload.
    pub(super) fn open(&mut self, slot: usize, prefix: usize) {
        let version = Rc::get_mut(&mut self.slots[slot]).expect("exclusive slot");
        let mut bytes = match std::mem::replace(&mut version.bytes, VersionBytes::Page(Default::default())) {
            VersionBytes::Upload(bytes) => bytes,
            VersionBytes::Page(sealed) => sealed.into_inner().expect("idle page is sealed"),
            VersionBytes::Owned(_) => unreachable!("immutable data"),
        };
        bytes.bytes.truncate(prefix);
        *version.upload.get_mut() = UploadState::Open(bytes);
        self.current = slot;
    }
}

impl<B: NativeResources> BufferVersion<B> {
    /// No allocation, lookup or writer pin. An open prefix belongs to this
    /// generation until it moves to the publication cell.
    pub(super) fn is_open(&self) -> bool {
        matches!(&self.bytes, VersionBytes::Page(sealed) if sealed.get().is_none())
    }

    /// Restrict the writer guard to the checked append itself.
    pub(super) fn active(&self) -> Option<std::cell::RefMut<'_, Vec<u8>>> {
        std::cell::RefMut::filter_map(self.upload.borrow_mut(), |state| match state {
            UploadState::Open(data) => Some(&mut data.bytes),
            _ => None,
        })
        .ok()
    }

    /// Local reads of an initialized prefix cannot keep a borrowed slice.
    pub(super) fn with_prefix<R>(&self, read: impl FnOnce(&[u8]) -> R) -> R {
        match &*self.upload.borrow() {
            UploadState::Open(bytes) => read(bytes.bytes()),
            _ => read(self.bytes.as_slice()),
        }
    }

    /// First consumption moves the allocation once. Later consumers use
    /// immutable native bytes without borrowing the open state.
    pub(crate) fn seal(&self) {
        let VersionBytes::Page(sealed) = &self.bytes else { return };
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

impl<B: NativeResources> Drop for Page<B> {
    fn drop(&mut self) {
        self.version.seal();
    }
}

impl<B: NativeResources> Page<B> {
    /// Validate the entire append before modifying bytes, including any gap.
    pub(crate) fn append(&mut self, data: &[u8]) -> Result<GpuBufferRange, NcStatus> {
        if self.desc.memory != GpuMemory::Upload {
            return Err(RENDER_E_PERMISSION);
        }
        if data.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        let mut bytes = self.version.active().ok_or(RENDER_E_STATE)?;
        let uniform = self.desc.usage.contains(GpuBufferUsage::UNIFORM);
        let offset = bytes
            .len()
            .checked_next_multiple_of(if uniform { crate::gpu::UNIFORM_ALIGNMENT as usize } else { 4 })
            .ok_or(NC_E_OUT_OF_RANGE)?;
        if offset.checked_add(data.len()).is_none_or(|n| n > self.desc.byte_len as usize) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        bytes.resize(offset, 0);
        bytes.extend_from_slice(data);
        drop(bytes);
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
    pub(crate) fn info(&self) -> GpuPageInfo {
        GpuPageInfo {
            capacity: self.desc.byte_len,
            initialized: self.version.with_prefix(<[u8]>::len) as u64,
            usage: self.desc.usage,
            memory: self.desc.memory,
            sealed: !self.version.is_open(),
        }
    }
    /// Synchronous reads are limited to CPU-authored pages. GPU results use receipts.
    pub(crate) fn read(&self, range: GpuBufferRange, mut output: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        if self.desc.memory != GpuMemory::Upload && self.version.reusable() {
            return Err(RENDER_E_PERMISSION);
        }
        if range.byte_len == 0 || output.offset() != 0 || output.capacity() as u64 != range.byte_len {
            return Err(NC_E_INVALID_ARG);
        }
        // NcOutputWriter<u8> copies directly into local output storage.
        self.version.with_prefix(|bytes| {
            let end = range
                .offset
                .checked_add(range.byte_len)
                .filter(|n| *n <= bytes.len() as u64)
                .ok_or(NC_E_OUT_OF_RANGE)?;
            output.extend_from_slice(&bytes[range.offset as usize..end as usize])
        })
    }
    /// Give existing validators the actual readable byte count.
    pub(crate) fn initialized(&self) -> Result<GpuBufferDesc, NcStatus> {
        self.version.ready()?;
        Ok(GpuBufferDesc {
            byte_len: self.version.with_prefix(<[u8]>::len) as u64,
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
        if self.has_resource_releases() {
            self.drain_releases()
        }
        let buffer = self.buffers.get_mut(handle)?;
        let desc = buffer.info();
        if upload != (desc.memory == GpuMemory::Upload) {
            return Err(RENDER_E_PERMISSION);
        }
        let owner = account.resource()?;
        let pending = self.pages.prepare(|_handle| ComBox::try_new(PageHandle { identity, _handle }))?;
        if upload {
            let storage = &mut buffer.storage;
            let slot = storage.fresh(false)?;
            storage.open(slot, 0);
        }
        let value = Page {
            version: buffer.storage.capture().clone(),
            desc,
            _owner: owner,
        };
        Ok(self.pages.commit(pending, value))
    }
}
