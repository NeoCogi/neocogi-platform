# Direct vertex fetch and geometry ownership on 30 December 2026

The comparison starts at `0736dd9` on Linux x86-64 with an Intel Core
Ultra 7 155H. The candidate uses the
[direct input contract](../contracts/GPU_RENDERING.md#vertex-input),
revokes standalone geometry at shutdown and shares appendable buffer
storage between public upload pages and private index pages. The remaining
14 resource tables keep typed slots and a FIFO each.

## Source changes

The counts cover the implementation and qualification notes, excluding
this report and the two accompanying CSV files. Raw counts use
the changed lines from `git diff -U0`. The second set omits empty lines
and lines beginning with a comment marker after trimming whitespace.
Tests include example tests, fixtures, test support and inline test items.
Inline classification uses configuration attributes and item boundaries,
so the split between tests and production Rust is an estimate.

| Group | Added | Removed | Net | Added without comments or blanks | Removed without comments or blanks | Net |
|---|---:|---:|---:|---:|---:|---:|
| Production Rust | 1,228 | 1,412 | −184 | 973 | 1,206 | −233 |
| IDL | 111 | 82 | +29 | 55 | 48 | +7 |
| Tests | 2,600 | 859 | +1,741 | 2,299 | 795 | +1,504 |
| Examples | 44 | 36 | +8 | 42 | 35 | +7 |
| Build and CI | 3 | 1 | +2 | 3 | 1 | +2 |
| Documentation | 253 | 130 | +123 | 228 | 125 | +103 |

Production Rust and IDL together shrink by 155 lines. The largest deletion
is the CPU vertex conversion path. The new tests cover exact storage
formats, stale shader contracts, release inside callbacks, revocation and
page sealing.

## Provider size

Both variants use the [locked CI builds](../../.github/workflows/rust.yml)
with `--profile min-size`, the same linker and rustc 1.102.0-nightly
(`0d885462f`). Sizes in bytes include the whole stripped shared object.
Intermediate rows are development measurements. Each includes the preceding
changes, so differences include linker and optimization effects.

| Stage | Vulkan | Vulkan with Python shader syntax |
|---|---:|---:|
| Before handle migration, `fccdfa1` | 742,888 | 786,336 |
| Branch baseline, `0736dd9` | 755,256 | 798,448 |
| Direct fetch and shader input types | 749,488 | 792,888 |
| Callback handling | 751,856 | 795,224 |
| Standalone geometry and shared page storage | 752,880 | 796,216 |
| Typed table and attachment changes | 753,424 | 796,744 |
| Final implementation | 752,080 | 795,416 |
| Change from branch baseline | −3,176 | −3,032 |

| ELF section | Vulkan baseline | Vulkan final | With Python baseline | With Python final |
|---|---:|---:|---:|---:|
| `.text` | 696,276 | 692,543 | 735,823 | 732,226 |
| `.rodata` | 34,310 | 34,910 | 36,918 | 37,502 |
| `.data.rel.ro` | 12,704 | 12,696 | 13,736 | 13,728 |
| `.rela.dyn` | 2,160 | 2,160 | 2,160 | 2,160 |
| `.relr.dyn` | 248 | 248 | 264 | 264 |

The limit remains **strictly below 786,432 bytes**. The Vulkan provider
passes. The Python-enabled provider exceeds the threshold by 8,984 bytes
and fails the CI size assertion. Running the same compiler plugin test
without the size limit succeeds. The old provider is rejected before
root acquisition. Neither variant beats the pre-migration size.

A discarded prototype separated slot metadata and payloads and moved
more lookup and command work out of line. It measured 742,016 and 785,336
bytes, at the cost of a second vector per active table, 336 more bytes
in the resource manager and extra synchronization between the vectors.
The implementation keeps the simpler single slot vector. The size
target remains open for separate work.

## Functional checks

The serialized Linux library runs selected `gpu::`, `surface_targets` and
`platform::window::egl::tests::callbacks::` with ignored tests included.
Vulkan passed 358 cases, wgpu passed 334 and Glow passed 370. The standard
library runs passed 349, 325 and 337 cases respectively. These selections
overlap. All nine optimized table tests passed with debug assertions off.

The wgpu gallery, 36 glTF viewer tests and shader corpus passed. Chromium
passed the DOM, WebGL gallery and audio regressions. Two failures found
during qualification have dedicated checks. EGL image deletion must
observe the upload fence before expecting release inside a callback.
WebGL preflight must return the same owned context-loss diagnostic as
the earlier submission that observed the loss.

## Allocation and shutdown

The probe used the CPU test driver and a counting system allocator in
a `vulkan,test-support` integration test with platform debug assertions
off. A preallocated owner vector and device setup are outside the burst.
Each row measures 512 live objects, then drops them all and reads live
bytes to collect releases. Peak and retained values are bytes requested
from the allocator, excluding allocator overhead and driver memory.

| Objects | Baseline peak | Final peak | Baseline retained | Final retained |
|---|---:|---:|---:|---:|
| Nonindexed meshes | 371,752 | 263,184 | 330,768 | 17,424 |
| Static U16 meshes | 478,224 | 373,776 | 330,768 | 17,424 |
| U16 meshes with three sets per page | 740,368 | 619,536 | 347,152 | 17,424 |
| 24-byte vertex buffers with an upload page | 546,848 | 530,464 | 124,960 | 108,576 |
| Samplers | 134,160 | 134,160 | 35,856 | 35,856 |
| Aborted frame handles | 57,888 | 57,888 | 27,664 | 27,664 |

Release and collection made zero allocation requests. A second cycle
on each device returned to the same retained size. Keeping the 512
three-set geometry handles **across device shutdown** costs more. The
revoked handles retain 241,760 bytes, up from 32,848. Their empty payload
cells stay allocated until the owners drop. The final drop returns the
probe to zero. The [EGL tests](../contracts/RENDERER_QUALIFICATION.md#direct-vertex-fetch-and-geometry-release-checks)
check that revocation releases native resources while a handle survives.

On this build a mesh shrank from 592 to 400 bytes. Its former 608-byte
slot is gone. Per-mesh accounting includes 480 bytes of metadata before
ranges and indices, including the payload allocation, public owner and
logical weak index entry. The resource manager shrank from 1,544 to
1,496 bytes despite each remaining table growing from 96 to 104 bytes.
The 144-byte buffer version now holds the append state. The 48-byte
writer pool and 32-byte writer rows are gone. A single enum slot for
the remaining resources would still take 120 bytes, compared with
16 for frames or views and 32 for samplers.

## CPU recording and release

The [CPU samples](renderer-direct-fetch-2026-12-30-cpu.csv) use eight
alternating pairs pinned to CPU 2. Each process ran 110 trials per
workload and discarded the first ten. The times below are medians of
the process medians. The change column is the median of the ratios
within pairs. All timing builds used release optimization level 3,
16 codegen units and LTO disabled.

| Operation | Baseline µs | Final µs | Paired change |
|---|---:|---:|---:|
| Record and seal 1,000 procedural draws | 101.03 | 93.23 | −7.7% |
| Record and seal 1,000 clears | 51.34 | 54.20 | +5.4% |
| Release the oldest of 512 samplers | 0.134 | 0.133 | −1.5% |
| Release the newest of 512 samplers | 0.126 | 0.113 | −8.7% |
| Release 32 scattered samplers | 2.161 | 2.107 | −1.8% |
| Release all 512 samplers | 33.896 | 33.401 | −2.1% |

Recording starts after pipeline and uniform binding and includes
`end_view`. Release includes the collecting `live_bytes` call. The clear
slowdown persisted with `MALLOC_TRIM_THRESHOLD_=1000000` (24.67 to
27.46 µs). The control also changed absolute timings substantially.
These measurements do not isolate a single cause.

## Native workloads

The [native samples](renderer-direct-fetch-2026-12-30-native.csv) use six
alternating pairs. Each time includes process startup and shutdown.
RSS is the median of each run's maximum child peak from `wait4`.
The triangle and gallery use static Vulkan. The test executable uses
`vulkan,test-support`, including the CPU recording fixture for append.

| Workload | Baseline s | Final s | Paired change | Baseline KiB | Final KiB |
|---|---:|---:|---:|---:|---:|
| Triangle, 1,600 frames | 0.62513 | 0.63329 | +2.46% | 80,530 | 79,946 |
| Skinning, 240 frames | 0.36835 | 0.38533 | +4.89% | 80,354 | 80,052 |
| Glitter, 180 frames | 0.41323 | 0.42449 | +4.72% | 80,558 | 80,086 |
| Three-block replay, 1,000 frames | 0.46359 | 0.48106 | +2.51% | 81,784 | 81,932 |
| Append and replay 100 draws, 40 processes | 0.34118 | 0.34489 | +0.38% | 12,736 | 12,736 |
| Batch alias rewrite and blit, three processes | 0.41683 | 0.40108 | −2.40% | 82,094 | 81,978 |

The elapsed time ranges overlap in every native workload. Peak RSS
changed by less than 1% in the paired medians. These runs provide local
comparisons, with no claim of a general rendering speedup.
