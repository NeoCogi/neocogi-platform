# Renderer handle release on 30 December 2026

> Historical measurement. The renderer now uses [direct resource ownership](../architecture/RENDERER_RESOURCE_LIFETIME.md).

The stable-slot implementation reduces the work of finding an old release.
It has a measurable cost for a single newest release and for dropping
a whole table. The results below compare `fccdfa1` with `64621d4`
on the same Linux machine. See the [handle contract](../contracts/GPU_RENDERING.md)
and [qualification cases](../contracts/RENDERER_QUALIFICATION.md#gpu-handle-release).

## Recording and release

These [CPU samples](renderer-handle-release-2026-12-30-cpu.csv) use the
generated device interface with the CPU test driver. Times include
validation, ownership and accounting. For each workload the two middle
columns give the median across eight runs of the median time within each
run. The last column gives the median percentage change within pairs.
Those calculations can differ when system load varies.

| Operation | Baseline µs | Stable slots µs | Paired change |
|---|---:|---:|---:|
| Record and seal 1,000 draws | 152.56 | 150.64 | −1.7% |
| Record and seal 1,000 clears | 57.34 | 79.11 | +38.9% |
| Release the oldest of 512 samplers | 1.040 | 0.198 | −80.6% |
| Release the newest of 512 samplers | 0.137 | 0.182 | +35.1% |
| Release 32 scattered samplers | 4.346 | 3.114 | −27.6% |
| Release all 512 samplers | 45.68 | 48.80 | +7.1% |

The old search started at the end, so its first check could find the
newest release. A final owner now enqueues a slot. Collection visits
that slot directly and unlinks its address if it still owns the mapping.
The additional queue operations apply to every release. Consecutive
commands on one view or page check the most recently published slot
before hashing. Both lookup paths require a matching live owner.

The clear result was sensitive to allocator behavior. The combined
clear and draw process incurred a median of 5,524 minor page faults on
the baseline and 8,469 with stable slots. As a control, setting
`MALLOC_TRIM_THRESHOLD_=1000000` for both processes brought those counts
to about 402 each. In that control the median for 1,000 clears went from
43.28 to 37.51 µs and draws went from 111.66 to 108.73 µs. The repository
retains the default allocator settings. The clear slowdown in the first
table remains relevant to workloads that repeatedly allocate and free
large command arrays.

### Method

Both revisions used Rust `1.102.0-nightly (0d885462f 2026-12-07)` with
the locked dependencies and these temporary release profile overrides.

```sh
export CARGO_PROFILE_RELEASE_LTO=false
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16
export CARGO_PROFILE_RELEASE_OPT_LEVEL=3
cargo test --locked --release -p neocogi-platform --no-default-features \
  --features glow,test-support --test gpu_shader_budget -- \
  --include-ignored --nocapture --test-threads=1
```

The timed copies of the [allocation fixture](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs)
used `Instant` with allocation tracing off. Both used logical CPU 2,
alternating revision order. Each test ran 110 iterations and discarded
the first ten. The CSV gives the median and the 95th sorted sample of
the remaining 100. The process fault count is shared by the two
recording rows in a run and separately by the four sampler rows.

- Start the recording interval in
  `recording_growth_depends_on_arrays_instead_of_command_count` after the
  pipeline and uniform bind. Use 1,000 commands and include `end_view`.
  Take and release the block, end the frame and maintain outside the timer.
- Create 512 default samplers and read live bytes before timing. Start
  the timer just before dropping the chosen owners and stop after reading
  live bytes again, which triggers reclamation. Check the surviving count
  times `size_of::<GpuSamplerDesc>()`. For scattered releases use indices
  `(349 * i + 37 * trial) % 512` for `i` from 0 to 31. Drop the remaining
  owners and collect before the next iteration.
- Repeat both workloads with the allocator control. These short runs
  include timer overhead and local scheduling noise.

### Allocations

The allocation observer counted zero allocation requests in the last
release of 512 real COM samplers and zero in the subsequent CPU cleanup.
The test releases 128 first and the rest in reverse order, then repeats
the cycle. A separate [table test](https://github.com/NeoCogi/neocogi-platform/blob/64621d46e8b6ddd8afbe915f3ce335891e91b736/crates/platform/src/gpu/resource/table/tests.rs)
grows the table with 400 pending releases, fills the reserved queue to
1,025 messages and verifies the exact order and reuse of every slot.

The following totals cover 1,000 warm iterations after first use.
Request counts include reallocations. The number of requests was
unchanged in these workloads. Larger handles increased requested bytes.
The first four cases had zero net growth on both revisions. The last
retained 2,176 bytes on both.

| Work per iteration | Requests on each revision | Baseline requested bytes | Stable slots requested bytes |
|---|---:|---:|---:|
| Begin and cancel | 5,000 | 120,000 | 136,000 |
| Mismatched query and abort | 37,000 | 12,600,000 | 12,616,000 |
| Complete 16 query intervals | 40,000 | 12,848,000 | 12,872,000 |
| Admit 1,000 block occurrences and release the builder | 7,000 | 8,400,000 | 8,408,000 |
| Record 100 views and drop 100 blocks | 702,001 | 44,044,368 | 45,652,368 |

## Process timings and peak memory

The [Vulkan samples](renderer-handle-release-2026-12-30.csv) give elapsed
wall time and peak resident memory for six alternating pairs per workload.
The summary shows medians for each revision and the median elapsed-time
change within pairs. Negative values mean shorter elapsed time.

| Workload | Baseline s | Stable slots s | Paired change | Baseline KiB | Stable slots KiB |
|---|---:|---:|---:|---:|---:|
| triangle | 1.0674 | 1.0696 | +0.26% | 80,050 | 80,110 |
| skinning | 0.5763 | 0.5838 | +2.61% | 80,318 | 80,348 |
| glitter | 0.5136 | 0.5489 | +3.41% | 80,086 | 80,146 |
| replay | 0.7532 | 0.7384 | -1.71% | 81,842 | 81,402 |
| append | 0.3989 | 0.3928 | -0.02% | 12,752 | 12,752 |
| batch | 0.4630 | 0.4740 | +0.88% | 82,090 | 81,774 |

The six workloads had overlapping elapsed-time ranges between revisions.
The two gallery scenes took longer in the paired medians. The largest
increase was 3.41% for Glitter, whose times ranged from 0.466 to 0.577 s
on the baseline and 0.468 to 0.582 s on the candidate. The largest
reduction was 1.71% for replay. The largest absolute change in median peak
resident memory was a 440 KiB decrease for replay. This sample provides
no clear evidence of an overall application speedup.

### Method

The native tests used an Intel Arc Graphics (MTL) adapter on Mesa 26.2.4
and the same release overrides as the CPU tests.

```sh
cargo build --locked --release -p neocogi-platform-examples \
  --no-default-features --features static,vulkan --bin triangle --bin gallery
cargo test --locked --release -p neocogi-platform --no-default-features \
  --features vulkan,test-support --lib --no-run
```

For each pair, launch the baseline first in odd pairs and the candidate
first in even pairs. Time each side with a monotonic clock. For repeated
launches, record the combined elapsed time and the largest single child
peak resident set from Linux `wait4`. Each child runs to completion before
the next starts. The gallery and triangle use the normal display settings.

| CSV workload | Work per side |
|---|---|
| triangle | `triangle 1600` |
| skinning | `gallery --scene skinning --frames 240` |
| glitter | `gallery --scene glitter --frames 180` |
| replay | One run of `three_block_frames_reuse_completed_native_columns_for_a_thousand_frames` |
| append | 40 runs of the CPU fixture `hundred_draws_share_one_refresh_and_replay_without_uploading` |
| batch | Three runs of `reads_exact_earlier_output_across_alias_rewrite_and_blit` |

Run each named test directly from the built library test executable with
`--include-ignored --test-threads=1`. Startup, teardown, driver scheduling
and work unrelated to handle lookup all affect these numbers. Resident
memory includes the application and driver allocations. The measurements
do not isolate GPU memory usage or per-frame latency.
