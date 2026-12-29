# Fixed-capacity uploads and multi-pass submission

29 December 2026 · Linux x86-64 · Dynamic Vulkan `min-size`

The three multi-pass Gallery scenes gained **24.69–39.78%** on paired
frame rates. Triangle, BrainStem and Damaged Helmet stayed within 2%
on paired changes for both the frame interval and whole-process tests.
The 100-append case gained 4.67% against one prepacked upload. Clock
variation limits the precision of the smaller differences. In particular,
BrainStem lost 1.74% paired and 3.36% comparing the separate FPS medians,
then gained 1.39% paired in the whole-process run.

## Builds and sampling

The baseline is `fd1a703`. The candidate is `0ec7c7e` on
`feat/frame-uploads-and-render-batches`. Both used the same glTF assets,
Rust `1.102.0-nightly (0d885462f 2026-12-07)`, Ubuntu 26.04.1 and Intel Arc
Graphics (MTL, `8086:7d55`) with Mesa 26.2.4. The Vulkan driver offered
mailbox presentation, the renderer's first choice. Validation was off for
timing. No build, other benchmark or profiler ran alongside these trials.
Both deployments used the optional Python frontend. Their workloads use
the same shader sources.

```sh
cargo xtask build --dynamic --backend vulkan --profile min-size --shader-python --offline
cd target/min-size
./triangle --backend vulkan 6400
./gltf_brainstem --backend vulkan --frames 1100 --time 1 --no-frame-cap
./gltf_damaged_helmet --backend vulkan --frames 4200 --time 1 --no-frame-cap
./gallery --backend vulkan --scene garden --frames 800
./gallery --backend vulkan --scene glitter --frames 800
./gallery --backend vulkan --scene print --frames 800
```

Triangle requests 320 × 240, the viewers 960 × 720 and Gallery 1280 × 800.
Gallery advances by 1/60 second of simulation time and drains each frame in
this mode. The commands have no application frame cap. They measure application
throughput including driver and presentation work. They cannot isolate GPU time.

For each workload, warm both binaries for 20 frames and then alternate
which revision starts each pair. The [individual trials](frame-uploads-and-batches-2026-12-29.csv)
list the 204 measured runs in pairs, with each pair in execution order.
The CSV uses `series_fps` for the reported rate. The `timed` and
`prepacked` series also include whole-process FPS in `process_fps`.
For the `process` series both columns use the same whole-process rate.

**Paired change** is the median of the individual
candidate / baseline FPS ratios minus one. The last column compares the
two separate FPS medians. The statistics can diverge when clocks change
across pairs. Every completed trial in each listed series counts.

## Frame intervals

BrainStem and the three Gallery scenes each ran for seven pairs. Triangle
and the 100-append case ran for eleven pairs of 6,400 frames. Helmet ran
for nine pairs of 4,200 frames. The prepacked variant ran for seven pairs
of 6,400 frames. Each application used a separate build with one `Instant`
timestamp per successfully rendered frame. Gallery records after
the per-frame drain except on the final frame, where the last drain happens
after the timestamp. The viewer records after incrementing its rendered
count. Triangle records at the same point. Buffer the timestamps in memory
and write them after the loop. Skip the first 60 intervals in each run.
FPS is the reciprocal of the mean remaining interval in seconds. Each timed
platform library matched the corresponding untimed build byte for byte.

| Workload | Before FPS (range) | After FPS (range) | Paired change | Change of medians |
|---|---:|---:|---:|---:|
| Triangle | 3,591.8 (2,785–3,717) | 3,588.2 (3,428–3,703) | -1.29% | -0.10% |
| BrainStem | 501.4 (453–518) | 484.6 (464–503) | -1.74% | -3.36% |
| Damaged Helmet | 1,299.0 (1,287–1,310) | 1,286.4 (1,252–1,298) | -0.75% | -0.97% |
| Garden | 535.5 (504–565) | 658.9 (610–728) | +24.69% | +23.05% |
| Glitter | 520.9 (509–538) | 689.3 (622–734) | +32.62% | +32.32% |
| Print | 386.7 (365–401) | 529.3 (497–552) | +39.78% | +36.87% |
| 100 uniforms | 2,764.8 (2,659–2,885) | 2,890.6 (2,743–3,085) | +4.67% | +4.55% |
| 100 uniforms, prepacked | 2,779.1 (2,323–2,949) | 3,001.1 (2,803–3,048) | +5.72% | +7.99% |

