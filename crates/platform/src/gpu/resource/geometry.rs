//! Complete mesh input. Only creation and typed updates inspect index values.
//! A recording references immutable slot versions, so geometry never needs a pipeline.
use super::*;
use crate::gpu::command::{DrawRange, IndexBinding, IndexFormat, VertexBinding};
use buffer::LinearStorage;
use page::Writers;

mod assembly;
pub(crate) use assembly::{list as primitive_list, Ramp};

/// Accept only recognized modes, even when called by an in-process producer.
pub(crate) fn validate_primitive(primitive: GpuPrimitiveState) -> Result<(), NcStatus> {
    if primitive.topology.0 > GpuPrimitiveTopology::TriangleFan.0 {
        return Err(neocogi_com_sdk::NC_E_INVALID_TAG);
    }

    Ok(())
}

/// One entry per physical slot. Borrowed only during construction.
pub(crate) type VertexBuffers<'a> = [Option<ComRef<'a, IGpuBufferPageAbi>>; 16];

/// Parallel arrays from the ABI, indexed by the same physical slot.
pub(crate) struct VertexInputs<'a> {
    /// Borrowed public registrations. Holes have no corresponding span.
    pub(crate) buffers: VertexBuffers<'a>,
    /// Offset, stride and capacity checked before the geometry retains storage.
    pub(crate) spans: [GpuVertexStreamInfo; 16],
}

/// A logical vertex stream, independent of the current upload version.
struct Stream<B: NativeResources> {
    /// Keeps the device's storage entry alive after public release.
    buffer: Rc<BufferVersion<B>>,
    /// Complete, independently validated interval of records.
    span: GpuVertexStreamInfo,
}

/// A ready mesh. Only the private index contents may change after construction.
pub(crate) struct Geometry<B: NativeResources> {
    /// Logical order independent of physical assembly.
    pub(crate) primitive: GpuPrimitiveState,
    /// Physical slots are stable across all compatible pipelines.
    streams: [Option<Stream<B>>; 16],
    /// Exclusive upper bound. Vertex-ID shaders can omit all streams.
    capacity: Option<u32>,
    /// Caller order defines stable range numbers for this handle.
    ranges: Vec<GpuDrawRange>,
    /// Sole writer for this geometry's optional connectivity.
    indices: Option<IndexBuffer<B>>,
    /// One public resource, including any private index data.
    _owner: ResourceCharge,
    /// Fixed slot table and range allocation, independent of captured version charges.
    _metadata: ByteCharge,
}

