# Renderer qualification

A successful build selects an implementation. A runtime result requires the selected device, the requested operation and the observable output. Record a path as native or emulated only after its device test passes. Record a rejected valid combination as unsupported, an advertised but incorrect result as failed, and missing evidence as pending. Pending and unsupported cases cannot count toward full ES coverage.

## Native context identification

Use `NEOCOGI_REPORT_GPU=1` with test builds or `test-support`. On native devices the linked window and graphics test logs the selected context after creation. Run from the workspace root with access to a native display.

```sh
for backend in glow vulkan wgpu
do
    NEOCOGI_REPORT_GPU=1 cargo test --locked -p neocogi-platform \
        --no-default-features --features "$backend,test-support" \
        --lib linked_window_and_graphics_share_reservation_but_not_input \
        -- --ignored --nocapture --test-threads=1
done
```

For GLSL use an actual ES context. A WebGL 2 pass requires its own browser test. Keep the frontend and backend selections in each report. Dynamic deployments must use the provider under the application's `lib/` directory. See [native selection](NATIVE_LAYOUT.md). All builds expose the same renderer interfaces. Check device capabilities for each operation.

## Acceptance matrix

The reference is native ES 3.0. Each row identifies a minimum distinguishing test. Record exact device limits next to each result when testing a new backend or driver. Compiler tests include validation of the generated target language and are independent of device execution.

