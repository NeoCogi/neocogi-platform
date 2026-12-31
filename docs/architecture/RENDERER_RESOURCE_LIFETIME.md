# Direct resource ownership and backend retirement

The [backend study](RENDERER_RESOURCE_LIFETIME_STUDY.md) traces an indexed
draw before the migration. This is the implemented ownership contract for
the built-in backends.

## Trusted COM handles

Applications and providers are trusted in-process code. They must pass the
original, live SDK object and vtable pair for the entire borrow. This applies
even to interfaces without methods. Raw ABI code must never transplant a
platform vtable onto other storage, counterfeit a borrow or use a released
object. Such a call can violate Rust memory safety. The interface is
unsuitable as an isolation boundary for untrusted clients.

Each [handle](../../crates/platform/src/gpu/resource/handle.rs) contains
its metadata, an issuing-device token and a reference to its own typed
payload. Each concrete backend and interface has a distinct, permanent
dispatch table. The SDK catalog preserves that projection across interface
queries and weak upgrades. A private named static supplies disjoint storage
even when the compiler merges identical method bodies. Only its address
is taken and the table is never written. The Rust `NativeResources` family
is sealed so each new implementation must define the corresponding
projections. The public COM interface definitions are unchanged.

A borrowed handle with a different projection or device returns
`RENDER_E_OWNER`. Access uses no virtual identity getter, object address
map, slot, free list or channel. A weak binding upgrades locally for
capture or fails with `NC_E_DROPPED`. A new allocation cannot revive it.
Do not introduce a backend copy of the old registration tables.

For example, [a draw captures the current index buffer](../../crates/platform/src/gpu/resource/geometry.rs)
by cloning its version's `Rc` locally. It sends no message to the backend.
Dropping the geometry [seals its private index page](../../crates/platform/src/gpu/resource/geometry.rs)
and releases the mesh. An existing block can still replay that exact
page. If the application drops the block after submission, the backend
keeps the allocation alive through the last native use. Final release of
an idle Vulkan or wgpu allocation runs its destructor immediately. GL queues deletion for frame-end maintenance.

## Common renderer responsibilities

- Prepare the SDK object and its empty payload before any irreversible
  issue. Commit fills it once. Cancelling construction releases the
  unpublished owner. Keep payload borrows local to the exclusive operation
  and never lend them to a provider. End a borrow before any callback
  that can access the same state. An exclusive device call can hold an
  edit during native issue if the caller lends the destination throughout
  and the provider cannot reach it.
- Bind weakly. A successful draw captures the exact versions, ranges and
  dependencies it needs. Release the public owner's charges on final drop.
  Charge storage for as long as a recording, alias or native operation owns it.
- Keep frame and view validity in the recording state machine. Preserve
  abandonment, cancellation, expiry and first-error behavior. Sealed blocks,
  batches, surfaces and attachment histories retain their own dependencies.
  A backend never needs to resolve a public frame, mesh or binding.
