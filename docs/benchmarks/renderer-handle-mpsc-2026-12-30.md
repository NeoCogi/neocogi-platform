# Fixed slots and standard release channels

> Historical measurement. The renderer now uses [direct resource ownership](../architecture/RENDERER_RESOURCE_LIFETIME.md).

30 December 2026 · Linux x86-64 · `239a3c8` to `df40167`

The [handle](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/resource/table.rs#L22) now stores
a fixed `u32` slot and a standard `mpsc::Sender<u32>`. This removed the custom
release queue and late slot assignment. The tradeoff was more CPU time in
each measured workload and allocator traffic during release.

Both revisions use typed tables and direct geometry ownership. These
measurements are separate from the [unified enum experiment](renderer-unified-enum-2026-12-30.md).

## Change in Rust source

| Scope | Added | Removed | Net |
| --- | ---: | ---: | ---: |
| Production | 68 | 103 | −35 |
| Tests | 153 | 73 | +80 |
| Examples | 0 | 0 | 0 |

Counts include comments and whitespace. They split the eight Rust files
in `git diff --numstat 239a3c8 df40167` by scope, counting the test-only
reservation failure injection and inspection helpers as tests.

## Allocation and shutdown

On each of two cycles the [sampler regression](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs#L245)
dropped 512 public owners and collected their slots. The old preallocated
queue required no allocation requests during release. Standard sends made
17 requests totaling 8,568 bytes each cycle, matching a bare channel on this
toolchain. Collection made zero requests and returned the sampler charge to
zero. Request totals measure allocator traffic. They exclude storage retained from earlier calls.

On this Rust build, `std/src/sync/mpmc/list.rs` stores 31 messages inline
per boxed block. Each `u32` slot with its atomic state occupies 16 bytes on
x86-64. Including the link, a block takes 504 bytes. The 17 requests came
from allocating these blocks. Cloning a sender increments a shared counter.
An isolated allocator check recorded zero requests for 512 sender clones.
The block layout is a toolchain detail, so the test compares against a bare
channel instead of hard-coding its allocation count.

The [teardown regression](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/record/tests/release.rs#L138)
also passed. With a queued release and live application handles, destroying
the device released the physical core and returned resource, storage and
recording charges to zero. The view's separate count reached zero on its
own final drop. See [device destruction](../architecture/COMPONENTS.md#device-destruction).

## CPU results

Times are nanoseconds per sample. The default and trim columns use the
normal process environment and `MALLOC_TRIM_THRESHOLD_=1000000` respectively.
Each change is the median percentage increase across eight matched pairs.
Each time is the median of eight process medians.

| Work | Default queue | Default mpsc | Change | Trim queue | Trim mpsc | Change |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| 1,000 draws | 94,770 | 164,886.25 | +74.3% | 66,962.75 | 137,506.25 | +105.6% |
| 1,000 clears | 55,623.5 | 67,414.5 | +21.3% | 28,051.75 | 39,428.25 | +40.7% |
| Release oldest | 123 | 274 | +125.5% | 129.25 | 275.5 | +114.0% |
| Release newest | 116 | 266.25 | +128.8% | 115 | 263.5 | +128.5% |
| Release 32 scattered | 2,239 | 2,854.5 | +27.3% | 2,229 | 2,862.75 | +28.1% |
| Release all 512 | 33,851.25 | 43,940 | +30.4% | 34,106 | 44,048.25 | +29.5% |
| Create 512 | 66,343.75 | 141,838.25 | +113.4% | 66,568.75 | 142,476.5 | +114.4% |

Recording 1,000 draws cost about 70 additional microseconds in both runs.
These timings cover whole CPU operations and do not predict GPU frame rate.

[Process medians and p95 values](renderer-handle-mpsc-2026-12-30-cpu.csv)
use `typed` for the preallocated baseline and `mpsc` for fixed slots.
Each pair alternated which executable ran first, pinned to logical CPU 2.
Each fresh process discarded ten warmups and measured 100 samples. The 95th
sorted sample gives p95. The [recording fixture](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs#L166)
uses generated COM calls and a CPU test driver. Recording starts after
binding and includes `end_view`. Releases start with 512 samplers, include
collection and use `(i * 349 + trial * 37) % 512` for scattered release.
Creation uses warm storage.

### Cost of checking empty channels

The [uniform fixture](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/testing.rs#L188) keeps
the page alive and drops its temporary buffer before recording. To exclude
that first cleanup from timing, a separate experiment called
[`device.live_bytes()`](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/endpoint/fixture.rs#L421)
after binding and before starting the clock in both builds. Each
[draw check](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/endpoint/encoder.rs#L231) then
[polls 12 tables](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/resource.rs#L251) using
[`try_recv`](https://github.com/NeoCogi/neocogi-platform/blob/df4016736d3ba5162b9fb2444eb5c01f5b641d6a/crates/platform/src/gpu/resource/table.rs#L243).
The two mpsc builds ran in alternating order for eight rounds on CPU 2
with the default allocator. Only the temporary build bypassed this check
in `record_draw`.

| 1,000 draws | Median of process medians |
| --- | ---: |
| Standard mpsc | 166.7 µs |
| Standard mpsc with the draw check bypassed | 94.3 µs |

This isolates polling as the main source of the draw slowdown in this
fixture. The committed implementation keeps the check because resource
selection can trigger releases that need collection before the draw.
The diagnostic does not isolate the cost of creating samplers.

## Vulkan provider size

| Features | Preallocated (B) | mpsc (B) | Change (B) | Limit |
| --- | ---: | ---: | ---: | --- |
| `vulkan` | 752,080 | 758,576 | +6,496 | Both pass |
| `vulkan,shader-python` | 795,416 | 801,928 | +6,512 | Both fail |

The existing strict 768 KiB check requires fewer than 786,432 bytes. The
Python-enabled mpsc provider is 15,496 bytes over the threshold. All four
libraries loaded and exposed the expected compiler with the size check unset.

## Build and verification

Ubuntu 26.04, Intel Core Ultra 7 155H, `rustc 1.102.0-nightly (0d885462f 2026-12-07)`.
The baseline executables from `d0dc9ae` have the same source and build inputs
as `239a3c8`, which changed only documentation and measurement data. Both
timing executables ran again with the same timed functions and inputs,
using release optimization level 3, 16 codegen units and
`CARGO_PROFILE_RELEASE_LTO=false`. The Vulkan builds used the repository's
`min-size` profile for `neocogi-platform-dylib` with default features disabled.

Enabled library tests passed on Glow (340), Vulkan (352) and wgpu (328).
The 14 optimized table and release tests, four allocation tests including the
opt-in warm run, 83 offscreen callback and surface tests, and six wgpu
creation tests passed. WebGL compiled for `wasm32-unknown-unknown`.
The browser suite and full native matrix were outside this run.
