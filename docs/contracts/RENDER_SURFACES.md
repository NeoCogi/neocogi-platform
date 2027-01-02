# Drawing targets and resource lifetime

`IRenderSurface` selects a window framebuffer, a convenience image or an
explicit attachment set. Creating one acquires no frame, clears no pixels
and presents nothing. The host creates surfaces and the encoder records
commands against them. Rebuild schemas, plugins and callers together.

## Window and device identity

`Platform::create_host` creates one application host for one run. The
raw `create_host_result` report transfers the exclusive owner once via
`take_host`. An untaken success owns the initial peer and the device.
The root accepts another attempt only after failure. Reports preserve
their own diagnostics. Repeated successful transfers fail with `RENDER_E_STATE`.

In the initializer, take the first peer and store it in the application.
On SDL, create additional peers with the borrowed `IApplicationHost`.
The raw `create_window_result` report transfers a peer via `take_window`.
Dropping an untaken peer report closes that peer. The title must be
zero-offset UTF-8 without NUL and the requested dimensions must be positive.
WebGL and supplied single-window hosts reject peers with `RENDER_E_UNSUPPORTED`.

```rust
let mut host = platform.create_host(title, size)?;
let first = host.take_initial_window().into_result()?;
let second = host.create_window(other_title, other_size)?;
let surface = first.surface().into_result()?;
let mut device = host.device().into_result()?;
let extent = device.extent(surface.as_com_ref()).into_result()?;
let size = device.synchronize_size(surface.as_com_ref()).into_result()?;
drop(first);
assert_eq!(extent.size().into_result().err(), Some(NC_E_DROPPED));
let peer = second.surface().into_result()?;
let other_size = device.synchronize_size(peer.as_com_ref()).into_result()?;
```

Only the host lends the renderer. Windows control input, size, IME,
clipboard and presentation. Use the same surface for recorded views
and the corresponding window pass, including when two peers have equal
dimensions. `RenderSurfaceDesc::Framebuffer` is reserved for graphics-only
attachments. The shared device rejects it with `RENDER_E_STATE`.

