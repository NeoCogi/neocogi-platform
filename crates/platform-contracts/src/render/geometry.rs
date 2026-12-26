//! One-call construction for meshes with shared vertex streams and private indices.
//! All borrows end on return. The resulting device-local handle owns its ranges.
use super::abi::*;
use neocogi_com_sdk::{ComBox, ComMut, ComOption, ComRef, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};

/// Per-vertex data at a physical pipeline slot. Bind per-instance records on the view.
#[derive(Clone, Copy)]
pub struct VertexStream<'a> {
    /// Unique slot from zero through seven.
    pub slot: u32,
    /// Vertex buffer from the same device and group as the geometry.
    pub buffer: ComRef<'a, IGpuBufferAbi>,
    /// Independently checked byte interval and record layout.
    pub stream: GpuVertexStreamInfo,
}

/// Select the source of the geometry's vertex numbers. An empty stream list
/// permits shaders driven by the vertex ID, including instance-only pipelines.
pub enum GeometryDesc<'a> {
    /// Ranges address consecutive vertices.
    Vertices {
        /// All vertex-stepped slots required by the pipeline.
        streams: &'a [VertexStream<'a>],
    },
    /// Ranges address private 16-bit index elements.
    IndexedU16 {
        /// All vertex-stepped slots required by the pipeline.
        streams: &'a [VertexStream<'a>],
        /// Complete initial contents. Each value must fit every stream.
        indices: &'a [u16],
        /// Lifetime and update policy of the index data alone.
        update: GpuBufferUpdate,
    },
    /// Ranges address private 32-bit index elements.
    IndexedU32 {
        /// All vertex-stepped slots required by the pipeline.
        streams: &'a [VertexStream<'a>],
        /// Complete initial contents. Each value must fit every stream.
        indices: &'a [u32],
        /// Lifetime and update policy of the index data alone.
        update: GpuBufferUpdate,
    },
}

/// Build a ready geometry with immutable stream bases and ordered ranges.
/// Sparse slots are expanded on the stack to individual interface borrows
/// so the device can authenticate each original handle in one call.
pub fn create_geometry(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    resources: ComRef<'_, IRenderResourcesAbi>,
    desc: GeometryDesc<'_>,
    ranges: &[GpuDrawRange],
) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    let streams = match &desc {
        GeometryDesc::Vertices { streams } | GeometryDesc::IndexedU16 { streams, .. } | GeometryDesc::IndexedU32 { streams, .. } => *streams,
    };
    let mut slots = [const { ComOption::None }; 8];
    let mut spans = [GpuVertexStreamInfo::EMPTY; 8];
    for stream in streams {
        let i = stream.slot as usize;
        if i >= 8 || matches!(slots[i], ComOption::Some(_)) {
            return Err(NC_E_INVALID_ARG);
        }
        slots[i] = ComOption::Some(stream.buffer);
        spans[i] = stream.stream;
    }
    let [s0, s1, s2, s3, s4, s5, s6, s7] = slots;
    let ranges = NcCopyFromBufferOffset::new(0, ranges);
    match desc {
        GeometryDesc::Vertices { .. } => encoder.create_geometry(resources, s0, s1, s2, s3, s4, s5, s6, s7, spans, ranges),
        GeometryDesc::IndexedU16 { update, indices, .. } => encoder.create_indexed_geometry_u16(
            resources,
            s0,
            s1,
            s2,
            s3,
            s4,
            s5,
            s6,
            s7,
            spans,
            ranges,
            update,
            NcCopyFromBufferOffset::new(0, indices),
        ),
        GeometryDesc::IndexedU32 { update, indices, .. } => encoder.create_indexed_geometry_u32(
            resources,
            s0,
            s1,
            s2,
            s3,
            s4,
            s5,
            s6,
            s7,
            spans,
            ranges,
            update,
            NcCopyFromBufferOffset::new(0, indices),
        ),
    }
    .into_result()
}
