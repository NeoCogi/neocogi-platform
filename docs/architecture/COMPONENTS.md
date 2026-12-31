# Platform and graphics ownership

The three published packages share one set of generated types.
`neocogi-platform-contracts` owns the six [NCIDL namespaces](../../crates/platform-contracts/schemas/neocogi),
validation, resource limits, upload producers and typed buffer helpers.
The optional `build` module generates schemas in the consumer's OUT_DIR.
Applications own their deployment and choose their asset naming policy.
Published crates must never claim, replace or prune application directories.
Cargo produces artifacts. The consuming application decides which ones to
install, where they belong and when it may remove them.

### Release identity

The three published crates form one release. The SDK always depends on
contracts and the shim always depends on the SDK. Every dependency between
them must declare the same exact `=version`, including renamed, build, dev
and target-specific dependencies. The same rule applies to qualification
consumers and published examples. COM and IDL have their own version policy.
Private workspace paths are outside the registry contract.

Check both declarations and resolution. A lockfile can select today's
matching archives even when an unpinned requirement allows a later ABI.
See [release qualification](../project/RELEASING.md).

### Generated namespaces

| Namespace under `neocogi` | Rust module in contracts | Responsibility |
|---|---|---|
| `renderer` | `render::abi` | Public renderer, compiler requests and results |
| `audio` | `audio` | PCM services independent of graphics |
| `platform` | `render::platform` | Application discovery, window, input and audio access |
| `shader` | `render::shader::ir` | Typed arena nodes, frozen program tables and CPU writer |
| `backend` | `render::backend::abi` | Backend profile, drawable, native targets and exclusive render device |
| `assembly` | `render::platform::assembly` | Trusted binding of host, input and backend |

