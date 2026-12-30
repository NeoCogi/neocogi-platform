//! Direct vertex input. Each checked field describes the same bytes on every backend.
use super::abi::*;
use crate::render::shader::IoLocation;
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_ARG, NC_E_INVALID_TAG};

/// The pipeline retains just the two caller-provided tables after validation.
#[derive(Clone)]
pub(crate) struct Input {
    /// One rate and stride per occupied slot, in declaration order.
    pub(crate) layouts: Vec<GpuVertexBufferLayout>,
    /// Each field supplies one reflected scalar or vector location.
    pub(crate) attributes: Vec<GpuVertexAttribute>,
}

impl Input {
    /// Match the complete interface before publication. Locations and slots
    /// are distinct namespaces, both bounded before indexing a bit mask.
    pub(crate) fn new(
        layouts: Vec<GpuVertexBufferLayout>,
        attributes: Vec<GpuVertexAttribute>,
        inputs: &[IoLocation],
        limits: &GpuLimits,
    ) -> Result<Self, NcStatus> {
        if attributes.len() != inputs.len() {
            return Err(NC_E_INVALID_ARG);
        }
        let mut strides = [0; MAX_VERTEX_STREAMS];
        for layout in &layouts {
            if !matches!(layout.step, GpuStepMode::Vertex | GpuStepMode::Instance) {
                return Err(NC_E_INVALID_TAG);
            }
            let stride = strides.get_mut(layout.slot as usize).ok_or(NC_E_INVALID_ARG)?;
            if layout.slot >= limits.streams || *stride != 0 || layout.stride == 0 || layout.stride > limits.max_stride || !layout.stride.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG);
            }
            *stride = layout.stride;
        }
        let mut locations = 0u32;
        let mut used = 0u32;
        for attr in &attributes {
            if attr.location >= limits.attributes || locations & (1 << attr.location) != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            let input = inputs.iter().find(|input| input.location == attr.location).ok_or(NC_E_INVALID_ARG)?;
            let stride = *strides.get(attr.slot as usize).ok_or(NC_E_INVALID_ARG)?;
            let info = attr.format.info()?;
            if !attr.offset.is_multiple_of(info.bytes.min(4))
                || attr.offset.checked_add(info.bytes).is_none_or(|end| end > stride)
                || info.scalar != input.shape.kind
                || info.components != input.shape.components
                || input.vertex_format.is_some_and(|required| required != attr.format)
            {
                return Err(NC_E_INVALID_ARG);
            }
            locations |= 1 << attr.location;
            used |= 1 << attr.slot;
        }
        if used.count_ones() as usize != layouts.len() {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(Self { layouts, attributes })
    }
}

/// Span validation is independent of the pipeline selected at draw time.
pub(crate) fn validate_span(span: GpuVertexStreamInfo, buffer: GpuBufferDesc) -> Result<(), NcStatus> {
    span.checked_end(buffer, MAX_VERTEX_STRIDE).map(|_| ())
}
