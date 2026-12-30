# Renderer lifetime and storage qualification

30 December 2026 · Linux x86-64 · Dynamic Vulkan `min-size`

This compares `73b7f06` with `07852e3` on
`feat/renderer-lifetime-and-compact-draws`. The [first comparison](renderer-lifetime-2026-12-29.md)
covers the implementation through `bd9059f`, including the baseline failures
and [checks for B1–B9 and P1–P9](renderer-lifetime-2026-12-29.md#what-the-regressions-establish).
This follow-up covers the four later code commits. The two reviewed plan
files have SHA-256 prefixes `534d4bf8` and `38addb8b`.

## Uncapped FPS

| Workload | Pairs | Frames per process | Baseline FPS | Final FPS | Paired change |
|---|---:|---:|---:|---:|---:|
| Triangle | 11 | 6,400 | 3,268.2 | 3,268.8 | −0.06% |
| BrainStem | 7 | 1,100 | 989.9 | 984.9 | +0.14% |
| Damaged Helmet | 9 | 4,200 | 1,317.9 | 1,325.0 | +0.48% |
| Garden | 7 | 800 | 719.5 | 730.5 | +1.11% |
| Glitter | 7 | 800 | 749.5 | 724.5 | −3.71% |
| Print | 7 | 800 | 543.9 | 557.2 | +0.46% |
| 100 appends | 11 | 6,400 | 2,889.5 | 2,901.0 | −1.15% |
| Glitter, extended | 11 | 2,400 | 761.4 | 761.0 | −0.54% |

The [individual trials](renderer-lifetime-2026-12-30.csv) preserve execution
order. Both versions ran with the same Intel Arc MTL GPU, Mesa 26.2.4,
AC power and an 800–2,250 MHz GT0 policy. The GPU adjusted its own
frequency. Both used the same `1.102.0-nightly` compiler, assets, default
sizes and presentation settings. Only one graphics process ran at a time,
with validation, profilers and builds stopped.

Each series warmed up with 20 frames on each deployment and alternated
which version ran first. The two glTF viewers used `--time 1 --no-frame-cap`.
Gallery kept its normal completion policy. The repeated append case uses
100 updates per frame with 64-byte writes and 256-byte spacing. The
harness records presentation times in memory and omits the first 60
intervals from the measured rate. Each FPS column gives the median rate.
The paired percentage is the median of the ratios within the pairs, less
one. Ratios of the column medians can differ from that figure.

The applications collect timestamps in the client. The timed providers
matched the clean deployments byte for byte. The later commits left the
client and viewer library unchanged. The earlier series in the CSV, labelled
`before-query-list-release`, used a 786,304-byte intermediate provider.
It still retained a temporary query binding array after lowering.
Its seven Glitter pairs gave 753.9 → 736.0 FPS and a paired change of
−3.12%. The individual changes ranged from −5.8% to +11.5%.
The extended test used 11 pairs of 2,400 frames on the final provider.

Six main workloads stayed within the approximate 2% target on paired FPS.
Glitter moved by −3.71% in the short run and −0.54% in the extended run.
The longer run measured pooled p50 / p95 intervals of 1.254 / 1.710 ms
on the baseline and 1.266 / 1.707 ms on the candidate.
During that run the harness sampled GT0 about every 100 ms. The median
nonzero clock reading was 600 MHz on the baseline and 650 MHz on the
candidate. The driver reported throttling in 298 of 353 baseline samples
and 288 of 355 candidate samples. The CSV records the number of positive
samples per trial in `throttle_samples`. These readings limit how precisely
we can compare the builds.

### Glitter with a fixed client

A [separate control](renderer-lifetime-2026-12-30-glitter.csv) kept the
same timed Gallery executable and replaced only the provider. Eight
rounds of 1,600 frames used four positions, rotating the order so each
version occupied every position twice. Two labels used exactly the same
final library. Each trial ran in a new process. CPU time covers the whole
process, including startup.

| Provider | Median FPS | Paired change from baseline | Median user + system ms |
|---|---:|---:|---:|
| `73b7f06` | 748.9 | — | 1,150.4 |
| `bd9059f` | 753.4 | +1.06% | 1,144.8 |
| `07852e3` | 739.8 | −1.97% | 1,164.7 |
| `07852e3`, repeated | 726.5 | −1.42% | 1,173.3 |

The two byte-identical copies differed by −2.69% paired in these eight
rounds. The short runs give a reason to keep watching Glitter.
The longer runs and the identical-library comparison leave the magnitude
uncertain. A smaller regression remains possible. Linux restricted
hardware performance counters (`perf_event_paranoid=4`), so these
measurements cannot attribute the difference to a specific CPU function.

## Deployment

Both builds used `cargo xtask build --dynamic --backend vulkan --profile min-size --offline`.
The Python build adds `--shader-python`. Sizes are stripped file bytes.
Application rows use the Python deployment.

| File | Baseline | Final | Change |
|---|---:|---:|---:|
| Platform, default | 740,872 | 742,888 | +2,016 |
| Platform, Python enabled | 784,400 | 786,336 | +1,936 |
| Viewer library | 153,488 | 154,952 | +1,464 |
| BrainStem | 154,040 | 154,040 | 0 |
| Damaged Helmet | 154,056 | 154,056 | 0 |
| Triangle | 139,872 | 141,064 | +1,192 |
| Gallery | 442,696 | 445,424 | +2,728 |
| Serialization library | 106,624 | 106,624 | 0 |

The default Triangle executable is 141,000 bytes. Both providers fit
the exclusive 786,432-byte limit. The Python deployment leaves **96 bytes**
of headroom. The peak RSS reported by GNU time was 1,154,412 KiB for
the clean Python build and 868,796 KiB for the default build with a warm
Cargo cache. Both used up to five Cargo jobs.

Linux loader diagnostics showed both glTF programs initializing
`libnc_platform.so` and `libnc_serialization.so` from their deployment's
`lib/` directory on the baseline and on both final configurations.
The viewer library contains shared application logic, which explains
why the two launchers can keep their old sizes.

The deployed compiler tests loaded both providers with the exclusive
size limit enabled. The default build rejected Python input and the
opt-in build accepted it. The platform rejected older libraries from
`cfea5f5`, `d60c234` and `ef99176` before root acquisition.

## Implementation steps

The [per-revision data](renderer-lifetime-2026-12-30-steps.csv) cover the
baseline and each of the 19 implementation steps through `41a59af`.
The intervening report commit has no executable changes. The final
test commit `07852e3` produced a byte-identical Python-enabled provider.
Each row combines three separate measurements.

* The size is the Python-enabled Vulkan provider for that revision.
  Line counts are cumulative against the baseline.
* The allocator columns repeat the same 1,000-draw uniform recording
  measurement on both rows for a revision. The fixture counts requests
  on the recording thread through sealing, after one-time setup. The
  measurements exclude native driver allocations.
* Each provider ran with the same instrumented clients for five rounds
  of 2,000 frames with 100 appends and 800 frames of Garden. The order
  reversed on alternating rounds. The last three revisions ran as a
  separate group. The CSV reports medians for FPS, frame-time percentiles,
  process peak RSS and CPU time. These short runs show variation across
  builds. For example, the identical providers at `3a3d5ae` and `bd9059f`
  measured 2,809 and 2,950 FPS on the append workload. Use the longer
  paired trials above for the final comparison.

Compact binding arrays in `5f3020d` reduced the recording requests from
3,001 to 25. Total requested bytes fell from 88,152,128 to 438,976.
The peak incremental allocation rose from 239,944 to 259,424 bytes on
the final code. Growing arrays can temporarily require both the old and
new storage. The allocations that remain include new immutable blocks.

The 1,000-iteration query traces each record 16 operations. Rejecting
the final query end and aborting the frame made 22,000 allocations and
15,000 reallocations. Completing the intervals and releasing each block
made 25,000 allocations and 15,000 reallocations. Both traces ended with
zero net heap growth and zero live recording charges. The operation array
still grows on a new recording. Reusing the device scratch does not
eliminate those allocations.

### Reuse and recomputation

The [three-block test](../../crates/platform/src/platform/tests/surface_targets.rs#L1746)
rendered a clear, a sampled draw and a regional clear in each frame. It
submitted frames in pairs and waited for each pair before maintenance.
Across 1,002 frames, each backend needed fresh storage for six block
occurrences. Vulkan retained 1,768 idle bytes, GLES 1,992 and wgpu 1,416.
After the blocks were released, live recording charges returned to zero.
Reserving the full pending budget reclaimed all three backends' idle
storage in their respective tests.

The [recording fixtures](../../crates/platform/src/gpu/record/tests.rs)
counted derived data separately on a test device. These counts measure
work done before native execution.

| Recording input | Observed work |
|---|---|
| Two identical metadata captures per texture format | One 144-byte metadata payload and one reuse |
| Instance counts of 1, 5 and 4 | Three conversions and three hits. The GLES build converted 60 bytes, the Vulkan and wgpu builds 76. Both paths also copied an eight-byte prefix. |
| Converted spans 0 through 63, then 63, 64, 0 | One hit and 66 conversions. Inserting 64 evicted 0 and the last draw regenerated it. |
| Four-vertex triangle fans starting at 7, 7 and 9 | Two generated index lists, one reuse and 48 bytes assembled across two ranges |

### Application allocations

The [client measurements](renderer-lifetime-2026-12-30-clients.csv) compare
`73b7f06` with the final code. Temporary builds wrapped the Rust system
allocator in Gallery and the viewer library. The probes counted successful
requests and frees on the calling thread within each function or operation.
They exclude the separately loaded Platform, native driver and work on other
threads. Each version used its original Vulkan provider, verified byte for
byte. The allocation probes ran separately from the FPS measurements.

Each process rendered 1,010 frames. The first ten frames' worth of calls
in each region were excluded. The glTF viewers used `--time 1 --no-frame-cap`.
Every measured region had the same per-call request count and byte total
on both versions. There were no reallocations or zeroed allocations.

| Region | Calls in 1,000 frames | Requests per call | Requested bytes per call |
|---|---:|---:|---:|
| Gallery attempt reservation | 1,000 per scene | 1 | 120 |
| Gallery stream construction | 2,000 Garden, 2,000 Picking, 1,000 Trails | 1 | 40 |
| Gallery overlay preparation | 1,000 per scene | 11 | 64,058 |
| Trails replay geometry and label | 1,000 → 999 | 1 | 66 |
| Picking pass preparation, excluding stream construction | 1,000 | 4 | 128 |
| Picking ID import after acceptance | 1,000 | 0 | 0 |
| BrainStem scene recording | 1,000 | 63 | 11,968 |
| Damaged Helmet scene recording | 1,000 | 5 | 4,544 |
| Viewer stream construction | 1,000 per viewer | 1 | 40 |
| Remaining viewer submission work, starting at maintenance | 1,000 per viewer | 0 | 0 |

The [overlay](../../examples/gallery/src/overlay.rs#L262) reserves a fresh
64,000-byte canvas every frame. All 64,058 bytes were freed inside that
operation. The [Trails completion](../../examples/gallery/src/scenes/trails.rs#L106)
still validated the final capture during shutdown and skipped making a
new replay geometry for it. Each stream measurement includes taking the
sealed block and wrapping it in a COM object. Nested regions report their
own costs exclusively. A free can fall in a different region from the
allocation, as when submission releases the viewer's 40-byte stream.

## CPU, memory and queue work

Each entry shows baseline → final. The [96 process trials](renderer-lifetime-2026-12-30-process.csv)
used the ordinary deployed applications with three pairs per scene and
frame count. A single-frame process includes loading, setup and shutdown.
For the separate 200-frame runs the table gives median user CPU time,
system CPU time and peak resident memory. These CPU times include all
threads and the same startup and shutdown work. OS and driver caches
were left intact.

| Scene | One-frame process ms | User ms | System ms | RSS MiB |
|---|---:|---:|---:|---:|
| Triangle | 88.0 → 98.9 | 41.2 → 42.4 | 41.2 → 41.5 | 75.7 → 75.3 |
| BrainStem | 185.3 → 175.5 | 199.4 → 177.2 | 110.6 → 92.5 | 90.0 → 90.0 |
| Damaged Helmet | 763.3 → 773.8 | 595.4 → 612.2 | 190.9 → 187.1 | 290.3 → 290.3 |
| Garden | 101.4 → 116.0 | 73.8 → 86.0 | 129.9 → 130.9 | 75.8 → 75.6 |
| Glitter | 104.3 → 112.2 | 77.6 → 82.3 | 122.0 → 120.5 | 75.7 → 75.6 |
| Print | 118.8 → 123.5 | 106.2 → 103.5 | 160.8 → 166.9 | 75.9 → 75.6 |
| Trails | 98.9 → 105.1 | 550.8 → 542.0 | 122.6 → 116.9 | 75.2 → 75.4 |
| Picking | 105.6 → 111.4 | 91.6 → 84.4 | 226.6 → 223.1 | 75.8 → 76.0 |

With five frames per workload, Valgrind Massif sampled aggregate native
stack use. Peak bytes went from 132,784 to 135,808 for Triangle, 133,216
to 137,984 for Garden and Print, and 132,896 to 136,080 for the repeated
append workload. The append test uses the timed Triangle harness.
The runs used `--stacks=yes --heap=no --time-unit=B --peak-inaccuracy=0`.
These figures include driver and runtime threads under instrumentation.
They do not bound the renderer's own stack on other targets.

### Native calls across 100 presented frames

Separate instrumented builds counted calls after ten warm frames.
The counts exclude initial scene setup. Receipt waits include zero-time
polls. A slot wait means Vulkan needed to wait for space before admission.
GLES selection means the provider was asked to make the context current.
The switch count checks whether it was already current before that call.

| Scene | Vulkan submits | Vulkan slot / receipt waits | Vulkan maps | wgpu submits | wgpu write remaps | GLES selections / switches | GLES upload maps |
|---|---:|---:|---:|---:|---:|---:|---:|
| Garden | 100 | 0 / 200 | 0 | 100 | 200 | 5100 / 0 | 200 |
| Glitter | 100 | 0 / 199 | 0 | 100 | 400 | 5800 / 0 | 400 |
| Print | 100 | 0 / 200 | 200 | 100 | 300 | 9900 / 0 | 500 |
| Trails | 100 | 0 / 150 | 300 | 100 | 200 | 4700 / 0 | 300 |
| Picking | 100 | 0 / 203 | 0 | 100 | 400 | 6300 / 0 | 400 |

Garden submitted one graphics operation per frame on both queue-based
backends. The [two-slot test](../../crates/platform/src/gpu/backends/vulkan/surface_tests.rs)
separately holds both slots occupied, checks rejection before acquisition
and verifies subsequent reuse. The FPS tests kept normal Gallery draining.
Trails ran its direct rendering path on wgpu, which lacks transform
feedback. Its counts exclude the optional feedback echo.

An initial instrumented run used cached GLES code without counters and
the wgpu harness treated the Trails capability message as a failed scene.
The table uses a fresh build of all three probes with verified events
and the documented direct rendering path enabled.

## Code and regression coverage

The baseline-to-final source diff uses the [same classification](renderer-lifetime-2026-12-29.md#source-changes)
as the first comparison. It counts test files and test-only Rust syntax
inside production and example files as tests. Documentation and CSV data
are excluded.

| Area | Added | Removed | Net |
|---|---:|---:|---:|
| Production | 7,202 | 3,814 | +3,388 |
| Tests | 6,707 | 964 | +5,743 |
| Examples | 538 | 364 | +174 |

The production increase includes 1,384 shared GPU lines, 840 wgpu,
726 GL/WebGL, 200 Vulkan, 213 for the standalone runner and 25 elsewhere.
The new ownership model removed generic destruction queues. Per-backend
preparation, rollback, completion and storage accounting still increased
total code. The application continues to record views without managing
a frame arena, a GPU fence per resource or the backend's slot numbers.

| Commit | Additional checks |
|---|---|
| `55105d5` | Release builders and receipts during callbacks before the next admission. Exercise a stale sampler, exact vertex intervals, result limits and 1,000 changing texture revisions. |
| `054b571` | Reuse native columns across a complete submission. Preserve private blits, independently delayed uses and cold-budget behavior. |
| `41a59af` | Move the builder's retained block list into preparation. Release logical query ranges before native completion. Charge both source and prepared storage while they coexist. |
| `07852e3` | Retain each direct image or output independently after close. Retry 32 inconclusive waits while a weak Vulkan witness stays live. Close wgpu with two query pools, capture on supported adapters and an outstanding private initialization. |

The viewer fixture rejects each of nine recording and submission calls
separately. It observes an abort only for an open recording, verifies the
first failure, then presents a fresh frame. The SDL fixture delivers A,
two pending quits and B. The runner receives one close request, vetoes it,
delivers B and presents on the original device. It then accepts a fresh
request. The test observes input unregistration and device release before
any subsequent tick.

## Verification and limits

* The renderer library suites passed 424 Vulkan, 403 GLES and 393 wgpu
  tests. Each included the normally ignored graphics tests and filtered
  out 19 clipboard, audio and compiler measurement cases. The Vulkan
  run enabled validation and synchronization checks and reported no
  validation errors or synchronization hazards. GLES used the SDL
  offscreen driver. wgpu used the Intel Vulkan adapter.
* Static Vulkan examples passed 43 tests. The GLES viewer passed 49.
  The Gallery integration test also passed on GLES and wgpu. The Gallery
  library passed three tests, typed buffers five and documentation tests
  twelve. Formatting and Clippy with warnings denied passed for all
  three renderer configurations. Clippy also checked the GLES viewer.
* The complete viewer run passed 22 tests. The contracts passed 74 and
  the allocator fixture passed three. The shader suite passed 115 with
  five ignored, including the deployed plugin checks run separately.
  The xtask suite passed 83 with two ignored.
* The Windows MSVC target passed Cargo checks for the three native
  renderers with test code and for the default DLL, including a separate
  `min-size` DLL check. The glTF importer, viewer and Gallery test code
  passed `cargo check --tests` for MSVC in both the `test` and `min-size`
  profiles. These checks stop before linking or running the Windows
  binaries. Native Windows, macOS and the hosted CI workflow were not
  run in this workspace.
* Chromium with ANGLE and SwiftShader passed the DOM, WebGL Gallery
  and audio suite. The clipboard case started a second request from
  a new window before either reply arrived. Each callback received
  its own payload and was released once. A separate instrumented run
  measured 178,560 bytes of Wasm linear stack use out of 1,048,576.
  This measurement excludes JavaScript and browser native stacks.
* A temporary page harness exercised the release build of the real
  [Gallery host](../../examples/gallery/web/index.html). It vetoed the
  first cancelable close event, allowed another tick, then accepted a
  second event. Posting more requests during close and replaying an old
  animation callback after release produced no extra ticks or frees.
  The observed run took seven ticks, two decisions and one release.
  The final browser suite used ordinary wasm-bindgen output. Hardware
  WebGL and other browser engines remain unverified.

The Vulkan wait regression bounds its injected errors and observes real
completion afterward. A driver that indefinitely returns inconclusive
failures can still block final shutdown. The tests distinguish this
terminal wait from normal frame pacing. The wgpu close test exercises
two pools in one real submission. Separate controlled callback tests
check map failure and delayed success across reuse. The driver controls
the order of callbacks in the real submission.
