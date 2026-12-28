# Device ownership and shared Garden geometry

28 December 2026 · Linux x86-64 · Vulkan · dynamic `min-size`

The clearest change was a saving of **278,208 bytes of Vulkan vertex memory**
for the grove. Both Garden images stayed identical. The application frame
rates varied more between runs than between revisions.

## Builds and workload

The baseline was `ef99176`. The candidate used `c7d834c` with the
[shared Garden geometry](../../examples/gallery/src/scenes/garden.rs) in
this change. Both used the same assets, display and nightly Rust
`1.102.0-nightly (0d885462f 2026-12-07)` on a Core Ultra 7 155H with Intel
Arc graphics. AC was online. GPU frequency limits were 100–2250 MHz.
Clocks were free to change. No build ran during the application measurements.

```sh
cargo xtask build --dynamic --profile min-size --backend vulkan
cd target/min-size
./gltf_brainstem --frames 1200 --time 1 --no-frame-cap
./gltf_damaged_helmet --frames 1200 --time 1 --no-frame-cap
./gallery --scene garden --frames 800
./gallery --scene glitter --frames 800
```

One 80-frame warmup per application and revision preceded seven paired
trials, alternating the first revision each round. The glTF applications
request 960 × 720 and report the rendered count. The 1280 × 800 gallery
advances by 1/60 s per presentation, drains each frame and counts only
presentations. All runs reached their normal end. Idle retries were not
counted separately. Times include process startup, asset loading, presentation
and teardown. They describe throughput for these commands. In particular, the
fixed startup cost weighs heavily on short Helmet runs.

| Workload | Before FPS (range) | After FPS (range) | Median ms/frame before → after | FPS change |
|---|---:|---:|---:|---:|
| BrainStem | 454.59 (428–851) | 455.09 (445–839) | 2.200 → 2.197 | +0.11% |
| Damaged Helmet | 476.11 (421–713) | 479.30 (462–735) | 2.100 → 2.086 | +0.67% |
| Garden | 494.29 (452–599) | 500.54 (453–565) | 2.023 → 1.998 | +1.26% |
| Glitter | 460.67 (448–593) | 460.42 (432–623) | 2.171 → 2.172 | −0.06% |

[Individual trials](device-ownership-samples.csv) include the initial five
short pairs (200 glTF or 120 gallery frames after a 15-frame warmup). The
short Garden median fell 11.9% with overlapping ranges. It did not reproduce
over 800 frames. A separate 1,600-frame Garden `perf record` on each build
had unresolved kernel samples and stripped symbols. The data does not
establish a cause or a repeatable speedup.

## Storage and images

Each [grove](../../examples/gallery/src/scenes/garden.rs) has 9,936 vertices
at a 28-byte stride. Previously the application cloned the array, created
a separate mesh for each surface and sent the light parameters twice. Now
the geometry retains the vertex registration even after the temporary buffer
handle drops. The two pipelines read one unchanged vertex version and one
light update each frame.

| Per grove | Before | After |
|---|---:|---:|
| Static vertex buffers / geometry objects | 2 / 2 | 1 / 1 |
| Concurrent immutable vertex versions | 2 | 1 |
| Vertex payload on the CPU, bytes | 556,416 | 278,208 |
| Vulkan vertex allocation requests, bytes | 556,416 | 278,208 |
| Source reads in 64 KiB chunks, including the tail | 10 | 5 |
| Full payload copies through mapped storage | 7 | 3 |
| Vertex-stage light uploads per frame | 2 | 1 |

The [native gallery test](../../examples/native/tests/gallery.rs) checks
registration, slot count and the device's storage and revision identities on
two consecutive frames. It ignores the existing overlay's draws and retains
all new allocation events. Separate diagnostic builds logged the two
278,208-byte allocations on the baseline and one on the candidate, each
with one mapped write. This uses the actual `requirements.size` passed to
Vulkan for the matching buffer. It excludes other resources, driver overhead
and residency. The copy counts follow the code path. Each buffer requires one
copy into the COM output chunks, one from those chunks into the version and
one to mapped memory. The baseline also cloned the array once. This excludes
procedural generation, zero-filling, allocator moves and driver internals.

Vulkan `gallery --scene garden --frames 4 --capture-dir DIR` and its
`--alternate` variant produced byte-identical PPM files before and after.
The SHA-256 prefixes were `d9dd82ae90b67e80` for lighting and
`33fda96823425d22` for depth. The native regression also checks for stripes
at grazing incidence and verifies grayscale variation in the raw depth view.

## Deployed file sizes

