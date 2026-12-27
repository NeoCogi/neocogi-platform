//! Small helpers for the gallery's public COM calls. A pass always records a
//! fresh immutable view. Shared code never imports a native graphics API.
use super::*;
use neocogi_platform_contracts::render::{
    source::{Bytes, PipelineDesc},
    geometry::{create_geometry, GpuGeometryDesc, GpuIndexDesc, GpuIndexData, GpuVertexStream},
};

/// Hold the single sealed block for exactly the duration of submission.
#[com_object(persist = false, interfaces(IRenderStream))]
struct Stream {
    /// Immutable commands and their recorded resource versions.
    block: ComBox<IRenderViewBlockAbi>,
}
impl IRenderStream for Stream {
    fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if index == 0 {
            ComResult::Ok(self.block.as_com_ref())
        } else {
            ComResult::Err(NC_E_INVALID_ARG)
        }
    }
}

/// Sole permission group for a surface. Its controller lives through the
/// last submission and goes away with the scene or window.
pub(crate) struct Group {
    /// Owner of the group's lifetime.
    _owner: ComBox<IRenderResourceGroupAbi>,
    /// Authorizes new immutable captures.
    pub(crate) resources: ComArc<IRenderResourcesAbi>,
    /// Opaque compatible surface.
    pub(crate) surface: ComArc<IRenderSurfaceAbi>,
}
impl Group {
    /// Select only permissions needed by a given pass.
    pub(crate) fn new(device: &mut IRenderHostWrapper, surface: ComArc<IRenderSurfaceAbi>, permissions: RenderGroupPermissions) -> Result<Self> {
        let limits = RenderGroupLimits {
            transfer_bytes: 32 << 20,
            feedback_bytes: 2 << 20,
            query_count: 64,
            ..Default::default()
        };
        let owner = device.create_group(limits, surface.as_com_ref(), permissions).into_result()?;
        Ok(Self {
            resources: owner.resources().into_result()?,
            surface,
            _owner: owner,
        })
    }
    /// Use a single producer and explicitly named stage entries.
    pub(crate) fn pipeline(&self, device: &mut Encoder<'_>, source: &str, desc: PipelineDesc) -> Result<Pipeline> {
        let code = Bytes::source(source.as_bytes().to_vec());
        let mut shader = |stage, name: &[u8]| device.create_shader(self.resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name));
        let vs = shader(GpuShaderStage::Vertex, b"vs")?;
        let fs = shader(GpuShaderStage::Fragment, b"fs")?;
        Ok(device
            .create_pipeline(self.resources.as_com_ref(), desc.source()?.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()?)
    }
    /// Allocate an initialized static stream or bounded mutable storage.
    pub(crate) fn buffer(
        &self,
        device: &mut Encoder<'_>,
        usage: GpuBufferUsage,
        update: GpuBufferUpdate,
        len: usize,
        bytes: Option<Vec<u8>>,
    ) -> Result<Buffer> {
        let source = bytes.map(Bytes::source);
        Ok(device
            .create_buffer(
                self.resources.as_com_ref(),
                GpuBufferDesc { usage, update, byte_len: len as u64 },
                source.as_ref().map(|s| s.as_com_ref()).into(),
            )
            .into_result()?)
    }
    /// Create a resident texture including any complete supplied mip pyramid.
    pub(crate) fn texture(&self, device: &mut Encoder<'_>, desc: GpuTextureDesc, bytes: Option<Vec<u8>>) -> Result<Texture> {
        let source = bytes.map(Bytes::source);
        Ok(device
            .create_texture(self.resources.as_com_ref(), desc, source.as_ref().map(|s| s.as_com_ref()).into())
            .into_result()?)
    }
    /// The texture stays immutable while switching between sampler policies.
    pub(crate) fn sampler(&self, device: &mut Encoder<'_>, desc: GpuSamplerDesc) -> Result<Sampler> {
        Ok(device.create_sampler(self.resources.as_com_ref(), desc).into_result()?)
    }
    /// A geometry owns its private indices. Its vertex registration
    /// remains live even after the original public buffer goes away.
    pub(crate) fn geometry(
        &self,
        device: &mut Encoder<'_>,
        vertices: &Buffer,
        stride: u32,
        indices: Option<&[u16]>,
        primitive: GpuPrimitiveState,
        range: GpuDrawRange,
    ) -> Result<Geometry> {
        let desc = device.buffer_info(vertices.as_com_ref()).into_result()?;
        let records = (desc.byte_len / u64::from(stride)) as u32;
        let streams = [Some(GpuVertexStream {
            buffer: vertices.as_com_ref(),
            offset: 0,
            stride,
            element_count: records,
        })];
        let indices = indices.map(|i| GpuIndexDesc {
            data: GpuIndexData::U16(i),
            update: GpuBufferUpdate::Static,
        });
        Ok(create_geometry(
            device,
            self.resources.as_com_ref(),
            GpuGeometryDesc {
                primitive,
                streams: &streams,
                indices,
                ranges: &[range],
            },
        )?)
    }
    /// Record the whole pass or abandon it on the first failure.
    pub(crate) fn record(&self, device: &mut Device, size: Size, draw: impl FnOnce(&mut Device, &mut View) -> Result<()>) -> Result<ComArc<IRenderStreamAbi>> {
        let mut frame = device.begin_frame().into_result()?;
        let result = (|| {
            let bounds = rect(size);
            let mut view = device
                .begin_view(
                    frame.as_com_mut(),
                    RenderViewRoot { local: bounds, target: bounds },
                    self.resources.as_com_ref(),
                )
                .into_result()?;
            draw(device, &mut view)?;
            device.end_view(view.as_com_mut()).into_result()?;
            let block = device.take_block(frame.as_com_mut()).into_result()?;
            Ok(ComArc::try_new(Stream { block })?)
        })();
        if result.is_err() {
            let _ = device.abort_frame(frame.as_com_mut());
        } else {
            device.end_frame(frame.as_com_mut()).into_result()?;
        }
        result
    }
    /// Offscreen work uses the same explicit result path as presentation.
    pub(crate) fn submit(&self, device: &mut Window, pass: GpuPassInfo, stream: ComArc<IRenderStreamAbi>) -> Result<Work> {
        let work = device
            .targets()
            .into_result()?
            .submit_result(self.surface.as_com_ref(), pass, stream.as_com_ref())
            .into_result()?;
        check_outcome(&work, "submit gallery pass")?;
        Ok(work)
    }
}

