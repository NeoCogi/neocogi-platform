//! Generic immutable graphics commands consumed by every concrete backend.
//!
//! Recording resolves public resources into immutable backing versions, without semantic geometry
//! or native callbacks. Trusted UI imports capture actual native images directly. Native
//! lowering retains their allocations and per-use receipts, without public-image COM owners.
use crate::gpu::{abi::*, resource::*};
use std::rc::Rc;

/// One captured vertex/instance stream, with its immutable version and byte base.
pub struct VertexBinding<B: crate::gpu::native::NativeResources> {
    /// Conversions must retain and seal the original upload epoch as well.
    pub(crate) source: Option<Rc<BufferVersion<B>>>,
    /// Pipeline stream slot.
    pub slot: u32,
    /// Exact admitted immutable bytes.
    pub buffer: Rc<BufferVersion<B>>,
    /// Complete records proved by the logical binding, used when repacking.
    pub(crate) records: u32,
    /// Byte base inside that version, aligned before the draw is sealed.
    pub offset: u64,
}

/// Element interpretation selected by the typed geometry constructor.
#[derive(Clone, Copy, Eq, PartialEq, Debug)]
pub enum IndexFormat {
    /// Two-byte little-endian element.
    U16,
    /// Four-byte little-endian element.
    U32,
}

impl IndexFormat {
    /// Byte stride of one backend element, after any widening.
    pub(crate) fn width(self) -> usize {
        match self {
            Self::U16 => 2,
            Self::U32 => 4,
        }
    }
}

/// Geometry owns this whole allocation. The draw range selects physical
/// elements within it, with zero base vertex and first instance.
pub struct IndexBinding<B: crate::gpu::native::NativeResources> {
    /// Exact admitted immutable index bytes.
    pub buffer: Rc<BufferVersion<B>>,
    /// Explicit unsigned element width.
    pub format: IndexFormat,
}

/// Fixed dependency on the exact earlier output. Replaying a block resolves
/// this identity against that invocation, never against a cached image.
pub struct PassInput {
    /// Operation position including blits.
    pub(crate) producer: u32,
    /// Physical shader location or depth.
    pub(crate) point: GpuAttachmentPoint,
    /// Private registration shared with the target selection.
    pub(crate) storage: attachment::Attachment,
    /// Sampling interpretation validated at bind time.
    pub(crate) desc: GpuTextureDesc,
    /// Descriptor capacity retained during native lowering.
    pub(crate) charge: BackingCharge,
}
/// Ordinary immutable texture or an invocation-local producer dependency.
pub enum SampleSource<B: crate::gpu::native::NativeResources> {
    /// A persistent captured version.
    Texture(Rc<TextureVersion<B>>),
    /// Only valid inside a compatible ordered batch.
    Pass(Rc<PassInput>),
}
impl<B: crate::gpu::native::NativeResources> SampleSource<B> {
    /// Reflection and sampler compatibility are fixed at recording.
    pub fn desc(&self) -> GpuTextureDesc {
        match self {
            Self::Texture(v) => v.desc(),
            Self::Pass(input) => input.desc,
        }
    }
    /// A pass result never has a CPU-authored payload.
    pub fn pixels(&self) -> Option<&[u8]> {
        match self {
            Self::Texture(v) => v.pixels(),
            Self::Pass(_) => None,
        }
    }
    /// Preserve either the import or dependency metadata through execution.
    pub(crate) fn receipt(&self) -> BackingCharge {
        match self {
            Self::Texture(v) => v.receipt(),
            Self::Pass(input) => input.charge.clone(),
        }
    }
    /// Identity, aspect and store were checked before backend preparation.
    pub(crate) fn native(&self, preparation: &mut B::Preparation<'_>, outputs: &[crate::gpu::blit::PassImages<B::Image>]) -> Result<Rc<B::Image>, String> {
        match self {
            Self::Texture(v) => v.native(preparation),
            Self::Pass(input) => {
                let images = outputs.get(input.producer as usize).ok_or("missing producer")?;
                match input.point {
                    GpuAttachmentPoint::Color(n) => images.colors.get(n as usize).and_then(Option::as_ref),
                    GpuAttachmentPoint::Depth => images.depth.as_ref(),
                    _ => None,
                }
                .cloned()
                .ok_or_else(|| "missing stored pass output".into())
            }
        }
    }
}

/// Read-only sampled image and sampler versions for one stage/slot.
pub struct SampledBinding<B: crate::gpu::native::NativeResources> {
    /// Graphics stage consuming the pair.
    pub stage: GpuShaderStage,
    /// Stage-local pair slot.
    pub slot: u32,
    /// Exact texture version, independent of public owner liveness after admission.
    pub texture: SampleSource<B>,
    /// Validated output lanes for the native image view or shader tables.
    pub(crate) swizzle: [GpuSwizzle; 4],
    /// Immutable filtering/addressing snapshot.
    pub sampler: Rc<SamplerVersion<B>>,
}

/// Exact range of persistent uniform-buffer storage captured by one draw.
pub struct UniformData<B: crate::gpu::native::NativeResources> {
    /// Immutable completed-write capture; the public owner remains independently releasable.
    pub(crate) buffer: Rc<BufferVersion<B>>,
    /// Portable aligned byte base inside the fixed allocation.
    pub(crate) offset: usize,
    /// Exact reflected range consumed by the shader.
    pub(crate) len: usize,
}