The same build command with `--shader-python` selects the optional syntax.
Sizes are bytes from the application directory and its `lib/` directory.
The compiler activation test loaded each candidate provider using its
matching feature expectation and a strict 786,432-byte ceiling.

| File | Before | After | Difference |
|---|---:|---:|---:|
| `libnc_platform.so` | 741,136 | 731,168 | −9,968 |
| `libnc_platform.so` with Python | 784,232 | 774,296 | −9,936 |
| `gallery` | 443,048 | 439,992 | −3,056 |
| `gltf_brainstem` | 154,040 | 154,040 | 0 |
| `gltf_damaged_helmet` | 154,056 | 154,056 | 0 |
| `libnc_viewer.so` | 153,536 | 152,424 | −1,112 |
| `libnc_gltf.so` | 566,832 | 566,832 | 0 |
| `libnc_scene_ncb.so` | 307,872 | 307,872 | 0 |
| `libnc_serialization.so` | 106,624 | 106,624 | 0 |

The example assembly loads providers at runtime. `LD_DEBUG=libs` on
BrainStem showed the deployed serialization, platform, viewer and glTF
libraries initializing from the same `lib/` directory. A direct ELF
`DT_NEEDED` search alone misses this loading path. The small launcher
binaries delegate rendering to the viewer library.

## One sealed triangle block submitted once or 128 times

Separate diagnostic copies of `ef99176` and `c7d834c` used the dynamic
Vulkan `min-size` triangle example at 320 × 240. This deliberately draws
the same triangle over and over. Each revision retains its ordinary depth
clear policy. To repeat the measurement in a source copy, change
[the triangle stream](../../examples/native/triangle.rs) to return the
single recorded block for each requested index below the pass count.
Replace its synchronous call with the following submission sequence.
Keep the existing polling and per-frame size checks outside the timers.

```rust
// Record once, timing begin_frame through end_frame including the stream.
let pass = GpuPassInfo::window(size, u64::from(rendered) + 1, count, [0., 0., 0., 1.]);
let start = std::time::Instant::now();
let work = device.submit_window_result(pass, stream.as_com_ref(), None::<Rect>.into()).into_result()?;
let submit_ns = start.elapsed().as_nanos();
check_outcome(&work, "triangle submit")?;
let mut completion = window.completion().into_result()?;
let start = std::time::Instant::now();
let status = completion.wait(work.as_com_ref(), 5_000_000_000).into_result()?;
let wait_ns = start.elapsed().as_nanos();
assert_eq!(status, GpuCompletion::Complete);
check_outcome(&completion.completion_result(work.as_com_ref()).into_result()?, "triangle wait")?;
```

Time the loop over `prepare_links` inside
[`ValidatedBlocks::new`](../../crates/platform/src/gpu/endpoint/prepared.rs)
separately within the provider. The link interval is included in submission.
It covers checking already linked pipelines after warmup. Completion wait
measures host blocking after submission, which can itself block. Neither
interval is a hardware GPU timestamp.

[Seven paired trials](device-ownership-blocks.csv) alternated order and
discarded 20 warmup frames before accumulating 500 successful iterations.
Each time column below is the median of per-run means in microseconds per
frame. The file contains total nanoseconds for those 500 frames. Wall FPS
separately covers all 520 frames, startup and teardown.

| Occurrences | Revision | Record | Link | Submit including link | Wait | Wall FPS (range) |
|---:|---|---:|---:|---:|---:|---:|
| 1 | Before | 8.090 | 0.109 | 145.709 | 499.098 | 1,113 (1,006–1,256) |
| 1 | After | 7.085 | 0.082 | 129.873 | 503.058 | 1,081 (1,074–1,424) |
| 128 | Before | 9.121 | 0.434 | 779.447 | 894.922 | 503 (472–556) |
| 128 | After | 8.435 | 0.477 | 818.375 | 924.390 | 479 (464–577) |

With 128 occurrences, the short-series median wall FPS fell 4.7%.
In a separate 2,500-frame `perf record -F 799 -e cpu-clock:u` run per
revision, the Intel Vulkan driver accounted for 52.2% and 54.7% of user
samples and the platform for 21.5% and 19.6%. These relative shares do
not establish a change in absolute CPU cost.

[Seven more pairs of 2,500 frames](device-ownership-long-blocks.csv)
used the same 128 occurrences with the opposite initial order and no
profiler. Median wall FPS was 663.06 (575–675) before and 669.01
(561–694) after, a change of +0.90%. The short-series drop did not
persist. The comparison cannot rule out a smaller regression.