/// Rectangle in renderer top-left pixel coordinates.
pub(crate) fn rect(size: Size) -> Rect {
    Rect {
        x: 0,
        y: 0,
        width: size.width,
        height: size.height,
    }
}

/// The same mapped update is used for all per-frame instance tables.
/// Dropping the mapping cancels it if any intermediate call fails.
pub(crate) fn update(device: &mut Encoder<'_>, buffer: &mut Buffer, data: &[u8]) -> Result<()> {
    let info = GpuMapInfo {
        offset: 0,
        byte_len: data.len() as u64,
        mode: GpuMapMode::Write,
        invalidate: GpuInvalidate::Buffer,
        explicit_flush: true,
        unsynchronized: true,
    };
    let mut mapping = device.begin_map(buffer.as_com_mut(), info).into_result()?;
    device.write_map(mapping.as_com_mut(), NcCopyFromBufferOffset::new(0, data)).into_result()?;
    device.flush_map(mapping.as_com_mut(), 0, info.byte_len).into_result()?;
    device.end_map(mapping.as_com_mut()).into_result()?;
    Ok(())
}
/// Preserve a delayed completion error as a readable application diagnostic.
pub(crate) fn ready(device: &mut Window, work: &Work) -> Result<bool> {
    let mut completion = device.completion().into_result()?;
    if completion.poll(work.as_com_ref()).into_result()? == GpuCompletion::Pending {
        return Ok(false);
    }
    let outcome = completion.completion_result(work.as_com_ref()).into_result()?;
    check_outcome(&outcome, "complete gallery pass")?;
    Ok(true)
}
/// Convert canonical rows to their exact little-endian representation.
pub(crate) fn floats(values: impl IntoIterator<Item = f32>) -> Vec<u8> {
    values.into_iter().flat_map(f32::to_le_bytes).collect()
}
/// One shader location in a tightly packed f32 stream.
pub(crate) fn attr(location: u32, slot: u32, offset: u32, components: u8) -> GpuVertexAttribute {
    GpuVertexAttribute::stream(location, slot, offset, GpuVertexFormat::Float32, components, GpuVertexConversion::Float)
}
/// One normalized RGBA field in a compact vertex.
pub(crate) fn rgba(location: u32, slot: u32, offset: u32) -> GpuVertexAttribute {
    GpuVertexAttribute::stream(location, slot, offset, GpuVertexFormat::Uint8, 4, GpuVertexConversion::Normalized)
}
/// Resolve the application-facing readback only after observing completion.
pub(crate) fn readback(device: &mut Window, work: &Work, len: usize) -> Result<Vec<u8>> {
    let mut out = neocogi_com_sdk::NcOutputBuffer::new();
    device
        .completion()
        .into_result()?
        .readback(work.as_com_ref(), out.output(0, len))
        .into_result()?;
    Ok(out.into_vec())
}
