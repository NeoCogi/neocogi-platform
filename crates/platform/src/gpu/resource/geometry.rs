//! Complete mesh input. Only creation and typed updates inspect index values.
//! A recording references immutable slot versions, so geometry never needs a pipeline.
use super::*;
use crate::gpu::command::{DrawRange, IndexBinding, IndexFormat, VertexBinding};
use buffer::UploadBytes;

#[cfg(feature = "extended-rendering")]
mod assembly;
#[cfg(feature = "extended-rendering")]
pub(crate) use assembly::{list as primitive_list, Ramp};

/// Accept only recognized modes, even when called by an in-process producer.
pub(crate) fn validate_primitive(primitive: GpuPrimitiveState) -> Result<(), NcStatus> {
    if primitive.topology.0 > GpuPrimitiveTopology::TriangleFan.0 {
        return Err(neocogi_com_sdk::NC_E_INVALID_TAG);
    }
    if !cfg!(feature = "extended-rendering") && (primitive.restart || primitive.topology != GpuPrimitiveTopology::Triangles) {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(())
}

/// One entry per physical slot. Borrowed only during construction.
pub(crate) type VertexInputs<'a> = [Option<ComRef<'a, IGpuBufferAbi>>; 16];

/// A logical vertex stream, independent of the current upload version.
struct Stream {
    /// Keeps the device's storage entry alive after public release.
    buffer: VertexBuffer,
    /// Complete, independently validated interval of records.
    span: GpuVertexStreamInfo,
}

