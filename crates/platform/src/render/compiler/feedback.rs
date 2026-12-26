//! Resolve vertex capture selectors against logical leaves before consulting
//! a writer. The same validation runs on the writer's imported program.
use super::{Request, super::reflection::Reflection};
use crate::render::abi::*;
use neocogi_com_sdk::{ComOption, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};

/// The portable contract admits up to four independent vec4 streams or
/// one interleaved stream of 64 components.
pub(crate) const SEPARATE: usize = 4;
/// Each captured scalar occupies a single 32-bit word.
pub(crate) const COMPONENTS: u32 = 64;

/// Byte placement of a single selected output in a Vulkan stream.
#[cfg(feature = "vulkan")]
#[derive(Clone, Copy)]
pub(crate) struct Output {
    /// Source selector, prior to clip-space adaptation.
    pub(crate) selector: GpuFeedbackVarying,
    /// Zero for interleaved, selector ordinal for separate.
    pub(crate) buffer: u32,
    /// Byte offset in one record.
    pub(crate) offset: u32,
    /// Total distance to the next vertex's record.
    pub(crate) stride: u32,
}

/// Information needed exclusively by the selected vertex writer.
pub(crate) struct Capture {
    /// A discard-only invocation may leave the built-in position canonical.
    #[cfg(any(feature = "vulkan", feature = "glow", feature = "webgl"))]
    pub(crate) only: bool,
    /// Combined capture needs one extra unmodified vec4 before raster adaptation.
    #[cfg(any(feature = "vulkan", feature = "glow", feature = "webgl"))]
    pub(crate) extra_position: Option<u32>,
    /// GLSL uses ordered varying names at link time. SPIR-V encodes the
    /// corresponding offset, buffer and stride on each output variable.
    #[cfg(feature = "vulkan")]
    pub(crate) outputs: Vec<Output>,
}

impl Request<'_> {
    /// The stage assignment table is already validated. Combined variants
    /// may include raster-only leaves. Capture-only maps must be exact.
    pub(super) fn capture(&self, target: ShaderTarget, reflection: &Reflection) -> Result<Capture, NcStatus> {
        use GpuFeedbackVarying as V;
        let only = self.info.kind == ShaderVariantKind::CaptureOnly;
        let separate = match self.info.feedback {
            ComOption::Some(GpuFeedbackMode::Interleaved) => false,
            ComOption::Some(GpuFeedbackMode::Separate) => true,
            _ => return Err(NC_E_INVALID_ARG),
        };
        if self.captures.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        if self.captures.len() > if separate { SEPARATE } else { COMPONENTS as usize } {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let mut selected = 0usize;
        let mut components = 0u32;
        #[cfg(feature = "vulkan")]
        let mut outputs = Vec::new();
        for (index, &selector) in self.captures.iter().enumerate() {
            if self.captures[..index].contains(&selector) {
                return Err(NC_E_INVALID_ARG);
            }
            let width = match selector {
                V::Position => 4,
                V::PointSize if reflection.writes_point_size => 1,
                V::PointSize => return Err(NC_E_INVALID_ARG),
                V::Location(location) => {
                    selected += 1;
                    if !self.assignments.iter().any(|a| a.location == location) {
                        return Err(NC_E_INVALID_ARG);
                    }
                    let leaf = reflection.outputs.iter().find(|v| v.location == location).ok_or(NC_E_INVALID_ARG)?;
                    u32::from(leaf.shape.components)
                }
            };
            #[cfg(feature = "vulkan")]
            outputs.push(Output {
                selector,
                buffer: if separate { index as u32 } else { 0 },
                offset: if separate { 0 } else { 4 * components },
                stride: 4 * width,
            });
            components += width;
        }
        if only && selected != self.assignments.len() {
            return Err(NC_E_INVALID_ARG);
        }
        if components > COMPONENTS {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // GLSL maps may retain sparse logical row IDs when only the
        // linker can pack them. A free low ID alone does not prove there
        // are four spare components for a canonical position.
        let active = reflection
            .outputs
            .iter()
            .filter(|leaf| self.assignments.iter().any(|a| a.location == leaf.location))
            .map(|leaf| u32::from(leaf.shape.components))
            .sum::<u32>();
        let extra = !only && self.captures.contains(&V::Position);
        if active + 4 * u32::from(extra) > COMPONENTS {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if target == ShaderTarget::Wgsl {
            return Err(RENDER_E_UNSUPPORTED);
        }
        #[cfg(feature = "vulkan")]
        if !separate {
            for output in &mut outputs {
                output.stride = 4 * components;
            }
        }
        #[cfg(any(feature = "vulkan", feature = "glow", feature = "webgl"))]
        let extra_position = if extra {
            // Do not silently move any raster varying. At the row limit
            // the caller can request a separate CaptureOnly invocation.
            let row = (0..16).find(|row| !self.assignments.iter().any(|a| a.row == *row)).ok_or(NC_E_OUT_OF_RANGE)?;
            Some(row)
        } else {
            None
        };
        Ok(Capture {
            #[cfg(any(feature = "vulkan", feature = "glow", feature = "webgl"))]
            only,
            #[cfg(any(feature = "vulkan", feature = "glow", feature = "webgl"))]
            extra_position,
            #[cfg(feature = "vulkan")]
            outputs,
        })
    }
}
