//! Immutable portable shader contracts, plain snapshots and bounded ABI import.
#![deny(missing_docs)]
use neocogi_platform_contracts::render::abi::GpuShaderStage;
pub use abi::{ShaderScalar, ShaderQualifier, ShaderTarget};
// The renderer namespace owns the generated compiler contracts; this module owns
// only Rust snapshots, reflection and bounded readers of those same ABI definitions.
use crate::render::abi;
/// Maximum source bytes admitted before parsing.
pub const MAX_SHADER_SOURCE_BYTES: usize = 1024 * 1024;
/// Selected code plus entry-point payload limit; input and reflection have separate bounds.
pub const MAX_SHADER_ARTIFACT_BYTES: usize = 4 * 1024 * 1024;
/// Maximum diagnostic UTF-8 bytes, truncated at a character boundary.
pub const MAX_DIAGNOSTIC_BYTES: usize = 4096;
/// A known target was not enabled in this compiler build; no alternative is emitted.
pub const SHADER_E_TARGET_UNAVAILABLE: neocogi_com_sdk::NcStatus = neocogi_com_sdk::NcStatus::from_code(-3100);
/// Scalar/vector shape compared across independent shader modules and vertex layouts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IoShape {
    /// Floating-point, signed or unsigned integer scalar family.
    pub kind: ShaderScalar,
    /// One for scalars, otherwise the vector width.
    pub components: u8,
}

/// One user location in an entry point's input/output interface.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IoLocation {
    /// Logical user location within its stage and direction.
    pub location: u32,
    /// Origin shared by all the leaves of one declaration.
    pub first_location: u32,
    /// One for scalars and vectors, two to four for a matrix.
    pub columns: u8,
    /// Array length, or one for a non-array value.
    pub elements: u8,
    /// Required scalar/vector interpretation.
    pub shape: IoShape,
    /// Normalized interpolation must agree at both ends of a varying.
    pub qualifier: ShaderQualifier,
    /// Optional exact storage encoding for one scalar or vector vertex input.
    /// The expression type and interpolation always describe the delivered value.
    pub vertex_format: Option<abi::GpuVertexFormat>,
}

impl IoLocation {
    /// Put a checked interface in ascending logical location order.
    /// Both reflection paths have at most 64 leaves. Native compiler
    /// output is usually already ordered and takes a single scan.
    pub fn order(values: &mut [Self]) {
        for i in 1..values.len() {
            let mut j = i;
            while j > 0 && values[j - 1].location > values[j].location {
                values.swap(j - 1, j);
                j -= 1;
            }
        }
    }
    /// Exclusive user-location limit. Interstage IDs identify logical
    /// leaves. Physical rows are assigned only after stage matching.
    pub fn limit(stage: GpuShaderStage, input: bool) -> u32 {
        match (stage, input) {
            (GpuShaderStage::Vertex, true) => 16,
            (GpuShaderStage::Vertex, false) | (GpuShaderStage::Fragment, true) => 64,
            (GpuShaderStage::Fragment, false) => 4,
            _ => 0,
        }
    }

    /// Number of adjacent locations. Widen before multiplying even for
    /// untrusted reflection with a pair of maximum byte counts.
    pub fn count(&self) -> u32 {
        u32::from(self.columns) * u32::from(self.elements)
    }

    /// All logical locations occupied by this declaration. Check the full
    /// interval before shifting, including the one 64-leaf case.
    #[inline]
    pub fn mask(self) -> Option<u64> {
        self.is_valid().then(|| (u64::MAX >> (64 - self.count())) << self.first_location)
    }

    /// Expand only a validated declaration, in element then column order.
    pub fn leaves(self) -> impl Iterator<Item = Self> {
        (self.first_location..self.first_location.saturating_add(self.count())).map(move |location| Self { location, ..self })
    }

    /// Shared declaration and COM admission rule, including unknown raw tags.
    /// Each containing interface checks uniqueness and direction separately.
    #[inline]
    pub fn is_valid(&self) -> bool {
        use ShaderQualifier as Q;
        self.first_location <= self.location
            && self.location < 64
            && self.location - self.first_location < self.count()
            && self.count() <= 64 - self.first_location
            && (self.columns == 1 || (self.columns <= 4 && self.shape.components >= 2 && self.shape.kind == ShaderScalar::Float32))
            && (1..=4).contains(&self.shape.components)
            && self.vertex_format.is_none_or(|format| {
                self.count() == 1
                    && self.location < Self::limit(GpuShaderStage::Vertex, true)
                    && format
                        .info()
                        .is_ok_and(|info| info.scalar == self.shape.kind && info.components == self.shape.components)
            })
            && match self.shape.kind {
                ShaderScalar::Float32 => matches!(self.qualifier, Q::Flat | Q::PerspectiveCenter | Q::PerspectiveCentroid),
                ShaderScalar::Uint32 | ShaderScalar::Sint32 => self.qualifier == Q::Flat,
                _ => false,
            }
    }
}