/// One stage/slot's validated persistent uniform-buffer range.
pub struct UniformBinding<B: crate::gpu::native::NativeResources> {
    /// Vertex or fragment stage.
    pub stage: GpuShaderStage,
    /// Stage-local uniform slot.
    pub slot: u32,
    /// Inline range holding a shared reference to the captured buffer version.
    pub data: UniformData<B>,
}

/// Validated direct-draw range; restart, indirect draws and nonzero bases are excluded.
#[derive(Clone, Copy, Debug)]
pub enum DrawRange {
    /// Non-indexed list vertices.
    Vertices {
        /// First vertex relative to each stream's captured byte base.
        first: u32,
        /// Number of vertices.
        count: u32,
        /// Number of instances; first instance is zero.
        instances: u32,
    },
    /// Indexed list vertices.
    Indices {
        /// First element relative to the captured index-buffer byte base.
        first: u32,
        /// Number of index elements.
        count: u32,
        /// Number of instances; base vertex and first instance are zero.
        instances: u32,
    },
}

/// Three element ranges inside the owning block or native command list. The
/// 64 MiB command ceiling bounds all offsets. Counts are per draw, including
/// both shader stages and any privately supplied streams or uniforms.
pub(crate) struct BindingRanges {
    /// First vertex, sampled pair and uniform respectively.
    start: [u32; 3],
    /// Occupied records, never the highest shader slot.
    count: [u8; 3],
}

impl BindingRanges {
    /// Construct after emission has produced exactly the expected suffixes.
    pub(crate) fn new(start: [usize; 3], count: [usize; 3]) -> Result<Self, neocogi_com_sdk::NcStatus> {
        if start.iter().any(|&i| i > u32::MAX as usize) || count.iter().any(|&n| n > u8::MAX as usize) {
            return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        }
        Ok(Self {
            start: start.map(|i| i as u32),
            count: count.map(|n| n as u8),
        })
    }

    /// Ranges stay meaningful through vector growth. Only the owner pairs
    /// them with storage, and only after capturing all three arrays.
    pub(crate) fn ranges(&self) -> [std::ops::Range<usize>; 3] {
        std::array::from_fn(|i| {
            let start = self.start[i] as usize;
            start..start + self.count[i] as usize
        })
    }
}

/// Immutable draw state. Inspect its bindings through the owning block's draw_at.
pub struct Draw<B: crate::gpu::native::NativeResources> {
    /// Captured logical pipeline and shader dependencies.
    pub pipeline: Rc<PipelineVersion<B>>,
    /// Only a discard-only capture command writes a subrange of a result.
    pub(crate) feedback: Option<crate::gpu::feedback::Segment>,
    /// Ranges in the owning block's three binding arrays.
    pub(crate) bindings: BindingRanges,
    /// Present exactly for indexed draws.
    pub index: Option<IndexBinding<B>>,
    /// Checked direct-draw counts and offsets.
    pub range: DrawRange,
    /// Host-bounded logical target mapping.
    pub viewport: Rect,
    /// Host-bounded effective logical raster clip.
    pub clip: Rect,
}

/// Borrowed inspection of one draw. Growth has finished before any slice is lent.
pub struct DrawRef<'a, B: crate::gpu::native::NativeResources> {
    /// Immutable command data including pipeline, index and raster bounds.
    pub draw: &'a Draw<B>,
    /// Active streams in physical layout order.
    pub vertex_buffers: &'a [VertexBinding<B>],
    /// Sampled slots in shader binding order.
    pub textures: &'a [SampledBinding<B>],
    /// Public and private uniform ranges.
    pub uniforms: &'a [UniformBinding<B>],
}

impl<B: crate::gpu::native::NativeResources> std::ops::Deref for DrawRef<'_, B> {
    type Target = Draw<B>;
    fn deref(&self) -> &Self::Target {
        self.draw
    }
}

/// One ordered generic operation; all coordinates are already flattened and bounded.
pub enum Command<B: crate::gpu::native::NativeResources> {
    /// Bind complete captured state and issue the selected list draw.
    Draw(Draw<B>),
    /// Exact unblended regional color replacement, independent of drawing pipeline masks.
    ClearColor {
        /// Packed RGBA with red in the least significant byte.
        rgba: u32,
        /// Authorized target clip; never an attachment-wide recorded clear.
        clip: Rect,
    },
    /// Masked replacement inside the effective clip, independent of draw state.
    ClearStencil {
        /// Replacement bits.
        value: u8,
        /// Only bits present in this mask can change.
        mask: u8,
        /// Authorized target clip.
        clip: Rect,
    },
    /// Exact finite normalized regional depth replacement.
    ClearDepth {
        /// Requested attachment value in the inclusive unit interval.
        depth: f32,
        /// Authorized target clip.
        clip: Rect,
    },
}

impl<B: crate::gpu::native::NativeResources> UniformData<B> {
    /// Reads the validated CPU authoring range used for shader admission/testing.
    pub fn bytes(&self) -> &[u8] {
        &self.buffer.bytes().as_slice()[self.offset..self.offset + self.len]
    }
    /// Actual native binding offset; shader data begins at this byte base.
    pub fn offset(&self) -> u64 {
        self.offset as u64
    }
    /// Exact initialized shader range, excluding native allocation padding.
    pub fn byte_len(&self) -> u64 {
        self.len as u64
    }
    /// Uniforms use the same persistent native-buffer lifetime as other linear roles.
    pub fn native(&self, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::Buffer>, String> {
        self.buffer.native(preparation)
    }
}