/// A ready mesh. Only the private index contents may change after construction.
pub(crate) struct Geometry<B: NativeResources> {
    /// Resources and the recording view must belong to this group.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// Logical order independent of physical assembly.
    pub(crate) primitive: GpuPrimitiveState,
    /// Physical slots are stable across all compatible pipelines.
    streams: [Option<Stream>; 16],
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
        domain: Rc<ResourceGroup<B>>,
        primitive: GpuPrimitiveState,
        buffers: VertexInputs<'_>,
        spans: [GpuVertexStreamInfo; 16],
        ranges: &[GpuDrawRange],
        data: Option<(GpuBufferUpdate, IndexData<'_>)>,
    ) -> Result<Self, NcStatus> {
        domain.ensure_open()?;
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
        for (slot, input) in buffers.into_iter().enumerate() {
            let span = spans[slot];
            let Some(input) = input else {
                if span.offset != 0 || span.stride != 0 || span.element_count != 0 {
                    return Err(NC_E_INVALID_ARG);
                }
                continue;
            };
            let entry = resources.buffers.get(input)?;
            let object = resources.storage(entry)?;
            same_domain(&domain, &object.domain)?;
            let BufferEntry::Vertex(buffer) = entry else {
                return Err(NC_E_INVALID_ARG);
            };
            crate::gpu::vertex::validate_span(span, object.info())?;
            capacity = Some(capacity.map_or(span.element_count, |n| n.min(span.element_count)));
            streams[slot] = Some(Stream { buffer: buffer.clone(), span });
        }
        let owner = domain.account.resource()?;
        let metadata = domain.account.bytes(range_bytes + std::mem::size_of_val(&streams))?;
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
        let direct = |resources: &mut ResourceManager<B>, data: Option<(GpuBufferUpdate, IndexData<'_>)>| {
            data.map(|(update, input)| IndexBuffer::new(&domain, resources.content_key()?, update, capacity, input))
                .transpose()
        };
        #[cfg(feature = "extended-rendering")]
        let indices = if primitive.restart
            || primitive_list(primitive.topology) != primitive.topology
            || (B::first_provoking(&domain.target.core) && primitive.topology == GpuPrimitiveTopology::Triangles)
        {
            Some(assembly::build(&domain, resources.content_key()?, primitive, ranges, capacity, data)?)
        } else {
            direct(resources, data)?
        };
        #[cfg(not(feature = "extended-rendering"))]
        let indices = direct(resources, data)?;
        saved.extend_from_slice(ranges);
        Ok(Self {
            domain,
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
        self.indices.as_ref().map_or(&[], |indices| indices.storage.slots())
    }

    /// Reject untyped or incorrectly sized writes before selecting reusable storage.
    pub(crate) fn update_indices(&mut self, first: u64, data: IndexData<'_>) -> Result<(), NcStatus> {
        self.domain.ensure_open()?;
        let indices = self.indices.as_mut().ok_or(RENDER_E_STATE)?;
        if data.format() != indices.source.ok_or(RENDER_E_STATE)? {
            return Err(NC_E_INVALID_ARG);
        }
        if !self.domain.permissions.write_resources || indices.update == GpuBufferUpdate::Static {
            return Err(RENDER_E_PERMISSION);
        }
        indices.patch(&self.domain.account, first, self.capacity, data, &self.ranges)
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
                        update: b.update,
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
                #[cfg(feature = "extended-rendering")]
                if let Some(expanded) = &indices.expanded {
                    let GpuDrawRange { first, count } = expanded.ranges[ordinal as usize];
                    return Ok((DrawRange::Indices { first, count, instances }, Some(indices.capture())));
                }
                (DrawRange::Indices { first, count, instances }, Some(indices.capture()))
            }
            None => (DrawRange::Vertices { first, count, instances }, None),
        })
    }

    /// Snapshot the selected index slot without keeping it busy across a test write.
    #[cfg(test)]
    pub(crate) fn audit_indices(&self) -> (usize, Vec<u8>, bool) {
        let indices = self.indices.as_ref().unwrap();
        let buffer = indices.storage.capture();
        (Rc::as_ptr(buffer) as usize, buffer.bytes.as_slice().to_vec(), buffer.dirty.get().is_some())
    }

    /// Compare against the number of unique vertex slots visited by the pipeline.
    pub(crate) fn stream_count(&self) -> usize {
        self.streams.iter().flatten().count()
    }

    /// The stored record size and pipeline validation prove all attributes fit.
    pub(crate) fn vertex(
        &self,
        vertices: &mut Table<VertexBuffer, BufferObject<B>>,
        slot: u32,
        expected: u32,
        empty: bool,
    ) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let stream = self.streams[slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
        let object = vertices.storage_mut(&stream.buffer)?;
        if stream.span.stride != expected {
            return Err(NC_E_INVALID_ARG);
        }
        object.ensure_unmapped()?;
        if empty {
            return Ok(None);
        }
        Ok(Some(VertexBinding {
            slot,
            buffer: object.linear()?.clone(),
            offset: stream.span.offset,
            #[cfg(feature = "extended-rendering")]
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
    #[cfg(feature = "extended-rendering")]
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
    #[cfg(feature = "extended-rendering")]
    expanded: Option<assembly::Expansion>,
    /// Native binding width selected once.
    format: IndexFormat,
    /// Fixed element count, without native padding.
    capacity: u32,
    /// Static, preserving dynamic or full streamed replacement.
    update: GpuBufferUpdate,
    /// Captures pin only the revision visible at draw time.
    storage: VersionedStorage<BufferVersion<B>>,
}

impl<B: NativeResources> IndexBuffer<B> {
    /// A typed initial payload is mandatory. GPU writers cannot bypass index admission.
    fn new(domain: &ResourceGroup<B>, key: ContentKey, update: GpuBufferUpdate, vertices: Option<u32>, data: IndexData<'_>) -> Result<Self, NcStatus> {
        // Device storage accepts host copies, which cannot establish the
        // per-index bounds proof required by a geometry.
        if update == GpuBufferUpdate::Device {
            return Err(NC_E_INVALID_ARG);
        }
        let capacity = data.capacity()?;
        let format = data.physical(cfg!(target_arch = "wasm32"), vertices);
        let len = capacity as usize * format.width();
        if len > MAX_BUFFER_BYTES {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let storage = VersionedStorage::new(
            update,
            len,
            || {
                let charge = Rc::new(domain.account.bytes(len)?);
                let mut bytes = UploadBytes::new(len)?;
                data.validate(vertices)?;
                data.copy_to(format, bytes.bytes_mut());
                Ok(BufferVersion::linear(
                    domain,
                    key,
                    LinearRole::Index,
                    update,
                    VersionBytes::Upload(bytes),
                    charge,
                ))
            },
            &domain.account,
        )?;
        Ok(Self {
            source: Some(data.format()),
            #[cfg(feature = "extended-rendering")]
            expanded: None,
            format,
            capacity,
            update,
            storage,
        })
    }

    /// Validate the replacement slice before modifying any slot. Untouched
    /// dynamic elements were already validated against the same capacity.
    fn patch(&mut self, account: &Rc<Account>, first: u64, vertices: Option<u32>, data: IndexData<'_>, _ranges: &[GpuDrawRange]) -> Result<(), NcStatus> {
        let end = first
            .checked_add(data.len() as u64)
            .filter(|&end| end <= u64::from(self.capacity))
            .ok_or(NC_E_OUT_OF_RANGE)?;
        if data.len() == 0 {
            return Ok(());
        }
        #[cfg(feature = "extended-rendering")]
        if let Some(expanded) = &mut self.expanded {
            data.validate_with_marker(vertices, expanded.marker)?;
            let streamed = self.update == GpuBufferUpdate::Streamed;
            return self
                .storage
                .patch(account, |bytes| expanded.patch(_ranges, first as usize, data, streamed, self.format, bytes));
        }
        data.validate(vertices)?;
        let start = first as usize * self.format.width();
        let end = end as usize * self.format.width();
        self.storage.patch(account, |bytes| data.copy_to(self.format, &mut bytes[start..end]))
    }

    /// Capture exactly the version visible at draw admission.
    fn capture(&self) -> IndexBinding<B> {
        IndexBinding {
            format: self.format,
            offset: 0,
            buffer: self.storage.capture().clone(),
        }
    }
}

#[cfg(test)]
mod tests;