/// Independent binding namespaces for one shader stage. The compiler
/// enforces the selected profile and a device can reduce either count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindingLimits {
    /// Paired image and sampler locations, dense from zero.
    pub textures: u32,
    /// Uniform block locations, dense from zero.
    pub uniforms: u32,
}

impl BindingLimits {
    /// Upper bound for one stage before applying the device limits.
    pub const MAX: Self = Self { textures: 16, uniforms: 12 };
    /// Occupancy of a nonempty interval within a single stage and class.
    /// Check both ends before shifting. Build the low bits at double
    /// width so the full sixteen-slot declaration is representable.
    pub fn mask(slot: u32, count: u32, limit: u32) -> Option<u16> {
        if count == 0 || slot.checked_add(count)? > limit.min(16) {
            return None;
        }
        Some((((1u32 << count) - 1) << slot) as u16)
    }
    /// Maximum expanded binding rows in a single selected entry.
    pub const fn total(self) -> u32 {
        self.textures + self.uniforms
    }
}

/// Uniform metadata copied out of compiler IR before publication.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Uniform {
    /// Stage-local slot below the uniform block limit.
    pub slot: u32,
    /// Exact WGSL uniform byte length; native end padding is separate.
    pub byte_len: u32,
    /// Native block name only for GLSL; absent for other targets.
    pub gl_block: Option<String>,
}

/// Both stages share a GL program. Their global uniform names must be
/// disjoint even when the stages came from independent providers.
fn glsl_prefix(stage: GpuShaderStage) -> &'static str {
    if stage == GpuShaderStage::Vertex { "vs" } else { "fs" }
}

impl Uniform {
    /// Stage-qualified block name for this logical slot.
    pub fn glsl_name(stage: GpuShaderStage, slot: u32) -> String {
        format!("nc_{}_ubo_{slot}", glsl_prefix(stage))
    }
}

/// Combined texture/sampler binding in emitted GLSL.
#[derive(Clone, Debug, PartialEq)]
pub struct SampledTexture {
    /// Portable slot and the union of image operations reachable from the entry.
    pub info: abi::ShaderSampledTextureInfo,
    /// Native combined-sampler name only for GLSL; absent for other targets.
    pub gl_name: Option<String>,
}

impl SampledTexture {
    /// Native uniform name for one expanded paired slot. Arrays require
    /// deterministic names because the public getter exports the first one.
    pub fn glsl_name(stage: GpuShaderStage, slot: u32) -> String {
        format!("nc_{}_tex_{slot}", glsl_prefix(stage))
    }
    /// Contiguous range of shader-visible pairs after import validation.
    pub fn slots(&self) -> std::ops::Range<u32> {
        self.info.slot..self.info.slot + self.info.count
    }
}

/// Validated CPU artifacts; immutable snapshots may outlive the public shader owner.
#[derive(Debug)]
pub struct Shader {
    /// Selected graphics stage.
    pub stage: GpuShaderStage,
    /// The fragment wrapper imports the rasterized position.
    pub fragment_position: bool,
    /// The fragment wrapper imports the facing flag.
    pub front_facing: bool,
    /// At least one reachable statement can terminate the fragment.
    pub uses_discard: bool,
    /// The fragment shader supplies its own depth on surviving paths.
    pub writes_depth: bool,
    /// Vertex output sets the rasterized point size in pixels.
    pub writes_point_size: bool,
    /// Fragment input uses the normalized top-left point coordinate.
    pub reads_point_coord: bool,
    /// The selected stage receives the clamped viewport depth range.
    pub reads_depth_range: bool,
    /// Selected source entry used for report identity and emitted by SPIR-V.
    /// WGSL uses a generated symbol and supplies one entry for the selected stage.
    pub entry: String,
    /// Exactly one complete backend artifact; no parallel or fallback representation.
    pub code: ShaderCode,
    /// Active uniform blocks in this entry point only.
    pub uniforms: Vec<Uniform>,
    /// Active texture/sampler pairs in this entry point only.
    pub textures: Vec<SampledTexture>,
    /// Location-based inputs, including vertex attributes or fragment varyings.
    pub inputs: Vec<IoLocation>,
    /// Location-based outputs. Fragment colors retain their original attachment indices.
    pub outputs: Vec<IoLocation>,
}

