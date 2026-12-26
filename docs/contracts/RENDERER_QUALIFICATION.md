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

For GLSL use an actual ES context. A WebGL 2 pass requires its own browser test. Keep the frontend and backend selections in each report. Dynamic deployments must use the provider under the application's `lib/` directory. See [native selection](NATIVE_LAYOUT.md). The `extended-rendering` build switch alone implies no additional runtime support.

## Acceptance matrix

The reference is native ES 3.0. Each row identifies a minimum distinguishing test. Record exact device limits next to each result when testing a new backend or driver. Compiler tests include validation of the generated target language and are independent of device execution.

| Test or required observable | GLES | Vulkan | Native wgpu | WebGL 2 |
|---|---|---|---|---|
| `linked_window_and_graphics_share_reservation_but_not_input` | Native | Native | Native | Pending browser test |
| `compiler`, `sexp_compiler`, `compiler_plugin` and `shader_optimization` with validators | Passed | Passed | Passed | Pending |
| `application_submits_layers_after_borrowed_widget_and_compositor_calls` with SDL offscreen | Native | Pending | Pending | Pending |
| Uncapped dynamic glTF launch with NCB and runtime serialization | Pending | Native | Pending | Outside native deployment |
| `reduced_texture_limit_is_enforced_and_independent_of_device_lifetime`, `framebuffer_views_and_image_targets_select_actual_surfaces_without_ui_roles` and group permissions | Passed | Passed | Passed | Pending |
| Standalone fence, GPU wait, positive CPU wait and retirement after early release in `extended-rendering` | Native | Native | Native | Pending, polling only |
| `rejected_and_failed_submissions_have_distinct_lifetimes` and `abandoned_fences_stay_charged_until_retirement` | CPU fixture | CPU fixture | CPU fixture | Pending |
| Uncertain native submit and terminal window failure | Failed swap tested | Queue submit and presentation lifecycle tested | Pending | Pending |
| Ordered linear copy, disjoint self-copy and retained readback in `extended-rendering` | Emulated | Emulated | Emulated | Pending |
| Compact device rejects the optional projections and reports them unsupported | Native | Native | Native | Pending |
| CPU mapping, explicit flush and readback through the same device in `extended-rendering` | Emulated | Emulated | Emulated | Pending |
| Texture copy, linear-light mip generation and offset pack with readback after owner release | Emulated | Emulated | Emulated | Pending |
| Pitched GPU transfers across three retained versions | Pending | Pending | Pending | Pending |
| Seven modes, U8/U16/U32 strip restart, flat triangle values, disabled restart with record 65535 | Native pixels | Native pixels | Native pixels | Pending |
| Unaligned binary16, signed and unsigned inputs, negative flat values, constant changes and five instances with divisor two | Native pixels | Native pixels | Native pixels on Vulkan and GL | Pending |
| Directed lines consuming flat inputs | Native pixels | Unsupported | Native GL pixels, unsupported on Vulkan | Pending |
| Discard through a void helper and 17 scalar varyings | Native pixels | Native pixels | Native pixels | Pending |
| Depth-only target | Pending | Pending | Pending | Pending |
| Mip guards with distinct min and mag filters and integer loads | Native pixels | Native pixels | Native pixels | Pending |
| Integer sampling with nearest filtering | Native pixels | Native pixels | Unsupported | Pending |
| Constant blend factors and component masks | Native pixels | Native pixels | Native pixels | Pending |
| Mixed constant color and alpha factors in one RGB equation | Native pixels | Native pixels | Unsupported | Pending |
| Front and back culling with reversed winding and retained lines | Native pixels | Native pixels | Native pixels | Pending |
| Rasterizer discard on triangles and lines | Native pixels | Native pixels | Emulated | Pending |
| Aliased line widths on the adapters below | 1–7.375 px | 1/128–8 px | 1 px only | Pending |
| Dither enable and draw | Native | Unsupported | Unsupported | Pending |
| Explicit RGBA8 pass, shared storage, discard, replacement and sampling earlier snapshots | Native pixels | Native pixels | Native pixels | Pending |
| Load, partial overwrite, retained source and top-left orientation | Native pixels | Native pixels | Native pixels | Pending |
| Pitched RGBA8 host readback after overwrite and handle release, including private targets | Native pixels | Native pixels | Native pixels | Pending |
| Present an offscreen image with a partial destination, both flips and linear filtering | Emulated, verified pixels | Emulated, verified pixels | Emulated, verified pixels | Pending |
| Cropped window capture retained past the next present, red/blue corners, midtone and alpha | Native RGBA, read and pack state restored | Native BGRA linear and sRGB, render-only RGBA fallback and rejection without matching storage | Native BGRA and render-only RGBA fallback, verified depth and cropped bytes | Pending |
| Explicit window pass, depth clear, format inspection and receipt exhaustion | Native pixels and swap count | Native, format change and pre-submit retry | Native | Pending |
| Offscreen RGBA8 blits, both flips, scaling, partial writes and disjoint copies through aliased surfaces | Emulated, verified pixels | Emulated, verified pixels | Emulated, verified pixels | Pending |
| Render and export array layers, cube faces and shrinking volume slices, sample old mip, discard and replace one layer | Pass | Pass | Pass on Vulkan | Pending |
| Immutable image import, usage restrictions, pitched pack, array mip copy and read after overwrite | Pass | Pass | Pass on Vulkan | Pending |
| Typed clear, load, export and pitched pixel reads for all advertised color formats | 27 formats | 27 formats | 24 formats on Vulkan | Pending |
| Blend color at slot 0, write signed and unsigned IDs at slots 3 and 2 and sample a previous ID after replacement | Native pixels | Native pixels | Vulkan pixels | Pending |
| Typed offscreen blits, channel expansion, signed and unsigned narrowing, integer filter rejection, partial preservation and one-pixel nearest at x = 4096 | Emulated, verified pixels | Emulated, verified pixels | Emulated on Vulkan, verified pixels | Pending |
| All 15 RGBA8 target masks, per-slot loads, sparse shader outputs, regional clears and atomic rejection | Native pixels | Native pixels | Vulkan pixels, GL adapter limited to one slot | Pending |
| Depth-only pass, regional clear, load with color, discard and sampling a retained snapshot | D16, D24, D32F | D16, D24, D32F | D16 on Vulkan | Pending |
| 4× coverage, inversion, alpha, sparse color resolve and clipped packed clears | 14 attachment formats, D24S8 and D32FS8 clears | 14 attachment formats, D24S8 and D32FS8 clears | 8 attachment formats, D32FS8 clears on Vulkan. GL adapter rejects fixed coverage and preserves both halves of a clipped resolve | Pending |
| Depth and stencil blits, retained regions, disjoint self copies, rejected packed sources and x = 4096 precision | Six formats with regions | Six formats with regions | Three whole-image formats on Vulkan, regional requests rejected | Pending |
| Front and back stencil operations, masked regional clears and independent packed loads and discards | S8, D24S8, D32FS8 | S8, D24S8, D32FS8 | S8 and D32FS8 on Vulkan | Pending |
| Packed depth/stencil round trip and BGRA capture before one present | Pending | Pending | Pending | Pending |
| Repeated block visibility, clear exclusion, query budgets and shared window capture | GLES 3.2 | Vulkan 1.1 path with validation | Vulkan adapter | Pending |
| Interleaved and separate feedback, pause, clipped and instanced draws, repeated blocks, stores and vertex reuse | Native counters and bytes | EXT counters and bytes | Unsupported | Pending |
| Canonical position with all 64 varying components live, one primitive, one visibility result, one blend and stencil update | Pass | Pass | Unsupported | Pending |

