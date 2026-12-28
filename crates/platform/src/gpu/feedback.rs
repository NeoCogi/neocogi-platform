//! Transform feedback is a private, nonindexed vertex invocation followed
//! by ordinary raster work when visible. Separating the two preserves source
//! order even if the raster backend rotates triangles for flat interpolation.
//! No capture variant consumes an extra raster varying or runs a fragment.
use super::{
    abi::*,
    native::NativeResources,
    resource::{PipelineVersion, ResourceGroup, MAX_BUFFER_BYTES},
};
use neocogi_com_sdk::{ComOption, ComRef, NcOutputBuffer, NcStatus, NC_E_INVALID_ARG, NC_E_INVALID_TAG, NC_E_OUT_OF_RANGE};
use std::rc::Rc;

/// Only the private sibling may have feedback enabled during a native draw.
pub(crate) enum Pipeline<B: NativeResources> {
    /// No capture declaration.
    Ordinary,
    /// Public original, holding a single independently cached specialization.
    Source(Rc<PipelineVersion<B>>),
    /// Private vertex-only variant with canonical position.
    Capture(Layout),
}
impl<B: NativeResources> Pipeline<B> {
    /// A public pipeline never writes feedback outside an explicit scope.
    pub(crate) fn layout(&self) -> Option<&Layout> {
        if let Self::Capture(layout) = self { Some(layout) } else { None }
    }
    /// Resolve only a public capture-enabled pipeline.
    pub(crate) fn sibling(&self) -> Result<&Rc<PipelineVersion<B>>, NcStatus> {
        if let Self::Source(pipeline) = self {
            Ok(pipeline)
        } else {
            Err(RENDER_E_STATE)
        }
    }
}

