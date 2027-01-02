# What a draw keeps alive

30 December 2026 · [Ownership contract](RENDERER_RESOURCE_LIFETIME.md) · Historical baseline `6b2c079`

**Historical proposal.** The implemented [final release contract](RENDERER_RESOURCE_LIFETIME.md#final-native-release)
keeps the completion ownership described here and supersedes the proposal
to batch deletions. The EGL measurements below explain the cost of that choice.
The [application lifetime contract](../contracts/GPU_RENDERING.md#application-lifetime-and-automatic-release)
also supersedes the proposed revocation of surviving handles. Applications
release their state before the host destroys the device.

**Keep the existing backend ownership model.** Recording a draw already
increments local strong counts. Preparing it gives the backend its own
references to the native allocations. The submitted work owns those references
until completion. No backend needs a public handle table, a release channel,
a resource ID or a new per-draw counter for this. The proposed change batches
the driver calls triggered by final native release at frame end.

## One indexed draw

1. **Bind.** The current pipeline binding observes its public owner weakly.
   Dropping that owner prevents a subsequent draw from using the binding.
2. **Record.** [`emit_draw`](../../crates/platform/src/gpu/record.rs#L691)
   clones the selected pipeline. Geometry supplies the
   [vertex stream](../../crates/platform/src/gpu/resource/geometry.rs#L239)
   and [index version](../../crates/platform/src/gpu/resource/geometry.rs#L428).
   The draw and its binding rows own the captured versions. The same principle
   applies to the uniforms, textures and samplers that the pipeline uses.
3. **Prepare and issue.** The backend resolves the captured versions to native
   objects. It retains the prepared work before the GPU can use it. The caller
   may then drop the recorded block, or keep it and replay the original versions.
4. **Retire.** Once the backend observes completion, it drops that operation's
   references. Another block, submission or storage owner may still use the
   allocation. Rust runs the destructor when the last strong owner releases
   it. That destructor can queue native deletion without calling the driver.

The index capture already contains the entire reference increment.

```rust
IndexBinding {
    format: self.format,
    buffer: self.storage.capture().clone(),
}
```

This clones an `Rc<BufferVersion<B>>`. It copies no index bytes and calls no
COM method. Moving a captured reference into a block costs no extra increment.
Multiple uses can also share a prepared block. A strong count measures direct
owners of that particular allocation, so it cannot count GPU jobs.

### Measured counts for two draws

I recorded two draws of the same triangle using the CPU test device, one
36-byte vertex page with stride 12, one pipeline and indices `[0, 1, 2]`
in `U16` format. Each draw used range zero and one instance. I observed the
index, page and pipeline versions via `Weak::strong_count` so the observations
added no strong owners. The mesh and the page both held the vertex version.

| After operation | Index | Vertex | Pipeline |
| --- | ---: | ---: | ---: |
| Create, then bind (unchanged) | 1 | 2 | 1 |
| Draw once | 2 | 3 | 2 |
| Draw again | 3 | 4 | 3 |
| Seal, take the block and end the frame | 3 | 4 | 3 |
| Drop mesh, page and pipeline, then maintain | 2 | 2 | 2 |
| Drop block, then maintain | 0 | 0 | 0 |

This probe stopped before submission. It used the existing
[recording fixture](../../crates/platform/src/gpu/record/tests/release.rs)
with temporary observers on `index_slots()[0]`, `page_snapshot` and
`pipeline_snapshot`. Maintenance drains the current public release channels.

## When is a strong count enough?

**Scheduling deletion** needs no explicit count check. Each backend must keep owning
any allocation the GPU can still touch, including work whose caller saw an
error after possible issue. The last `Rc` drop can then enqueue the deletion.

**Rewriting storage** requires exclusivity. The storage owner itself counts
as one. In this renderer a CPU version and its prepared native buffer have
separate owners. A recording may pin only the former, and pending native
work may pin only the latter. Keep the existing eligibility test in
[`LinearStorage::fresh`](https://github.com/NeoCogi/neocogi-platform/blob/6b2c079/crates/platform/src/gpu/resource/buffer.rs#L228).

```rust
(!preserve || i != self.current)
    && Rc::strong_count(v) == 1
    && Rc::weak_count(v) == 0
    && v.native.idle()
```

Preserving a previous revision excludes the current page. `Rc::get_mut`
requires the absence of weak observers too. [`NativeSlot::idle`](../../crates/platform/src/gpu/native.rs#L279)
accepts unprepared storage or an exclusively owned native value and rejects
a conflicting borrow. [Versioned textures](https://github.com/NeoCogi/neocogi-platform/blob/6b2c079/crates/platform/src/gpu/resource/storage.rs#L134)
make the same distinction. Keep weak bindings on the revocable public object
so they do not prevent the renderer from rewriting an otherwise free version.

### Reproducing premature reuse

On the CPU fixture I retained two references to the first 16-byte upload's
native buffer, dropped its page and snapshot, then occupied the other two
pages. These references simulated two native owners. No GPU timing was involved.

| Extra native owners | CPU strong count | Native strong count | Acquire another page |
| ---: | ---: | ---: | --- |
| 2 | 1 | 3 | `RENDER_E_BUSY` |
| 1 | 1 | 2 | `RENDER_E_BUSY` |
| 0 | 1 | Exclusive per `idle()` | Succeeds |

Removing only `v.native.idle()` in a disposable checkout made the existing
[epoch test](https://github.com/NeoCogi/neocogi-platform/blob/6b2c079/crates/platform/src/gpu/resource/buffer/tests.rs#L150)
fail at line 161. Acquisition succeeded with a native owner still alive.
Restoring the check made the test pass. This is why a single check on the
CPU version cannot replace the two existing checks.

A single version count would work for ownership only if every independent
native user also retained that version. That would keep
[CPU bytes and upload state](../../crates/platform/src/gpu/resource.rs#L378)
alive for the lifetime of the native work. Keeping the two existing checks
avoids adding that dependency to every backend.

## What each backend already does

| Backend | Where ownership goes | When it can end |
| --- | --- | --- |
| Native GLES via Glow | [Resolve vertex and index buffers](../../crates/platform/src/gpu/backends/glow/renderer.rs#L917). [Retain the prepared block](../../crates/platform/src/gpu/backends/glow/renderer.rs#L1360) before issuing commands. [Fence the work](../../crates/platform/src/gpu/backends/glow/renderer.rs#L823) with uploads and targets. | [Poll the fence](../../crates/platform/src/gpu/backends/glow/renderer.rs#L783). A timeout leaves owners intact. Failed fence creation leaves them pending. [Shutdown](../../crates/platform/src/gpu/backends/glow/renderer.rs#L1645) finishes work on the live issuing context. |
| WebGL 2 | [Shares the Glow implementation](../../crates/platform/src/gpu/backends/mod.rs#L70), including prepared blocks and fences. | [Yield to the browser and run maintenance](../../crates/platform/src/platform/browser_input_tests.rs#L897) when busy. Avoid blocking waits and native `finish` on shutdown. Never delete objects through a replacement context. |
| Vulkan | [Prepare typed buffer references](../../crates/platform/src/gpu/backends/vulkan/renderer.rs#L1673). [Install the batch and fence](../../crates/platform/src/gpu/backends/vulkan/mod.rs#L859) before queue submission. | [Check that batch's fence](../../crates/platform/src/gpu/backends/vulkan/renderer.rs#L1525). Keep uncertain work through [final synchronization](../../crates/platform/src/gpu/backends/vulkan/renderer.rs#L2350). [Allocation drop](../../crates/platform/src/gpu/backends/vulkan/renderer.rs#L932) releases the native storage. |
| wgpu | [Capture native buffers in prepared rows](../../crates/platform/src/gpu/backends/wgpu/renderer/rows.rs#L61). [Retain blocks, uploads and attachments](../../crates/platform/src/gpu/backends/wgpu/renderer.rs#L926) before submitting. | [Poll the device](../../crates/platform/src/gpu/backends/wgpu/renderer.rs#L748) for the [queue callback](../../crates/platform/src/gpu/backends/wgpu/renderer.rs#L980) and outstanding query or upload maps. Cancelled work can still need remapping. Uncertain submissions stay owned through shutdown. |

The [earlier wgpu implementation](https://github.com/NeoCogi/neocogi-platform/blob/8787aa5/crates/platform/src/gpu/backends/wgpu/generic/creation.rs#L89)
used reference counts to choose an initialization to wait for. Immutable
buffers now upload on first use. The executor still observes completion
before releasing storage used by submitted work.

## Frame-end deletion on EGL

The current [Glow buffer destructor](../../crates/platform/src/gpu/backends/glow/renderer.rs#L408)
[selects the context](../../crates/platform/src/gpu/backends/glow/context.rs#L607)
on every deletion. An idle mesh can trigger it during recording. I measured
the cost in an isolated build of `f114fb4` using the
[EGL indexed mesh fixture](../../crates/platform/src/platform/window/egl/tests/callbacks.rs#L60).
Each mesh owned three unused native index buffers. The test dropped 128
meshes together inside an empty recording frame.

| Policy | Context selections | Drop during recording | Drain after recording | Combined |
| --- | ---: | ---: | ---: | ---: |
| Immediate deletion | 384 | 188.4 µs | — | 188.4 µs |
| Queue and select per buffer | 384 | 27.2 µs | 152.9 µs | 180.4 µs |
| Queue and select once | 1 | 27.3 µs | 78.3 µs | 105.8 µs |

**Batching context selection reduced combined CPU time by 43.9%** in this
workload. Queueing alone moved most of the cost out of recording and saved
4.3% overall. For one mesh, immediate and grouped totals were 1.26 µs and
0.85 µs. The immediate path made one successful selection per buffer.
The queued paths counted the buffer names in the drain.

The temporary queue retained GL names, their owning context and backing
charges in a preallocated vector. All three paths checked whether the test
queue was enabled. The test drained it just after closing
recording and checked that maintenance restored the initial resource and
byte counts. The timed intervals exclude mesh creation, vector reservation,
frame operations and subsequent maintenance. No drawing, GPU wait or
presentation was involved. These numbers measure CPU release cost on
software EGL. They do not predict frame rate or savings on other backends.

[Process medians](../benchmarks/renderer-frame-retirement-2026-12-30.csv)
come from five pinned Linux processes under surfaceless Mesa with software
GL, release mode, optimization level 3, 16 codegen units and LTO disabled.
Each process rotated through all six policy orders, discarded 12 warmup
rounds and measured 60 rounds per mesh count. Each column reports the median
of process medians. Combined time was summed per sample before aggregation.

### Proposed backend changes

- **Glow and WebGL** should collect ready names by owning context. Detach
  the batch before selecting it. Delete the group while that context remains
  live. Exercise nested drops and loss at the drain, including the existing
  [immediate mesh deletion test](../../crates/platform/src/platform/window/egl/tests/callbacks/geometry.rs#L8)
  whose callback currently runs inside `drop(mesh)`.
- **Vulkan** should retain each allocation's destruction dependencies in
  the batch. Destroy views before their images and buffers before freeing
  bound memory. Keep in-flight batches with their fences.
- **wgpu** should release the final owned API handles in the batch after
  their users retire. Keep queue callbacks and map completion unchanged.
  Avoid explicit destruction of resources that still have aliases.

In all cases, keep the proposed frame-end batch
separate from work awaiting completion. An idle resource has no reason to
wait for an unrelated fence. After the last drain, independent native
owners release directly through their retained physical device or context.

### A frame-end test assumption

The [abandoned recording test](../../crates/platform/src/platform/window/egl/tests/callbacks/recording.rs#L112)
failed in 16 of 16 optimized runs on the unmodified baseline. It expected
zero pending bytes while an earlier image submission still held 8 bytes.
In a diagnostic run, the charge went from 8 before recording to 5,344
during recording and back to 8 after abandonment. All 5,336 recording
bytes had been released.

In a separate test-only experiment, scoping [a real fence wait](../../crates/platform/src/gpu/backends/glow/tests.rs#L78)
to the setup image made all 16 repeats and the 37 EGL callback tests pass.
Keep that synchronization local to test setup. Draining ready deletions
must never force unrelated GPU work to finish.

## Implementation sequence

1. Start with samplers, shaders and pipelines. Move typed state into revocable
   public owners. Use [geometry](https://github.com/NeoCogi/neocogi-platform/blob/6b2c079/crates/platform/src/gpu/resource/geometry/registry.rs)
   as the reference for local device authentication and shutdown. It still
   has a weak address index. A count cannot authenticate a borrowed COM
   pointer or locate every surviving object during device destruction.
   Resolve that common ownership mechanism before expanding it to other types.
2. Establish frame-end native deletion before expanding direct ownership
   to buffers, pages and textures. Preserve revision selection, upload
   capacity and independent native references. Check two submissions sharing
   a buffer, retiring just one, then retiring both. Include failed issue,
   copies and abandoned readbacks. No backend resource lookup is needed.
3. Move recording owners and targets. Preserve frame abandonment, immutable
   blocks and aliased attachment histories. At [device destruction](../../crates/platform/src/gpu/device/mod.rs#L189),
   stop issue, settle native work, revoke every payload and release device
   resources before the driver goes away. A surviving COM shell is inert.
   Detach state before dropping it because GL deletion can reenter the provider.
4. Remove [release polling and drains](https://github.com/NeoCogi/neocogi-platform/blob/6b2c079/crates/platform/src/gpu/resource.rs#L251)
   when the last registration family is gone. Keep [selection and health checks](../../crates/platform/src/gpu/device/mod.rs#L230),
   and completion processing. Rerun the
   [recording benchmark](../benchmarks/renderer-handle-mpsc-2026-12-30.md#cost-of-checking-empty-channels).

## Validation scope

On Linux x86-64, the debug baseline passed 57 Glow, 78 Vulkan and 74 wgpu tests
under Xvfb with software rendering. A separate offscreen run passed 37 EGL
callback tests and three ownership regressions. The Chromium WebGL, DOM and
audio suite passed via `cargo xtask test-browser`. The two temporary CPU
probes above also passed. These runs establish current behavior. They do
not measure hardware performance or validate a future table removal.

To repeat the native selections from the workspace root, use the path to
Mesa's lavapipe driver manifest on your system. This run used the path below.

```sh
export SDL_VIDEODRIVER=x11 LIBGL_ALWAYS_SOFTWARE=1
export VK_DRIVER_FILES=/usr/share/vulkan/icd.d/lvp_icd.json
for backend in glow vulkan wgpu; do
    xvfb-run -a cargo test --locked -p neocogi-platform --lib \
        --no-default-features --features "$backend,test-support" -- \
        "gpu::backends::$backend::" gpu::resource::buffer::tests:: \
        gpu::record::tests::release:: gpu::resource::geometry::tests:: \
        gpu::resource::tests::native_backing_keeps_only_the_physical_core_alive \
        platform::tests::surface_targets::creation:: --include-ignored --test-threads=1
done
```
