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
its typed state and immutable metadata. Each independently opened device
has its own native core. Peer windows share that core. A resource version,
target or image already identifies its core. Geometry, batch builders and
attachments can be empty, so those three handles keep a weak reference to
their core. This prevents address reuse without extending the core's
lifetime. The recorder checks frame and view tokens against the active
scope. Sealed blocks retain their exact target.

Each concrete backend and interface has a distinct,
permanent dispatch table. The SDK catalog preserves that projection across interface
queries and weak upgrades. A private named static supplies disjoint storage
even when the compiler merges identical method bodies. Only its address
is taken and the table is never written. The Rust `NativeResources` family
is sealed so each new implementation must define the corresponding
projections. Providers and consumers must rebuild together after the removal
of the public driver identity interfaces.

A resource with a foreign projection or physical owner returns
`RENDER_E_OWNER`. An authentic frame or view from the same backend outside
its active scope returns `NC_E_DROPPED`. Access uses no virtual identity getter, object address
map, slot, free list or channel. A weak binding upgrades locally for
capture or fails with `NC_E_DROPPED`. A new allocation cannot revive it.
Do not introduce a backend copy of the old registration tables.

A buffer box owns one `Rc<BufferObject>` holding its descriptor, base
offset and current version. The recorder uses `Weak<BufferObject>` for
instance and uniform bindings so the owner can expire independently of
the backing. A sealed draw and a geometry stream retain only the selected
`Rc<BufferVersion>` and range. They can outlive the box or a later write.

Only a writable buffer lends exclusive access for version replacement.
Transfers require an idle recorder, which has released its weak bindings.
After authenticating the writable `ComMut`, the device obtains the unique
buffer object before native issue. An outstanding observer would reject
the write with `RENDER_E_BUSY`. The new version becomes current only after
successful issue. Its completion state still governs readiness.

For example, [a draw captures the current index buffer](../../crates/platform/src/gpu/resource/geometry.rs)
by cloning its version's `Rc` locally. It sends no message to the backend.
Dropping the geometry releases its streams and index storage. An existing
block still owns its selected versions. If the application drops the block after submission, the backend
keeps the allocation alive through the last native use. Final release of
an idle allocation runs its destructor immediately on every backend.

## Common renderer responsibilities

- Allocate the complete SDK object before irreversible issue. An append
  selects its backing and offset, then allocates a complete handle before
  advancing the cursor. Cancellation drops the unpublished owner. Keep data borrows
  local to the exclusive operation and never lend them to a provider. End a borrow before any callback
  that can access the same state. An exclusive device call can hold an
  edit during native issue if the caller lends the destination throughout
  and the provider cannot reach it.
- Bind weakly. A successful draw captures the exact versions, ranges and
  dependencies it needs. Storage stays live while a recording, alias or
  native operation owns it.
- Keep frame and view validity in the recording state machine. Preserve
  abandonment, cancellation, expiry and first-error behavior. Sealed blocks,
  batches, surfaces and attachment histories retain their own dependencies.
  A backend never needs to resolve a public frame, mesh or binding.