The percentiles pool individual intervals across runs of the given workload
and revision. The laptop was on AC with GT0 configured for 800–2,250 MHz.
The harness sampled the reported actual frequency and throttle status
roughly every 100 ms throughout each process. MHz is the median nonzero
reading pooled over runs. The CSV gives each process's median including
zero readings. Parentheses show samples with throttling asserted over all samples.
The hardware sometimes reported frequencies below the configured minimum.
`perf record` could not open events under the host's `perf_event_paranoid=4`.
The measurements do not establish a CPU hotspot.

| Workload | Before p50 / p95 ms | After p50 / p95 ms | Before MHz (throttled) | After MHz (throttled) |
|---|---:|---:|---:|---:|
| Triangle | 0.232 / 0.549 | 0.233 / 0.509 | 1050 (202/203) | 1150 (201/201) |
| BrainStem | 2.008 / 2.888 | 2.021 / 2.901 | 450 (170/170) | 450 (169/169) |
| Damaged Helmet | 0.761 / 1.355 | 0.773 / 1.381 | 1350 (295/359) | 1350 (298/362) |
| Garden | 1.792 / 2.655 | 1.408 / 2.166 | 550 (107/111) | 550 (79/90) |
| Glitter | 1.834 / 2.655 | 1.353 / 2.071 | 550 (101/114) | 600 (82/87) |
| Print | 2.486 / 3.421 | 1.796 / 2.498 | 550 (144/152) | 600 (97/111) |
| 100 uniforms | 0.306 / 0.606 | 0.297 / 0.572 | 1150 (260/260) | 1150 (246/246) |
| 100 uniforms, prepacked | 0.307 / 0.658 | 0.295 / 0.572 | 1050 (166/167) | 1150 (154/154) |

## Uninstrumented cross-check

The original executables ran for five pairs of 600 frames each, except
Triangle which ran for eleven pairs of 6,400. Divide the frame count by
elapsed wall time, including startup, asset import and teardown.
Shorter viewer runs spend more of their time loading.

| Workload | Before FPS (range) | After FPS (range) | Paired change | Change of medians |
|---|---:|---:|---:|---:|
| Triangle | 3,428.1 (3,250–3,492) | 3,394.6 (3,334–3,485) | -0.01% | -0.98% |
| BrainStem | 392.2 (390–400) | 398.0 (373–407) | +1.39% | +1.47% |
| Damaged Helmet | 389.9 (342–405) | 382.7 (372–388) | -1.66% | -1.85% |
| Garden | 498.4 (474–506) | 590.2 (573–610) | +20.56% | +18.40% |
| Glitter | 461.1 (450–509) | 591.0 (579–611) | +25.80% | +28.19% |
| Print | 339.6 (327–360) | 473.9 (438–498) | +39.75% | +39.55% |

## Two checks that changed the implementation

### Vulkan drawable checks

In an intermediate build, Triangle fell 2.79% with frame timestamps and
3.26% in the original executable over eleven 6,400-frame pairs. The
[Vulkan window test](../../crates/platform/src/platform/vulkan_window_tests.rs)
found three surface capability queries per ordinary synchronous render.
It expects one before the stream and one after. Vulkan already validates
the current extent while preparing the swapchain after the callbacks.
The synchronous path now uses that validation. Acquisition still handles
a later out-of-date swapchain. The explicit batch checks are unchanged.

### Recording cost

An intermediate build still used the hash table on every page and view
lookup. With 100 individual appends its paired FPS lagged the baseline's
one prepacked upload by 3.64% over eleven 6,400-frame pairs. The final
[lookup](../../crates/platform/src/gpu/resource.rs) first checks the last
dense entry. A miss uses the hash table. Both paths check that the handle
is live and a saved binding belongs to the same generation.

Before the Vulkan query correction, a separate diagnostic measured elapsed time
from the first buffer operation to the end of recording, excluding
`render_window`. Each trial recorded 2,400 frames and discarded the first
100. Here are the five per-trial medians, in µs. The three variants ran
in alternating order within each round.

