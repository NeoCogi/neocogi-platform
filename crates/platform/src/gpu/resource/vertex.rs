//! Vertex buffers have two lifetimes. A public handle permits transfers, while
//! a private identity keeps all slots available without pinning a specific version.
use super::*;

/// Clones share only the storage generation. The public registration is distinct.
#[derive(Clone)]
pub(crate) struct VertexBuffer(Rc<Registration>);

/// Non-vertex resources still use a single lookup and expire with their handle.
pub(crate) enum BufferEntry<B: NativeResources> {
    /// Shared logical storage, without a strong or weak reference to an upload slot.
    Vertex(VertexBuffer),
    /// Linear storage without vertex access owned directly by its registration.
    Other(BufferObject<B>),
}

impl<B: NativeResources> Table<VertexBuffer, BufferObject<B>> {
    /// The table's weak marker reserves the address until collection. The integer
    /// serves only as a lookup key and never crosses the public interface.
    pub(super) fn storage(&self, vertex: &VertexBuffer) -> Result<&BufferObject<B>, NcStatus> {
        let ptr = Rc::as_ptr(&vertex.0);
        self.entries
            .get(&(ptr as usize))
            .filter(|(m, _)| m.as_ptr() == ptr)
            .map(|(_, v)| v)
            .ok_or(RENDER_E_OWNER)
    }

    /// Geometry may freeze a revision after the public handle expires.
    /// Editing still requires an authenticated public registration.
    pub(super) fn storage_mut(&mut self, vertex: &VertexBuffer) -> Result<&mut BufferObject<B>, NcStatus> {
        let ptr = Rc::as_ptr(&vertex.0);
        self.entries
            .get_mut(&(ptr as usize))
            .filter(|(m, _)| m.as_ptr() == ptr)
            .map(|(_, v)| v)
            .ok_or(RENDER_E_OWNER)
    }
}

impl<B: NativeResources> Table<IGpuBufferAbi, BufferEntry<B>> {
    /// Authenticate the public binding before allowing a new immutable capture.
    /// Split table borrows let a geometry stay borrowed during instance capture.
    pub(crate) fn resolve_storage_mut<'a>(
        &'a mut self,
        vertices: &'a mut Table<VertexBuffer, BufferObject<B>>,
        binding: &Binding<IGpuBufferAbi>,
    ) -> Result<&'a mut BufferObject<B>, NcStatus> {
        let buffer = match self.resolve_mut(binding)? {
            BufferEntry::Vertex(vertex) => vertices.storage_mut(vertex)?,
            BufferEntry::Other(buffer) => buffer,
        };
        buffer.ensure_unmapped()?;
        Ok(buffer)
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Reserve both tables and construct the exclusive owner before installing
    /// either entry. Errors release the complete candidate and its receipts.
    pub(crate) fn register_buffer(&mut self, identity: DriverIdentity, value: BufferObject<B>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        self.collect_buffers();
        value.domain.ensure_open()?;
        let lifetime = self.buffers.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IGpuBufferAbi> = ComBox::try_new(BufferHandle { identity, _lifetime: lifetime })?;
        self.buffers.reserve()?;
        let entry = if value.info().usage.contains(GpuBufferUsage::VERTEX) {
            self.vertices.reserve()?;
            let vertex = self.vertices.registration();
            self.vertices.install(Rc::as_ptr(&vertex) as usize, Rc::downgrade(&vertex), value);
            BufferEntry::Vertex(VertexBuffer(vertex))
        } else {
            BufferEntry::Other(value)
        };
        self.buffers.install(handle.as_com_ref().as_raw().object as usize, marker, entry);
        Ok(handle)
    }

    /// Read storage only after resolving an original handle or its exact weak generation.
    pub(super) fn storage<'a>(&'a self, entry: &'a BufferEntry<B>) -> Result<&'a BufferObject<B>, NcStatus> {
        let storage = match entry {
            BufferEntry::Vertex(vertex) => self.vertices.storage(vertex),
            BufferEntry::Other(buffer) => Ok(buffer),
        }?;
        storage.ensure_unmapped()?;
        Ok(storage)
    }

    /// Resolve a direct input without calling any methods on it.
    pub(crate) fn buffer(&self, handle: ComRef<'_, IGpuBufferAbi>) -> Result<&BufferObject<B>, NcStatus> {
        self.storage(self.buffers.get(handle)?)
    }

    /// Resolve the weak generation even if another owner still retains the bytes.
    pub(crate) fn resolve_buffer(&self, key: &Binding<IGpuBufferAbi>) -> Result<&BufferObject<B>, NcStatus> {
        self.storage(self.buffers.resolve(key)?)
    }

    /// Uploads require both exclusive device access and a checked public handle.
    pub(crate) fn buffer_mut(&mut self, handle: ComRef<'_, IGpuBufferAbi>) -> Result<&mut BufferObject<B>, NcStatus> {
        let storage = match self.buffers.get_mut(handle)? {
            BufferEntry::Vertex(vertex) => self.vertices.storage_mut(vertex),
            BufferEntry::Other(buffer) => Ok(buffer),
        }?;
        storage.ensure_unmapped()?;
        Ok(storage)
    }
}