/// One immutable declaration per private pipeline.
pub(crate) struct Layout {
    /// Caller-selected organization of the captured records.
    pub(crate) mode: GpuFeedbackMode,
    /// Exact shader specialization and native link order.
    pub(crate) selectors: Vec<GpuFeedbackVarying>,
    /// Trailing zeroes are unused slots.
    strides: [u32; 4],
}
impl Layout {
    /// Validate counts before any bulk producer callback or allocation.
    pub(crate) fn count(state: GpuFeedbackState, limits: &GpuLimits, permissions: RenderGroupPermissions) -> Result<usize, NcStatus> {
        if limits.feedback_buffers == 0 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        if !permissions.allow_feedback {
            return Err(RENDER_E_PERMISSION);
        }
        let max = match state.mode {
            GpuFeedbackMode::Interleaved => limits.feedback_components.min(64),
            GpuFeedbackMode::Separate => limits.feedback_buffers.min(4),
            _ => return Err(NC_E_INVALID_TAG),
        };
        if state.varying_count == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        if state.varying_count > max {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(state.varying_count as usize)
    }
    /// Check every output against the immutable vertex reflection. Both the
    /// compiler and writer repeat the projection check at specialization.
    fn new(state: GpuFeedbackState, selectors: Vec<GpuFeedbackVarying>, shader: &crate::render::shader::Shader, limits: &GpuLimits) -> Result<Self, NcStatus> {
        let mut strides = [0; 4];
        let separate = state.mode == GpuFeedbackMode::Separate;
        if selectors.len() != state.varying_count as usize {
            return Err(NC_E_INVALID_ARG);
        }
        for (i, selector) in selectors.iter().enumerate() {
            if selectors[..i].contains(selector) {
                return Err(NC_E_INVALID_ARG);
            }
            let width = match selector {
                GpuFeedbackVarying::Position => 4,
                GpuFeedbackVarying::PointSize if shader.writes_point_size => 1,
                GpuFeedbackVarying::PointSize => return Err(NC_E_INVALID_ARG),
                GpuFeedbackVarying::Location(id) => u32::from(shader.outputs.iter().find(|l| l.location == *id).ok_or(NC_E_INVALID_ARG)?.shape.components),
            };
            if separate && width > limits.feedback_separate_components {
                return Err(NC_E_OUT_OF_RANGE);
            }
            strides[if separate { i } else { 0 }] += width * 4;
        }
        if strides[0] / 4 > limits.feedback_components {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self { mode: state.mode, selectors, strides })
    }
}

/// Reserve all duplicated declarations before copying. Native variants hold
/// the sibling's receipt even after its public parent is released.
pub(crate) fn pipeline<B: NativeResources>(
    parent: &PipelineVersion<B>,
    group: &ResourceGroup<B>,
    limits: &GpuLimits,
    source: ComRef<'_, IGpuPipelineSourceAbi>,
    bytes: usize,
) -> Result<Pipeline<B>, NcStatus> {
    let ComOption::Some(state) = parent.info.feedback else {
        return Ok(Pipeline::Ordinary);
    };
    let count = Layout::count(state, limits, group.permissions)?;
    let charge = group
        .account
        .bytes(bytes + count * size_of::<GpuFeedbackVarying>() + size_of::<PipelineVersion<B>>())?;
    let mut selectors = NcOutputBuffer::new();
    source.feedback_varyings(selectors.output(0, count)).into_result()?;
    group.ensure_open()?;
    let layout = Layout::new(state, selectors.into_vec(), &parent.vertex.artifact, limits)?;
    let mut info = parent.info;
    info.rasterization.discard = true;
    Ok(Pipeline::Source(Rc::new(PipelineVersion {
        core: parent.core.clone(),
        target_layout: parent.target_layout,
        info,
        feedback: Pipeline::Capture(layout),
        procedural_indices: false,
        input: parent.input.clone(),
        bindings: parent.bindings.clone(),
        vertex: parent.vertex.clone(),
        fragment: parent.fragment.clone(),
        raster: Default::default(),
        variants: Default::default(),
        _charge: Rc::new(charge),
    })))
}

/// One logical operation. A replay uses fresh buffers with this same layout.
pub(crate) struct Plan {
    /// Byte reservations at offset zero. Zero denotes an unused trailing slot.
    pub(crate) capacities: [u64; 4],
    /// Bytes per captured vertex for each slot.
    pub(crate) strides: [u32; 4],
    /// Written prefix measured in whole vertex records.
    pub(crate) records: u32,
    /// Independent points, lines or triangles.
    arity: u32,
}
/// A native invocation writes exactly one disjoint interval per output.
#[derive(Clone, Copy)]
pub(crate) struct Segment {
    /// Local operation in this block.
    pub(crate) operation: u32,
    /// Vertex offset relative to the beginning of this occurrence.
    pub(crate) first: u32,
    /// Complete vertices across all instances.
    pub(crate) records: u32,
    /// Count for PrimitivesWritten, independent of visibility.
    pub(crate) primitives: u32,
}
impl Plan {
    /// A capacity may exceed the written prefix by a partial record.
    pub(crate) fn new<B: NativeResources>(
        pipeline: &PipelineVersion<B>,
        primitive: GpuFeedbackPrimitive,
        capacities: &[u64],
        group: &ResourceGroup<B>,
    ) -> Result<Self, NcStatus> {
        if !B::transform_feedback(&group.target.core) {
            return Err(RENDER_E_UNSUPPORTED);
        }
        if !group.permissions.allow_feedback {
            return Err(RENDER_E_PERMISSION);
        }
        let layout = pipeline.feedback.sibling()?.feedback.layout().ok_or(RENDER_E_STATE)?;
        let (topology, arity) = match primitive {
            GpuFeedbackPrimitive::Points => (GpuPrimitiveTopology::Points, 1),
            GpuFeedbackPrimitive::Lines => (GpuPrimitiveTopology::Lines, 2),
            GpuFeedbackPrimitive::Triangles => (GpuPrimitiveTopology::Triangles, 3),
            _ => return Err(NC_E_INVALID_TAG),
        };
        if pipeline.info.primitive.topology != topology
            || pipeline.info.primitive.restart
            || capacities.len() != layout.strides.iter().filter(|s| **s != 0).count()
        {
            return Err(NC_E_INVALID_ARG);
        }
        let mut slots = [0; 4];
        for (dst, &n) in slots.iter_mut().zip(capacities) {
            if n == 0 || !n.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG);
            }
            if n > MAX_BUFFER_BYTES as u64 {
                return Err(NC_E_OUT_OF_RANGE);
            }
            *dst = n;
        }
        if slots.iter().sum::<u64>() > group.account.limits.feedback_bytes {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(Self {
            capacities: slots,
            strides: layout.strides,
            records: 0,
            arity,
        })
    }
    /// Drop the incomplete tail of each instance independently. No cursor
    /// changes until every slot admits the new record count.
    pub(crate) fn append(&mut self, operation: u32, count: u32, instances: u32) -> Result<Option<Segment>, NcStatus> {
        let primitives = (count / self.arity).checked_mul(instances).ok_or(NC_E_OUT_OF_RANGE)?;
        if primitives == 0 {
            return Ok(None);
        }
        let records = primitives.checked_mul(self.arity).ok_or(NC_E_OUT_OF_RANGE)?;
        let next = self.records.checked_add(records).ok_or(NC_E_OUT_OF_RANGE)?;
        for (&stride, capacity) in self.strides.iter().zip(self.capacities) {
            if u64::from(next) * u64::from(stride) > capacity {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        let first = self.records;
        self.records = next;
        Ok(Some(Segment { operation, first, records, primitives }))
    }
}

use super::budget::{Account, ByteCharge, FeedbackCharge};
use neocogi_com_sdk::NC_E_OUT_OF_MEMORY;

/// Ready CPU bytes are shared across an ordered store, even when the
/// original receipt disappears during submission.
pub(crate) struct Data {
    /// Exact written prefix, in original vertex order.
    pub(crate) bytes: Vec<u8>,
    /// Local authority for same-group export.
    account: Rc<Account>,
    /// Includes retained metadata and the written prefix.
    _storage: ByteCharge,
    /// The native and logical owners share a single capacity debit.
    _capacity: Rc<FeedbackCharge>,
}
impl Data {
    /// No export into another group, including groups on the same device.
    pub(crate) fn authorize<B: NativeResources>(&self, group: &ResourceGroup<B>) -> Result<(), NcStatus> {
        group.ensure_open()?;
        if !Rc::ptr_eq(&self.account, &group.account) {
            return Err(RENDER_E_OWNER);
        }
        if !group.permissions.allow_feedback {
            return Err(RENDER_E_PERMISSION);
        }
        Ok(())
    }
}

/// Metadata is available even when an operation wrote zero vertices.
pub(crate) struct Output {
    /// Bytes and shape of the complete records.
    pub(crate) info: GpuFeedbackInfo,
    /// Not cloned until successful completion.
    pub(crate) data: Rc<Data>,
}

/// Native resources for a single occurrence never alias another occurrence.
#[cfg_attr(feature = "wgpu", allow(dead_code))]
pub(crate) struct Slot {
    /// Guaranteed to fit in a GL signed byte length.
    pub(crate) capacity: u32,
    /// Distance in bytes per vertex.
    pub(crate) stride: u32,
    /// Charge survives pending native work even on failure.
    _storage: ByteCharge,
    /// Capacity stays reserved until the last owner drops.
    _capacity: Rc<FeedbackCharge>,
}

/// One capture draw, indexed by the prepared command map.
#[cfg_attr(feature = "wgpu", allow(dead_code))]
pub(crate) struct Write {
    /// Global slot interval for this occurrence.
    pub(crate) slots: std::ops::Range<usize>,
    /// Records written into each of the slots.
    pub(crate) segment: Segment,
}

/// Prepared before any draw. Kept by the backend through native retirement.
#[derive(Default)]
pub(crate) struct Batch {
    /// Slot order matches the retained result metadata.
    pub(crate) slots: Vec<Slot>,
    /// Pass-wide indices, one per nonempty native feedback invocation.
    pub(crate) writes: Vec<Write>,
}
impl Batch {
    /// Reserve all capacities, native bytes and logical prefixes before
    /// exposing this layout to a backend. Each reservation rolls back on drop.
    pub(crate) fn push(&mut self, account: &Rc<Account>, plan: &Plan, outputs: &mut Vec<Output>) -> Result<std::ops::Range<usize>, NcStatus> {
        let first = outputs.len();
        for (capacity, stride) in plan.capacities.into_iter().zip(plan.strides).take_while(|(n, _)| *n != 0) {
            let byte_len = u64::from(plan.records) * u64::from(stride);
            if byte_len > capacity || stride == 0 {
                return Err(NC_E_OUT_OF_RANGE);
            }
            let charge = account.feedback(capacity)?;
            let storage = account.bytes(byte_len as usize + size_of::<Data>() + size_of::<Output>())?;
            let native = account.bytes(capacity as usize + size_of::<Slot>())?;
            outputs.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            self.slots.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            outputs.push(Output {
                info: GpuFeedbackInfo {
                    byte_len,
                    stride,
                    element_count: plan.records,
                },
                data: Rc::new(Data {
                    account: account.clone(),
                    bytes: super::resource::zeroed(byte_len as usize)?,
                    _storage: storage,
                    _capacity: charge.clone(),
                }),
            });
            self.slots.push(Slot {
                capacity: capacity as u32,
                stride,
                _storage: native,
                _capacity: charge,
            });
        }
        Ok(first..outputs.len())
    }
}
