//! Test-only scalar counts of derived graphics work on the calling thread.
//! No trace allocation or borrow crosses a renderer call.
use std::cell::Cell;

/// Independent counters distinguish repeated capture, growth and cache reuse.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counts {
    /// Generated stage records, including GL default-uniform data.
    pub metadata_records: u64,
    /// Existing packed uniform blocks reused by a later draw.
    pub metadata_hits: u64,
    /// Bytes copied into new private uniform blocks.
    pub metadata_bytes: u64,
    /// Whole converted spans reused without expanding any more records.
    pub conversion_hits: u64,
    /// New streams, including replacements with a longer prefix.
    pub conversions: u64,
    /// Bytes generated from input records, excluding reused prefixes.
    pub converted_bytes: u64,
    /// Bytes copied from an earlier, shorter converted prefix.
    pub conversion_prefix_bytes: u64,
    /// Actual derived index ranges processed, including procedural work.
    pub assembled_ranges: u64,
    /// Bytes of generated indices, excluding reserved but unwritten tails.
    pub assembled_bytes: u64,
    /// Reuses of an existing procedural list.
    pub ramp_hits: u64,
    /// Fresh procedural lists. Their indices also contribute to assembly.
    pub ramps: u64,
    /// Existing selected mip versions reused while still live.
    pub mip_hits: u64,
    /// New selected mip versions successfully published.
    pub mip_selections: u64,
    /// Tight bytes visible through those intervals.
    pub mip_visible_bytes: u64,
    /// Total charges for those intervals, including expansion or prefix.
    pub mip_reserved_bytes: u64,
    /// Reused regional clear pipelines.
    pub clear_hits: u64,
    /// Successfully specialized regional clear pipelines.
    pub clear_builds: u64,
    /// Largest simultaneous count in a single observed clear cache.
    pub max_clear_entries: usize,
}

thread_local! {
    static CURRENT:Cell<Option<Counts>>=const{Cell::new(None)};
}

/// Observe work in a scoped operation. Nested and unwinding probes restore
/// the previous trace, matching the other testing helpers.
pub fn measure<T>(run: impl FnOnce() -> T) -> (T, Counts) {
    struct Restore(Option<Counts>);
    impl Drop for Restore {
        fn drop(&mut self) {
            CURRENT.set(self.0);
        }
    }
    let _restore = Restore(CURRENT.replace(Some(Counts::default())));
    let result = run();
    (result, CURRENT.take().unwrap())
}

/// Record scalar data only, without retaining resource owners or charge guards.
pub(crate) fn record(update: impl FnOnce(&mut Counts)) {
    if let Some(mut counters) = CURRENT.get() {
        update(&mut counters);
        CURRENT.set(Some(counters));
    }
}

#[test]
fn nested_counts_leave_the_outer_trace_intact() {
    let (inner, outer) = measure(|| {
        record(|counts| counts.ramps += 1);
        let (_, inner) = measure(|| record(|counts| counts.assembled_ranges += 2));
        record(|counts| counts.ramps += 1);
        inner
    });
    assert_eq!(inner, Counts { assembled_ranges: 2, ..Counts::default() });
    assert_eq!(outer, Counts { ramps: 2, ..Counts::default() });
}