Closing a peer invalidates its surface, previously recorded window work
and size observations. Input unregisters immediately. The driver may hold
its last selected physical drawable until another is selected or execution
ends. A parked Vulkan swapchain may wait for idle at release. Already
issued GPU work retains its dependencies. A saved clipboard or image can
outlive a window. Follow the [application lifetime contract](GPU_RENDERING.md#application-lifetime-and-automatic-release).
Permanent device loss ends the application.

## Linked host attachment

Use [`platform::window`](../../crates/platform/src/platform/window/mod.rs)
from a linked SDK. Call `requirements(&root)` on a `PlatformObject` before
allocating native resources. Use that root for the attachment. This query
requires no SDL initialization. Ordinary plugin clients continue to create
windows through Platform.

| Request | Host supplies | Presentation owner |
|---|---|---|
| `Gles3` | [EGL binding](../../crates/platform/src/platform/window/egl.rs) with a dedicated ES3 context, original draw and read surfaces and at least 24 depth bits | Glow requests one explicit swap through the binding |
| `VulkanWindow` | [Native window](../../crates/platform/src/platform/window/native.rs) with a matching display and window | Vulkan swapchain |
| `NativeWindow` | The same native adapter with the requested ordinary or Metal view | WGPU surface |
| `WebGl2` | A dedicated DOM canvas with a depth buffer | Browser compositor |

On native targets move the provider into `window::egl::source(binding)`
or `window::native::source(window_owner)`. Share this one source for the
physical generation. The following excerpt assumes a trusted provider,
an initialized runtime and a caller returning a renderer error.

```rust
use neocogi_platform::{platform::window, render::abi::check_outcome};

// SAFETY: the source owns the dedicated physical objects on this thread
// and keeps them valid and exclusive through the last dependent release.
let mut report = unsafe { window::attach_graphics(&root, source.as_com_ref()) }?;
check_outcome(&report, "attach graphics")?;
let mut device = report.take_device().into_result()?;
let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
let extent = device.extent(surface.as_com_ref()).into_result()?;
let size = device.synchronize_size(surface.as_com_ref()).into_result()?;
```

An outer error means there is no completed report. A completed failure
retains its status and diagnostic across repeated take attempts. A successful
take transfers the object once. Subsequent takes return `RENDER_E_STATE`.
Dropping an untaken success releases its reservation. A second acquisition
while reserved returns `PLATFORM_E_BUSY`, including when a late allocation
still holds the drawable.

The host guarantees live, stable and matched native handles, owner-thread use
and release, and exclusive access through the last dependent allocation.
Use exposed provenance for pointer fields and actual integers for native IDs.
Report physical pixel dimensions, including zero during suspension. Keep the
dedicated GLES context current through resolution and all callbacks, supply
the complete required dispatch and let the device drive presentation.
After a failed selection or swap, retire the generation. Never retry an
ambiguous presentation. A new physical generation needs its own source.

For a full window, implement `IHostWindow` and call the unsafe
`window::attach_window(&root, &host)`. Check the report, call `take_host` once and take its initial window.
The host supplies the same kind of source, registers input only after
successful graphics setup and returns a unique registration owner. Failed
registration must leave no live route. The window drops the registration
before releasing the extent observer even if the host survives. Input sinks and
the independent read-only extent are borrowed for the callback. Return
only an independent text clipboard without host or graphics capabilities.
Graphics-only attachment leaves all input and clipboard handling to the host.

On Wasm call [`window::attach_canvas(&root, &canvas)`](../../crates/platform/src/platform/window/canvas.rs)
and take the device as above. The page owns input and DOM lifetime.
Set both CSS dimensions independently of the backing width and height.
`device.synchronize_size(surface.as_com_ref())` and window submission synchronize the backing
store with CSS pixels and device pixel ratio. Restoring attributes after a failed resize cannot
restore discarded pixels. Each Wasm instance rejects duplicate live attachments.
The page must ensure exclusive access across instances and JavaScript.
Let context loss events reach the canvas. The reservation begins before mounting
or requesting a context. Closing a Platform-owned window unmounts the
canvas. An escaped surface can keep the canvas reserved after removal.
Even after restoration the original device is terminal. Release the old
device and all its resources before reattaching a page-owned canvas.
An active reservation returns `PLATFORM_E_BUSY`. Create fresh resources
for the new device.

### Canvas creation failures

Full window creation reserves the new canvas before any DOM changes. On
failure the owner removes any mounted element and releases the reservation.
If the report can be allocated, `create_host_result` preserves the
reservation status, including `NC_E_OUT_OF_MEMORY`, with context in the
message. DOM and initial resize errors use `PLATFORM_E_BACKEND`. Repeated
`take_host` calls on a failed report return its original status.
Allocation failure for the final window owner or the report itself is an
outer error and yields no report.

For a page-owned element, `attach_canvas` returns a completed device report
with `PLATFORM_E_BUSY` on duplicate attachment. Allocation failure during
reservation is an outer error. The page keeps its element in both cases.

## Select a surface

Call `create_pipeline(surface, desc, vertex, fragment)` to validate the
outputs against a surface issued by this device. The pipeline copies
the logical window kind or an offscreen layout including every occupied
color slot, holes, formats, sample count and depth/stencil aspects. It
retains no surface handle, selected mip, layer, dimensions or storage.
Compatible targets can reuse it after the original surface is gone.
A bind with the wrong layout returns `NC_E_INVALID_ARG`.

Call `begin_view(frame, surface, root)` to record against an **exact**
target. The block keeps that identity through execution and replay. Multiple
views of one window share the same logical target. A second window is a
distinct target even with identical dimensions and format. Two offscreen targets
remain distinct even if both select the same pixels. The rule applies to
empty and clear-only blocks too.
The device checks the [trusted COM projection](../architecture/RENDERER_RESOURCE_LIFETIME.md#trusted-com-handles)
and the issuing device of each handle.

The generated COM boundary rejects unknown enum tags with `NC_E_INVALID_TAG`.
On both image creation and resize, invalid dimensions or a size exceeding
the signed RGBA byte extent return `NC_E_INVALID_ARG` first. An otherwise
valid image with a side above `GpuLimits::max_2d` returns `NC_E_OUT_OF_RANGE`.
A failed resize preserves the previous dimensions and completed image.
Native allocation can still fail for a valid descriptor.

| Descriptor | Dimensions | Submission | Local depth |
| --- | --- | --- | --- |
| `RenderSurfaceDesc::Framebuffer` | `host.surface_size(surface)` observes physical pixels | `device.render_window(surface, info, blocks)` | Window depth attachment |
| `RenderSurfaceDesc::Image(Size)` | Bounded nonnegative physical pixels | `host.render_image(surface, info, blocks)` | None. May sample imported depth |
| `IRenderTargets::create_target` | [Selected attachments](GPU_RENDERING.md#explicit-offscreen-targets) share one fixed extent. Up to four normalized or integer color slots | `targets.submit_result(surface, pass, blocks)` | Present when selected. Depth-only targets and shared depth storage depend on device capabilities |

Local depth and stencil operations require the selected aspects. A sampled
[stored depth image](GPU_RENDERING.md#depth-only-and-combined-passes)
can be used independently of local depth.

Pass the framebuffer surface to every window operation, including size
synchronization, clears without blocks, capture, blits and the final pass of
a batch. A batch retains the target selected when adding the pass. A closed
window expires its extent and leaves unissued work unable to present.
The device retains the native dependencies of already issued work until
it is safe to release them.

The device owns framebuffer acquisition, the initial whole-frame clear and
presentation. View commands join its normal order. Regional clears affect
only the recorded view rectangle. For this target `host.resize(surface, size)`
rejects and `host.completed_image(surface)` returns `NC_E_NOT_FOUND`.
Releasing the public framebuffer view leaves existing captures usable.

An image surface accepts only blocks recorded against that exact target.
A matching size and device cannot authorize a different image. Framebuffer
and image blocks cannot be exchanged.

## Submission and callbacks

Pass `RenderBlocks::Empty` for attachment operations without draws or
`RenderBlocks::One(block.as_com_ref())` for a direct contribution with
count one. Use `RenderBlocks::Stream(provider.as_com_ref())` to supply
a dynamic sequence. The caller owns the direct block or provider until
the call returns. A stream lends each block for the receiver borrow.

The caller chooses a
nonzero invocation for every form. The device forwards it unchanged to streams. Streams reject
out-of-bounds indices and may restrict invocation values themselves.
The issuing device, target matching and retained snapshots establish
ownership. Reusing a caller value does not revoke earlier work or prove
identity. The same rules apply to each add in an [ordered batch](GPU_RENDERING.md#submit-several-render-passes-together).

An exclusive device borrow covers submission from the first size check
through retirement. A stream or extent provider can observe shared metadata
but cannot start another frame on that device. A callback may drop scene
handles. Recorded work already owns the versions it needs.

The device checks the envelope before reading a stream. Each returned block
must belong to this device and fit the submitted bounds. The device retains
immutable snapshots in stream order. It rechecks the drawable after the last
stream callback. Vulkan checks the authoritative extent when preparing the
swapchain. Before user work issues, a valid positive request that differs
from the drawable returns `RENDER_E_WINDOW_RETRY` without a clear, draw or
capture. This includes an initially incorrect size and a drawable that has
become zero. The device has no record of which size the caller observed.
Synchronize again, wait while suspended and record fresh commands. For a
window blit recompute the destination rectangle. An earlier independent
offscreen submission remains in effect. In a single ordered batch a stale
window leaves the entire list unissued.

A nonpositive request or malformed pass stays invalid. A matching extent
does not excuse malformed commands. A later size query cannot establish
what caused an earlier error, even if the window has since changed back.

The device authenticates the physical owner at handle entry and matches each
block to its exact destination when building the pass. Recorded draws own
their linked pipeline versions. Dropping a scene from a stream, writer, extent
or context callback cannot revoke a sealed block. At an unchanged extent
both synchronous rendering and receipt-based submission remain valid.
The final drawable check and Vulkan swapchain negotiation still apply.
Preparation releases temporary snapshots on all exits. A cleanup failure
takes precedence over a retry because another frame may no longer be safe.

`window.size()` and `extent.size()` observe the current size without changing
the canvas. Call `device.synchronize_size(surface.as_com_ref())` before recording. It requires
an idle device and applies pending WebGL backing changes. Window submission
also synchronizes before checking the requested size.

On WebGL, the displayed canvas content box and device scale set the requested
canvas attributes. Browser input uses that box's viewport origin and fractional
extent. The host accounts for CSS border, padding, box sizing, scroll, and
positive axis-aligned scaling and translation when measuring the content.
Keep both CSS layout dimensions independent of the backing attributes so a
backing resize cannot change the next layout measurement. This mapping assumes
content that fills the box and a viewport-fixed textarea. Rotation, skew, and
alternate object fitting require different geometry. An empty content box
skips positional conversion. A captured pointer can report signed positions
outside a nonempty box, and fractional viewport coordinates are kept until
conversion to drawing-buffer pixels.

The context's actual drawing buffer governs window and framebuffer size,
submission, and browser pointer, wheel, and text-input coordinates. An allocation
clamped by the browser keeps all of those operations in the same pixel space.
Pointer, wheel, and text-input placement observe layout without resizing the
drawing buffer.

Vulkan window and framebuffer queries use the surface's fixed extent when
specified. Variable extents clamp SDL's physical size to the advertised range.
After the last stream callback, the renderer selects that extent and completes
any swapchain replacement before specializing pipelines for its attachments.
The renderer waits for the selected slot, retires prior submissions and
reserves completion storage before acquiring an image from that generation.
A failed observation of prior work leaves acquisition untouched unless it also
reports a terminal device failure. The already-prepared command owners move
into the reserved ledger before submission and remain there until completion.
The direct Rust frame API preserves the typed stale-extent error.
If acquisition fails before submission and recovery succeeds, the device
returns an owned `RENDER_E_WINDOW_RETRY`. Query the current extent and
record a fresh frame. Acquisition precedes the intermediate pass on render-only windows too. Presentation failure after submission returns
`RENDER_E_BACKEND` even when the next frame can use a recovered generation.
Do not replay commands that may already have changed resources. Zero
drawable dimensions defer reconstruction until the window can present again.
An accepted suboptimal present can complete successfully. Device or surface
loss and uncertain acquired-frame ownership produce terminal backend errors.
Each surface retains its exact target and the native core that owns it.
Matching public metadata alone cannot establish ownership.

## Application resource policy

The application decides how many objects, recorded draws, queries and
outstanding results to keep, and how much host and device memory to use.
The renderer has no configurable quotas. Query the device's limits and
format support before allocating. The [portable constants](../../crates/platform-contracts/src/render/abi/helpers.rs)
describe hardware and representation constraints and the fixed
[three append buffers and two graphics slots](GPU_RENDERING.md#graphics-submissions-in-flight)
shared by all backends. The driver can impose tighter hardware limits. A supported descriptor does not guarantee a
successful native allocation.

A trusted application should bound its own queued work and account for
CPU copies, padding, staging and old revisions retained by recorded draws.
Retained versions do not block new appends. Read a pending writable
buffer only after observing completion of its producer. `maintain` polls pending
work without acquiring a frame. It provides no guarantee that work has
finished.

Dropping a handle releases its ownership immediately. Recorded commands,
geometry, in-flight submissions and readable results can keep underlying
storage alive. The last owner [releases idle storage immediately](../architecture/RENDERER_RESOURCE_LIFETIME.md#final-native-release).
For GLES this can call the context provider during destruction, including
nested releases. Keep the provider and context usable through final release.

Rebuild providers and generated consumers together. Remove the final
budget argument from window creation and attachment calls. Use
`create_host(title, size)` and remove the former host budget query.
The platform and renderer contract signatures have changed.

## Record explicit operations

An encoder borrower can create resources, use handles issued by
its device and submit work for recording. This is a trusted application API.
The host retains surface creation, import and submission. Use a narrower
application interface for untrusted contributors. Resource usage, update
mode, format support, attachment presence and export usage remain enforced.
Private presentation resources confer no application access to
unexported attachments.

Beginning a view records no commands. A window pass initializes the whole
depth attachment to 1.0 before the first draw. Triangle and the glTF viewer
use that initial value directly in their single full-window view.

Explicit passes specify their own load and clear values. To reset depth in
a region, call `clear_depth(view.as_com_mut(), 1.0)`. The command respects
the active clip. To preserve depth for an overlay, omit the clear and use
an always-pass pipeline with depth writes disabled. The
pipeline controls masks, comparisons, stencil operations and bias.
Clear commands separately validate the target aspect, including a
zero-mask stencil clear. Color clear selects float-class slot zero.
A depth-only pass uses no color outputs.


## Independent image lifetime

Image sizes are physical pixels. Negative or oversized dimensions reject; a zero
component suspends rendering. Resize changes the next requested extent without
modifying completed images. Rendering requires an exact positive size and opaque
frame clear color. The initial whole-image clear belongs to the host pass.

`host.completed_image(surface)` returns `NC_E_NOT_FOUND` before the first successful frame.
After success it returns an ordinary immutable `ITexture`, with top-left UVs and
nearest filtering. Retained outputs remain unchanged after later frames, resize
or surface release. Failed rendering preserves the previous completed image.
To sample an output, import it on the same device with `SAMPLED` usage.
Reads and copies require `COPY_SRC` and a compatible destination.
An explicit attachment exports
only the usages selected by the host. Imported images remain immutable.
See [copying an imported image](GPU_RENDERING.md#copying-an-imported-image).

Image rendering never acquires a native swapchain image, presents or clears the
window backbuffer. Every backend allocates a fresh output per completed frame.
Glow/WebGL use framebuffer-backed RGBA8 textures. WGPU uses color-only RGBA8
attachments and the generic executor, completing error scopes before publication.
Window passes retain their own format and depth attachment.

Vulkan uses an RGBA8 render pass and a framebuffer for each ordinary
image output. Windows, image targets and mixed batches share the same
two graphics slots. Image-only batches use no window semaphore. A
synchronous image call waits for its own submission before exporting
shader-readable pixels. A receipt can instead leave that slot in flight.
A failed wait preserves the submitted owners and the previous export.
Abandoning an unsubmitted image frame releases the candidate immediately.

## Native image ownership

Uploads return owned initialized images. Output creation returns a single-use
destination consumed by its frame; only successful finish publishes an immutable
image. Failure publishes nothing and permits a fresh attempt. There are no
caller-selected native image keys or explicit destruction calls.

GL/Vulkan output aggregates own their framebuffer and exact image. In-flight or
uncertain work retains that aggregate even for a frame containing only the host's
clear. The final owner releases the framebuffer before the attached image
through their retained physical dependencies. A retained completed image survives
later surface work without retaining the device. See
[GPU rendering](GPU_RENDERING.md) for completion and device lifetime rules.

UI-specific input routing, asset publication and painter budgets remain documented
separately in [UI workspace integration](UI_INTEGRATION.md).

## Operation failures

The Rust `render_window` and `render_image` methods return
`Result<(), RenderError>`. The error owns the original status and explanation
after later calls and device destruction. Raw COM callers use
`render_window_result` or `render_image_result` and read that operation's
`IRenderOutcome`. Image publication waits for successful native retirement
and preserves the previous image on failure.
Glow and WebGL observe retirement during explicit frame finish after releasing
the frame's target reference. A pending fence retains its submitted owners and
allows finish to succeed. A failed observation reaches the caller, with any
earlier rendering error taking precedence. Context loss still ends that WebGL
driver generation. The device also services retirement after dropping its
prepared snapshots. Abandonment services already issued work without publishing
an image.

## Acceptance checks

Platform acceptance exercises generated COM calls, shared resources across each
target kind, regional clears, target rejection, immutable outputs and surface
release. Glow also reads native pixels in the platform test. Backend suites read
native image pixels for Glow, WGPU and Vulkan.

The [EGL callback tests](../../crates/platform/src/platform/window/egl/tests/callbacks.rs)
exercise surface release during context selection. They cover extent
callbacks, both block orders, frame abandonment, replay and simultaneous
backend failure. To test an earlier incompatible provider, set
`NEOCOGI_PRE_BUDGET_DYLIB` to the trusted Vulkan library from `ef99176`
and run the ignored `pre_budget_platform_is_rejected_before_root_acquisition`
test in `compiler_plugin`.

To verify an upgrade, build a trusted Glow library from `cfea5f5` in an
isolated checkout. Set `NEOCOGI_PRE_DEVICE_DYLIB` to that library and run
`cargo test --locked -p neocogi-platform --test compiler_plugin -- --ignored --exact pre_device_platform_is_rejected_before_root_acquisition`.
The test checks for `NC_E_ABI_VERSION` before acquiring the old root.

```sh
SDL_VIDEODRIVER=offscreen cargo test --locked -p neocogi-platform --lib --features glow,test-support -- --include-ignored --test-threads=1
cargo test --locked -p neocogi-platform --no-default-features --features vulkan,test-support --lib gpu::backends::vulkan:: -- --include-ignored --test-threads=1
```

The combined backend command needs a working display and adapters; software
Vulkan is sufficient. Run platform acceptance separately with
`--no-default-features --features vulkan,test-support` or `wgpu,test-support` for
those providers. SDL dummy/offscreen drivers cannot create WGPU windows. The
optional Khronos validation layer can be enabled with
`VK_INSTANCE_LAYERS=VK_LAYER_KHRONOS_validation`. Browser execution is checked
separately by `cargo xtask test-browser`.

## Native display and window ownership

[The SDL adapter](../../crates/platform/src/platform/window/sdl.rs) applies
the compiled drawable request before window creation. It also supplies
the existing `VulkanRenderer::new` and `WgpuRenderer::new` constructors.
These accept a borrowed SDL window, retain a clone and capture the matched
native pair. On macOS use an SDL_WINDOW_METAL window. The adapter owns
one checked Metal view and releases it before dropping the window clone.
The Vulkan constructor rejects zero dimensions before native lookup. Dummy and offscreen drivers cannot supply such a pair. The
adapter obtains an X11 screen from the display and, on multiscreen
connections, the root of the actual window. A visual ID of zero means unknown.

[The native window owner](../../crates/platform/src/gpu/native_window.rs)
requires a drawable with a native target projection on the same identity.
It checks the platform tag, mandatory handles and integer widths before
surface creation. These checks cannot establish pointer validity. Only a
trusted adapter can guarantee a live matched pair, exclusive presentation
and owner-thread access until release. On construction failure, provisional
surfaces are destroyed before that owner. On success, WGPU keeps the
owner past surface destruction. Vulkan retains it in the surface observer
and combines the drawable's current pixel size with WSI capabilities.

## GLES context and presentation

The [SDL GLES adapter](../../crates/platform/src/platform/window/sdl/gles.rs)
retains a dedicated context and its window on the same physical identity.
Only this owner selects the context, resolves symbols and swaps the default
framebuffer. The existing unsafe `Core::from_sdl` transfers its caller's
context and matching dispatch to the same owner.

[Glow](../../crates/platform/src/gpu/backends/glow/context.rs) selects the
generation before creating dispatch and checks the ES version and minimum
depth for new drawables. The trusted provider guarantees a valid current
context and all required native entry points. The provider must keep the
selected generation current throughout resolution. Failed calls abort
construction. A missing optional symbol returns zero.

Execution, presentation and each native deletion reselect the retained
context. Dropping a handle or replacing a scene can synchronously call
`make_current_result` on the owner thread. This can happen while another
provider call is active. Allow nested selection. Avoid holding a lock
or exclusive borrow across resource releases and never reenter the
borrowed device. A nested release may select another context. Restore
the required context and surfaces before returning success. Do not keep
a resource alive through a callback retained by its own generation.
That cycle prevents final release.
The core never holds a state borrow across a native provider call.
A selection failure permanently disables dispatch for that generation.
The frame executor requests exactly one swap after a successful window
frame and none for an image, failed preparation or abandonment.
