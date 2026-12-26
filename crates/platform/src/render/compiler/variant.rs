//! Writer invocation contract. Both sides validate their own view of the
//! program. A physical assignment names a logical varying, never a vertex
//! attribute or a fragment color attachment.
use crate::render::abi::*;
use neocogi_com_sdk::{ComOption, NcCopyFromBufferOffset, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

/// Borrowed inputs for exactly one synchronous emission.
pub(crate) struct Request<'a> {
    /// Standalone compilation or the link that consumes the program.
    pub(crate) info: ShaderVariantRequest,
    /// Sorted active logical leaves and their physical addresses.
    pub(crate) assignments: &'a [ShaderVaryingAssignment],
    /// Caller-ordered transform feedback outputs.
    pub(crate) captures: &'a [GpuFeedbackVarying],
}

impl<'a> Request<'a> {
    /// A compiler's first emission has no linked consumer.
    pub(crate) fn standalone() -> Self {
        Self {
            info: ShaderVariantRequest {
                kind: ShaderVariantKind::Standalone,
                feedback: ComOption::None,
            },
            assignments: &[],
            captures: &[],
        }
    }

    /// Reject offset slices and excessive counts before importing any program rows.
    pub(crate) fn read(
        info: ShaderVariantRequest,
        assignments: &'a NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: &'a NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
    ) -> Result<Self, NcStatus> {
        if assignments.offset() != 0 || captures.offset() != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let assignments = assignments.as_slice();
        let captures = captures.as_slice();
        if assignments.len() > 64 || captures.len() > 64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self { info, assignments, captures })
    }

    /// Standalone is exclusive to the initial compiler call. Compact
    /// implementations expose the same ABI and omit retained programs.
    pub(crate) fn check(&self) -> Result<(), NcStatus> {
        if self.info.kind == ShaderVariantKind::Standalone {
            if !self.assignments.is_empty() || !self.captures.is_empty() || !matches!(self.info.feedback, ComOption::None) {
                return Err(NC_E_INVALID_ARG);
            }
        } else if !cfg!(feature = "extended-rendering") {
            return Err(RENDER_E_UNSUPPORTED);
        }
        Ok(())
    }

    /// Validate the complete logical sequence and each physical lane
    /// before offering this stage to a potentially foreign provider.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn validate_link(
        &self,
        target: ShaderTarget,
        stage: GpuShaderStage,
        reflection: &super::reflection::Reflection,
    ) -> Result<Option<feedback::Capture>, NcStatus> {
        let capturing = match self.info.kind {
            ShaderVariantKind::Raster => false,
            ShaderVariantKind::CaptureOnly | ShaderVariantKind::RasterAndCapture if stage == GpuShaderStage::Vertex => true,
            _ => return Err(NC_E_INVALID_ARG),
        };
        packing::validate(packing::leaves(stage, reflection), self.assignments, stage == GpuShaderStage::Vertex, target)?;
        if capturing {
            return self.capture(target, reflection).map(Some);
        }
        if !self.captures.is_empty() || !matches!(self.info.feedback, ComOption::None) {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(None)
    }

    /// A writer never trusts the compiler's copy of the reflected interface.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn layout(&self, target: ShaderTarget, view: crate::render::shader::ast::ProgramView<'_>) -> Result<Layout, RenderError> {
        let stage = view.header().stage;
        let reflection = super::reflection::Reflection::read(view)?;
        if self.info.kind == ShaderVariantKind::Standalone {
            return Ok(Layout::standalone(target, stage, &reflection)?);
        }
        let capture = self.validate_link(target, stage, &reflection)?;
        Ok(Layout::from_rows(stage, &reflection, self.assignments, capture))
    }
}

/// A stage-local map passed to the encoder. With no rearrangement the
/// original interface can be emitted directly, including in compact builds.
#[derive(Default)]
pub(crate) struct Layout {
    /// None preserves the original declarations. An empty projection omits all leaves.
    #[cfg(feature = "extended-rendering")]
    pub(crate) mapped: Option<Vec<(crate::render::shader::IoLocation, ShaderVaryingAssignment)>>,
    /// Only a validated vertex capture request can carry this payload.
    #[cfg(all(feature = "extended-rendering", any(feature = "glow", feature = "webgl", feature = "vulkan")))]
    pub(crate) capture: Option<feedback::Capture>,
}

#[cfg(feature = "extended-rendering")]
impl Layout {
    /// A vertex attribute or color with the same ID remains independent.
    pub(crate) fn omits(&self, location: u32) -> bool {
        self.mapped.as_ref().is_some_and(|fields| !fields.iter().any(|(v, _)| v.location == location))
    }
}

#[cfg(feature = "extended-rendering")]
#[path = "feedback.rs"]
pub(crate) mod feedback;
#[cfg(feature = "extended-rendering")]
#[path = "packing.rs"]
mod packing;
#[cfg(feature = "extended-rendering")]
pub(crate) use packing::{raster_map, capture_map};
#[cfg(feature = "extended-rendering")]
#[path = "es_layout.rs"]
mod es_layout;

/// Translate hardware counts into the user-visible profile. The SPIR-V
/// writer always exports four position components and one point size.
/// Fragment deductions depend on the selected entry.
pub(crate) fn component_limits(target: ShaderTarget, (outputs, inputs): (u32, u32)) -> (u32, u32) {
    let reserved = if target == ShaderTarget::SpirV { 5 } else { 0 };
    (outputs.saturating_sub(reserved).min(64), inputs.min(64))
}
