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

    /// The initial V2 raster path uses the standalone identity layout. More
    /// general packing and transform feedback require dedicated writer paths.
    #[cfg(feature = "extended-rendering")]
    pub(super) fn raster(&self, stage: GpuShaderStage, reflection: &super::reflection::Reflection) -> Result<(), NcStatus> {
        if self.info.kind != ShaderVariantKind::Raster {
            return Err(if self.info.kind == ShaderVariantKind::Standalone || stage != GpuShaderStage::Vertex {
                NC_E_INVALID_ARG
            } else {
                RENDER_E_UNSUPPORTED
            });
        }
        if !self.captures.is_empty() || !matches!(self.info.feedback, ComOption::None) {
            return Err(NC_E_INVALID_ARG);
        }
        let leaves = if stage == GpuShaderStage::Vertex {
            &reflection.outputs
        } else {
            &reflection.inputs
        };
        if leaves.len() != self.assignments.len() {
            return Err(NC_E_INVALID_ARG);
        }
        for (leaf, a) in leaves.iter().zip(self.assignments) {
            if a.location != leaf.location || a.row >= 16 || a.component as u16 + u16::from(leaf.shape.components) > 4 {
                return Err(NC_E_INVALID_ARG);
            }
            if a.location != a.row || a.component != 0 {
                return Err(RENDER_E_UNSUPPORTED);
            }
        }
        Ok(())
    }

    /// Recompute stage metadata on the writer side from the validated rows.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn check_program(&self, view: crate::render::shader::ast::ProgramView<'_>) -> Result<(), RenderError> {
        if self.info.kind != ShaderVariantKind::Standalone {
            let reflection = super::reflection::Reflection::read(view)?;
            self.raster(view.header().stage, &reflection)?;
        }
        Ok(())
    }
}
