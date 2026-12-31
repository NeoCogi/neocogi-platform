# Renderer lifetime, recording storage and submission

29 December 2026 · Linux x86-64 · Dynamic Vulkan `min-size`

The baseline is `73b7f06`. The candidate is `bd9059f` on
`feat/renderer-lifetime-and-compact-draws`. The [recording](#recording-cost)
and [size](#dynamic-deployment-sizes) results measure different costs.
For 1,000 uniform draws, recording requests fell from 3,001 to 25.
The complete Python-enabled Vulkan provider grew by 1,856 bytes and
has 176 bytes left under the 768 KiB limit. Production grew by 3,179 lines.
Six of seven paired FPS changes stayed within 2%. Print went from
−2.22% in the main series to +1.92% on longer runs.

## Uncapped frame rates

The comparison follows the [previous protocol](frame-uploads-and-batches-2026-12-29.md).
Both deployments used the same assets, default window sizes, presentation
policy, Python-enabled provider and Rust compiler (`1.102.0-nightly`,
`0d885462f`). The GPU was an Intel Arc MTL (`8086:7d55`) running Mesa
26.2.4. AC was connected. The GT0 policy was 800–2,250 MHz. Actual
frequencies varied. Validation, profiling and other builds were off
for the timings.

The [individual trials](renderer-lifetime-2026-12-29.csv) record execution
order within each pair. Warm both deployments for 20 frames, then alternate
the first deployment. The viewers ran at animation time 1 with
`--no-frame-cap`. Gallery used its ordinary receipt draining behavior.
The 100-append case appends 64 bytes per draw at a 256-byte stride.

The timing harness stores one monotonic timestamp per presented frame
in memory, then writes the samples at exit. Each timed provider matched
the corresponding uninstrumented deployment byte for byte. Skip the first
60 intervals of each process and divide the remaining frame count by
elapsed seconds for that interval. The table shows the two median rates.
The paired change is the median of each pair's candidate-to-baseline
ratio minus one. The last column compares the two overall medians. These
statistics can have opposite signs when the ordering of runs changes.
Percentiles pool the retained intervals. The clock columns give the median
nonzero sample and the number of samples reporting throttling, collected
about every 100 ms. Frame intervals include application and presentation
work. A timing difference alone cannot identify a GPU bottleneck.

| Workload | Pairs | Frames per run | Baseline FPS | Candidate FPS | Paired change | Change of medians |
|---|---:|---:|---:|---:|---:|---:|
| Triangle | 11 | 6,400 | 3,221.0 | 3,220.5 | +0.79% | -0.01% |
| BrainStem | 7 | 1,100 | 958.6 | 956.5 | +1.48% | -0.21% |
| Damaged Helmet | 9 | 4,200 | 1,064.9 | 1,058.9 | -0.65% | -0.56% |
| Garden | 7 | 800 | 733.6 | 734.1 | -1.87% | +0.06% |
| Glitter | 7 | 800 | 754.2 | 750.8 | -0.65% | -0.45% |
| Print | 7 | 800 | 556.1 | 552.0 | -2.22% | -0.75% |
| 100 appends | 11 | 6,400 | 2,836.0 | 2,872.6 | +1.57% | +1.29% |

| Workload | Baseline p50 / p95 ms | Candidate p50 / p95 ms | Baseline MHz (throttled samples) | Candidate MHz (throttled samples) |
|---|---:|---:|---:|---:|
| Triangle | 0.251 / 0.583 | 0.253 / 0.576 | 1,300 (221/222) | 1,250 (220/220) |
| BrainStem | 0.976 / 1.663 | 0.981 / 1.639 | 1,250 (90/92) | 1,250 (89/90) |
| Damaged Helmet | 0.929 / 1.555 | 0.940 / 1.562 | 1,400 (368/419) | 1,400 (369/422) |
| Garden | 1.283 / 1.782 | 1.296 / 1.892 | 725 (68/78) | 700 (73/81) |
| Glitter | 1.275 / 1.846 | 1.264 / 1.810 | 650 (66/79) | 650 (65/79) |
| Print | 1.722 / 2.254 | 1.767 / 2.376 | 600 (89/105) | 600 (88/108) |
| 100 appends | 0.318 / 0.562 | 0.309 / 0.576 | 1,200 (253/254) | 1,200 (249/250) |

### Print follow-up

Print was the only workload outside the approximate 2% paired target
in the final series. The seven changes ranged from −12.94% to +6.23%.
A second series of nine alternating pairs, with 1,600 frames per run,
gave **549.9 → 558.0 FPS** and a **+1.92%** paired change. Pooled p50 /
p95 intervals were 1.760 / 2.333 ms before and 1.718 / 2.242 ms after.
Both median clock samples were 600 MHz. Median process CPU time per
frame including startup went from 0.971 to 0.968 ms (−0.37%) using
`getrusage`. Linux denied access to `perf stat` with
`perf_event_paranoid=4`. The CSV includes user and system CPU milliseconds per frame for
the longer runs only. No hardware cycle attribution is available.

The direction reversed with the longer measurement. The variation
limits confidence in either direction for Print. Power
limits affected both revisions. The CSV retains all three series,
`firstfps`, `finalfps` and `recheck`, with no discarded pairs.
`timed-before` is always the baseline. `timed-after` denotes the intermediate
provider in the first series and the final provider in the other two.

### Before the final Vulkan simplification

The earlier measurement used the same sampling method with the intermediate
Vulkan preparation implementation (787,168-byte provider). It preceded the last
slot simplification and synchronous accounting changes. Each series has
its own baseline runs. Differences between those baselines show how
much the machine varied between runs.

| Workload | Earlier baseline FPS | Earlier candidate FPS | Earlier paired change |
|---|---:|---:|---:|
| Triangle | 3,545.9 | 3,472.3 | -1.47% |
| BrainStem | 876.3 | 876.4 | +0.76% |
| Damaged Helmet | 1,282.1 | 1,289.3 | +0.25% |
| Garden | 614.8 | 616.8 | -0.33% |
| Glitter | 646.3 | 641.0 | +1.78% |
| Print | 476.5 | 476.2 | -0.24% |
| 100 appends | 2,701.6 | 2,828.4 | +1.89% |

## Dynamic deployment sizes

Both configurations used the normal dynamic deployment command, with
`--shader-python` added for the opt-in build.

```sh
cargo xtask build --dynamic --backend vulkan --profile min-size --offline
cargo xtask build --dynamic --backend vulkan --profile min-size --shader-python --offline
```

These are complete stripped file sizes in bytes. The executable rows use
the Python-enabled deployment unless otherwise specified.

| File | Baseline | Candidate | Change |
|---|---:|---:|---:|
| `lib/libnc_platform.so` default | 740,872 | 743,032 | +2,160 |
| `lib/libnc_platform.so` with Python | 784,400 | 786,256 | +1,856 |
| `lib/libnc_viewer.so` | 153,488 | 154,952 | +1,464 |
| `gltf_brainstem` | 154,040 | 154,040 | 0 |
| `gltf_damaged_helmet` | 154,056 | 154,056 | 0 |
| `gallery` | 442,696 | 445,424 | +2,728 |
| `triangle` | 139,872 | 141,064 | +1,192 |
| `lib/libnc_serialization.so` | 106,624 | 106,624 | 0 |
| `lib/libnc_gltf.so` | 566,832 | 566,832 | 0 |
| `lib/libnc_scene_ncb.so` | 307,872 | 307,872 | 0 |

The default candidate Triangle is 141,000 bytes. The candidate build
peaked at 1,182,212 KiB RSS with Python. A subsequent default build
reusing the target directory peaked at 846,096 KiB. These invocations
used up to five Cargo jobs. Build cache state differed. Both providers have
relative relocations and passed the loaded compiler test with the
exclusive 786,432-byte cap. The default build rejected Python source
and the opt-in build accepted it. The latter has only 176 bytes of
headroom. Recheck on compiler or linker upgrades. Loader diagnostics
confirmed that both glTF applications initialized the platform and
serialization libraries from their own `lib/` directory in both candidate
deployments and the timed baseline configuration. Shared presentation
logic lives in `libnc_viewer.so`. Its size can change independently of
the two launchers.

Three real historical platform libraries built from `cfea5f5`, `d60c234`
and `ef99176` were rejected before root acquisition. These probes check
the ABI boundary independently of a current matched deployment.

### Where the size changed

These checkpoints used Vulkan with Python. Whole-program optimization
can change unrelated inlining and layout, so a difference between builds
cannot identify the exclusive cost of a single function.

| Checkpoint | Provider bytes |
|---|---:|
| Baseline `73b7f06` | 784,400 |
| Compact recorded bindings `5f3020d` | 785,232 |
| Builder checks and image export reservation `70ad98b` | 789,096 |
| Direct native ownership through `d04c3a0` | 783,200 |
| Logical replay through `3e52f9c` | 780,240 |
| First local Vulkan slot implementation | 789,680 |
| Intermediate version measured for the first FPS comparison | 787,168 |
| Shared Vulkan slots `8174899` | 784,448 |
| Final synchronous accounting and warning fixes | 786,256 |

The first implementation exceeded the cap by 3,248 bytes. The final
Vulkan design shares two graphics slots between the window and offscreen
work, keeps a single uncertain transfer and stores bindings in dense
columns. The lookup for deduplicating writes stays in place. The final
1,808-byte increase after the slot commit includes exact synchronous
replay accounting and reclamation before stream inspection. The budget
checks and the optional Python frontend remain enabled in the measurement.

## Native work and retained memory

The [consumer test](../../examples/native/tests/gallery.rs) checks that
the light and camera passes in Garden use one explicit graphics queue
submission after initial setup. A separate temporary build counted calls
across 100 presented frames per scene after 10 warm frames. It used the
same scene controls and drained existing reports normally.
The counts exclude presentation and application startup. They include
scene-specific updates, overlay work and receipt checks made by the host.
The wgpu adapter used Vulkan. Its Trails path renders directly without a
transform feedback echo. The GLES fixture used SDL offscreen.

A Vulkan slot wait here is a blocking wait for space before admission.
Receipt waits include polls with zero timeout. A count of 200 calls
does not mean the CPU blocked 200 times. Vulkan maps count
`vkMapMemory` for new backing. wgpu counts asynchronous write remaps
and GLES counts upload mappings. The GLES selection count measures
provider calls. A switch requires a different or absent current context
on entry. These counters use an instrumented build outside the FPS run.

| Scene | Vulkan submits | Vulkan slot / receipt waits | Vulkan maps | wgpu submits | wgpu write remaps | GLES selections / switches | GLES upload maps |
|---|---:|---:|---:|---:|---:|---:|---:|
| Garden | 100 | 0 / 200 | 0 | 100 | 200 | 5100 / 0 | 200 |
| Glitter | 100 | 0 / 200 | 0 | 100 | 400 | 5800 / 0 | 400 |
| Print | 100 | 0 / 200 | 200 | 100 | 300 | 9900 / 0 | 500 |
| Trails | 100 | 0 / 150 | 300 | 100 | 200 | 4700 / 0 | 300 |
| Picking | 100 | 0 / 200 | 0 | 100 | 400 | 6300 / 0 | 400 |

The same GLES trace at `73b7f06` recorded 47 selections per Garden frame,
56 for Glitter, 89 for Print, 45 for Trails and 58 for Picking. The candidate
adds 4, 2, 10, 2 and 5 calls per frame respectively. Both revisions had
zero physical switches in these single-window runs and the same number of
upload maps. Selection still has a provider-call cost. Because a provider
can call back and a different window can become current, removing selection
requires separate multi-window evidence. The paired FPS data cover Vulkan
only.

### Process measurements

The [process trials](renderer-lifetime-2026-12-29-process.csv) compare
the baseline on the left with the candidate on the right.
Medians use three alternating pairs of new processes in the
ordinary uninstrumented deployment. The first numeric column times launch,
one frame and teardown with the file cache left intact. The remaining
columns cover a separate 200-frame run including startup and teardown.
CPU time and peak resident set size come from Linux `wait4`.
`VmStk` sampled at about 3 ms intervals measures the main native stack
mapping. It includes unused space and can miss short-lived changes.

| Scene | First frame process ms | User CPU ms | System CPU ms | Peak RSS MiB | Main stack mapping KiB |
|---|---:|---:|---:|---:|---:|
| Triangle | 83.2 → 66.6 | 33.2 → 36.9 | 40.0 → 37.5 | 75.7 → 75.6 | 144.0 → 148.0 |
| BrainStem | 191.9 → 166.5 | 204.1 → 199.0 | 105.0 → 99.7 | 89.9 → 89.8 | 148.0 → 148.0 |
| Damaged Helmet | 787.7 → 782.7 | 592.5 → 614.7 | 187.9 → 187.5 | 290.7 → 290.5 | 148.0 → 148.0 |
| Garden | 96.3 → 110.8 | 84.9 → 84.1 | 129.8 → 134.7 | 75.6 → 75.4 | 144.0 → 148.0 |
| Glitter | 99.7 → 101.6 | 80.5 → 77.4 | 126.5 → 120.9 | 75.8 → 75.6 | 144.0 → 148.0 |
| Print | 118.5 → 124.0 | 99.5 → 100.6 | 168.3 → 166.0 | 75.5 → 75.9 | 144.0 → 144.0 |
| Trails | 105.8 → 106.8 | 526.5 → 547.1 | 105.6 → 104.5 | 75.7 → 75.7 | 144.0 → 144.0 |
| Picking | 107.0 → 105.0 | 93.6 → 88.7 | 228.6 → 232.0 | 75.4 → 76.0 | 144.0 → 144.0 |

### Object sizes

Rust's `-Zprint-type-sizes` on the selected backend with `test-support`
reported the following byte sizes. These are inline records. Vector
elements, referenced objects and native driver memory are additional.

| Target | Command / draw | Binding ranges | Recorder scratch | Native rows header | Prepared draw |
|---|---:|---:|---:|---:|---:|
| Vulkan x86-64 | 112 / 112 | 16 | 136 | 144 | 96 |
| GLES x86-64 | 112 / 112 | 16 | 136 | 120 | 136 |
| wgpu x86-64 | 112 / 112 | 16 | 136 | 96 | 112 |
| WebGL 2 wasm32 | 96 / 96 | 16 | 84 | 60 | 92 |

The Vulkan `GraphicsSlot` is 24 bytes on this host. The two-element
array does not contain the per-submission command arrays. A separate
test holds both slots occupied after dropping a report, checks that
another receipt request is busy before acquisition and later reuses
the slots after completion. It tests two simultaneous owners with retirement deliberately delayed.
The Gallery timing runs retain their usual drain policy.

## What the regressions establish

The baseline observations below used the diagnostic probes on a private
copy of `73b7f06`. The changes replace the ownership and issue rules the
probes exercised. [Device ownership](../architecture/COMPONENTS.md#window-and-rendering-lifetime)
and the [rendering contract](../contracts/GPU_RENDERING.md) describe the
current behavior. The comparison uses the same public budget and buffer
model on both revisions.

| Finding and area | Baseline observation | Required behavior covered by the new tests |
|---|---|---|
| B1 · wgpu initialization | After 20 create/drop operations the adapter counted 44 allocations, up from four, while the logical charge was zero. | Submit an immutable copy immediately. Retain staging and destination until completion. Bound private initialization by bytes and 64 records. Apply pressure before borrowing more source bytes. |
| B2 · native preparation | Vulkan acquired a drawable before a descriptor failure and the next frame failed. A GLES 276-byte attempt was accepted before its uniform copy failed. | Build private plans before acquisition or the first application write. The GLES test rejects 307 bytes before upload and succeeds at 308. Vulkan faults descriptor planning before acquisition. wgpu retries after restoring a cancelled map. |
| B3 · Vulkan command lifetime | A failed offscreen recording occupied versions despite having no queue owner. | Reset or discard unsubmitted recording before dropping its owners. Exercise begin, recording, end, fence reset and unwind. Preserve submitted or uncertain work until proof. |
| B4 · completion | Rejected native fences consumed 64 public entries. | Distinguish rejection, issue and uncertain issue at the driver call. The 65th rejected attempt still has no outstanding receipt. |
| B5 · vertex conversion | Releasing the source left 44 bytes charged. | Match by pipeline, slot and exact source span. Invalidate all entries for a stale source generation. A recorded draw independently keeps its captured data. |
| B6 · builder capacity | An empty vector retained 960 uncharged bytes. A replacement failed at 240 bytes until manual maintenance. | Reserve before growth, charge actual capacity and sweep dropped builders before admission. The EGL callback can release the sole owner that pays for synchronous inspection. |
| B7 · standalone loads | An undefined load called the stream once and returned the stream error. | Reject before foreign access. Within a batch a load may depend on an earlier store. |
| B8 · image publication | A forced registration failure incurred two real fence waits. | Reserve the result registration before issue. Publish only after successful submission and mandatory cleanup. Vulkan also waits for that image submission. Preserve the earlier image on failure. |
| B9 · packed depth | A stored depth input worked directly but the packed copy failed to bind. | Resolve the stored depth aspect on both routes. Preserve stencil, check the producer and reject discarded or invalid aspects. |

The [recording tests](../../crates/platform/src/gpu/record/tests.rs),
[submission tests](../../crates/platform/src/gpu/endpoint/prepared/tests.rs)
and [native suites](../../crates/platform/src/gpu/backends) cover the
additional challenges from review.

| Challenge | Evidence |
|---|---|
| P1 · pins | Separate a genuine reader from idle cache capacity. A released page becomes writable after its last reader and completion. |
| P2 · early exits | Inject recording, builder, submission and cleanup failures. Check the next attempt, the first failure and preservation of unrelated writers. |
| P3 · private reads | A retry can change the destination. Keep the submitted source alive without retaining a cancelled public write. |
| P4 · escaped commands | Only logical replay survives outside the executor. Three independent snapshots retain their target identity after public handle release. |
| P5 · mip expiry | Rotate four selections, patch, replay both generations and compare the resulting pixels. |
| P6 · staging padding | Check physical pitches, exact limits, competing reservations and retries, including compressed transfers. |
| P7 · reservation failure | Fail replacement and per-column reservations. Old contents remain usable and unsuccessful candidates release their charges. |
| P8 · derived work | Test aligned updates, conversion misses, 65 distinct cache keys, metadata and index generation. The 100-append case expects one contiguous 25,408-byte refresh and none during replay. |
| P9 · repeated use | Charge block capacity once and every execution separately, including duplicates in one stream, separate builders and both occupied graphics slots. Exact fit succeeds and one byte short fails. |

## Recording cost

The [thread-local allocator fixture](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/tests/gpu_shader_budget.rs)
counts heap requests through generated device calls from the first command
through view sealing. Setup, native driver allocation and application scene
construction are outside that interval. The baseline used the same counting
window with its growth threshold relaxed. These are counts of requests,
including any reallocations.

| Commands in one view | Clears before | Clears after | Uniform draws before | Uniform draws after |
|---:|---:|---:|---:|---:|
| 1 | 3 | 2 | 4 | 3 |
| 10 | 21 | 7 | 31 | 13 |
| 100 | 201 | 10 | 301 | 19 |
| 1,000 | 2,001 | 13 | 3,001 | 25 |

On x86-64 a draw and the command enum each occupy 112 bytes. The three
binding ranges occupy 16 bytes inside the draw. A maximum inline binding
set alone would take 2,624 bytes. Command and binding arrays now grow
independently. Replacement temporarily holds both allocations.

| 1,000 commands | Requested bytes | Peak incremental live bytes | Net byte change at return | Allocations freed inside interval |
|---|---:|---:|---:|---:|
| Clears | 341,472 | 226,688 | 112,208 | 11 |
| Uniform draws | 438,976 | 259,424 | 144,176 | 24 |

Neither run made a zero-filled allocation or a reallocation. All requests
succeeded. The net change counts all releases during the interval,
including allocations made before the interval began.
Taking the block, ending the frame, dropping it and maintaining the device
made two further requests for 40 bytes total per run. The separate
100-draw upload fixture sampled pending recording bytes immediately
after each draw. Its maximum sample was 24,296 bytes. This sampling
excludes temporary growth reservations and sealing.

For 1,000 warm repetitions, begin/cancel made 5,000 allocations and
5,000 frees. Admitting 1,000 occurrences of one block and releasing the
builder on every iteration made 7,000 allocations and 7,000 frees. Both
finished at zero net bytes. Admitting 1, 10, 100 or 1,000 occurrences
into a builder took five allocations within the add call in each case.
The corresponding pending charges were 6,232, 60,088, 598,648 and
5,984,248 bytes. Those include execution budget in addition to heap storage.
Recording and dropping 100 independent views 1,000 times made 702,001
requests with no reallocation and a 2,176-byte net increase. Peak
incremental storage measured 43,656 bytes in the final run and 41,464
bytes in two earlier runs. Sealing independent blocks still creates owners.

## Source changes

Counts use the diff from `73b7f06` through the final code revision.
Test directories, fixtures, test support and Rust items guarded by test
attributes count as tests, including tests inside production and example
files. Remaining example files count as examples. Production includes
source, comments and manifests. Documentation and measurement data are
excluded. Inline classification uses Rust syntax spans, so blank lines
between two test items can count toward the surrounding file.

| Category | Added | Removed | Net |
|---|---:|---:|---:|
| Production | 6,914 | 3,735 | +3,179 |
| Tests | 5,772 | 949 | +4,823 |
| Examples | 538 | 364 | +174 |

Production grew by 1,208 shared GPU lines, 836 wgpu, 700 GLES/WebGL,
200 Vulkan, 213 standalone runner and 22 elsewhere. Removing the shared
destruction machinery and duplicate execution paths did not offset the
new per-backend preparation, rollback, accounting and close handling.

## Verification and limits

* Against the reviewed code tree, the renderer library suites passed 416
  tests on Vulkan, 393 on GLES and 383 on wgpu with ignored graphics
  fixtures enabled. Each filtered 19 unrelated clipboard, audio and
  compiler measurement cases. Vulkan synchronization validation reported
  no errors or hazards. wgpu used the Intel Vulkan adapter. The GLES
  fixture used a real ES context.
* Static Vulkan examples passed 43 tests. The Gallery lifecycle and
  rendered-output test also passed on GLES and wgpu. All 22 viewer tests,
  three Gallery library tests, five typed-buffer tests, 12 documentation
  tests and three allocation tests passed. The full contracts run passed
  74 tests. The Python-enabled shader run passed 115 tests with five
  ignored, and xtask passed 83 with two ignored. The deployed plugin
  probes above ran separately.
* Formatting and Clippy with warnings denied passed on the three native
  backends. Windows MSVC cross-checks compiled the platform and test code
  for GLES, Vulkan and wgpu and checked the default DLL. Native Windows
  execution and the hosted CI workflow remain unverified.
* The WebGL platform tests and browser fixtures compiled for wasm32.
  The Gallery web application built in the release profile.
  The browser DOM, WebGL 2 Gallery and audio suite passed in headless
  Chromium with SwiftShader. A pipe adapter forwarded the Snap browser's
  output and exit status to xtask. The first captured run revealed a
  stale expectation that a texture upload would force texture unit zero.
  The updated test verifies the original unit, the page's own texture and
  pixel buffer, every changed unpack setting, name reuse and pixel contents.
  Both the instrumented and unmodified browser fixtures passed.

A separate temporary copy of the debug Wasm module tracked the lowest
linear-memory stack pointer after each stack-pointer assignment. The
initial value was 1,048,576 bytes and peak displacement was 178,480 bytes
across the entire browser suite. This measures Wasm linear stack use,
excluding the JavaScript engine's native call stack. The final run used
the ordinary wasm-bindgen output without instrumentation.

The counts cover specific fixtures. They do not establish that all driver
allocations disappear after warm-up. This run did not collect every
intermediate commit's full performance suite, a native byte-accurate stack
high-water mark, every driver's private allocations or an independent
CPU breakdown for every UI layer. The application comparisons use the
complete delivered scenes. The backend probes isolate explicit calls.
The test suite exercises bounded shutdown failure sequences. A real
Vulkan driver that never returns success or device loss can still block
shutdown indefinitely.
