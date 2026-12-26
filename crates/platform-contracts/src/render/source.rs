//! Owned Rust producers for the canonical typed resource upload ABI.
//!
//! These helpers encode no vertex, camera or material convention. Applications choose their
//! byte layout and declare it explicitly in the graphics pipeline descriptor.
use crate::render::abi::*;
use neocogi_com_sdk::{ComResult, com_object, ComInlineValue, ComArc, NcOutputWriter, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

#[com_object(persist = false, interfaces(IGpuDataSource))]
/// Complete immutable byte source with bounded, exact-prefix reads over generated COM.
pub struct Bytes {
    /// Application-encoded initialized bytes, independent of Rust semantic value layout.
    bytes: Vec<u8>,
}
impl Bytes {
    /// Transfers initialized bytes to an independently retainable immutable source.
    pub fn source(bytes: Vec<u8>) -> ComArc<IGpuDataSourceAbi> {
        ComArc::new(Self { bytes })
    }
}
impl IGpuDataSource for Bytes {
    /// Length remains fixed across every bounded read.
    fn byte_count(&self) -> ComResult<u64, NcStatus> {
        ComResult::Ok(self.bytes.len() as u64)
    }
    /// Writes the complete requested interval or fails without exposing an uninitialized suffix.
    fn read(&self, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        copy(&self.bytes, output).into()
    }
}

#[derive(Default)]
#[com_object(persist = false, interfaces(IGpuPipelineSource))]
/// Immutable owned pipeline description; its counts are derived from the owned arrays.
pub struct PipelineDesc {
    /// Fixed primitive, color, depth and raster state; array counts are replaced by `source`.
    pub state: GpuPipelineInfo,
    /// Explicit byte stepping and per-vertex/per-instance advancement.
    pub vertex_buffers: Vec<GpuVertexBufferLayout>,
    /// Explicit locations, formats and offsets into those streams.
    pub attributes: Vec<GpuVertexAttribute>,
    /// Exact reflected stage-local resource declarations.
    pub bindings: Vec<GpuShaderBinding>,
    /// Selected vertex outputs in capture order. Requires a feedback mode in the fixed state.
    pub feedback_varyings: Vec<GpuFeedbackVarying>,
}
impl PipelineDesc {
    /// Publishes fixed counts after checked conversion; admission validates all descriptor content.
    pub fn source(mut self) -> Result<ComArc<IGpuPipelineSourceAbi>, NcStatus> {
        self.state.vertex_buffer_count = self.vertex_buffers.len().try_into().map_err(|_| NC_E_OUT_OF_RANGE)?;
        self.state.attribute_count = self.attributes.len().try_into().map_err(|_| NC_E_OUT_OF_RANGE)?;
        self.state.binding_count = self.bindings.len().try_into().map_err(|_| NC_E_OUT_OF_RANGE)?;
        if let neocogi_com_sdk::ComOption::Some(ref mut feedback) = self.state.feedback {
            feedback.varying_count = self.feedback_varyings.len().try_into().map_err(|_| NC_E_OUT_OF_RANGE)?;
        } else if !self.feedback_varyings.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        ComArc::try_new(self)
    }
}
impl IGpuPipelineSource for PipelineDesc {
    /// Returns immutable fixed state and exact array extents.
    fn info(&self) -> ComResult<GpuPipelineInfo, NcStatus> {
        ComResult::Ok(self.state)
    }
    /// Copies exactly the requested layout interval.
    fn vertex_buffers(&self, output: NcOutputWriter<'_, GpuVertexBufferLayout>) -> ComResult<(), NcStatus> {
        copy(&self.vertex_buffers, output).into()
    }
    /// Copies exactly the requested attribute interval.
    fn attributes(&self, output: NcOutputWriter<'_, GpuVertexAttribute>) -> ComResult<(), NcStatus> {
        copy(&self.attributes, output).into()
    }
    /// Copies exactly the requested resource declaration interval.
    fn bindings(&self, output: NcOutputWriter<'_, GpuShaderBinding>) -> ComResult<(), NcStatus> {
        copy(&self.bindings, output).into()
    }
    /// Copies the requested output selectors in declared order.
    fn feedback_varyings(&self, output: NcOutputWriter<'_, GpuFeedbackVarying>) -> ComResult<(), NcStatus> {
        copy(&self.feedback_varyings, output).into()
    }
}

/// Checks all output arithmetic before writing any typed prefix.
fn copy<T: ComInlineValue>(data: &[T], mut output: NcOutputWriter<'_, T>) -> Result<(), NcStatus> {
    let first = usize::try_from(output.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
    let end = first.checked_add(output.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
    output.extend_from_slice(data.get(first..end).ok_or(NC_E_INVALID_ARG)?)
}

/// Retained compatibility metadata, independent of any native device/context lifetime.
pub type DriverIdentity = ComArc<IRenderDriverIdentityAbi>;

#[com_object(persist = false, interfaces(IRenderTargetSource))]
/// Owned target selections. After creation the surface retains the
/// selected storage independently of this source and its public handles.
pub struct TargetDesc {
    /// One to six color, depth or stencil selections.
    pub attachments: Vec<(GpuAttachmentInfo, ComArc<IRenderAttachmentAbi>)>,
}
impl TargetDesc {
    /// Retain a single color attachment at location zero, mip zero and layer zero.
    pub fn color(attachment: ComArc<IRenderAttachmentAbi>) -> Self {
        Self {
            attachments: vec![(
                GpuAttachmentInfo {
                    point: GpuAttachmentPoint::Color(0),
                    mip: 0,
                    layer: 0,
                },
                attachment,
            )],
        }
    }
    /// Bound provider length before allocating a COM object.
    pub fn source(self) -> Result<ComArc<IRenderTargetSourceAbi>, NcStatus> {
        if !(1..=6).contains(&self.attachments.len()) {
            return Err(NC_E_INVALID_ARG);
        }
        ComArc::try_new(self)
    }
}
impl IRenderTargetSource for TargetDesc {
    fn len(&self) -> ComResult<u32, NcStatus> {
        u32::try_from(self.attachments.len()).map_err(|_| NC_E_OUT_OF_RANGE).into()
    }
    fn info(&self, index: u32) -> ComResult<GpuAttachmentInfo, NcStatus> {
        self.attachments.get(index as usize).map(|row| row.0).ok_or(NC_E_OUT_OF_RANGE).into()
    }
    fn attachment(&self, index: u32) -> ComResult<neocogi_com_sdk::ComRef<'_, IRenderAttachmentAbi>, NcStatus> {
        self.attachments
            .get(index as usize)
            .map(|row| row.1.as_com_ref())
            .ok_or(NC_E_OUT_OF_RANGE)
            .into()
    }
}