impl<B: NativeResources> Geometry<B> {
    /// Validate every source before registering anything. All candidate charges
    /// unwind together if a range, index, allocation or registration fails.
    pub(crate) fn new(
        resources: &mut ResourceManager<B>,
        core: &Rc<B::Core>,
        creation: &mut Creation<'_>,
        primitive: GpuPrimitiveState,
        inputs: VertexInputs<'_>,
        ranges: &[GpuDrawRange],
        data: Option<(u32, IndexData<'_>)>,
    ) -> Result<Self, NcStatus> {
        if primitive.restart && data.is_none() {
            return Err(NC_E_INVALID_ARG);
        }
        validate_primitive(primitive)?;
        if ranges.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        let range_bytes = std::mem::size_of_val(ranges);
        if range_bytes > MAX_BUFFER_BYTES {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let mut streams = [const { None }; 16];
        let mut capacity: Option<u32> = None;
        for (slot, (input, span)) in inputs.buffers.into_iter().zip(inputs.spans).enumerate() {
            let Some(input) = input else {
                if span.offset != 0 || span.stride != 0 || span.element_count != 0 {
                    return Err(NC_E_INVALID_ARG);
                }
                continue;
            };
            let page = resources.pages.get(input)?;
            crate::gpu::vertex::validate_span(span, page.initialized(&resources.writers)?)?;
            let buffer = &page.version;
            capacity = Some(capacity.map_or(span.element_count, |n| n.min(span.element_count)));
            streams[slot] = Some(Stream { buffer: buffer.clone(), span });
        }
        let owner = creation.account.resource()?;
        let metadata = creation.metadata(range_bytes + std::mem::size_of_val(&streams), 0)?;
        let limit = match &data {
            Some((_, input)) => input.capacity()?,
            None => capacity.unwrap_or(i32::MAX as u32),
        };
        for range in ranges {
            if range.first.checked_add(range.count).is_none_or(|end| end > limit) {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        let mut saved = Vec::new();
        saved.try_reserve_exact(ranges.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let indices = if primitive.restart
            || primitive_list(primitive.topology) != primitive.topology
            || (B::first_provoking(core) && primitive.topology == GpuPrimitiveTopology::Triangles)
        {
            Some(assembly::build(core, creation, resources.content_key()?, primitive, ranges, capacity, data)?)
        } else {
            data.map(|(update, input)| IndexBuffer::new(core, creation, resources.content_key()?, update, capacity, input))
                .transpose()?
        };
        saved.extend_from_slice(ranges);
        Ok(Self {
            primitive,
            streams,
            capacity,
            ranges: saved,
            indices,
            _owner: owner,
            _metadata: metadata,
        })
    }

    /// Private indices use the actual compiled width and length. Shared
    /// vertex streams already own storage and must never be allocated again.
    pub(crate) fn index_slots(&self) -> &[Rc<BufferVersion<B>>] {
        self.indices.as_ref().map_or(&[], |indices| &indices.storage.slots)
    }

    /// Remove any orphan writer when the geometry is collected.
    pub(super) fn index_version(&self) -> Option<&Rc<BufferVersion<B>>> {
        self.indices.as_ref().map(|i| i.storage.capture())
    }

    /// Dropping a geometry can orphan a conversion recorded after the parent buffer died.
    pub(super) fn source_keys(&self) -> impl Iterator<Item = ContentKey> + '_ {
        self.streams.iter().flatten().map(|stream| stream.buffer.key)
    }

    /// Retargeting preserves every vertex bound proved at creation.
    /// Return the replaced revision so the device can invalidate derived data.
    pub(crate) fn set_stream(&mut self, slot: u32, page: &Page<B>, writers: &Writers<B>, span: GpuVertexStreamInfo) -> Result<ContentKey, NcStatus> {
        let old = self.stream(slot)?;
        if old.stride != span.stride || old.element_count != span.element_count {
            return Err(NC_E_INVALID_ARG);
        }
        crate::gpu::vertex::validate_span(span, page.initialized(writers)?)?;
        let previous = self.streams[slot as usize]
            .replace(Stream { buffer: page.version.clone(), span })
            .expect("validated source slot");
        Ok(previous.buffer.key)
    }

    /// Validate one complete set before touching the selected page or range table.
    pub(crate) fn append_indices(&mut self, writers: &mut Writers<B>, first: u64, data: IndexData<'_>) -> Result<(), NcStatus> {
        let indices = self.indices.as_mut().ok_or(RENDER_E_STATE)?;
        if data.format() != indices.source.ok_or(RENDER_E_STATE)? || first != 0 || data.len() != indices.capacity as usize {
            return Err(NC_E_INVALID_ARG);
        }
        if indices.sets_per_page == 0 {
            return Err(RENDER_E_PERMISSION);
        }
        data.validate_with_marker(self.capacity, indices.expanded.as_ref().and_then(|e| e.marker))?;
        indices.append(writers, data, &self.ranges)
    }

    /// Describe only declared input, irrespective of the native index width.
    pub(crate) fn info(&self) -> GpuGeometryInfo {
        let mut stream_mask = 0;
        for (slot, stream) in self.streams.iter().enumerate() {
            if stream.is_some() {
                stream_mask |= 1 << slot;
            }
        }
        GpuGeometryInfo {
            primitive: self.primitive,
            stream_mask,
            range_count: self.ranges.len() as u32,
            vertex_capacity: self.capacity.into(),
            indices: self
                .indices
                .as_ref()
                .and_then(|b| {
                    b.source.map(|format| GpuIndexInfo {
                        format,
                        sets_per_page: b.sets_per_page,
                        element_count: b.capacity,
                    })
                })
                .into(),
        }
    }

    /// A hole is not a binding. Keep it distinct from a slot beyond the table.
    pub(crate) fn stream(&self, slot: u32) -> Result<GpuVertexStreamInfo, NcStatus> {
        self.streams
            .get(slot as usize)
            .ok_or(NC_E_OUT_OF_RANGE)?
            .as_ref()
            .map(|s| s.span)
            .ok_or(NC_E_INVALID_ARG)
    }

    /// Original source units are stable across all index patches.
    pub(crate) fn range(&self, ordinal: u32) -> Result<GpuDrawRange, NcStatus> {
        self.ranges.get(ordinal as usize).copied().ok_or(NC_E_OUT_OF_RANGE)
    }

    /// Admission charges only a count from the immutable range table.
    pub(crate) fn count(&self, ordinal: u32) -> Result<u32, NcStatus> {
        Ok(self.range(ordinal)?.count)
    }

    /// Select this geometry's own range and index slot after storage selection.
    pub(crate) fn capture(&self, ordinal: u32, instances: u32) -> Result<(DrawRange, Option<IndexBinding<B>>), NcStatus> {
        let GpuDrawRange { first, count } = self.range(ordinal)?;
        Ok(match &self.indices {
            Some(indices) => {
                if let Some(expanded) = &indices.expanded {
                    let GpuDrawRange { first, count } = expanded.ranges[ordinal as usize];
                    return Ok((
                        DrawRange::Indices {
                            first: first + indices.base,
                            count,
                            instances,
                        },
                        Some(indices.capture()),
                    ));
                }
                (
                    DrawRange::Indices {
                        first: first + indices.base,
                        count,
                        instances,
                    },
                    Some(indices.capture()),
                )
            }
            None => (DrawRange::Vertices { first, count, instances }, None),
        })
    }

    /// Snapshot the selected index slot without keeping it busy across a test write.
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn audit_indices(&self, writers: &Writers<B>) -> (usize, Vec<u8>, bool) {
        let indices = self.indices.as_ref().unwrap();
        let buffer = indices.storage.capture();
        (Rc::as_ptr(buffer) as usize, writers.bytes(buffer).to_vec(), buffer.dirty.get().is_some())
    }

    /// Compare against the number of unique vertex slots visited by the pipeline.
    pub(crate) fn stream_count(&self) -> usize {
        self.streams.iter().flatten().count()
    }

    /// The stored record size and pipeline validation prove all attributes fit.
    pub(crate) fn vertex(&self, slot: u32, expected: u32, empty: bool) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let stream = self.streams[slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
        if stream.span.stride != expected {
            return Err(NC_E_INVALID_ARG);
        }
        if empty {
            return Ok(None);
        }
        Ok(Some(VertexBinding {
            source: None,
            slot,
            buffer: stream.buffer.clone(),
            offset: stream.span.offset,
            records: stream.span.element_count,
        }))
    }
}

/// Typed, call-scoped input. Dispatch once for each slice.
pub(crate) enum IndexData<'a> {
    /// Byte elements widen to at least sixteen bits for native binding.
    U8(&'a [u8]),
    /// Unsigned 16-bit element numbers.
    U16(&'a [u16]),
    /// Unsigned 32-bit element numbers.
    U32(&'a [u32]),
}

#[cfg(test)]
thread_local! {
    /// Per-test count of index checks, including the first invalid element.
    pub(crate) static VALIDATED: Cell<usize> = const { Cell::new(0) };
}

impl IndexData<'_> {
    /// Width is fixed by the creation method.
    fn format(&self) -> GpuIndexFormat {
        match self {
            Self::U8(_) => GpuIndexFormat::U8,
            Self::U16(_) => GpuIndexFormat::U16,
            Self::U32(_) => GpuIndexFormat::U32,
        }
    }
    /// Offsets and lengths count whole elements.
    fn len(&self) -> usize {
        match self {
            Self::U8(v) => v.len(),
            Self::U16(v) => v.len(),
            Self::U32(v) => v.len(),
        }
    }
    /// WebGL reserves 65535 even when the input has no restart markers. Pick
    /// a width that can also represent every legal future dynamic patch.
    fn physical(&self, fixed_restart: bool, capacity: Option<u32>) -> IndexFormat {
        match self {
            Self::U8(_) => IndexFormat::U16,
            Self::U16(_) if !fixed_restart || capacity.is_some_and(|n| n <= u16::MAX.into()) => IndexFormat::U16,
            _ => IndexFormat::U32,
        }
    }
    /// Cap logical bytes independently of physical alignment padding.
    fn capacity(&self) -> Result<u32, NcStatus> {
        if self.len() == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        if self.len()
            > MAX_BUFFER_BYTES
                / match self {
                    Self::U8(_) => 1,
                    Self::U16(_) => 2,
                    Self::U32(_) => 4,
                }
        {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(self.len() as u32)
    }
    /// Restart uses the exact source width, even when physical indices widen.
    fn maximum(&self) -> u32 {
        match self {
            Self::U8(_) => 255,
            Self::U16(_) => 65535,
            Self::U32(_) => u32::MAX,
        }
    }

    /// Check every supplied element, including gaps between named ranges.
    /// Vertex-ID draws still obey the portable 24-bit Vulkan index ceiling.
    fn validate(&self, capacity: Option<u32>) -> Result<(), NcStatus> {
        self.validate_with_marker(capacity, None)
    }
    /// Ignore only the explicitly enabled sentinel, including in unused gaps.
    fn validate_with_marker(&self, capacity: Option<u32>, marker: Option<u32>) -> Result<(), NcStatus> {
        let limit = capacity.unwrap_or(1 << 24).min(1 << 24);
        let check = |index: u32| {
            #[cfg(test)]
            VALIDATED.set(VALIDATED.get() + 1);
            if index >= limit && Some(index) != marker {
                Err(NC_E_OUT_OF_RANGE)
            } else {
                Ok(())
            }
        };
        match self {
            Self::U8(data) => data.iter().try_for_each(|&i| check(u32::from(i))),
            Self::U16(data) => data.iter().try_for_each(|&i| check(u32::from(i))),
            Self::U32(data) => data.iter().copied().try_for_each(check),
        }
    }
    /// The destination has already been checked and exclusively borrowed.
    fn copy_to(&self, format: IndexFormat, bytes: &mut [u8]) {
        match self {
            Self::U8(values) => {
                for (out, index) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(*values) {
                    *out = u16::from(*index).to_le_bytes();
                }
            }
            Self::U16(values) if format == IndexFormat::U32 => {
                for (out, index) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(*values) {
                    *out = u32::from(*index).to_le_bytes();
                }
            }
            Self::U16(values) => {
                for (out, index) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(*values) {
                    *out = index.to_le_bytes();
                }
            }
            Self::U32(values) => {
                for (out, index) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(*values) {
                    *out = index.to_le_bytes();
                }
            }
        }
    }
}

/// Owned by one geometry. No public byte upload or buffer registration exists.
struct IndexBuffer<B: NativeResources> {
    /// Absent for an internal ramp on nonindexed geometry.
    source: Option<GpuIndexFormat>,
    /// Only expanded geometry pays for an editable source and physical ranges.
    expanded: Option<assembly::Expansion>,
    /// Native binding width selected once.
    format: IndexFormat,
    /// Fixed element count, without native padding.
    capacity: u32,
    /// Zero denotes a single immutable set.
    sets_per_page: u32,
    /// Compiled byte capacity of one whole set, including alignment.
    stride: usize,
    /// Selected first physical index relative to the current page.
    base: u32,
    /// Draws pin their exact generation.
    storage: LinearStorage<B>,
}

impl<B: NativeResources> ResourceManager<B> {
    /// Complete all fallible registration before issuing an index upload.
    pub(crate) fn reserve_geometry_handle(&mut self, identity: DriverIdentity, value: &Geometry<B>) -> Result<PendingRegistration<IGpuGeometryAbi>, NcStatus> {
        self.collect_buffers();
        self.geometries.reserve()?;
        let lifetime = self.geometries.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IGpuGeometryAbi> = ComBox::try_new(GeometryHandle { identity, _lifetime: lifetime })?;
        if value.indices.as_ref().is_some_and(|i| i.sets_per_page > 1) {
            self.writers.reserve()?;
        }
        Ok(PendingRegistration { handle, marker })
    }
    /// Opening the private writer and publishing the handle are now infallible.
    pub(crate) fn register_geometry(&mut self, pending: PendingRegistration<IGpuGeometryAbi>, mut value: Geometry<B>) -> ComBox<IGpuGeometryAbi> {
        if let Some(index) = value.indices.as_mut().filter(|i| i.sets_per_page > 1) {
            self.writers.open(&mut index.storage, 0, index.stride);
        }
        pending.install(&mut self.geometries, value)
    }
}
impl<B: NativeResources> IndexBuffer<B> {
    /// Provision the worst case for every range, even when the initial set
    /// contains restart markers that reduce its emitted count.
    fn allocate(core: &Rc<B::Core>, creation: &mut Creation<'_>, key: ContentKey, sets: u32, len: usize) -> Result<(LinearStorage<B>, usize), NcStatus> {
        let stride = len.checked_next_multiple_of(4).ok_or(NC_E_OUT_OF_RANGE)?;
        let bytes = stride.checked_mul(sets.max(1) as usize).ok_or(NC_E_OUT_OF_RANGE)?;
        Ok((LinearStorage::new(core, creation, key, LinearRole::Index, bytes, sets != 0)?, stride))
    }
    /// A typed initial payload is mandatory.
    fn new(
        core: &Rc<B::Core>,
        creation: &mut Creation<'_>,
        key: ContentKey,
        sets_per_page: u32,
        vertices: Option<u32>,
        data: IndexData<'_>,
    ) -> Result<Self, NcStatus> {
        let capacity = data.capacity()?;
        let format = data.physical(cfg!(target_arch = "wasm32"), vertices);
        let len = (capacity as usize).checked_mul(format.width()).ok_or(NC_E_OUT_OF_RANGE)?;
        let (mut storage, stride) = Self::allocate(core, creation, key, sets_per_page, len)?;
        data.validate(vertices)?;
        data.copy_to(format, &mut storage.initial()[..len]);
        Ok(Self {
            source: Some(data.format()),
            expanded: None,
            format,
            capacity,
            sets_per_page,
            stride,
            base: 0,
            storage,
        })
    }
    /// Once a writable interval exists, lowering cannot fail. Earlier draws
    /// keep their own base and counts even when they share this page.
    fn append(&mut self, writers: &mut Writers<B>, data: IndexData<'_>, ranges: &[GpuDrawRange]) -> Result<(), NcStatus> {
        let old = self.storage.capture();
        if writers.active(old).is_none_or(|bytes| bytes.len() == self.storage.len) {
            writers.reserve()?;
            let old = old.clone();
            let (slot, _) = self.storage.fresh(true)?;
            writers.seal(&old);
            writers.open(&mut self.storage, slot, 0);
        }
        let bytes = writers.active(self.storage.capture()).expect("selected writer");
        let start = bytes.len();
        bytes.resize(start + self.stride, 0);
        self.base = (start / self.format.width()) as u32;
        if let Some(expansion) = &mut self.expanded {
            expansion.compile_set(ranges, &data, self.format, &mut bytes[start..]);
        } else {
            data.copy_to(self.format, &mut bytes[start..]);
        }
        if bytes.len() == self.storage.len {
            writers.seal(self.storage.capture());
        }
        Ok(())
    }
    /// Capture exactly the version visible at draw admission.
    fn capture(&self) -> IndexBinding<B> {
        IndexBinding {
            format: self.format,
            buffer: self.storage.capture().clone(),
        }
    }
}

#[cfg(test)]
mod tests;
