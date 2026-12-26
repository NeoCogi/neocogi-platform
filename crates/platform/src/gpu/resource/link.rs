//! Prepare a complete pair of shaders before a driver starts native work.
//! A pipeline fixes the device, two program and writer identities, and the
//! raster interface. Its single successful pair is shared across target keys.
use super::*;
use crate::render::shader::{ShaderCode, MAX_DIAGNOSTIC_BYTES};
use neocogi_com_sdk::{ComBytesExt, ComStringExt, NcCopyFromBufferOffset, NC_OK};

/// A distinct payload and the receipt needed if a native pipeline outlives
/// the CPU version. Identical bytes reuse the original stage and its receipt.
struct Stage {
    /// Owned, validated text or SPIR-V in the originally declared encoding.
    code: ShaderCode,
    /// Only this byte reservation may flow into a native executable.
    charge: Rc<ByteCharge>,
}

/// There is exactly one raster mapping for an immutable pipeline. A missing
/// stage here means the writer returned exactly its original standalone code.
pub(crate) struct Raster {
    /// Replacement vertex program if the selected bytes changed.
    vertex: Option<Stage>,
    /// Replacement fragment program if the selected bytes changed.
    fragment: Option<Stage>,
}

impl Raster {
    /// Borrow the immutable vertex replacement without holding a cache borrow.
    pub(super) fn vertex(&self) -> Option<&ShaderCode> {
        self.vertex.as_ref().map(|s| &s.code)
    }

    /// Borrow the immutable fragment replacement for module creation.
    pub(super) fn fragment(&self) -> Option<&ShaderCode> {
        self.fragment.as_ref().map(|s| &s.code)
    }

    /// Retain exactly the two code allocations used by this native variant.
    pub(super) fn receipts(&self, mut receipts: [BackingCharge; 3]) -> [BackingCharge; 3] {
        if let Some(stage) = &self.vertex {
            receipts[1] = BackingCharge::bytes(stage.charge.clone());
        }
        if let Some(stage) = &self.fragment {
            receipts[2] = BackingCharge::bytes(stage.charge.clone());
        }
        receipts
    }
}

impl<B: NativeResources> PipelineVersion<B> {
    /// With no interstage leaves, standalone code already describes both
    /// sides completely. All subsequent draws reuse the prepared pair.
    pub(crate) fn needs_link(&self) -> bool {
        self.raster.get().is_none() && (!self.vertex.artifact.outputs.is_empty() || self.feedback.layout().is_some())
    }

    /// Both reports are imported without a registry or native cache borrow.
    /// A rejected second stage releases the first and leaves the slot vacant.
    pub(crate) fn prepare_link(&self, group: &ResourceGroup<B>) -> Result<(), RenderError> {
        if !self.needs_link() {
            return Ok(());
        }
        group.ensure_open()?;
        if !Rc::ptr_eq(&self.core, &group.target.core) {
            return Err(RENDER_E_OWNER.into());
        }
        if let Some(layout) = self.feedback.layout() {
            let rows = crate::render::compiler::variant::capture_map(&self.vertex.artifact, &layout.selectors, B::interstage_components(&self.core))?;
            let vertex = self.vertex.link_stage(group, &rows, Some(layout))?;
            group.ensure_open()?;
            return self.raster.set(Raster { vertex, fragment: None }).map_err(|_| RenderError::from(RENDER_E_BUSY));
        }
        // Pipeline creation matched every active fragment input against
        // its producer. Both stages now use exactly the same physical rows.
        let rows = crate::render::compiler::variant::raster_map(
            &self.fragment.artifact,
            B::interstage_components(&self.core),
            self.info.primitive.topology == GpuPrimitiveTopology::Points,
        )?;
        let vertex = self.vertex.link_stage(group, &rows, None)?;
        let fragment = self.fragment.link_stage(group, &rows, None)?;
        group.ensure_open()?;
        self.raster.set(Raster { vertex, fragment }).map_err(|_| RenderError::from(RENDER_E_BUSY))
    }
}

impl<B: NativeResources> ShaderVersion<B> {
    /// Recheck the provider identity before and after specialization. A
    /// changing profile must never reinterpret code as a different encoding.
    fn check_report(&self, group: &ResourceGroup<B>) -> Result<(), RenderError> {
        let source = &self.compilation;
        let status = source.report.status().into_result()?;
        group.ensure_open()?;
        if status != NC_OK.code() || source.report.header().into_result()? != source.header {
            return Err(NC_E_INVALID_ARG.into());
        }
        group.ensure_open()?;
        let entry = source.report.entry_point().into_result()?.to_string_bounded(128)?;
        group.ensure_open()?;
        if entry != self.artifact.entry {
            return Err(NC_E_INVALID_ARG.into());
        }
        Ok(())
    }

    /// Link one stage using its projection of the pipeline map. The public
    /// declaration was sorted and checked at import and matched at pipeline
    /// creation. The writer checks the supplied projection independently.
    fn link_stage(
        &self,
        group: &ResourceGroup<B>,
        rows: &[ShaderVaryingAssignment],
        capture: Option<&crate::gpu::feedback::Layout>,
    ) -> Result<Option<Stage>, RenderError> {
        self.check_report(group)?;
        let source = &self.compilation;
        let cap = group.account.remaining_bytes().min(source.max_code_bytes as u64) as usize;
        if cap == 0 {
            return Err(NC_E_OUT_OF_RANGE.into());
        }
        // Keep the incoming export covered until after the last Release.
        // The supplier's original code ceiling also applies to a later link.
        let mut provider = group.account.bytes(cap)?;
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
        group.ensure_open()?;
        let status = NcStatus::from_code(result.status().into_result()?);
        group.ensure_open()?;
        if status.is_err() {
            let message = result
                .message()
                .into_result()
                .and_then(|text| text.to_string_bounded(MAX_DIAGNOSTIC_BYTES))
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| status.to_string());
            return Err(RenderError::new(status, message));
        }
        if status != NC_OK {
            return Err(NC_E_INVALID_ARG.into());
        }
        let payload = result.code().into_result()?;
        group.ensure_open()?;
        let length = usize::try_from(payload.len()?).map_err(|_| NC_E_OUT_OF_RANGE)?;
        group.ensure_open()?;
        provider.shrink(length)?;
        let charge = group.account.bytes(length)?;
        let code = ShaderCode::copy_export(&payload, source.header.target, length)?;
        group.ensure_open()?;
        if result.status().into_result()? != NC_OK.code() {
            return Err(NC_E_INVALID_ARG.into());
        }
        drop(payload);
        drop(result);
        drop(provider);
        group.ensure_open()?;
        self.check_report(group)?;
        if code == self.artifact.code {
            return Ok(None);
        }
        Ok(Some(Stage { code, charge: Rc::new(charge) }))
    }
}