The assembly namespace isolates changes to bootstrap interfaces. Callers
and providers must agree on the Platform signature. Full window creation
transfers [one window owner](#window-and-rendering-lifetime) with its
device and context. Backend code can import its own contracts
without importing window events or audio. The Rust
`render::shader::ast` reader validates the frozen tables before emission.

`neocogi-platform` re-exports the canonical types. Its
[compiler](../../crates/platform/src/render/compiler) parses both source
languages and checks every body before optimization and entry selection.
[Private result records](../contracts/SHADER_COMPILATION.md#private-result-records)
can be local values. They cannot be array elements, even in unused functions.
The V3 reader independently enforces the same rule for imported tables.
The compiler optimizes the typed arena, selects the entry point and computes
reflection. The [backends](../../crates/platform/src/gpu/backends)
own CPU emission. Glow and WebGL share GLSL ES 3.00. Vulkan owns SPIR-V and
WGPU owns WGSL. The [device](../../crates/platform/src/gpu/endpoint) owns one
native driver and its identity. It keeps CPU recording in `RenderState` and
typed resource tables in `ResourceManager`. The following ownership rules apply to every backend.

### Window and rendering lifetime

Each full window owns exactly one execution device and context. On Vulkan
and WGPU this means one logical session bound to the window's surface.
There is no root window, separate detachable renderer or implicit resource
sharing between windows. The Platform service can exist without any window.
One exclusive window lets Rust enforce the lifetime across generated COM
calls. A separate owning device would allow presentation after input and
the visible window had closed.

* A successful creation report owns the entire window until `take_window`
  transfers it once. Dropping an untaken report closes that window.
* Input uses a shared borrow. Borrow one of `device`, `host`, `encoder`,
  `targets`, `transfer` or `completion` exclusively for a phase. All six
  refer to the same private device. The window has a distinct COM identity.
  Use a previously acquired extent to read dimensions during callbacks.
* Validate every interface before registering input. On failure unwind
  partial setup. On close unregister input, expire size observations,
  release work and resources under the owning driver and release the
  drawable last. Respect backend retirement requirements. A retained
  extent returns `NC_E_DROPPED` after close. Recreate a lost full window.
* Platform hides its own SDL window when its owner closes, including
  failed construction. A surviving native image may retain the physical
  binding needed to release it safely. It cannot acquire, present, poll
  input or reopen the renderer. An owned canvas unmounts on close. Its
  reservation and loss listener survive through the final eligible
  native deletion. A restored canvas needs a new device.
* A host can supply its own physical window to `attach_window` and retain
  that physical object after close. Only graphics-only `attach_graphics`
  and `attach_canvas` transfer a device box. Their callers own input and
  the physical target. Release a lost attachment before reattaching.
  Coordinate canvas exclusivity across Wasm instances in the page.
* [Browser window creation](../contracts/RENDER_SURFACES.md#canvas-creation-failures)
  preserves the reservation status in a completed failure. Only browser
  setup errors receive `PLATFORM_E_BACKEND` at the mount boundary. Final
  window owner or report allocation failures leave no report.

Only trusted [window adapters](../../crates/platform/src/platform/window)
transport native handle pairs or GLES entry points. See
[drawing targets and embedding](../contracts/RENDER_SURFACES.md).

Public texture and sealed block handles keep a registration alive. The device
owns the corresponding native images and command payloads. Submitted work can
retain snapshots through retirement. A handle alone can never extend native
execution beyond device teardown. Texture size and identity remain readable.
This also applies to graphics-only attachments.

### Standalone application lifetime

Triangle, Gallery and the viewer use [`render::app::SingleWindow`](../../crates/platform-contracts/src/render/app.rs).
One application owns one full window or canvas for its run. Its host owns the
service and loader. Embedders and hosts with independent windows keep the
low-level ownership contract above. The lifecycle hooks stay inside their plugin or executable.

* Initialize with a short window borrow. Each tick lends the app and the
  window to one update while the session is running. Apply input in order.
  [`WindowInput`](../../crates/platform-contracts/src/render/app.rs) validates
  each event for apps that ignore text. Editors copy validated text in
  their own sink. A gesture cancellation never requests shutdown.
* Stop polling at a native close, quit command or bound Escape. End or abort
  recording, release window projections and return `Update::RequestClose`.
  The app's `on_close_requested` decides once. A veto keeps the same window,
  later input and receipts. An editor can cancel, save asynchronously and
  request close again. A controlled frame limit returns `Update::Complete`.
* Acceptance, normal completion and fatal errors enter completion-only
  drain. While `Step::Draining`, keep scheduling ticks without issuing new
  work. The browser host must yield. Once ready or on drain failure, the
  runner calls `shutdown` once, drops the app then the window, and returns
  detached output or the first error. Further ticks return `RENDER_E_STATE`.
  Device teardown protects work whose completion could not be proven.
* Initialization failure, forced release and browser unload do not promise
  lifecycle callbacks. Destructors never call application hooks. Invalidate
  app-owned completion destinations on close so late clipboard replies cannot
  reach another run. The SDK never exits the host process.

### Device resources and drawing targets

There is one application budget per device. Select it when creating a
window, attaching a supplied window or drawable, or opening a canvas.
`IRenderHost::render_budget` reports that immutable value. The platform
checks it before registering input, acquiring a drawable or creating a
context. Private presentation and color blits use a separate bounded account.
Application handles cannot select that account.

Typed tables use device-local stable slots. A binding keeps a weak reference
to one generation and must resolve it again after a callback. See
[table handle release](#table-handle-release) for publication and cleanup.
Each upload version owns its writable prefix and moves it into immutable
storage on first use.

An [exclusive geometry handle](../contracts/GPU_RENDERING.md#geometry-ranges-and-instances)
owns its streams and private indices. The device keeps a weak address
index for authentication and shutdown. Dropping the mesh returns its
metadata quota immediately. Recorded commands retain the versions they use.
Pipelines store the output layout by value. Views and sealed blocks keep the
actual target and captured versions. Two passes may share geometry, textures
and compatible pipelines. They cannot submit each other's image blocks, even
if they select exactly the same attachment. Views of one window framebuffer
share its logical target.

A linear buffer reserves its full capacity when created. `GpuMemory::Device`
starts with initialized bytes, `Upload` has three append-only pages and
`Readback` serves ordered copy destinations. A page retains one generation
of a slot. Capturing a range does not prevent further appends. Explicit
sealing or first preparation closes the generation. Only the last reference
and native retirement together allow slot reuse. Keep the logical data
limit separate from the cost of host bytes, native storage, alignment and
any staging allocations. Geometry retains its vertex pages and owns its
index sets. Validate changed streams and complete index sets before drawing.

The device accepts an ordered batch of explicit passes and blits with at
most one window pass, always last. Its private attachment versions let
a later pass name a stored plane of a particular earlier operation even
when another operation overwrites it. Reject a stale drawable before
issuing the prefix. An accepted failure still owns resources and requires
terminal observation. One Vulkan or wgpu queue submission covers an
ordinary frame. GLES and WebGL execute the ordered commands on their
current context and use a final completion marker.

Four lifetimes matter when changing the renderer.

1. A public table handle keeps a device registration live. Final release
   allows the device to reclaim the registration on its next sweep.
   Geometry releases its own metadata immediately.
2. A sealed block owns immutable revisions and compact draw ranges. Those
   ranges address arrays in that same block. Device scratch is empty between
   recordings and cannot keep a handle or a revision live.
3. Each use of the block reserves execution storage. Native preparation is
   private to one submission. The executor retains issued work until a
   completion observation permits release, even when a report disappears.
   Vulkan shares two graphics slots across window and image submissions.
   Each slot can execute a batch with multiple targets.
4. A native allocation retains only the physical dependencies needed to
   destroy it. Execution authority ends with the device. Vulkan shutdown
   retries inconclusive idle waits until success or device loss, which can
   block indefinitely on a failing driver. A late allocation drop performs
   no queue operation. See the [GPU contract](../contracts/GPU_RENDERING.md).

[Sun Garden](../../examples/gallery/src/scenes/garden.rs) uses one geometry
for a depth-only light pass and a window pass with color and depth. Each
pipeline declares the matching layout. The light pass stores its depth
image before the camera pass samples it. The scene can release the original
vertex buffer handle as soon as the geometry has retained the storage.

The application controls scene lifetime by dropping handles. A callback can
do this during submission. A captured draw stays valid through linking,
selection, execution and retirement. Only a pending recording depends on
its frame and the bindings still needed to record new commands. A host lending
the encoder trusts the recipient to use the shared device limits responsibly.
Isolate less trusted drawing code in application-owned interfaces.

[Drawing targets and device budgets](../contracts/RENDER_SURFACES.md)
defines the exact rules for explicit clears, reuse, ownership and failure.
Local tests and writes require matching attachments. A sampled depth image
is a separate input and works on a color-only output.

#### Table handle release

The [target architecture](RENDERER_RESOURCE_LIFETIME.md) extends geometry's
direct ownership to the remaining resource families. The following describes
the current implementation.

In [`Table<I, T>`](../../crates/platform/src/gpu/resource/table.rs), `I`
identifies the resource family and `T` is the device-owned payload.
The zero-sized marker in `Handle<I>` keeps keys distinct even when the
payloads match. For example, both the frame and view tables store `()`,
but Rust rejects a [`FrameKey`](../../crates/platform/src/gpu/record.rs)
passed to `views.resolve`. Within one family, the receiving table still
checks that the slot belongs to the exact generation named by the key.
Two devices can both have a live view in slot zero.

A table owns both ends of one `std::sync::mpsc::channel::<u32>()`. Every
`Handle<I>` stores its slot number, a clone of the sender and a zero-sized
`PhantomData<I>` marker. The COM object or private image pin owns the handle
through `Rc`. Reference counting and table access remain local to the device
thread. A release can happen inside a provider callback while that same
thread has already borrowed the device.

**Reservation and publication.** Preparation reserves room for the public
address, if any, and claims a vacant slot or appends a row. The row is
`Reserved` before shell construction. It has no payload or address mapping.
One candidate per table can hold publication capacity at a time. The table
checks its weak identity at commit. For example, a candidate in slot 1 stays
there even if collection frees slot 0 during a source read. Commit installs
the payload, weak identity and optional address in slot 1 without allocating.

**Release and cancellation.** The last owner sends the slot once. This also
applies to a failed constructor or a cancelled preparation after slot
assignment. Failure before assignment sends nothing. A callback can release
an older owner, and the new object can even reuse its COM address. Until
collection, each generation still has its own row.

| Row when the device receives the slot | Action |
| --- | --- |
| `Reserved` | Return the cancelled reservation to the free list. There is no cleanup hook to run. |
| `Occupied` with an expired owner | Detach the payload. Remove the address only if it still points to this row. Return the row to the free list before running cleanup. |
| `Vacant` or occupied with a live owner | Reject the invalid release as an internal invariant violation. |

**Collection.** A pending check uses `try_recv` and saves the first slot
until the next drain. Repeated checks leave it in place. The drain takes
that slot first, then receives until empty, including messages sent by
payload destructors. The device revisits earlier tables when necessary.
Collection happens at explicit operation boundaries and during maintenance.
Inserting a resource cannot run unrelated destructors after the last health
check. An idle device has no fixed frame deadline for reclamation.

The unbounded channel allows a destructor to send without waiting for
the same thread to receive. The standard library can allocate message
storage during a send. The [allocation regression](../contracts/RENDERER_QUALIFICATION.md#gpu-handle-release)
measures this cost against the same number of sends on a bare channel.
The device can reclaim a cancelled slot without allocating a payload.

#### Device destruction

**Destroying the device destroys all resources it owns, even when application
handles still exist.** Closing the owning window or dropping a graphics-only
device ends execution. No final release, maintenance call or extra frame is
needed to reclaim the device's registrations.

1. [Device teardown](../../crates/platform/src/gpu/endpoint/mod.rs) revokes
   the extent and shuts down submission while resources are still alive.
   Native backends service outstanding work according to their
   [completion rules](../contracts/GPU_RENDERING.md#one-device-owns-execution-and-resources).
   WebGL leaves completion to the browser.
2. The device detaches the [geometry index](../../crates/platform/src/gpu/resource/geometry/registry.rs)
   and takes the remaining meshes from their handles. It then drops recording
   state and the resource tables. Each table disconnects its receiver before
   dropping its rows. This releases every stored payload, including those
   with pending notifications. Unpublished reservations hold no payload.
3. The device drops its remaining submission and transfer state before the
   driver. Physical allocations follow their last independent owner. A
   surviving reference to an allocation cannot submit or present.

The normal application runner drops the application before the window.
A host can still retain a texture returned through `Update::Continue(texture)`
and `Step::Running(texture)`. Its size and identity remain readable after
shutdown. A retained view keeps its separate view count in a detached
account, which can retain cleared CPU capacity. These shells cannot recover
the device or keep its registrations alive. A late `send` returns a
disconnection error that the destructor can safely ignore. The last sender
releases the remaining channel storage.

### SDL input ownership

Within a linked Platform provider, one Platform root at a time owns SDL
input. Use that root for all simultaneously active SDL windows. Hosts that
load independent providers sharing SDL must coordinate their use. No
process-wide dispatcher transfers events between roots.

* Video initialization, audio, graphics-only attachment and retained
  clipboard services do not reserve an event pump. A title must be valid
  UTF-8 without embedded NUL on native and browser targets.
* Register input after graphics setup. Acquire a pump for the first route,
  share it among that root's windows and release it on last removal.
  A successful untaken window report still owns a route. Failed creation,
  abandoned reports and final window close release what they acquired.
* A shared poll keeps the current window and registration alive. Native
  event filters may release other routes. Borrow the queue only after
  SDL returns each event. Release all pump and queue borrows before sink
  delivery. Duplicate routes and recursive operations during pumping
  return `PLATFORM_E_BUSY`. SDL pump acquisition failures, including
  competing roots, return `PLATFORM_E_BACKEND` without parsing SDL text.
* Keeping an old root or clipboard alive cannot block the next owner.
  A retained clipboard still follows the [backend-specific focus and
  delivery rules](../contracts/UI_INTEGRATION.md).

Audio playback and capture on SDL and Web Audio work without creating a window.

`neocogi-platform-dylib` exposes one selected Platform descriptor per build.
The library selects its renderer and writer at build time. The examples,
browser tests and typed-buffer fixtures remain unpublished workspace consumers.

The SDK always contains audio, window hosting and shader compilation. Glow is
the default renderer. Exactly one of `glow`, `vulkan`, `wgpu` or `webgl` must be
selected. Alternate renderers disable default features first. Browser WebGL uses
`webgl` with `wasm32-unknown-unknown`. `audio` and `platform` are modules, not Cargo
features. Contracts-only callers use the independent contracts crate.

`shader-python` is the only shader feature. WGSL, SPIR-V and GLSL writers are
implied by `wgpu`, `vulkan` and `glow`/`webgl`. Each compiler instance has one
immutable target; requests contain no target. Reports identify their format,
which backends validate before copying code. `test-support` supplies an internal
virtual WGSL renderer and weakly enables WGPU counters only when WGPU is selected.
Dynamic applications retain no SDK implementation edge.

The contracts crate contains the sole authored `schemas/neocogi` declarations and
compiles generated bindings once. Its own `build.rs` uses its embedded source helper.
Downstream build scripts depend on `neocogi-platform-contracts` with `build-support`,
then call `build::{sources, build}` with explicit `Module` selections. Each of the
six modules above has a matching `Module` variant. External imports refer
to the canonical Rust modules. Each independent projection generates in
its own OUT_DIR from embedded canonical bytes. The SDK owns
no schemas, generator, staging implementation or generated binding copies.

The shim's normal `nc_platform` cdylib exports the selected platform descriptor
with its renderer-owned compiler. Cargo features select the one backend; the
filename remains `libnc_platform.so` (target-specific suffix/prefix on macOS/Windows).
It links ordinary SDK implementations and exports exactly one discovery symbol.
The SDK exports no discovery symbol. Platform has no external compiler dependency.
The platform root also exposes `ShaderCompilerFactory` through QueryInterface.
The compiler is built into that same platform library and registers no separate
plugin descriptor.
The executable links the COM host as an `rlib` and passes its typed runtime to
providers. Dynamic examples also load the published `nc-serialization` cdylib
for NCB and JSON. The codec implementation stays in that library.

The unpublished [scene contracts](../../examples/scene-contracts/) describe
meshes, materials, images and sampled transforms independently of Platform.
The host selects the [glTF provider](../../examples/gltf/) or the
[NCB provider](../../examples/scene-ncb/). They share the [CPU scene runtime](../../examples/scene-runtime/)
for validation, image decoding and pose evaluation. The converter queries
`ISceneConverter` on the glTF loader and uses the host's dynamic serialization
provider. The [viewer plugin](../../examples/viewer/) owns lighting, GPU resource
creation and rendering. Its separate contract imports Platform and scene types.
The application selects providers and parses the command line. The published packages have no scene dependency.

The application selects the top-level document. Both loading and conversion
use the glTF provider's [local reference rules](../../examples/native/gltf/README.md#local-gltf-references).
Resolve relative buffer and image names beside that document. Never substitute
files from the launch directory. The NCB provider reads self-contained data.

Asset authors own the [numerical range of scene transforms](../../examples/native/gltf/README.md#numerical-limits-of-scene-transforms).
The sample providers check authored data and scene relationships at load time.
They evaluate world and joint products in `f32` during playback, without a
per-frame finiteness check or a wider fallback. Intermediate overflow is an
accepted limitation of these examples. Index, buffer and output range checks
and the viewer's camera fit checks still apply.

`cargo xtask stage-platform --backend glow` builds the normal Platform library
and installs the exact output reported by Cargo under the profile's `lib/`.
Dynamic examples compile with only `dynamic`. The private loader checks both
files before assembly registers serialization. The same assembly binds its
factory once and asks the loader to acquire Platform. The Platform descriptor
identifies the backend. Optional `--backend` verifies it. Application Cargo backend features select
static implementations only.
Only the private [example installer](../../xtask/src/deployment.rs) applies
the repository's portable name rules. It manages individual named files in
one inventory. This keeps a cached build from pruning an independent tree or
adopting manual files. The SDK imposes no asset filename policy.
`cargo xtask build` deploys the selected Cargo artifacts, optional models and
licenses after compilation, including on a cache hit. No build script invokes
Cargo or writes a deployment. See
[native staging](../contracts/NATIVE_LAYOUT.md).

NeoCogi UI remains a separate consumer owning retained trees, widgets, themes,
text and composition. It uses the contracts crate for shared types and the SDK
for implementations; no compatibility crates or reexports of former package
names are retained.