- [Destroy the application first](COMPONENTS.md#standalone-application-lifetime).
  The host owns the order and the application confines handles to its run.
  A resource carries no pointer to a live device. There is no subscription,
  revocation list or shutdown walk. A late reference can delay reclamation
  but must remain safe under the trusted ABI and provider contract.

## Contract for every backend

**No backend resource table.** Keep typed references in the existing
prepared work, submission or transfer that uses them. The submission
records in [Glow](../../crates/platform/src/gpu/backends/glow/generic.rs#L515),
[Vulkan](../../crates/platform/src/gpu/backends/vulkan/generic.rs#L1375) and
[wgpu](../../crates/platform/src/gpu/backends/wgpu/generic.rs#L627)
already retain those dependencies alongside completion evidence.

If two submissions use the same buffer, each retains it directly or through
shared prepared work. Retiring one releases only its ownership. The final
native owner's destructor releases the allocation exactly once. This requires
no resource ID lookup or per-resource list of submissions.

Check exclusivity when overwriting reusable storage. Both the logical version
and its native backing must be available. Completion evidence tells the
backend when it can drop its references. A strong count alone cannot tell
the backend when the GPU has finished.

The [three append buffers](../contracts/GPU_RENDERING.md#shared-upload-storage)
belong to the device. Each keeps a CPU vector and a native allocation from
startup through idle periods. The current slot holds the largest capacity.
A smaller slot catches up when selected. Restart requires exclusive access
to both the version and its native store. Growth or replacement releases
the device's reference to the displaced pair. Other users keep the exact
native allocation through last use. Accepted uploads clear the vector
while pooled and release it when displaced. A slot displaced after upload
releases the cleared vector immediately. A cancelled preparation leaves
input available for replay. Neither clearing nor releasing input grants
permission to overwrite the native allocation.

| Boundary | Required behavior |
| --- | --- |
| Prepare | Acquire the exact native allocations and staging storage before issue. Release tentative ownership on cancellation or rejection before issue. |
| Issue | Once an operation may have reached the GPU, retain everything it can still access, even if issue reports an error or the caller discards the receipt. This includes initialization, copies, maps and readback. |
| Retire | Release each use only on evidence covering that work. Reuse or destroy storage only after every remaining use and independent owner permits it. A handle drop, an unrelated fence or a fixed number of frames proves nothing about completion. |
| Destroy | Release storage on final native drop through its retained physical dependencies. |
| Shut down | Stop issue first. Keep dependencies alive while settling pending work or following the backend's loss rules. Release device-owned state before the driver. A late public drop can use a retained physical provider to destroy its storage. |

The existing [native completion rules](../contracts/GPU_RENDERING.md#immutable-native-preparation-data-and-identity)
apply. Vulkan retains allocations through queue completion. Native GLES
selects the owning context and finishes outstanding work on shutdown.
WebGL leaves completion to the browser. wgpu services pending submissions
and maps before releasing device state. Terminal loss never authorizes
deletion on a replacement context or converts a failed operation into success.

## Final native release

The last strong owner runs the native destructor inline on the owner
thread. This works during recording, after a rejected preparation and
while the application is idle. The renderer has no deletion queue, release
channel, callback into the device or scan for unreferenced objects.
The allocation owns the dependencies needed for its own destruction.

A public handle and a physical allocation have different lifetimes.
A mesh owns its current index set. A draw retains the exact version
it recorded, even after an edit or release of the mesh. A replayable block can keep it
alive even after every submission using it has completed. Release the
block as well when unloading the scene.

Immutable buffers, private indices, shader metadata and static textures
release their initialization payload once the backend accepts the upload.
Before first use the device may hold the input for lazy initialization.
A cancelled preparation leaves the payload available for retry. Native
staging can outlive that acceptance until the GPU finishes with it.
Mutable texture authoring and explicit readback results have independent
lifetimes. GPU copies retain the exact source, the new
destination and any preserved prior generation through their queue proof.
A host snapshot has its own staging and independent completion.

A submission, transfer or image upload can be the last owner. Keep
its storage until the backend observes completion. An unused immutable
wgpu buffer has no pending copy. It uploads on first use. Native
frame processing and explicit `maintain` calls service pending work.
[Closing a recording](../../crates/platform/src/gpu/record.rs) only
settles CPU recording. Dropping an idle object needs no further device
call and adds no GPU wait.

- Vulkan retains the physical device, destroys handles before freeing
  bound memory and leaves queue ownership with the executor.
- wgpu releases its owned API handles. The implementation can reclaim
  physical memory later. No caller can infer free VRAM from the release of an API handle.
- GLES and WebGL check the original generation for each final allocation.
  Native GLES selection can synchronously call a host provider. A provider
  that releases another resource can trigger nested selection. Release
  payload borrows before callbacks that can reach them. Recheck context
  health and frame abandonment on return. On terminal loss skip deletion
  through that generation and never dispatch through a replacement.

A destructor cannot return a diagnostic. Preserve the first error on
a failed operation. Check passive health before publishing a candidate.
A late loss cannot revoke an accepted submission or an installed output.
It remains visible to subsequent device calls.

Applications choose when to release their owners. Drop large scenes
outside time-sensitive work, or spread release over several frames.
Releasing a single container, block or alias can run many destructors.
The [EGL experiment](RENDERER_RESOURCE_LIFETIME_STUDY.md#frame-end-deletion-on-egl)
measured a benefit from sharing context selection across deletions.
Immediate release accepts that cost to avoid keeping idle allocations
alive until another device call.

An independent [native owner](COMPONENTS.md#device-destruction)
can outlive the renderer, including through an escaped public handle. Its
final drop uses the same retained physical device or original live context. It cannot submit, present or repeat a
shutdown wait.

## Acceptance checks

1. [Exercise two recordings](../../crates/platform/src/gpu/record/tests/release.rs).
   In each, draw with a required uniform and release the transient owner.
   In the first, seal the view immediately and verify that the block replays
   the original bytes after owner release. In the second, draw again
   with the expired binding. Both that draw and `take_block` must return
   `NC_E_DROPPED` because the error rejects the whole view.
2. Submit two uses of one buffer. Drop the public owners, blocks and receipts.
   Complete only the first use and verify that storage stays alive and
   unavailable for reuse. Retire the second and verify a single final release.
   Exercise cancellation before issue and failure after possible issue separately.
3. Destroy a device with live handles, recorded work and pending transfers.
   Verify execution ends while escaped handles retain their own storage.
   Reject them on a replacement device. Verify exactly one final release
   and test drawable reuse after that release.
   Separately retain a [private prepared block](../../crates/platform/src/gpu/backends/glow/tests.rs#L1003)
   or [native image](../../crates/platform/src/gpu/backends/wgpu/tests.rs#L159)
   through shutdown. Release it once with no further drain or submission.
4. [Release idle meshes](../../crates/platform/src/platform/window/egl/tests/callbacks/geometry.rs)
   without presentation or maintenance. Check a selection per native
   buffer and immediate destruction before the next device call. Exercise nested
   release and context loss during selection. Preserve the first failure
   and reject further work on the lost device.
5. Run the [recording benchmark](../benchmarks/renderer-handle-mpsc-2026-12-30.md#cost-of-checking-empty-channels).
   Verify that drawing no longer polls resource release queues. Keep GPU
   completion processing and bounded storage reuse covered independently.