| Test or required observable | GLES | Vulkan | Native wgpu | WebGL 2 |
|---|---|---|---|---|
| `linked_window_and_graphics_share_reservation_but_not_input` | Native | Native | Native | Canvas lifecycle and input only |
| `compiler`, `sexp_compiler`, `compiler_plugin` and `shader_optimization` with validators | Passed | Passed | Passed | ES 300 draw tests only |
| `application_submits_layers_after_borrowed_widget_and_compositor_calls` with SDL offscreen | Native | Pending | Pending | Outside SDL deployment |
| Uncapped dynamic glTF launch with NCB and runtime serialization | Native | Native | Native | Outside native deployment |
| `reduced_texture_limit_is_enforced_and_independent_of_device_lifetime`, `framebuffer_views_and_image_targets_select_actual_surfaces_without_ui_roles` and target compatibility | Passed | Passed | Passed | Framebuffer and image selection only |
| Standalone fence, GPU wait, positive CPU wait and retirement after early release | Native | Native | Native | Poll, zero timeout, GPU wait and early drop. Positive CPU wait unsupported |
| `rejected_and_failed_submissions_have_distinct_lifetimes` and `abandoned_fences_survive_until_retirement` | CPU fixture | CPU fixture | CPU fixture | Pending |
| Uncertain native submit and terminal window failure | Failed swap tested | Queue submit and presentation lifecycle tested | Pending | Pending |
| Ordered linear copy, disjoint self-copy and retained readback | Native | Native | Native, aligned copies | Native copy and readback |
| Typed appends and ordered persistent readback | Emulated | Emulated | Emulated | Pending |
| Single-level RGBA8 texture copy and pack with readback after owner release | Native | Native | Native | Native |
| `three_queued_texture_revisions_keep_their_pitched_readbacks`, reverse order after owner drop | Native, bytes verified | Native, bytes verified | Native, bytes verified | Native, bytes verified |
| Seven modes, U8/U16/U32 strip restart, flat triangle values, disabled restart with record 65535 | Native pixels | Native pixels | Native pixels | Native pixels |
| [Direct layouts](../architecture/RENDERER_LIMITS.md#portable-vertex-layouts), including slots 0 and 7, location 15, 252-byte records and per-instance stepping | GLES pixels | Vulkan pixels | Vulkan and GL pixels | WebGL pixels |
| All [40 direct formats](../architecture/RENDERER_LIMITS.md#direct-vertex-formats) with typed readback or pixels and no CPU repacking | GLES pixels | Vulkan pixels | Vulkan and GL pixels | WebGL pixels |
| Both [shader input syntaxes](SHADER_COMPILATION.md#vertex-input-types), exact format reflection, rejection of a same-shape mismatch | Compiler and CPU fixture | Compiler and CPU fixture | Compiler and CPU fixture | ES 300 fixture |
| Directed lines consuming flat inputs | Native pixels | Unsupported | Native GL pixels, unsupported on Vulkan | Native pixels |
| Discard through a void helper and 17 scalar varyings | Native pixels | Native pixels | Native pixels | Native pixels |
| Mip guards with distinct min and mag filters and integer loads | Native pixels | Native pixels | Native pixels | Native pixels |
| Integer sampling with nearest filtering | Native pixels | Native pixels | Unsupported | Native pixels |
| Constant blend factors and component masks | Native pixels | Native pixels | Native pixels | Native pixels |
| Mixed constant color and alpha factors in one RGB equation | Native pixels | Native pixels | Unsupported | Unsupported |
| Front and back culling with reversed winding and retained lines | Native pixels | Native pixels | Native pixels | Native pixels |
| Rasterizer discard on triangles and lines | Native pixels | Native pixels | Emulated | Native pixels |
| Aliased line widths on the adapters below | 1–7.375 px | 1/128–8 px | 1 px only | Pending |
| Dither enable and draw | Native | Unsupported | Unsupported | Native |
| Explicit RGBA8 pass, shared storage, discard, replacement and sampling earlier snapshots | Native pixels | Native pixels | Native pixels | Pending |
| Load, partial overwrite, retained source and top-left orientation | Native pixels | Native pixels | Native pixels | Pending |
| Pitched RGBA8 host readback after overwrite and handle release, including private targets | Native pixels | Native pixels | Native pixels | Private image pixel and binding restoration only |
| Present an offscreen image with a partial destination, both flips and linear filtering | Emulated, verified pixels | Emulated, verified pixels | Emulated, verified pixels | Pending |
| Cropped window capture retained past the next present, red/blue corners, midtone and alpha | Native RGBA, read and pack state restored | Native BGRA linear and sRGB, render-only RGBA fallback and rejection without matching storage | Native BGRA and render-only RGBA fallback, verified depth and cropped bytes | Pending |
| Explicit window pass, depth clear, format inspection and receipt exhaustion | Native pixels and swap count | Native, format change and pre-submit retry | Native | Framebuffer selection and depth requirement only |
| Offscreen RGBA8 blits, both flips, scaling, partial writes and disjoint copies through aliased surfaces | Emulated, verified pixels | Emulated, verified pixels | Emulated, verified pixels | Gallery scaled flip only |
| Render and read individual layers, cube faces and shrinking volume slices, discard and replace one layer | Pass | Pass | Pass on Vulkan | Pending |
| Immutable image import, usage restrictions, pitched RGBA8 pack, native copy and read after overwrite | Pass | Pass | Pass on Vulkan | Pending |
| Typed clear, load, export and pitched pixel reads for all advertised color formats | 27 formats | 27 formats | 24 formats on Vulkan | Pending |
| Blend color at slot 0, write signed and unsigned IDs at slots 3 and 2 and sample a previous ID after replacement | Native pixels | Native pixels | Vulkan pixels | RGBA8 and R32Uint picking only |
| Typed offscreen blits, channel expansion, signed and unsigned narrowing, integer filter rejection, partial preservation and one-pixel nearest at x = 4096 | Emulated, verified pixels | Emulated, verified pixels | Emulated on Vulkan, verified pixels | Pending |
| All 15 RGBA8 target masks, per-slot loads, sparse shader outputs, regional clears and atomic rejection | Native pixels | Native pixels | Vulkan pixels, GL adapter limited to one slot | Pending |
| Depth-only pass, regional clear, load with color, discard and sampling a retained snapshot | D16, D24, D32F | D16, D24, D32F | D16 on Vulkan | Garden D16 comparison and raw sampling only |
| 4× coverage, inversion, alpha, sparse color resolve and clipped packed clears | 14 attachment formats, D24S8 and D32FS8 clears | 14 attachment formats, D24S8 and D32FS8 clears | 8 attachment formats, D32FS8 clears on Vulkan. GL adapter rejects fixed coverage and preserves both halves of a clipped resolve | Gallery 4× RGBA8 resolve and alpha-to-coverage with D16 |
| Depth and stencil blits, retained regions, disjoint self copies, rejected packed sources and x = 4096 precision | Six formats with regions | Six formats with regions | Three whole-image formats on Vulkan, regional requests rejected | Pending |
| Front and back stencil operations, masked regional clears and independent packed loads and discards | S8, D24S8, D32FS8 | S8, D24S8, D32FS8 | S8 and D32FS8 on Vulkan | Gallery stencil mask only |
| Packed depth/stencil and window capture | Packed aspects tested separately from RGBA capture | Packed aspects tested separately from BGRA capture | D32FS8 aspects tested separately from BGRA capture | Pending |
| Repeated block visibility, clear exclusion, query lifetimes and shared window capture | GLES 3.2 | Vulkan 1.1 path with validation | Vulkan adapter | Discarded geometry visibility only |
| Interleaved and separate feedback, pause, clipped and instanced draws, repeated blocks, stores and vertex reuse | Native counters and bytes | EXT counters and bytes | Unsupported | Interleaved replay, separate bytes, pause and counters only |
| Canonical position with all 64 varying components live, one primitive, one visibility result, one blend and stencil update | Pass | Pass | Unsupported | Pending |
| `TextureSwizzle`, full image and mutable texture mip interval | Shader | Native image views | Shader | Shader |
| [Interactive gallery](../../examples/gallery/README.md), eleven scenes, two modes, public API | All eleven | All eleven | Eleven scenes, Trails omits the feedback echo | All eleven in both modes |

## GPU handle release

Run `gpu::record::tests::release::` on each native feature set. Run the
ignored `gpu::backends::` tests on a graphics adapter, one test at a time.
Check the generated interfaces for all
handle families, including exclusive and shared interface round trips.
Final release must expire observers without any device call. An indexed
draw retains one reference to each captured backing. Dropping the last
block releases both draws. A transient uniform released before sealing leaves
its recorded bytes intact and causes a later dependent draw to fail.

The Glow `gpu_allocations` test `sampler_release_burst_needs_no_allocation`
drops 512 public samplers in two groups and repeats on the same device.
Release and observation must allocate nothing.

`escaped_resources_own_storage_until_release_but_tokens_do_not` checks that
geometry can pin the physical core after close while frame and view tokens
alone cannot. `retained_block_owns_its_snapshot_but_cannot_authorize_replay`
checks rejection by a new device on the same backend.
`foreign_frame_and_view_cannot_interrupt_the_active_recording` verifies that
two live scopes cannot modify each other. See
[device destruction](../architecture/COMPONENTS.md#device-destruction).

On Linux, run `platform::window::egl::tests::callbacks::` with Glow and
`--include-ignored --test-threads=1`. Check weak expiry inside selection,
abandonment, allocation failure and terminal context loss. Require
idle destruction and nested releases to finish during drop. Exercise
`observe_all_syncs_before_destructor_selection` on SDL GLES. Test shutdown
with escaped textures and indexed meshes. Require `PLATFORM_E_BUSY` before
their last release and successful EGL reacquisition afterward.
On wgpu, check immutable uploads, rejected and uncertain submissions
and the distinction between public release and actual queue completion.

The [direct fetch measurements](../benchmarks/renderer-direct-fetch-2026-12-30.md)
compare the earlier preallocated release queue with the [original handle migration](../benchmarks/renderer-handle-release-2026-12-30.md).
The [standard channel measurements](../benchmarks/renderer-handle-mpsc-2026-12-30.md)
cover the subsequent change to fixed slots, including CPU timings and the
unchanged provider size check.

### Linux verification at `64621d4`

On 30 December 2026 the serialized library run selected `gpu::`,
`surface_targets` and `platform::window::egl::tests::callbacks::` with
ignored tests included. Intel Arc Graphics (MTL) on Mesa 26.2.4 ran
332 cases on Glow, 349 on Vulkan and 326 on wgpu using Vulkan.
The standard suites, Clippy with warnings denied, native gallery and
dynamic deployment, viewer, graph and triangle checks passed on each.
Both Vulkan compiler frontend selections loaded successfully.

The WebAssembly check and Chromium DOM, WebGL gallery and audio tests
passed. The nightly offline package check verified all three archives
and both external consumers. These results cover the local Linux setup.

## Resource creation and conversion

Run the native wgpu `creation` tests with `test-support` and
`--include-ignored --test-threads=1`. Create 128 immutable buffers
without drawing or polling. Verify zero queue submissions and one read
per input. Check immediate native release, registration failure during
replacement, first-use padding and alias reuse. Verify uncertain work
separately on submissions that actually reach the queue.

### Direct vertex fetch and geometry release checks

Run `direct_draws_keep_exact_revisions`
and `instance_spans_share_the_source_and_pin_only_recorded_inputs` with each
backend. Check storage lifetime after geometry replacement, parent release and
input expiry. Verify that differently based draws share the original buffer revision. Exercise both [shader syntaxes](SHADER_COMPILATION.md#vertex-input-types)
through compilation, reflection, import and execution. Require a `snorm8x4`
declaration to reject `Unorm8x4` and a plain `vec4` to accept either encoding.

Observe native release before collecting resources or freezing uploads. Verify
that recorded draws retain their bytes, two views can share an immutable index
version, and an old geometry handle cannot delay
EGL reacquisition. Drop twelve idle indexed meshes without another
device call. Require one selection per physical index buffer.
Release another mesh during selection. Verify nested
release completes immediately and an inner selection failure remains
terminal even if the outer call succeeds. Test loss when discarding the
last captured uniform after a successful reservation. Retarget an occupied
stream with frame abandonment, context loss and both.

Drop an old block before transferring a committed view. If selecting
the context during release fails, require `RENDER_E_BACKEND` on transfer
and retry. Separately inject a registration failure with a healthy context.
Require `NC_E_OUT_OF_MEMORY`, the committed view intact and a successful
retry. A failed feedback registration must leave the capture available.
Verify that retries, repeated exports and vertex replay after dropping the
receipt allocate no additional vertex stores.

Run the viewer inventory regression with 1,025 live geometries. Exercise
257 operations against one target, retain completed receipts across later
submissions and verify that old images remain readable. Verify rejected
descriptors before bulk copies, growth while earlier versions remain live, native allocation
failure and completion after public release.

In optimized builds run `interface_round_trips_recover_the_same_payload`
and `every_family_expires_immediately_without_collection` to exercise
the private COM projections and direct release.

For EGL image deletion fixtures, the upload can hold an independent
reference. Wait for the clear submitted after the old upload before
testing direct attachment export. When deletion must occur inside image
creation, the test may retry a timed-out poll with a bounded wait on the
same fence. Require a real completion and verify the callback ran.

## Ordered device copies

The linked-window test sends two unequal rows through buffer → texture →
texture → buffer → buffer. Drop source handles before waiting. Require
four native submissions and verify the destination bytes for both 63- and
64-pixel RGBA8 rows. A 64-pixel row has 256-byte pitch. wgpu uses separate
single-row commands when the pitch is unaligned. The source begins after
a separate append in the same backing. Verify the actual final allocation
through a native read, including a destination with private uniform padding.

Measure a three-byte update at offset 8 MiB + 1 in a 16 MiB buffer.
A single odd-length preservation command can make the driver process
the entire prefix slowly. Vulkan, GLES and WebGL split matching byte
offsets into an aligned interior and at most two short edges. Check that
the original bytes outside the edit survive, with a single submission
and no host reconstruction. Different source and destination offsets
modulo four still need a byte copy on these backends.

Vulkan checks combined transfer usage before selecting physical storage.
A cold image upload shares the transfer command. A private command pool,
native owners and any initial staging follow the standalone completion
fence. The copy restores the sampled layout. The
`texture_bytes_become_vertex_positions_without_conversion` test moves
three positions through two images and a writable vertex buffer before
drawing a full-screen triangle. Check the actual eight blue pixels and
run both tests under `VK_LAYER_KHRONOS_validation`.

On GLES and WebGL 2 the same operations use copy buffers, pixel
unpack, a private read framebuffer and pixel pack. A padded uniform
destination explicitly clears its private tail. The browser fixture
observes all four WebGL calls, checks the physical pack bytes after the
fence and verifies foreign bindings and pixel store state. The GLES
fixture verifies the texture-to-vertex draw on the native adapter.

Verify a cold zero read, a partial image copy and a disjoint self-copy
in one sequence. Observe the three receipts in reverse order and check
the zero prefix and pitch gaps. Check preserved bytes after partial buffer
copies for every public usage. On wgpu require four-byte copy alignment
and check rejection before issue. All drivers must support odd readbacks.
Check unsupported array and compressed copy requests at creation.

## Same-frame buffer updates

`same_frame_uniform_draws_capture_only_the_requested_revisions` checks
the command stream without a GPU. The same recording goes through pixel
readback in `unsubmitted_target_variants_release_the_source_on_drop`
on GLES, `independent_texture_frames_preserve_pixels_and_native_surface_configuration`
on Vulkan and wgpu, and `cargo xtask test-browser` on WebGL 2.

Each column of the 8×8 target holds one draw. Six transient uniforms
produce red, yellow, cyan, magenta, transparent green and blue. The
seventh draw reuses the final blue input and the eighth binds an
immutable magenta value. Check every channel on every row.

`uniform_draws_share_backings_and_replay_after_three_growths` checks 128
distinct 64-byte values at aligned offsets. The first traversal prepares
four backings and the second reuses all four. The application releases
the logical handles while recording. No append retires an outstanding
fence. The viewer appends a complete 4,096-byte skin palette per draw.
Count logical appends separately from native allocations.

`pass_capture_shares_an_open_upload_until_validation` records two passes
through separate streams. Their uniforms share the same backing until the
first pass is validated. A later append must leave both recorded ranges
intact. `replacing_a_live_handle_reuses_both_overlapping_streams` exercises
the viewer's replacement order. Twelve uploads alternate between two CPU
and native allocations. `append_buffers_are_reserved_at_device_creation`
checks the three native reservations before any recording.
`three_buffers_catch_up_independently_and_survive_idle_maintenance`
checks independent growth and reuse through four idle intervals. Growth
must release the device's reference to each displaced allocation, even
when a pending operation still owns it.

The [Gallery integration test](../../examples/native/tests/gallery.rs)
rejects six consecutive windows in each multipass scene. No render
operation is accepted for those attempts. Print retains its two
successful setup reports on the first rejection only. The same test
delays completion across navigation, checks that a failed constructor
and a failed acceptance query still drain, preserves a capture across
selection, and checks first-error retention and bounded native waits.
The failure probes change application observations around real work.
Backend tests separately inject driver errors.

On Vulkan and wgpu the test counts explicit queue submissions on the
calling thread during a second ordinary Garden frame, after setup. It
requires one call for the light and camera passes together, including
any buffer copies, and excludes presentation. This probe requires
`test-support`. GLES and WebGL 2 order calls in one context and expose
no corresponding native queue count.

## Unified Vulkan provider

Record both Linux x86-64 GNU Vulkan `min-size` library sizes. CI and the
shader performance tool warn above 768 KiB (786,432 bytes) with either
frontend selection. Prefer simpler ownership when it costs a few more
bytes. Loader compatibility, plugin identity and compiler behavior remain
required checks for both builds.

The [30 December follow-up](../benchmarks/renderer-lifetime-2026-12-30.md)
checks the final implementation through `07852e3`. It includes per-revision
measurements, callback release, ordered batch ownership, recovery after
viewer failures and the native close sequence. The Python-enabled
provider measured 96 bytes below the target in that run.

The [lifetime and storage comparison](../benchmarks/renderer-lifetime-2026-12-29.md)
records the follow-up against `73b7f06`. It includes raw paired FPS and
process trials, the Print repeat, exact allocator boundaries, native
queue and mapping counts, WebGL state restoration, source changes and
both loaded Vulkan providers. The [regression table](../benchmarks/renderer-lifetime-2026-12-29.md#what-the-regressions-establish)
maps the nine original findings and nine review challenges to their
current checks. Native Windows execution still requires a Windows runner.

To repeat the recording measurements, use the generated device in the
thread-local allocation fixture. Keep tracing disabled inside the counted
interval. Run each native backend separately and serialize the graphics
fixtures. `two_graphics_submissions_share_slots_until_native_completion`
holds retirement after a receipt drops, fills both slots with clear-only
windows and checks rejection and recovery. WebGL's
`browser_surface_targets` fills the same slots with image and window work,
checks both synchronous and receipt rejection, then yields and retries.
The browser fixture separately checks transient
bindings and byte-for-byte upload results after reuse of dynamic and
streamed textures.

```sh
cargo test --locked -p neocogi-platform --features test-support \
    --test gpu_allocations -- --include-ignored --nocapture --test-threads=1
cargo test --locked -p neocogi-platform --no-default-features \
    --features vulkan,test-support --lib \
    offscreen_pressure_preserves_both_graphics_slots_before_window_admission \
    -- --ignored --test-threads=1
```

The [29 December comparison](../benchmarks/frame-uploads-and-batches-2026-12-29.md)
records fixed-capacity upload and render batch results against `fd1a703`.
It includes both frontend sizes, deployed library checks, padding costs,
queue counts, and paired application timings with clock observations.

### Earlier baseline

On 26 December 2026, Linux x86-64 GNU, nightly `0d885462f`, the complete
`min-size` provider passed the then-required 768 KiB size check.
The loaded plugin probe checked the optional Python syntax in both builds.

| Provider features | Bytes | Python source |
|---|---:|---|
| `vulkan` | 740,800 | Rejected |
| `vulkan,shader-python` | 783,896 | Accepted |

`cargo xtask build --dynamic --backend vulkan --profile min-size` deployed
the same default provider and an executable `gallery` (433,856 bytes).
The eight-scene tour ran with the staged library. Loader traces confirmed
that the gallery, both glTF viewers and the converter opened the deployment's
`lib/libnc_serialization.so`.

## Historical starting measurements

Baseline `feb3eed` uses `rustc 1.102.0-nightly (0d885462f 2026-12-07)` on Linux x86-64. The renderer module fingerprint is `c3fb23b40441fe829f81ed9e61a2932ea669f723e9be26b03a9b91fabedf4a68`. See [the application contract checks](../../crates/platform-contracts/tests/application_identity.rs) for the related interface identities.

For window lifetime qualification run the native library tests with
`--include-ignored --test-threads=1` on each selected backend. Include
`window_release_stops_input_and_execution_together` and
`linked_window_and_graphics_share_reservation_but_not_input`. Check retained
handles, extent expiry, rendering in a surviving window and reacquisition.
Browser qualification must check loss and restoration on both page-owned
and Platform-created canvases. See [window lifetime](RENDER_SURFACES.md#window-and-device-identity).

Native window tests selected Intel Arc Graphics (MTL), Mesa 26.2.4. Glow reported OpenGL ES 3.2. Vulkan selected vendor `0x8086`, device `0x7d55`, driver `0x6802004` and API `0x404162`. Native wgpu used Vulkan on the same adapter. Record these again for comparisons. A Vulkan driver supporting newer API versions still runs the renderer's Vulkan 1.1 path.

`cargo xtask build --dynamic --backend vulkan --profile min-size` produced a 478,328-byte `libnc_platform.so`, 152,344-byte `gltf_brainstem`, 152,360-byte `gltf_damaged_helmet` and 126,840-byte `gltf_to_ncb`. Both viewers loaded the staged `libnc_serialization.so`. The Python-enabled provider measured 515,776 bytes. These are historical results from before the full renderer shipped by default.

The AC-powered balanced profile used the default window and presentation settings with `--no-frame-cap --time 1 --frames 420 --ncb`. Four runs per model used the Mesa overlay layer with `no_display=1,frame_timing=1,fps_sampling_period=0` and a separate `output_file` per run. Each produced 419 intervals. Retain the final 360 per run, compute throughput from the mean interval and use the median across runs. These measure presentation intervals, including GPU waits and excluding startup. The numbers do not isolate the cost of any one renderer operation.

| Model | Median FPS | Range across runs | Median p50 | Median p95 |
|---|---:|---:|---:|---:|
| BrainStem | 1,025 | 989–1,037 | 0.880 ms | 1.568 ms |
| Damaged Helmet | 1,125 | 1,114–1,133 | 0.879 ms | 1.545 ms |

Repeat baseline and candidate in alternating order for a release comparison. Keep the same power profile, GPU, presentation settings, workload and toolchain. Verify the actual loaded provider, separate initialization from steady state, and investigate changes with allocation and GPU wait measurements.

## Historical Linux comparison before renderer unification

The following tables measured the former compact and extended configurations.
Current builds include the full renderer and use the
[advisory Vulkan size target](#unified-vulkan-provider).

On 26 December 2026 the same Intel Arc MTL host reported Mesa 26.2.4,
OpenGL ES 3.2 and Vulkan vendor `0x8086`, device `0x7d55`, driver `0x6802004`.
Native wgpu used Vulkan, with separate GL adapter checks. The renderer
module fingerprint is `39a84e91507d3b1e7b21254b75d8f381a867ac313804275d380f6baa3cf3226b`.
The rendering API is versioned as a unit. Rebuild the host, shaders,
plugins and consumers together.

### Dynamic Vulkan sizes

These are file lengths in bytes for `min-size` on Linux x86-64. The
former compact size limits applied to the complete platform shared library.
The extended build exceeded both compact limits.

| Artifact | `feb3eed` | Compact | Extended |
|---|---:|---:|---:|
| `libnc_platform.so` | 478,328 | 506,104 | 758,176 |
| `libnc_platform.so` with `shader-python` | 515,776 | 542,080 | 799,336 |
| `gltf_brainstem` | 152,344 | 152,248 | 152,248 |
| `gltf_damaged_helmet` | 152,360 | 152,264 | 152,264 |
| `gltf_to_ncb` | 126,840 | 126,840 | 126,840 |
| `libnc_serialization.so` | 107,776 | 107,776 | 107,776 |
| `gallery` | — | — | 430,640 |

Each of the four new provider builds contained RELR relocations. For
all 36 timed viewer launches, `/proc/<pid>/maps` showed both the platform
and serialization libraries from that deployment's `lib/` directory.
The application loads them through the COM runtime. Checking just the
executable's `DT_NEEDED` list would miss that dependency.

A separate launch check used extended `dev` deployments on GLES and
native wgpu. Both viewers rendered 30 frames each with `--no-frame-cap
--time 1 --frames 30 --ncb`. Each process mapped the platform and
serialization libraries from its own deployment. The FPS comparison
below uses only Vulkan `min-size` runs.

### AC comparison

Use the same timed interval, command line and power profile as the
starting measurements. This comparison used the non-Python providers,
with identical NCB and lighting data. Run all six permutations of the
three builds once per model. Each row summarizes six 420-frame runs
with 360 measured intervals per run. The delta compares median throughput
against the baseline measured in the same session.

| Model | Build | Median FPS | Range | Delta | Median p50 | Median p95 |
|---|---|---:|---:|---:|---:|---:|
| BrainStem | `feb3eed` | 448.46 | 411–1,000 | — | 2.148 ms | 3.088 ms |
| BrainStem | Compact | 459.76 | 425–975 | +2.52% | 2.036 ms | 2.982 ms |
| BrainStem | Extended | 446.40 | 427–840 | −0.46% | 2.181 ms | 3.071 ms |
| Damaged Helmet | `feb3eed` | 581.29 | 476–624 | — | 1.736 ms | 2.633 ms |
| Damaged Helmet | Compact | 562.94 | 511–599 | −3.16% | 1.760 ms | 2.739 ms |
| Damaged Helmet | Extended | 583.42 | 553–603 | +0.37% | 1.740 ms | 2.673 ms |

Variation across runs exceeds the differences between the final builds.
Separate instrumented runs showed large swings in time waiting on Vulkan
fences, including around 1.2 ms per BrainStem frame in the slower runs.
The cause of those swings remains unconfirmed.

An earlier extended build allocated two 144-byte Vulkan uniform buffers
per frame for texture state. Moving component selection and mip limits
to image views removed both allocations in both viewers. In a separate
four-pair experiment, the median improved from 599 to 836 FPS on BrainStem
and from 441 to 600 FPS on Helmet. The change also removed per-sample
channel selection instructions, so this comparison measures both effects
together. The final compact and extended providers each recorded zero
`vkAllocateMemory` calls in the median steady-state frame of both models.

The gallery tour compared the rendered stage in both modes of the original
eight scenes. Native static and dynamic captures agreed for each backend.
The Vulkan image-view change preserved every stage pixel in all 16 captures.
The wgpu capability check deliberately omits transform feedback. On that
backend Star Trails draws the primary particles and labels the missing echo.

For [Meadow](../../examples/gallery/README.md#meadow), the linked native
Gallery test runs on Glow, Vulkan and wgpu with Mesa software rendering
under Xvfb. It retries stale windows, then compares grass pixels in both
halves at a fixed camera position and time. The check excludes labels
and the divider. It allows device-specific sample masks.

For [Skinning](../../examples/gallery/README.md#skinning), the same test
switches from scales to joint colors at a fixed pose, checks that the
water stays unchanged and advances the pose to detect tail movement.
Unit tests check joint indices, weight sums, spine segment lengths and
framing throughout a full orbit of the bind pose.

For [Ambient occlusion](../../examples/gallery/README.md#ambient-occlusion),
the native test retries rejected windows and compares the floor next to the
amber sphere with exposed floor at the same orientation. Both patches must
be grayscale in the inspection view, with the contact shadow darker.
Unit tests cover all 64 light projections and the space left for filtering
at the edges of their tiles throughout the sphere's travel.

### WebGL 2 on Chromium

The browser column covers headless Chromium on Linux with ANGLE and
SwiftShader. “Native” here means that the WebGL API implements the
operation directly. This run used a software renderer. Entries naming
only a subset leave the rest of that row pending.

Run `cargo xtask test-browser` with the workspace version of
`wasm-bindgen`. The fixture waits for GPU completion across browser
tasks. It checks the exact red pixel from a private image with default
and foreign framebuffer and pixel-pack bindings. It also verifies three
queued texture versions in reverse order after the owners are released.
The separate feedback test checks the captured positions and varying
bytes, an empty output, a zero visibility result and three written
triangles. The [gallery test](../../tests/browser/src/gallery.rs) checks
nonuniform pixels and a visible mode change in all eleven scenes, flower
ID 15, the 4,704-triangle replay count, increased brightness when hidden
particles are revealed, resizing and canvas teardown. In Meadow it drags
the divider past both edges of the readback area for each pair, then
raises the camera and checks that the view changes. In Skinning it
reduces the bend to zero while holding the camera and clock fixed. In
Ambient occlusion the same input removes the shadows, turning shaded
areas white in the inspection view. The DOM and audio checks share this run.

The local Snap Chromium returned an empty DOM when stdout went directly
to the harness's capture file. For this run `--browser` selected a local
wrapper that connected Chromium to pipes and forwarded stdout, stderr
and its exit code unchanged. The harness still required the page's
exact success marker. CI selects Chrome directly.

A separate check served the [release page](../../examples/gallery/README.md#webgl-2)
on loopback, opened `?scene=glitter`, toggled occlusion with Enter,
resized the canvas, advanced eight scenes and verified that Escape
removed the canvas. Other browser engines and hardware WebGL drivers
remain untested.