| Variant | Run 1 | Run 2 | Run 3 | Run 4 | Run 5 | Median |
|---|---:|---:|---:|---:|---:|---:|
| Baseline, one map | 61.700 | 69.415 | 75.152 | 77.799 | 65.801 | 69.415 |
| Intermediate, 100 appends | 63.398 | 68.719 | 71.555 | 68.553 | 74.504 | 68.719 |
| After lookup change, 100 appends | 48.592 | 51.475 | 51.919 | 54.659 | 54.747 | 51.919 |

These times include COM calls, command recording and host scheduling.
They exclude submission and presentation. The 25.2% reduction from
baseline in median recording time need not translate into an equivalent
change in end-to-end frame rate.

## Buffer and submission costs

The timed 100-uniform variant uses Triangle's presentation loop with
100 small triangles in a 10 × 10 grid. Both versions precompute the same
100 blocks of 64 bytes each, place the translation in the first two floats
and draw once per block. The baseline maps the entire prepacked table once
per frame in streamed mode. The candidate acquires one upload page and
issues 100 appends, each immediately followed by a bind and draw. Both use
byte offsets 0, 256, …, 25,344. This comparison includes the extra calls
needed to produce the individual ranges. In the prepacked row, the
candidate appends the entire table once and binds the same 100 ranges.

- Each page holds 6,400 useful bytes and 19,008 alignment bytes. The three
  preallocated pages reserve 76,224 logical bytes.
- The charged backing is 152,448 bytes for GL and Vulkan, or 228,672 bytes
  for wgpu including the mapped staging copies. These are requested bytes
  before any driver-specific allocation overhead.
- The [recorder test](../../crates/platform/src/gpu/record/tests.rs) measured
  26,592 peak pending recording bytes. On a resident slot it checked one
  25,408-byte upload, no new native allocation, no refresh during replay
  and an untouched pending fence after recording.
- [Garden](../../examples/native/tests/gallery.rs) issues its light and
  camera passes in one public submission. The second ordinary frame used
  one explicit graphics queue submit on Vulkan and on wgpu's Vulkan adapter.
  That count excludes presentation and first-frame setup. GLES and WebGL 2
  order the operations in one context.

## Staged sizes

Both Vulkan providers passed the loaded compiler probe. The default one
rejected Python source and the opt-in one accepted it. The opt-in library
is 2,032 bytes below 768 KiB (786,432 bytes).

| Artifact | Before bytes (KiB) | After bytes (KiB) | Change, bytes | Change |
|---|---:|---:|---:|---:|
| `libnc_platform.so` (default) | 731,168 (714.03) | 740,872 (723.51) | +9,704 | +1.33% |
| `libnc_platform.so` (+Python) | 774,296 (756.15) | 784,400 (766.02) | +10,104 | +1.30% |
| `libnc_viewer.so` | 152,424 (148.85) | 153,488 (149.89) | +1,064 | +0.70% |
| `gltf_brainstem` | 154,040 (150.43) | 154,040 (150.43) | +0 | +0.00% |
| `gltf_damaged_helmet` | 154,056 (150.45) | 154,056 (150.45) | +0 | +0.00% |
| `gallery` | 440,024 (429.71) | 442,792 (432.41) | +2,768 | +0.63% |
| `triangle` | 139,856 (136.58) | 139,872 (136.59) | +16 | +0.01% |
| `libnc_serialization.so` | 106,624 (104.12) | 106,624 (104.12) | +0 | +0.00% |
| `libnc_gltf.so` | 566,896 (553.61) | 566,896 (553.61) | +0 | +0.00% |
| `libnc_scene_ncb.so` | 307,952 (300.73) | 307,952 (300.73) | +0 | +0.00% |

Each glTF launcher loads the viewer code from `libnc_viewer.so`. With
`LD_DEBUG=files`, both glTF launchers on both revisions opened and
initialized their own deployment's `lib/libnc_serialization.so` at runtime.
Four-frame Vulkan captures of all eight Gallery scenes matched byte for
byte, including Garden, Glitter, Print and Picking.