- Revoke every surviving resource at [device destruction](COMPONENTS.md#device-destruction).
  A single vector of weak observers provides shutdown notification. It
  is never searched for a handle. Publication prunes dead observers when
  capacity fills. The remaining entries can retain the empty allocation
  of a dead reference count until pruning, never its contents. A surviving
  handle needs interior mutability so the device can take its payload
  even when application code still owns the COM object.

## Contract for every backend

**No backend resource table.** Keep typed references in the existing
prepared work, submission or transfer that uses them. The submission
records in [Glow](../../crates/platform/src/gpu/backends/glow/generic.rs#L521),
[Vulkan](../../crates/platform/src/gpu/backends/vulkan/generic.rs#L1383) and
[wgpu](../../crates/platform/src/gpu/backends/wgpu/generic.rs#L635)
already retain those dependencies alongside completion evidence.

If two submissions use the same buffer, each retains it directly or through
shared prepared work. Retiring one releases only its ownership. The final
native owner's destructor releases the allocation exactly once. This requires
no resource ID lookup or per-resource list of submissions.

Check exclusivity when overwriting reusable storage. Both the logical version
and its native backing must be available. Completion evidence tells the
backend when it can drop its references. A strong count alone cannot tell
the backend when the GPU has finished.

| Boundary | Required behavior |
| --- | --- |
| Prepare | Acquire the exact native allocations, staging storage and budget charges before issue. Release tentative ownership on cancellation or rejection before issue. |
| Issue | Once an operation may have reached the GPU, retain everything it can still access, even if issue reports an error or the caller discards the receipt. This includes initialization, copies, maps and readback. |
| Retire | Release each use only on evidence covering that work. Reuse or destroy storage only after every remaining use and independent owner permits it. A handle drop, an unrelated fence or a fixed number of frames proves nothing about completion. |
| Destroy | Release Vulkan and wgpu storage directly. Batch GL deletions on the issuing context. Keep the backing charged until deletion or terminal loss. |
| Shut down | Stop issue first. Keep dependencies alive while settling pending work or following the backend's loss rules. Revoke surviving payloads and drain all resulting deletions before releasing the driver. Late public drops cannot issue commands, present or call a dead provider. |

The existing [native completion rules](../contracts/GPU_RENDERING.md#immutable-native-preparation-data-and-identity)
apply. Vulkan retains allocations through queue completion. Native GLES
selects the owning context and finishes outstanding work on shutdown.
WebGL leaves completion to the browser. wgpu services pending submissions
and maps before releasing device state. Terminal loss never authorizes
deletion on a replacement context or converts a failed operation into success.

## Frame-end deletion

Vulkan and wgpu release idle objects when the last native reference drops,
including during recording or a period without rendering. Vulkan allocations
retain their physical device through destruction. Dropping a wgpu handle
returns control to wgpu, which can defer physical memory reclamation.
Neither backend needs a renderer call to process an idle release. A pending
wgpu initialization is itself an owner. Even a buffer never drawn can need
a completion poll before it becomes idle.

For GL, keep two decisions separate. The final native reference decides **what is
safe to delete**. The backend decides **when to pay the driver cost**.

1. During recording, drop CPU ownership normally. On the last native drop,
   append the native handle, its destruction dependencies and its charge to
   a bounded batch for the issuing device. Reserve capacity before publishing
   the allocation. Do no driver work, lookup, polling or allocation on this
   path. A draw only captures its inputs.
2. At native frame finish, collect completed work without waiting, then drain
   ready deletions together. [Recording `end_frame`](../../crates/platform/src/gpu/record.rs)
   only closes recording. Neither boundary proves GPU completion. Work still
   in flight stays with its submission until a later completion check.
3. Also drain during explicit maintenance and when resource creation
   or texture upload needs headroom. Applications should maintain before
   recording under tight budgets. Draw-time allocations such as a selected
   mip or shader metadata can exhaust the remaining budget. Draws never
   poll the deletion batches or invoke a cleanup callback to get space.
4. Snapshot each ready prefix before provider callbacks. Nested drops append to the
   next batch. Check device health and recording abandonment after callbacks
   and preserve the first error. Under allocation pressure, drain nested
   releases before refusing admission. At shutdown, finish the remaining
   batches, including nested releases, then close the batch. Keep the
   batch free of ownership cycles with the device.

[Retirements](../../crates/platform/src/gpu/backends/retirement.rs) holds
four typed queues for buffers, images, samplers and pipelines. Each native
allocation reserves one position when created and refers weakly to the
queue. A queue owns only values waiting for destruction. It has no keys,
lookup operation or live resource records. Releasing a native value also
releases its accounting receipts. Work accepted before a late context
loss keeps its issued status. The loss remains visible to later calls.

A [private native owner](COMPONENTS.md#device-destruction) can outlive the
renderer. Once the batch is closed, its final drop releases the object
directly through the retained physical device or original live context.
Respect terminal loss. Never wait again, submit work or call a dead
provider. Late public shells have already been revoked and do nothing.

For Glow, select the live issuing context once per uninterrupted batch.
The [EGL experiment](RENDERER_RESOURCE_LIFETIME_STUDY.md#frame-end-deletion-on-egl)
measures how much this saves. A plain loop over the existing destructors
would still select the context for each object.

## Acceptance checks

1. [Exercise two recordings](../../crates/platform/src/gpu/record/tests/release.rs).
   In each, draw with a required uniform and release the page and buffer.
   In the first, seal the view immediately and verify that the block replays
   the original bytes after owner release. In the second, draw again
   with the expired binding. Both that draw and `take_block` must return
   `NC_E_DROPPED` because the error rejects the whole view.
2. Submit two uses of one buffer. Drop the public owners, blocks and receipts.
   Complete only the first use and verify that storage stays charged and
   unavailable for reuse. Retire the second and verify a single refund. Only GL requires a deletion drain.
   Exercise cancellation before issue and failure after possible issue separately.
3. Destroy a device with live handles, recorded work and pending transfers.
   Verify revocation and exactly one release of each device-owned allocation.
   Drop surviving public handles afterward without contacting the driver.
   Separately retain a [private prepared block](../../crates/platform/src/gpu/backends/glow/tests.rs#L1003)
   or [native image](../../crates/platform/src/gpu/backends/wgpu/tests.rs#L159)
   through shutdown. Release it once with no further drain or submission.
4. Release idle meshes and a bound pipeline while recording. Check immediate
   binding expiry, no deletion callbacks until the drain, one GL selection
   for the batch and full refund afterward. Repeat without presentation.
   Exercise nested release and context loss during the drain. Preserve the
   first failure and reject further work on the lost device.
5. Run the [recording benchmark](../benchmarks/renderer-handle-mpsc-2026-12-30.md#cost-of-checking-empty-channels).
   Verify that drawing no longer polls resource release queues. Keep GPU
   completion processing and bounded storage reuse covered independently.