## Starting measurements

Baseline `feb3eed` uses `rustc 1.102.0-nightly (0d885462f 2026-12-07)` on Linux x86-64. The renderer module fingerprint is `c3fb23b40441fe829f81ed9e61a2932ea669f723e9be26b03a9b91fabedf4a68`. See [the application contract checks](../../crates/platform-contracts/tests/application_identity.rs) for the related interface identities.

Native window tests selected Intel Arc Graphics (MTL), Mesa 26.2.4. Glow reported OpenGL ES 3.2. Vulkan selected vendor `0x8086`, device `0x7d55`, driver `0x6802004` and API `0x404162`. Native wgpu used Vulkan on the same adapter. Record these again for comparisons. A Vulkan driver supporting newer API versions still runs the renderer's Vulkan 1.1 path.

`cargo xtask build --dynamic --backend vulkan --profile min-size` produced a 478,328-byte `libnc_platform.so`, 152,344-byte `gltf_brainstem`, 152,360-byte `gltf_damaged_helmet` and 126,840-byte `gltf_to_ncb`. Both viewers loaded the staged `libnc_serialization.so`. The Python-enabled provider measured 515,776 bytes. With only provider selection enabled, the extended Vulkan library matched the compact 478,328-byte library. The compact Vulkan provider must stay below 524,288 bytes without `shader-python` and 600,000 bytes with it. Qualify extended rendering separately.

The AC-powered balanced profile used the default window and presentation settings with `--no-frame-cap --time 1 --frames 420 --ncb`. Four runs per model used the Mesa overlay layer with `no_display=1,frame_timing=1,fps_sampling_period=0` and a separate `output_file` per run. Each produced 419 intervals. Retain the final 360 per run, compute throughput from the mean interval and use the median across runs. These measure presentation intervals, including GPU waits and excluding startup. The numbers do not isolate the cost of any one renderer operation.

| Model | Median FPS | Range across runs | Median p50 | Median p95 |
|---|---:|---:|---:|---:|
| BrainStem | 1,025 | 989–1,037 | 0.880 ms | 1.568 ms |
| Damaged Helmet | 1,125 | 1,114–1,133 | 0.879 ms | 1.545 ms |

Repeat baseline and candidate in alternating order for a release comparison. Keep the same power profile, GPU, presentation settings, workload and toolchain. Verify the actual loaded provider, separate initialization from steady state, and investigate changes with allocation and GPU wait measurements.
