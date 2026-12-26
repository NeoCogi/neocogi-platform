//! Query scopes are command intervals on a sealed block. A submission
//! assigns new slots per execution, even for two occurrences of that block.
//! Only user draws consume native slots. Clears, including those implemented
//! by drawing a triangle, cannot affect an occlusion result.
use super::{
    abi::*,
    budget::{Account, ByteCharge, PendingCharge, QueryCharge},
    command::Command,
    native::NativeResources,
    record::Block,
    resource::ResourceGroup,
};
use neocogi_com_sdk::{NcStatus, NC_E_DROPPED, NC_E_INVALID_TAG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{
    ops::Range,
    rc::{Rc, Weak},
};

/// A render pass shares one set. This bound also fits wgpu's smallest set limit.
const MAX_SEGMENTS: usize = 4096;
/// Device-wide bound per submission, independent of how groups are partitioned.
const MAX_RESULTS: usize = 65_536;

/// One operation in begin order. Its ordinal is its index in the block.
pub(crate) struct Operation {
    /// The two visibility modes share one exclusion class.
    kind: GpuQuery,
    /// Half-open command interval, closed before sealing.
    commands: Range<usize>,
    /// Retained exactly as long as this logical range.
    _charge: PendingCharge,
}

/// Both classes may overlap but nesting within one class is invalid.
#[derive(Default)]
pub(crate) struct Scopes {
    /// The ordinal of the active visibility test.
    visibility: Option<u32>,
    /// The ordinal of the active feedback count.
    primitives: Option<u32>,
    /// Logical ranges move into the sealed block in begin order.
    pub(crate) operations: Vec<Operation>,
}
impl Scopes {
    /// Admission has no native side effects, including for an empty scope.
    pub(crate) fn begin<B: NativeResources>(&mut self, group: &ResourceGroup<B>, kind: GpuQuery, start: usize) -> Result<u32, NcStatus> {
        if !group.permissions.allow_queries {
            return Err(RENDER_E_PERMISSION);
        }
        let slot = match kind {
            GpuQuery::AnySamplesPassed if !B::exact_occlusion(&group.target.core) => return Err(RENDER_E_UNSUPPORTED),
            GpuQuery::AnySamplesPassed | GpuQuery::AnySamplesPassedConservative => &mut self.visibility,
            GpuQuery::PrimitivesWritten => &mut self.primitives,
            _ => return Err(NC_E_INVALID_TAG),
        };
        if slot.is_some() {
            return Err(RENDER_E_STATE);
        }
        let ordinal = self.operations.len() as u32;
        if ordinal >= group.account.limits.query_count {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let charge = group.account.pending(size_of::<Operation>())?;
        self.operations.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.operations.push(Operation {
            kind,
            commands: start..start,
            _charge: charge,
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
    /// Neither sealing nor stack reset implicitly closes any scope.
    pub(crate) fn balanced(&self) -> Result<(), NcStatus> {
        if self.visibility.is_some() || self.primitives.is_some() {
            Err(RENDER_E_STATE)
        } else {
            Ok(())
        }
    }
}

/// A result is protected by the original controller for its entire lifetime.
struct Occurrence {
    /// Actual stream position, including preceding blocks with no operations.
    block: u32,
    /// The controller may close after issue without cancelling execution.
    open: Weak<()>,
    /// Local operation number indexes this vector.
    values: Vec<Value>,
    /// Admission includes duplicate executions and previously retained results.
    _count: QueryCharge,
    /// Logical storage plus all per-draw result words.
    _bytes: ByteCharge,
}

/// Empty visibility ranges are false. Only active transform feedback can
/// increase a primitive count.
enum Value {
    /// Exact OR over these native results.
    Visibility(Range<usize>),
    /// Complete primitives emitted by the captured draws.
    Primitives(u64),
}

/// The submission owns one read interface to its concrete pass allocation.
/// Command recording keeps typed native references to the same allocation.
pub(crate) trait Reader {
    /// Known native storage per segment. Opaque driver data is excluded.
    fn bytes_per_slot() -> usize
    where
        Self: Sized;
    /// Called only after the frame fence signals. Browser availability can
    /// still lag behind that fence. A false result exposes no partial data.
    fn read(&self, words: &mut [u64]) -> Result<bool, String>;
}

/// Compact per-occurrence map. Entries follow command order and never
/// include the command indices of internal or explicit clear operations.
pub(crate) struct Slots {
    /// First native index assigned to this block in this pass.
    base: u32,
    /// Command positions with a native test.
    commands: Vec<usize>,
    /// Keep the map charged for the lifetime of the prepared commands.
    _storage: ByteCharge,
}
impl Slots {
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

/// Results stay on the exclusive device. No command block retains the
/// submission, a native query or a promise of future execution.
#[derive(Default)]
pub(crate) struct Results {
    /// Stream order with empty blocks omitted.
    occurrences: Vec<Occurrence>,
    /// Preallocated native result words, released with the receipt.
    words: Vec<u64>,
    /// Kept until all native values become available.
    reader: Option<Rc<dyn Reader>>,
}

/// Reserve every deterministic payload before allocating the first vector.
/// Native pool ownership may outlast the result on a failed submission.
struct Admission {
    /// One immutable result per operation.
    count: QueryCharge,
    /// Host result table and segment values.
    logical: ByteCharge,
    /// Native command indices charged until their last recorded use.
    mapping: ByteCharge,
    /// Private names or staging buffers charged to the retained pool.
    native: ByteCharge,
}
impl Admission {
    /// All sizes are bounded by MAX_RESULTS and MAX_SEGMENTS before this call.
    fn reserve(account: &Rc<Account>, operations: usize, segments: usize, native_bytes: usize) -> Result<Self, NcStatus> {
        let count = account.queries(operations as u32)?;
        let logical = account.bytes(size_of::<Occurrence>() + operations * size_of::<Value>() + segments * size_of::<u64>())?;
        let mapping = account.bytes(segments * size_of::<usize>())?;
        let native = account.bytes(segments.checked_mul(native_bytes).ok_or(NC_E_OUT_OF_RANGE)?)?;
        Ok(Self { count, logical, mapping, native })
    }
}

/// The same physical visibility test drives allocation and command assignment.
/// Outward rounding preserves every nonempty logical intersection.
fn visible<B: NativeResources>(command: &Command<B>, size: Size) -> Result<bool, NcStatus> {
    let Command::Draw(draw) = command else { return Ok(false) };
    Ok(super::scope::physical_rect(draw.clip, size, size)?.is_some() && super::scope::physical_rect(draw.viewport, size, size)?.is_some())
}

impl Results {
    /// Allocate all per-execution results before the first target acquisition.
    /// A host call without a submission receipt cannot export query results.
    pub(crate) fn prepare<B: NativeResources, Q: Reader + 'static>(
        destination: Option<&mut Self>,
        blocks: &[Rc<Block<B>>],
        size: Size,
        allocate: impl FnOnce(u32, Vec<ByteCharge>) -> Result<Rc<Q>, String>,
    ) -> Result<Vec<Binding<Q>>, RenderError> {
        if blocks.iter().all(|block| block.operations.is_empty()) {
            return Ok(Vec::new());
        }
        let results = destination.ok_or(RENDER_E_STATE)?;
        let mut layout = Vec::new();
        let mut native = Vec::new();
        let mut total = 0;
        for (index, block) in blocks.iter().enumerate().filter(|(_, b)| !b.operations.is_empty()) {
            total += block.operations.len();
            if total > MAX_RESULTS {
                return Err(NC_E_OUT_OF_RANGE.into());
            }
            let (slots, storage) = results.append(block, index as u32, size, Q::bytes_per_slot())?;
            if !slots.commands.is_empty() {
                layout.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
                native.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
                layout.push((index, slots));
                native.push(storage);
            }
        }
        if results.words.is_empty() {
            return Ok(Vec::new());
        }
        let mut bindings = Vec::new();
        bindings.try_reserve_exact(layout.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let pool = allocate(results.words.len() as u32, native).map_err(|message| RenderError::new(RENDER_E_BACKEND, message))?;
        for (block, slots) in layout {
            bindings.push(Binding { block, pool: pool.clone(), slots });
        }
        results.reader = Some(pool);
        Ok(bindings)
    }

    /// Count segments first. Logical, command and native reservations must
    /// all succeed before creating storage for this execution.
    fn append<B: NativeResources>(&mut self, block: &Block<B>, index: u32, size: Size, native_bytes: usize) -> Result<(Slots, ByteCharge), NcStatus> {
        let group = &block.domain;
        group.ensure_open()?;
        if !group.permissions.allow_queries {
            return Err(RENDER_E_PERMISSION);
        }
        let mut segments = 0;
        for op in block.operations.iter().filter(|op| op.kind != GpuQuery::PrimitivesWritten) {
            for command in &block.commands[op.commands.clone()] {
                if visible(command, size)? {
                    segments += 1;
                    if segments > MAX_SEGMENTS - self.words.len() {
                        return Err(NC_E_OUT_OF_RANGE);
                    }
                }
            }
        }
        let admission = Admission::reserve(&group.account, block.operations.len(), segments, native_bytes)?;
        let mut values = Vec::new();
        let mut slots = Slots {
            base: self.words.len() as u32,
            commands: Vec::new(),
            _storage: admission.mapping,
        };
        values.try_reserve_exact(block.operations.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        slots.commands.try_reserve_exact(segments).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.words.try_reserve_exact(segments).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        for op in &block.operations {
            if op.kind == GpuQuery::PrimitivesWritten {
                values.push(Value::Primitives(0));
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
        self.occurrences.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.occurrences.push(Occurrence {
            block: index,
            open: group.export_lifetime(),
            values,
            _count: admission.count,
            _bytes: admission.logical,
        });
        Ok((slots, admission.native))
    }
    /// Release the native pool as soon as all answers are available.
    pub(crate) fn resolve(&mut self) -> Result<bool, String> {
        if let Some(reader) = &self.reader
            && !reader.read(&mut self.words)?
        {
            return Ok(false);
        }
        self.reader = None;
        Ok(true)
    }
    /// Repeated reads require an open controller and exactly the submitted ordinal.
    pub(crate) fn get(&self, index: GpuResultIndex) -> Result<u64, NcStatus> {
        let i = self
            .occurrences
            .binary_search_by_key(&index.block_index, |o| o.block)
            .map_err(|_| NC_E_OUT_OF_RANGE)?;
        let occurrence = &self.occurrences[i];
        if occurrence.open.strong_count() == 0 {
            return Err(NC_E_DROPPED);
        }
        match occurrence.values.get(index.operation as usize).ok_or(NC_E_OUT_OF_RANGE)? {
            Value::Visibility(range) => Ok(u64::from(self.words[range.clone()].iter().any(|v| *v != 0))),
            Value::Primitives(count) => Ok(*count),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A simulated two-buffer resolve has three distinct allocation lifetimes.
    /// Reject one byte short before creating any backing, including the CPU words.
    #[test]
    fn query_bytes_follow_results_commands_and_native_allocations() {
        let logical = size_of::<Occurrence>() + 2 * size_of::<Value>() + 3 * size_of::<u64>();
        let mapping = 3 * size_of::<usize>();
        let native = 3 * 16;
        let exact = (logical + mapping + native) as u64;
        for limit in [exact - 1, exact] {
            let account = Account::new(RenderGroupLimits {
                live_bytes: limit,
                query_count: 2,
                ..Default::default()
            })
            .unwrap();
            let admission = Admission::reserve(&account, 2, 3, 16);
            if limit < exact {
                assert_eq!(admission.err(), Some(NC_E_OUT_OF_RANGE));
                assert_eq!(account.live_bytes(), 0);
                assert!(account.queries(2).is_ok());
                continue;
            }
            let Admission { count, logical, mapping, native: pool } = admission.unwrap();
            assert_eq!(account.live_bytes(), exact);
            assert_eq!(account.queries(1).err(), Some(NC_E_OUT_OF_RANGE));
            drop((count, logical));
            assert!(account.queries(2).is_ok());
            assert_eq!(account.live_bytes(), (3 * size_of::<usize>() + native) as u64);
            drop(mapping);
            assert_eq!(account.live_bytes(), native as u64);
            drop(pool);
            assert_eq!(account.live_bytes(), 0);
        }
    }
}
