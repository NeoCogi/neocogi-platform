//! Link immutable shader code before publishing the pipeline. Native
//! variants for different attachments share the same linked bytes.
use super::*;
use crate::render::shader::ShaderCode;
use neocogi_com_sdk::{ComBytesExt, ComStringExt, NcCopyFromBufferOffset, NC_OK};

/// A missing replacement uses the original standalone code. A failed
/// writer drops both candidates before the caller can acquire a pipeline.
pub(crate) struct Raster {
    /// Replacement vertex program if the selected bytes changed.
    pub(super) vertex: Option<ShaderCode>,
    /// Replacement fragment program if the selected bytes changed.
    pub(super) fragment: Option<ShaderCode>,
}

impl Raster {
    /// Both stages use the same mapping of the matched interface.
    pub(crate) fn link<B: NativeResources>(vertex: &ShaderVersion<B>, fragment: &ShaderVersion<B>, points: bool) -> Result<Self, NcStatus> {
        if vertex.artifact.outputs.is_empty() {
            return Ok(Self { vertex: None, fragment: None });
        }
        let rows = crate::gpu::compiler::variant::raster_map(&fragment.artifact, B::interstage_components(&vertex.core), points)?;
        Ok(Self { vertex: vertex.link_stage(&rows, None)?, fragment: fragment.link_stage(&rows, None)? })
    }

    /// A capture invocation runs only the selected vertex outputs.
    pub(crate) fn capture<B: NativeResources>(vertex: &ShaderVersion<B>, layout: &crate::gpu::feedback::Layout) -> Result<Self, NcStatus> {
        let rows = crate::gpu::compiler::variant::capture_map(&vertex.artifact, &layout.selectors, B::interstage_components(&vertex.core))?;
        Ok(Self { vertex: vertex.link_stage(&rows, Some(layout))?, fragment: None })
    }
}

impl<B: NativeResources> ShaderVersion<B> {
    /// Recheck the provider identity before and after specialization. A
    /// changing profile must never reinterpret code as a different encoding.
    fn check_report(&self) -> Result<(), NcStatus> {
        let source = &self.compilation;
        let status = source.report.status().into_result()?;
        if status != NC_OK.code() || source.report.header().into_result()? != source.header {
            return Err(NC_E_INVALID_ARG);
        }
        let entry = source.report.entry_point().into_result()?.to_string_bounded(128)?;
        if entry != self.artifact.entry {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(())
    }

    /// Link one stage using its projection of the pipeline map. The public
    /// declaration was sorted and checked at import and matched at pipeline
    /// creation. The writer checks the supplied projection independently.
    fn link_stage(&self, rows: &[ShaderVaryingAssignment], capture: Option<&crate::gpu::feedback::Layout>) -> Result<Option<ShaderCode>, NcStatus> {
        self.check_report()?;
        let source = &self.compilation;
        let cap = source.max_code_bytes;
        if cap == 0 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // Keep the incoming export covered until after the last Release.
        // The supplier's original code ceiling also applies to a later link.

        let result = source
            .report
            .specialize_result(
                ShaderVariantRequest {
                    kind: if capture.is_some() {
                        ShaderVariantKind::CaptureOnly
                    } else {
                        ShaderVariantKind::Raster
                    },
                    feedback: capture.map(|l| l.mode).into(),
                },
                NcCopyFromBufferOffset::new(0, rows),
                NcCopyFromBufferOffset::new(0, capture.map_or(&[][..], |l| l.selectors.as_slice())),
                cap as u64,
            )
            .into_result()?;
        let status = NcStatus::from_code(result.status().into_result()?);
        if status.is_err() {
            return Err(status);
        }
        if status != NC_OK {
            return Err(NC_E_INVALID_ARG);
        }
        let payload = result.code().into_result()?;
        let length = usize::try_from(payload.len()?).map_err(|_| NC_E_OUT_OF_RANGE)?;
        if length > cap {
            return Err(NC_E_OUT_OF_RANGE);
        }

        let code = ShaderCode::copy_export(&payload, source.header.target, length)?;
        if result.status().into_result()? != NC_OK.code() {
            return Err(NC_E_INVALID_ARG);
        }
        drop(payload);
        drop(result);

        self.check_report()?;
        if code == self.artifact.code {
            return Ok(None);
        }
        Ok(Some(code))
    }
}
