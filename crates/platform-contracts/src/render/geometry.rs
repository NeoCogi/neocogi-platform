//! One-call construction for meshes with shared vertex streams and private indices.
//! All borrows end on return. The resulting device-local handle owns its ranges.
use super::abi::*;
use neocogi_com_sdk::{ComBox, ComMut, ComOption, ComRef, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};

/// One borrowed record stream. Its ordinal in the descriptor selects the slot.
#[derive(Clone, Copy)]
pub struct GpuVertexStream<'a> {
    /// Vertex storage registered in the same resource group.
    pub buffer: ComRef<'a, IGpuBufferAbi>,
    /// First record in bytes.
    pub offset: u64,
    /// Byte distance between consecutive records.
    pub stride: u32,
    /// Number of complete records in this interval.
    pub element_count: u32,
}
impl GpuVertexStream<'_> {
    /// Span paired with the separately authenticated buffer root.
    pub fn info(&self) -> GpuVertexStreamInfo {
        GpuVertexStreamInfo {
            offset: self.offset,
            stride: self.stride,
            element_count: self.element_count,
        }
    }
}

/// Initial contents or a patch in the original index width.
pub enum GpuIndexData<'a> {
    /// Unsigned 8-bit indices.
    U8(&'a [u8]),
    /// Unsigned 16-bit indices.
    U16(&'a [u16]),
    /// Unsigned 32-bit indices.
    U32(&'a [u32]),
}
/// Private connectivity with a policy independent of every vertex buffer.
pub struct GpuIndexDesc<'a> {
    /// Complete typed input including gaps between named ranges.
    pub data: GpuIndexData<'a>,
    /// Host update policy. Device-authored indices cannot be validated.
    pub update: GpuBufferUpdate,
}
/// All borrows expire after construction. The device retains the selected buffers.
pub struct GpuGeometryDesc<'a> {
    /// Logical primitive assembly required at draw time.
    pub primitive: GpuPrimitiveState,
    /// Sparse slots, with holes represented by None.
    pub streams: &'a [Option<GpuVertexStream<'a>>],
    /// Omit for direct vertex ranges.
    pub indices: Option<GpuIndexDesc<'a>>,
    /// Ordered, immutable index or vertex intervals. Overlap is legal.
    pub ranges: &'a [GpuDrawRange],
}
/// Construct one complete geometry. The NCIDL roots stay separate so each buffer is authenticated
/// by the receiving device. Holes retain their ordinal. No per-call heap allocation.
pub fn create_geometry(
    encoder: &mut ComMut<'_, IRenderEncoderAbi>,
    group: ComRef<'_, IRenderResourcesAbi>,
    desc: GpuGeometryDesc<'_>,
) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    if desc.streams.len() > 16 || desc.ranges.is_empty() {
        return Err(NC_E_INVALID_ARG);
    }
    let mut roots = [ComOption::None; 16];
    let mut rows = [GpuVertexStreamInfo::EMPTY; 16];
    for (slot, stream) in desc.streams.iter().enumerate() {
        if let Some(stream) = stream {
            roots[slot] = ComOption::Some(stream.buffer);
            rows[slot] = stream.info();
        }
    }
    let ranges = NcCopyFromBufferOffset::new(0, desc.ranges);
    macro_rules! create {
        ($method:ident $(, $arg:expr)*) => {
            encoder.$method(group,desc.primitive,
                roots[0],roots[1],roots[2],roots[3],roots[4],roots[5],roots[6],roots[7],
                roots[8],roots[9],roots[10],roots[11],roots[12],roots[13],roots[14],roots[15],
                rows,ranges $(, $arg)*).into_result()
        };
    }
    let Some(GpuIndexDesc { data, update }) = desc.indices else {
        return create!(create_geometry);
    };
    if update == GpuBufferUpdate::Device {
        return Err(NC_E_INVALID_ARG);
    }
    match data {
        GpuIndexData::U8(v) => create!(create_indexed_geometry_u8, update, NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U16(v) => create!(create_indexed_geometry_u16, update, NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U32(v) => create!(create_indexed_geometry_u32, update, NcCopyFromBufferOffset::new(0, v)),
    }
}

/// Replace complete elements in the original width at the given index offset.
pub fn update_indices(
    encoder: &mut ComMut<'_, IRenderEncoderAbi>,
    geometry: &mut ComBox<IGpuGeometryAbi>,
    first_index: u32,
    data: GpuIndexData<'_>,
) -> Result<(), NcStatus> {
    let at = u64::from(first_index);
    match data {
        GpuIndexData::U8(v) => encoder.update_indices_u8(geometry.as_com_mut(), NcCopyFromBufferOffset::new(at, v)),
        GpuIndexData::U16(v) => encoder.update_indices_u16(geometry.as_com_mut(), NcCopyFromBufferOffset::new(at, v)),
        GpuIndexData::U32(v) => encoder.update_indices_u32(geometry.as_com_mut(), NcCopyFromBufferOffset::new(at, v)),
    }
    .into_result()
}
