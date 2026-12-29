//! One-call construction for meshes with shared vertex streams and private indices.
//! All borrows end on return. The resulting device-local handle owns its ranges.
use super::abi::*;
use neocogi_com_sdk::{ComBox, ComMut, ComOption, ComRef, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG};

/// One borrowed record stream. Its ordinal in the descriptor selects the slot.
#[derive(Clone, Copy)]
pub struct GpuVertexStream<'a> {
    /// Vertex storage registered on the same device.
    pub page: ComRef<'a, IGpuBufferPageAbi>,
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

/// Initial contents or an appended set in the original index width.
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
    /// Complete sets per page. Zero permits only construction.
    pub sets_per_page: u32,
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
pub fn create_geometry(encoder: &mut ComMut<'_, IRenderEncoderAbi>, desc: GpuGeometryDesc<'_>) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    if desc.streams.len() > 16 || desc.ranges.is_empty() {
        return Err(NC_E_INVALID_ARG);
    }
    let mut roots = [ComOption::None; 16];
    let mut rows = [GpuVertexStreamInfo::EMPTY; 16];
    for (slot, stream) in desc.streams.iter().enumerate() {
        if let Some(stream) = stream {
            roots[slot] = ComOption::Some(stream.page);
            rows[slot] = stream.info();
        }
    }
    let ranges = NcCopyFromBufferOffset::new(0, desc.ranges);
    macro_rules! create {
        ($method:ident $(, $arg:expr)*) => {
            encoder.$method(desc.primitive,
                roots[0],roots[1],roots[2],roots[3],roots[4],roots[5],roots[6],roots[7],
                roots[8],roots[9],roots[10],roots[11],roots[12],roots[13],roots[14],roots[15],
                rows,ranges $(, $arg)*).into_result()
        };
    }
    let Some(GpuIndexDesc { data, sets_per_page }) = desc.indices else {
        return create!(create_geometry);
    };
    match data {
        GpuIndexData::U8(v) => create!(create_indexed_geometry_u8, sets_per_page, NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U16(v) => create!(create_indexed_geometry_u16, sets_per_page, NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U32(v) => create!(create_indexed_geometry_u32, sets_per_page, NcCopyFromBufferOffset::new(0, v)),
    }
}

/// Select a new validated page interval without changing the stream layout.
pub fn set_geometry_stream(
    encoder: &mut ComMut<'_, IRenderEncoderAbi>,
    geometry: &mut ComBox<IGpuGeometryAbi>,
    slot: u32,
    stream: GpuVertexStream<'_>,
) -> Result<(), NcStatus> {
    encoder
        .set_geometry_stream(geometry.as_com_mut(), slot, stream.page, stream.info())
        .into_result()
}

/// Append a complete replacement set in the original width.
pub fn append_indices(encoder: &mut ComMut<'_, IRenderEncoderAbi>, geometry: &mut ComBox<IGpuGeometryAbi>, data: GpuIndexData<'_>) -> Result<(), NcStatus> {
    match data {
        GpuIndexData::U8(v) => encoder.append_indices_u8(geometry.as_com_mut(), NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U16(v) => encoder.append_indices_u16(geometry.as_com_mut(), NcCopyFromBufferOffset::new(0, v)),
        GpuIndexData::U32(v) => encoder.append_indices_u32(geometry.as_com_mut(), NcCopyFromBufferOffset::new(0, v)),
    }
    .into_result()
}
