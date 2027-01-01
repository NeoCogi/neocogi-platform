//! Query scopes are command intervals on a sealed block. A submission
//! assigns new slots per execution, even for two occurrences of that block.
//! Only user draws consume native slots. Clears, including those implemented
//! by drawing a triangle, cannot affect an occlusion result.
use super::{abi::*, command::Command, native::NativeResources, record::Block, resource::Payload, feedback};
use neocogi_com_sdk::{NcStatus, NC_E_INVALID_TAG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

/// One operation in begin order. Its ordinal is its index in the block.
pub(crate) struct Operation {
    /// The two visibility modes share one exclusion class.
    kind: Kind,
    /// Half-open command interval, closed before sealing.
    commands: Range<usize>,
}

/// The two result families share a single block-local ordinal space.
enum Kind {
    /// An occlusion or primitive query.
    Query(GpuQuery),
    /// Fixed output ranges for this logical capture.
    Feedback(feedback::Plan),
}
/// The registration is weak and must be resolved anew on resume or draw.
struct Active<B: NativeResources> {
    /// Local operation number.
    operation: u32,
    /// Original pipeline, protected against address reuse.
    pipeline: Weak<Payload<crate::gpu::resource::PipelineObject<B>>>,
    /// Paused scopes allow arbitrary intervening draws.
    paused: bool,
}
/// Both classes may overlap but nesting within one class is invalid.
pub(crate) struct Scopes<B: NativeResources> {
    /// The ordinal of the active visibility test.
    visibility: Option<u32>,
    /// Independent of both query classes.
    capture: Option<Active<B>>,
    /// The ordinal of the active feedback count.
    primitives: Option<u32>,
    /// Logical ranges move into the sealed block in begin order.
    pub(crate) operations: Vec<Operation>,
}
impl<B: NativeResources> Default for Scopes<B> {
    fn default() -> Self {
        Self {
            visibility: None,
            capture: None,

            primitives: None,
            operations: Vec::new(),
        }
    }
}
impl<B: NativeResources> Scopes<B> {
    /// Admission has no native side effects, including for an empty scope.
    pub(crate) fn begin(&mut self, core: &Rc<B::Core>, kind: GpuQuery, start: usize) -> Result<u32, NcStatus> {
        let slot = match kind {
            GpuQuery::AnySamplesPassed if !B::exact_occlusion(core) => return Err(RENDER_E_UNSUPPORTED),
            GpuQuery::AnySamplesPassed | GpuQuery::AnySamplesPassedConservative => &mut self.visibility,
            GpuQuery::PrimitivesWritten => &mut self.primitives,
            _ => return Err(NC_E_INVALID_TAG),
        };
        if slot.is_some() {
            return Err(RENDER_E_STATE);
        }
        let ordinal = u32::try_from(self.operations.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        self.operations.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.operations.push(Operation {
            kind: Kind::Query(kind),
            commands: start..start,
        });

        *slot = Some(ordinal);
        Ok(ordinal)
    }
    /// Closing one class leaves the other untouched.
    pub(crate) fn end(&mut self, ordinal: u32, end: usize) -> Result<(), NcStatus> {
        let slot = if self.visibility == Some(ordinal) {
            &mut self.visibility
        } else if self.primitives == Some(ordinal) {
            &mut self.primitives
        } else {
            return Err(RENDER_E_STATE);
        };
        self.operations[ordinal as usize].commands.end = end;
        *slot = None;
        Ok(())
    }
    /// Append a capture with no native state. Empty captures retain typed metadata.
    pub(crate) fn begin_capture(
        &mut self,

        pipeline: Weak<Payload<crate::gpu::resource::PipelineObject<B>>>,
        plan: feedback::Plan,
        start: usize,
    ) -> Result<u32, NcStatus> {
        if self.capture.is_some() {
            return Err(RENDER_E_STATE);
        }
        let operation = u32::try_from(self.operations.len()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        self.operations.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.operations.push(Operation {
            kind: Kind::Feedback(plan),
            commands: start..start,
        });
        self.capture = Some(Active { operation, pipeline, paused: false });

        Ok(operation)
    }
    /// Finish the selected operation, including while paused.
    pub(crate) fn end_capture(&mut self, operation: u32, end: usize) -> Result<(), NcStatus> {
        if self.capture.as_ref().is_none_or(|c| c.operation != operation) {
            return Err(RENDER_E_STATE);
        }
        self.operations[operation as usize].commands.end = end;
        self.capture = None;
        Ok(())
    }
    /// Suspend exactly once between resume points.
    pub(crate) fn pause(&mut self) -> Result<(), NcStatus> {
        self.capture.as_mut().filter(|c| !c.paused).ok_or(RENDER_E_STATE)?.paused = true;
        Ok(())
    }
    /// Resume only the original, still-live registration.
    pub(crate) fn resume(&mut self, pipeline: &Weak<Payload<crate::gpu::resource::PipelineObject<B>>>) -> Result<(), NcStatus> {
        let c = self.capture.as_mut().ok_or(RENDER_E_STATE)?;
        if !c.paused || !c.pipeline.ptr_eq(pipeline) || pipeline.strong_count() == 0 {
            return Err(RENDER_E_STATE);
        }
        c.paused = false;
        Ok(())
    }
    /// Reject internal clear programs and pipeline changes during active capture.
    pub(crate) fn check_binding(&self, pipeline: Option<&Weak<Payload<crate::gpu::resource::PipelineObject<B>>>>) -> Result<(), NcStatus> {
        if let Some(c) = &self.capture
            && !c.paused
            && pipeline.is_none_or(|p| !c.pipeline.ptr_eq(p))
        {
            return Err(RENDER_E_STATE);
        }
        Ok(())
    }
    /// Access only the unpaused cursor.
    pub(crate) fn active(&mut self) -> Option<(u32, &mut feedback::Plan)> {
        let operation = self.capture.as_ref().filter(|c| !c.paused)?.operation;
        let Kind::Feedback(plan) = &mut self.operations[operation as usize].kind else {
            unreachable!()
        };
        Some((operation, plan))
    }
    /// Neither sealing nor stack reset implicitly closes any scope.
    pub(crate) fn balanced(&self) -> Result<(), NcStatus> {
        if self.visibility.is_some() || self.primitives.is_some() || self.capture.is_some() {
            Err(RENDER_E_STATE)
        } else {
            Ok(())
        }
    }
}

/// Immutable occurrence in the issuing device’s submission queue.
struct Occurrence {
    /// Actual stream position, including preceding blocks with no operations.
    block: u32,
    /// Local operation number indexes this vector.
    values: Vec<Value>,
}

/// Empty visibility ranges are false. Only active transform feedback can
/// increase a primitive count.
enum Value {
    /// Exact OR over these native results.
    Visibility(Range<usize>),
    /// Complete primitives emitted by the captured draws.
    Primitives(u64),
    /// A feedback operation has no scalar query result.
    Feedback(Range<usize>),
}

/// The submission owns one read interface to its concrete pass allocation.
/// Command recording keeps typed native references to the same allocation.
pub(crate) trait Reader {
    /// Called only after the frame fence signals. Browser availability can
    /// still lag behind that fence. A false result exposes no partial data.
    fn read(&self, words: &mut [u64]) -> Result<bool, String>;
    /// Resolve written prefixes only after all segment counters agree.
    fn read_feedback(&self, outputs: &mut [feedback::Output]) -> Result<bool, String> {
        if outputs.is_empty() {
            Ok(true)
        } else {
            Err("transform feedback unavailable".into())
        }
    }
}

/// Compact per-occurrence map. Entries follow command order and never
/// include the command indices of internal or explicit clear operations.
pub(crate) struct Slots {
    /// First native index assigned to this block in this pass.
    base: u32,
    /// Command positions with a native test.
    commands: Vec<usize>,
    /// Discard-only draw positions and pass-wide capture indices.
    captures: Vec<(usize, usize)>,
}
impl Slots {
    /// Match one discard-only capture draw.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
    pub(crate) fn capture(&self, command: usize) -> Option<usize> {
        self.captures.binary_search_by_key(&command, |p| p.0).ok().map(|i| self.captures[i].1)
    }
    /// Match a prepared draw without inserting query commands into the raster stream.
    pub(crate) fn index(&self, command: usize) -> Option<u32> {
        self.commands.binary_search(&command).ok().map(|i| self.base + i as u32)
    }
}

/// One native set per pass with disjoint assignments per prepared block.
pub(crate) struct Binding<Q> {
    /// Actual pass position, skipped for blocks without native tests.
    pub(crate) block: usize,
    /// The submission and native command owners retain this allocation independently.
    pub(crate) pool: Rc<Q>,
    /// Logical to native mapping for this occurrence only.
    pub(crate) slots: Slots,
}

/// The device owns unresolved readers until every pass is ready. The receipt
/// then takes the scalar values and completed native capture buffers. Command blocks own neither.
#[derive(Default)]
pub(crate) struct Results {
    /// One pool per subsequent pass. Blits retain an empty position.
    later: Vec<Results>,
    /// Stream order with empty blocks omitted.
    occurrences: Vec<Occurrence>,
    /// Preallocated native result words, released with the receipt.
    words: Vec<u64>,
    /// Capture metadata and completed allocations in pass slot order.
    outputs: Vec<feedback::Output>,
    /// Kept until all native values become available.
    reader: Option<Rc<dyn Reader>>,
}

/// The same physical visibility test drives allocation and command assignment.
/// Outward rounding preserves every nonempty logical intersection.
fn visible<B: NativeResources>(command: &Command<B>, size: Size) -> Result<bool, NcStatus> {
    let Command::Draw(draw) = command else { return Ok(false) };
    if draw.feedback.is_some() || draw.pipeline.info.rasterization.discard {
        return Ok(false);
    }
    Ok(super::scope::physical_rect(draw.clip, size, size)?.is_some() && super::scope::physical_rect(draw.viewport, size, size)?.is_some())
}

impl Results {
    /// Allocate all per-execution results before the first target acquisition.
    /// A host call without a submission receipt cannot export query results.
    pub(crate) fn prepare<B: NativeResources, Q: Reader + 'static>(
        destination: Option<&mut Self>,
        blocks: &[Rc<Block<B>>],
        size: Size,

        allocate: impl FnOnce(u32, feedback::Batch) -> Result<Rc<Q>, String>,
    ) -> Result<Vec<Binding<Q>>, RenderError> {
        if blocks.iter().all(|block| block.operations.is_empty()) {
            return Ok(Vec::new());
        }
        let results = destination.ok_or(RENDER_E_STATE)?;
        let mut layout = Vec::new();

        let mut batch = feedback::Batch::default();

        for (index, block) in blocks.iter().enumerate().filter(|(_, b)| !b.operations.is_empty()) {
            let slots = results.append(block, u32::try_from(index).map_err(|_| NC_E_OUT_OF_RANGE)?, size, &mut batch)?;
            if !slots.commands.is_empty() || !slots.captures.is_empty() {
                layout.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;

                layout.push((index, slots));
            }
        }

        if results.words.is_empty() && batch.writes.is_empty() {
            return Ok(Vec::new());
        }
        let mut bindings = Vec::new();
        bindings.try_reserve_exact(layout.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let pool = allocate(results.words.len() as u32, batch).map_err(|message| RenderError::new(RENDER_E_BACKEND, message))?;
        for (block, slots) in layout {
            bindings.push(Binding { block, pool: pool.clone(), slots });
        }
        results.reader = Some(pool);
        Ok(bindings)
    }

    /// Count segments first. Logical, command and native reservations must
    /// all succeed before creating storage for this execution.
    fn append<B: NativeResources>(&mut self, block: &Block<B>, index: u32, size: Size, batch: &mut feedback::Batch) -> Result<Slots, NcStatus> {
        let mut segments = 0;
        for op in block
            .operations
            .iter()
            .filter(|op| matches!(op.kind,Kind::Query(k) if k!=GpuQuery::PrimitivesWritten))
        {
            for command in &block.commands[op.commands.clone()] {
                if visible(command, size)? {
                    segments += 1;
                    if segments > u32::MAX as usize - self.words.len() {
                        return Err(NC_E_OUT_OF_RANGE);
                    }
                }
            }
        }
        let captures = block
            .commands
            .iter()
            .filter(|cmd| matches!(cmd,Command::Draw(draw) if draw.feedback.is_some()))
            .count();
        let mut values = Vec::new();
        let mut slots = Slots {
            base: self.words.len() as u32,
            commands: Vec::new(),
            captures: Vec::new(),
        };
        slots.captures.try_reserve_exact(captures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        batch.writes.try_reserve(captures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        values.try_reserve_exact(block.operations.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        slots.commands.try_reserve_exact(segments).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.words.try_reserve(segments).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        for op in &block.operations {
            if let Kind::Feedback(plan) = &op.kind {
                let range = batch.push(plan, &mut self.outputs)?;
                let mut written = 0u32;
                for position in op.commands.clone() {
                    if let Command::Draw(draw) = &block.commands[position]
                        && let Some(segment) = draw.feedback
                    {
                        if segment.operation as usize != values.len() || segment.first != written {
                            return Err(RENDER_E_STATE);
                        }
                        written = written.checked_add(segment.records).ok_or(NC_E_OUT_OF_RANGE)?;
                        slots.captures.push((position, batch.writes.len()));
                        batch.writes.push(feedback::Write { slots: range.clone(), segment });
                    }
                }
                if written != plan.records {
                    return Err(RENDER_E_STATE);
                }
                values.push(Value::Feedback(range));
                continue;
            }
            if matches!(op.kind, Kind::Query(GpuQuery::PrimitivesWritten)) {
                let mut count = 0u64;
                for command in &block.commands[op.commands.clone()] {
                    if let Command::Draw(draw) = command
                        && let Some(segment) = draw.feedback
                    {
                        count = count.checked_add(u64::from(segment.primitives)).ok_or(NC_E_OUT_OF_RANGE)?;
                    }
                }
                values.push(Value::Primitives(count));
                continue;
            }
            let start = self.words.len();
            for command in op.commands.clone() {
                if visible(&block.commands[command], size)? {
                    self.words.push(0);
                    slots.commands.push(command);
                }
            }
            values.push(Value::Visibility(start..self.words.len()));
        }
        self.occurrences.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.occurrences.push(Occurrence { block: index, values });
        Ok(slots)
    }
    /// Preallocate all result positions before preparing native pools.
    pub(crate) fn reserve_passes(&mut self, count: usize) -> Result<(), NcStatus> {
        let later = count.saturating_sub(1);
        self.later.try_reserve_exact(later).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.later.resize_with(later, Self::default);
        Ok(())
    }
    /// The first result stays inline for ordinary submissions.
    pub(crate) fn pass(&mut self, index: usize) -> &mut Self {
        if index == 0 { self } else { &mut self.later[index - 1] }
    }
    /// Route a public result coordinate before interpreting block-local ordinals.
    pub(crate) fn at(&self, index: GpuResultIndex) -> Result<&Self, NcStatus> {
        if index.pass_index == 0 {
            Ok(self)
        } else {
            self.later.get(index.pass_index as usize - 1).ok_or(NC_E_OUT_OF_RANGE)
        }
    }
    /// Release the native pool as soon as all answers are available.
    pub(crate) fn resolve(&mut self) -> Result<bool, String> {
        if let Some(reader) = &self.reader
            && (!reader.read(&mut self.words)? || !reader.read_feedback(&mut self.outputs)?)
        {
            return Ok(false);
        }
        self.reader = None;
        for pass in &mut self.later {
            if !pass.resolve()? {
                return Ok(false);
            }
        }
        Ok(true)
    }
    /// Repeated reads require exactly the submitted occurrence and ordinal.
    fn value(&self, index: GpuResultIndex) -> Result<&Value, NcStatus> {
        let i = self
            .occurrences
            .binary_search_by_key(&index.block_index, |o| o.block)
            .map_err(|_| NC_E_OUT_OF_RANGE)?;
        let occurrence = &self.occurrences[i];
        occurrence.values.get(index.operation as usize).ok_or(NC_E_OUT_OF_RANGE)
    }
    /// Look up an exact slot, never a slot belonging to a neighboring operation.
    pub(crate) fn output(&self, index: GpuResultIndex, slot: u32) -> Result<&feedback::Output, NcStatus> {
        let Value::Feedback(range) = self.value(index)? else {
            return Err(neocogi_com_sdk::NC_E_INVALID_ARG);
        };
        self.outputs[range.clone()].get(slot as usize).ok_or(NC_E_OUT_OF_RANGE)
    }
    /// Query selectors cannot alias feedback ordinals.
    pub(crate) fn get(&self, index: GpuResultIndex) -> Result<u64, NcStatus> {
        match self.value(index)? {
            Value::Visibility(range) => Ok(u64::from(self.words[range.clone()].iter().any(|v| *v != 0))),
            Value::Primitives(count) => Ok(*count),
            Value::Feedback(_) => Err(neocogi_com_sdk::NC_E_INVALID_ARG),
        }
    }
}
