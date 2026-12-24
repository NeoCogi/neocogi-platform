//! Opt-in heap measurements for compiler unit tests. Only the measuring
//! thread participates. Ordinary library builds keep the caller's allocator.
use super::*;
use neocogi_com_sdk::{ComArc, NC_E_OUT_OF_MEMORY};
use neocogi_platform_contracts::render::shader::{
    ast::ProgramTables,
    ir::{IShaderProgramV1Abi, ProgramExpression},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
};

/// Byte counts describe live requested layouts, excluding allocator headers,
/// the input text, stack frames and any driver or COM runtime startup.
#[derive(Default, Clone, Copy, Debug)]
struct Stats {
    /// All surviving allocations from the start of the run.
    live: usize,
    /// Largest live total since the previous phase boundary.
    peak: usize,
    /// Largest individual allocation, including conversion scratch.
    largest: usize,
    /// Fail the next reservation of this exact size once, if present.
    reject: Option<usize>,
    /// Record any mismatched lifetime without unwinding inside GlobalAlloc.
    mismatch: bool,
}

thread_local! {
    /// A synchronous compiler call and its allocations run on one thread.
    static WATCH:Cell<Option<Stats>>=const{Cell::new(None)};
}

#[global_allocator]
static HEAP: Observer = Observer;

/// Pass through all layout requests with no allocation in the observers.
struct Observer;
impl Observer {
    /// Only the explicit failure fixture arms a one-shot rejection.
    fn reject(bytes: usize) -> bool {
        WATCH
            .try_with(|watch| {
                if let Some(mut stats) = watch.get()
                    && stats.reject == Some(bytes)
                {
                    stats.reject = None;
                    watch.set(Some(stats));
                    true
                } else {
                    false
                }
            })
            .unwrap_or(false)
    }
    /// A successful realloc replaces the old layout atomically from
    /// the caller's perspective. Internal allocator copies are excluded.
    fn update(old: usize, new: usize) {
        let _ = WATCH.try_with(|watch| {
            if let Some(mut stats) = watch.get() {
                stats.mismatch |= stats.live < old;
                stats.live = stats.live.saturating_sub(old).saturating_add(new);
                stats.peak = stats.peak.max(stats.live);
                stats.largest = stats.largest.max(new);
                watch.set(Some(stats));
            }
        });
    }
}
// SAFETY: Layouts and pointers are forwarded unchanged to System. A
// rejected allocation returns null, leaving any original storage live.
// All bookkeeping uses nonallocating, nonpanicking thread-local operations.
unsafe impl GlobalAlloc for Observer {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if Self::reject(layout.size()) {
            return std::ptr::null_mut();
        }
        // SAFETY: the caller supplied this valid nonzero layout.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            Self::update(0, layout.size());
        }
        p
    }
    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        // SAFETY: the pointer came from System under this exact layout.
        unsafe { System.dealloc(p, layout) };
        Self::update(layout.size(), 0);
    }
    unsafe fn realloc(&self, p: *mut u8, layout: Layout, bytes: usize) -> *mut u8 {
        if Self::reject(bytes) {
            return std::ptr::null_mut();
        }
        // SAFETY: the original System pointer and layout are still live.
        let result = unsafe { System.realloc(p, layout, bytes) };
        if !result.is_null() {
            Self::update(layout.size(), bytes);
        }
        result
    }
}

/// Reset on panic before the test harness allocates diagnostic text.
struct Session;
impl Drop for Session {
    fn drop(&mut self) {
        WATCH.set(None);
    }
}

/// Capture each overlapping generation before dropping its predecessor.
/// Deliberately keep printing and assertion allocations outside the probe.
#[test]
#[ignore = "run the native allocation observer outside the sandbox"]
fn selected_program_peak() {
    let mut source = String::from(
        "(module (struct Data (v vec4)) (uniform tint Data fragment 0)
        (fn twice ((a vec4)) (returns vec4) (return (+ a a)))
        (fragment fs () (returns vec4 (location 0)) (var x (. tint v))",
    );
    for _ in 0..512 {
        source.push_str("(set x (twice x))");
    }
    source.push_str("(return x)))");
    let stage = GpuShaderStage::Fragment;
    // Initialize any shared SDK caches before observing lifetimes.
    let warm = prepare(stage, &source, "fs", 65536).unwrap();
    let owner = ComArc::<IShaderProgramV1Abi>::new(warm.program);
    drop(ProgramTables::read(&owner).unwrap());
    drop(owner);

    let boundary = || {
        let s = WATCH.get().unwrap();
        WATCH.set(Some(Stats { peak: s.live, largest: 0, ..s }));
        s
    };
    let session = Session;
    WATCH.set(Some(Stats::default()));
    let root = syntax::parse(&source).unwrap();
    let checked = ir::Module::validate(&root).unwrap();
    drop(root);
    drop(checked.module);
    let check = boundary();
    let rows = optimize::run(&checked.rows).unwrap();
    drop(checked.rows);
    let rewrite = boundary();
    let program = select::freeze(&rows, 1, stage, "fs").unwrap();
    drop(rows);
    let freeze = boundary();
    let storage = program.view().unwrap().header().storage().unwrap();
    let direct = boundary();
    let owner = ComArc::<IShaderProgramV1Abi>::new(program);
    let (header, imported) = ProgramTables::read(&owner).unwrap();
    let transfer = boundary();
    ProgramView::new(header, &imported).unwrap();
    let validate = boundary();
    drop(imported);
    drop(owner);
    let end = boundary();
    drop(session);
    for (phase, s) in [
        ("check", check),
        ("rewrite", rewrite),
        ("freeze", freeze),
        ("direct", direct),
        ("transfer", transfer),
        ("validate", validate),
    ] {
        println!("{phase} live={} peak={} largest={}", s.live, s.peak, s.largest);
    }
    println!("storage={storage:?}");
    assert_eq!(end.live, 0);
    assert!(!end.mismatch);
    assert!(transfer.live >= direct.live + storage.decoded_bytes as usize);
    assert!(transfer.largest >= storage.scratch_bytes as usize);
}

/// Simulate a failed typed reservation without exhausting process memory.
#[test]
#[ignore = "run the native allocation observer outside the sandbox"]
fn reservation_failure_discards_unpublished_rows() {
    let mut rows = Vec::<ProgramExpression>::new();
    let n = 128usize;
    let session = Session;
    WATCH.set(Some(Stats {
        reject: Some(n * size_of::<ProgramExpression>()),
        ..Stats::default()
    }));
    let result = arena::reserve(&mut rows, n);
    let stats = WATCH.get().unwrap();
    drop(session);
    assert!(matches!(result, Err(CompileError::Allocation)));
    assert!(rows.is_empty() && rows.capacity() == 0 && stats.reject.is_none());
    let prepared = prepare(
        GpuShaderStage::Fragment,
        "(module (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))",
        "fs",
        4096,
    )
    .unwrap();
    let owner = ComArc::<IShaderProgramV1Abi>::new(prepared.program);
    let header = owner.header().into_result().unwrap();
    let session = Session;
    WATCH.set(Some(Stats {
        reject: Some(header.expression_count as usize * size_of::<ProgramExpression>()),
        ..Stats::default()
    }));
    let failed = ProgramTables::read(&owner);
    let stats = WATCH.get().unwrap();
    drop(session);
    assert!(matches!(failed, Err(NC_E_OUT_OF_MEMORY)));
    assert!(!stats.mismatch && stats.reject.is_none());
    assert_eq!(stats.live, 0);
    assert!(ProgramTables::read(&owner).is_ok());
}