impl Shader {
    /// Exact code-payload charge; bounded readers establish arithmetic safety first.
    pub fn byte_len(&self) -> usize {
        self.entry.len() + self.code.byte_len()
    }
}

/// One immutable backend representation. Text and aligned words retain distinct types.
#[derive(Debug, Eq, PartialEq)]
pub enum ShaderCode {
    /// Generated validated WGSL for WGPU.
    Wgsl(String),
    /// Guarded Vulkan words in aligned owned storage.
    SpirV(Vec<u32>),
    /// GLSL ES300 with explicit bounds guards and standard coordinate conventions.
    GlslEs300(String),
}
impl ShaderCode {
    /// Format derived from the actual owned variant, never a separate mutable tag.
    pub fn target(&self) -> ShaderTarget {
        match self {
            Self::Wgsl(_) => ShaderTarget::Wgsl,
            Self::SpirV(_) => ShaderTarget::SpirV,
            Self::GlslEs300(_) => ShaderTarget::GlslEs300,
        }
    }
    /// Exact exported byte length; compiler/import bounds precede construction.
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Wgsl(text) | Self::GlslEs300(text) => text.len(),
            Self::SpirV(words) => words.len() * 4,
        }
    }
    /// Selected WGSL; other variants cannot substitute for this backend.
    pub fn wgsl(&self) -> Option<&str> {
        match self {
            Self::Wgsl(text) => Some(text),
            _ => None,
        }
    }
    /// Selected GLSL ES300; internal intermediate words are never retained here.
    pub fn glsl(&self) -> Option<&str> {
        match self {
            Self::GlslEs300(text) => Some(text),
            _ => None,
        }
    }
    /// Selected aligned SPIR-V; text is never reinterpreted as binary.
    pub fn spirv(&self) -> Option<&[u32]> {
        match self {
            Self::SpirV(words) => Some(words),
            _ => None,
        }
    }
}

/// Portable analysis of typed shader projections and indices.
pub mod access;
/// Checked read-only access to selected typed shader programs.
pub mod ast;
/// Typed arena declarations and the synchronous writer boundary.
pub mod ir;

mod read;
pub use read::PreparedShader;

/// Opt-in portable-profile inputs shared by compiler and GPU acceptance tests.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// Reads one compiler report without consulting shared provider state.
/// A failing text getter cannot replace the original compilation status.
pub fn check_compilation(report: &abi::IShaderCompilationWrapper) -> Result<(), neocogi_platform_contracts::render::abi::RenderError> {
    use neocogi_com_sdk::{ComStringExt, NcStatus};
    use neocogi_platform_contracts::render::abi::RenderError;
    let status = NcStatus::from_code(report.status().into_result().map_err(RenderError::from)?);
    if status.is_ok() {
        return Ok(());
    }
    let message = match report.diagnostic().into_result().and_then(|text| text.to_string_bounded(MAX_DIAGNOSTIC_BYTES)) {
        Ok(text) if !text.is_empty() => text,
        Ok(_) => format!("shader compilation failed: {status}"),
        Err(detail) => format!("shader compilation failed: {status}; error text unavailable: {detail}"),
    };
    Err(RenderError::new(status, message))
}

impl abi::ShaderCompilerWrapper {
    /// Returns complete immutable artifacts or an owned compilation failure.
    /// The COM transport exposes `compile_result`; this facade reads that same report
    /// before returning, so callers never perform a separate last-error lookup.
    pub fn compile(
        &self,
        request: abi::ShaderCompileRequest,
        source: neocogi_com_sdk::NcCopyFromBufferOffset<'_, u8>,
        entry: neocogi_com_sdk::NcCopyFromBufferOffset<'_, u8>,
    ) -> Result<neocogi_com_sdk::ComArc<abi::IShaderCompilationAbi>, neocogi_platform_contracts::render::abi::RenderError> {
        use neocogi_platform_contracts::render::abi::RenderError;
        let report = self
            .compile_result(request, source, entry)
            .into_result()
            .map_err(|status| RenderError::from(status).context("compile shader"))?;
        check_compilation(&report)?;
        Ok(report)
    }
}
