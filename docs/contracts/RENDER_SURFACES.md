# Drawing targets and resource groups

`IRenderSurface` selects where a resource group's commands draw: a view of the
window's existing framebuffer or an independently rendered image. Creating either
kind acquires no frame, clears no pixels and presents nothing. The window lends its device's host interface to
create surfaces and resource groups. Rebuild schemas, plugins and callers
together for this breaking change.

## Window and device identity

`Platform::create_window` returns one `ComBox<IPlatformWindowAbi>`.
The raw report transfers that box once with `take_window`. Another take
returns `RENDER_E_STATE`. Dropping an untaken success closes its window.
A failed report keeps the original status and message.

```rust
let mut window = platform.create_window(title, size)?;
let extent = window.device().into_result()?.extent().into_result()?;
let size = window.device().into_result()?.synchronize_size().into_result()?;
let frame = window.host().into_result()?.begin_frame().into_result()?;
// Lend window.encoder() to painters, then borrow window.device() to submit.
drop(window);
assert_eq!(extent.size().into_result().err(), Some(NC_E_DROPPED));
```

Poll, read size, position text and obtain a clipboard through shared
window references. Release all such references before borrowing a rendering
interface. Before registering input the [binding](../../crates/platform/src/platform/forward.rs)
checks that host, encoder, targets, transfer and completion refer to the exact
[device](../../crates/platform/src/gpu/endpoint/mod.rs) and driver token.
The extent reports this token through a distinct read-only identity.
Neither an owning query on the window nor the token can recover execution.

Close revokes input and listeners, expires extent reads, releases recording
and resources under the owning driver and retires native work before the
physical target goes away. A texture can retain size and identity, a
receipt can retain its outcome and a clipboard can outlive the window.
None keeps a usable context. Recreate the whole window on terminal loss.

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
let extent = device.extent().into_result()?;
let size = device.synchronize_size().into_result()?;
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
`window::attach_window(&root, &host)`. Check the report and call `take_window` once.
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
`device.synchronize_size()` and window submission synchronize the backing
store with CSS pixels and device pixel ratio. Restoring attributes after a failed resize cannot
restore discarded pixels. Each Wasm instance rejects duplicate live attachments.
The page must ensure exclusive access across instances and JavaScript.
Let context loss events reach the canvas. The reservation begins before mounting
or requesting a context and lasts through removal of a Platform-owned
canvas. Even after restoration the old device is terminal. Drop it before
reattaching a page-owned canvas. Create fresh resources for the new driver.

### Canvas creation failures

Full window creation reserves the new canvas before any DOM changes. On
failure the owner removes any mounted element and releases the reservation.
If the report can be allocated, `create_window_result` preserves the
reservation status, including `NC_E_OUT_OF_MEMORY`, with context in the
message. DOM and initial resize errors use `PLATFORM_E_BACKEND`. Repeated
`take_window` calls on a failed report return its original status.
Allocation failure for the final window owner or the report itself is an
outer error and yields no report.

For a page-owned element, `attach_canvas` returns a completed device report
with `PLATFORM_E_BUSY` on duplicate attachment. Allocation failure during
reservation is an outer error. The page keeps its element in both cases.

## Select the target before creating a group

Call `host.create_surface(desc)`, then
`host.create_group(limits, surface.as_com_ref(), permissions)`. The exclusive
`IRenderResourceGroup` controller keeps the group open. Pass its shared
`resources()` handle and a borrowed encoder to drawing code.
Several groups can share a target. Each has separate resource ownership,
quotas, permissions and closure state.

The generated COM boundary rejects unknown enum tags with `NC_E_INVALID_TAG`.
On both image creation and resize, invalid dimensions or a size exceeding
the portable RGBA byte budget return `NC_E_INVALID_ARG` first. An otherwise
valid image with a side above `GpuLimits::max_2d` returns `NC_E_OUT_OF_RANGE`.
A failed resize preserves the previous dimensions and completed image. Group
quotas and native allocations are checked by the operations that consume them.

| Descriptor | Dimensions | Submission | Local depth |
| --- | --- | --- | --- |
| `RenderSurfaceDesc::Framebuffer` | `host.surface_size(surface)` observes physical pixels | `device.render_window(info, stream)` | Window depth attachment |
| `RenderSurfaceDesc::Image(Size)` | Bounded nonnegative physical pixels | `host.render_image(surface, info, stream)` | None. A group may sample imported depth |
| `IRenderTargets::create_target` | [Selected attachments](GPU_RENDERING.md#explicit-offscreen-targets) share one fixed extent. Up to four normalized or integer color slots | `targets.submit_result(surface, pass, stream)` | Present when selected. Depth-only targets and shared depth storage depend on device capabilities |

[Group permissions](#choose-permissions-independently) govern access to local
attachments and [stored depth images](GPU_RENDERING.md#depth-only-and-combined-passes)
independently.

The device owns framebuffer acquisition, the initial whole-frame clear and
presentation. View commands join its normal order. Regional clears affect
only the recorded view rectangle. For this target `host.resize(surface, size)`
rejects and `host.completed_image(surface)` returns `NC_E_NOT_FOUND`.
Releasing the public view leaves its groups usable.

An image surface accepts blocks only from groups bound to that exact target.
A matching size or driver token cannot authorize a different image. Framebuffer
and image blocks cannot be exchanged.

## Submission and callbacks

An exclusive device borrow covers submission from the first size check
through retirement. A stream or extent provider can observe shared metadata
but cannot start another frame on that device. The caller may still close a
group or drop a controller during a callback.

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
offscreen submission remains in effect.

A nonpositive request or malformed pass stays invalid. A matching extent
does not excuse malformed commands. A later size query cannot establish
what caused an earlier error, even if the window has since changed back.

After the last provider callback the device checks all groups, then every
physical owner and target. A closed group takes precedence over a mismatched
target in either order. Native preparation receives only an accepted batch.
If context selection later closes a group, already accepted work may complete.
The next submission using that group fails. The device releases its temporary
snapshots on every exit, preserving the first error. A failed cleanup takes
precedence over a retry because another frame may no longer be safe.

`window.size()` and `extent.size()` observe the current size without changing
the canvas. Call `device.synchronize_size()` before recording. It requires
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
record a fresh frame. With a render-only window the intermediate pass
already ran before acquisition, so its acquisition failure returns
`RENDER_E_BACKEND`. Presentation failure after submission returns
`RENDER_E_BACKEND` even when the next frame can use a recovered generation.
Do not replay commands that may already have changed resources. Zero
drawable dimensions defer reconstruction until the window can present again.
An accepted suboptimal present can complete successfully. Device or surface
loss and uncertain acquired-frame ownership produce terminal backend errors.
Surface identity is authenticated through the creating device's local registration;
an external implementation cannot substitute matching public metadata.

## Choose permissions independently

`RenderGroupPermissions` describes operations without assigning a UI or
application role. Disabled operations return `RENDER_E_PERMISSION`.

| Field | Operation permitted |
| --- | --- |
| `color_slots` | Bit mask of accessible attachment indices. Windows and convenience images expose bit zero. Explicit targets expose the selected color locations. |
| `read_stencil` | Stencil comparisons other than `Always` and enabled increment, decrement and invert operations |
| `write_stencil` | A nonzero effective write mask with any operation other than `Keep` |
| `clear_stencil` | Masked replacement inside the current clip |
| `allow_queries`, `allow_feedback`, `allow_transfers` | Independent delegation for optional operations, subject to device support and group quotas |
| `clear_color` | Explicit regional color clears |
| `clear_depth` | Explicit regional depth clears |
| `write_color` | Pipelines with a nonzero color write mask |
| `write_depth` | Pipelines that write depth |
| `read_depth` | Depth comparisons other than `Always` and imports of stored depth images |
| `write_resources` | Buffer, texture and geometry index updates. Initial creation remains allowed without it. |
| `import_images` | The trusted host may import an authenticated immutable image into this group |
| `initialize_depth` | Insert a depth-one clear at the start of each recorded view, within its root rectangle |

Stencil permissions require a selected stencil aspect. Each face is
checked independently. A clear-only group can initialize a region
without permission to read or update stencil through draws.

A color clear requires `clear_color` and bit zero of `color_slots`. A pipeline
with enabled color writes requires `write_color` and every declared color
location in `color_slots`. A group cannot request missing slots. An empty
slot mask is valid and denies both. The ordinary default selects slot zero.
`RenderGroupPermissions::none()` selects no slots. Both defaults disable
stencil, queries, feedback and explicit transfers.

Optional group limits default to zero. `query_count` permits at most 65,536
live results. `feedback_bytes` and `transfer_bytes` each fit within `live_bytes`.
The host can reserve ceilings for later use even on a device without those
features. Quotas authorize no access and allocate no backing on their own.

Testing against depth, writing it, clearing it and initializing it all need
a local depth attachment. `initialize_depth` also requires `clear_depth`.
On a color-only target, requesting `read_depth` without `import_images`
fails group creation with `NC_E_INVALID_ARG`. With `import_images` alone,
the group is valid but importing depth returns `RENDER_E_PERMISSION`.
Both permissions allow sampling stored depth. A pipeline that compares
against local depth still fails with `NC_E_INVALID_ARG`, even with writes
disabled.

Clear and draw-write permissions are independent: allowing a clear does not allow
a pipeline to write that attachment, or conversely.

A UI compositor normally enables color writes, resource updates and image imports,
leaving depth tests, depth writes, depth clears and initialization off:

```rust
let permissions = RenderGroupPermissions {
    color_slots: 1,
    write_color: true,
    write_resources: true,
    import_images: true,
    ..RenderGroupPermissions::none()
};
```

Enable `clear_color` as well if that compositor needs regional clears. These
permissions work for either target kind. A 3D widget can use a separate group on
the same framebuffer with depth enabled. A following UI overlay then leaves the
widget's depth values intact. Permissions allow operations; pipeline settings
still determine which operations a particular draw uses.

The Rust `Default` permission set supports framebuffer drawing, resource updates
and initial regional depth clearing, with imports disabled. Image resource groups
must disable local depth operations. `none()` disables all optional operations.

## Independent image lifetime

Image sizes are physical pixels. Negative or oversized dimensions reject; a zero
component suspends rendering. Resize changes the next requested extent without
modifying completed images. Rendering requires an exact positive size and opaque
frame clear color. The initial whole-image clear is a host operation; a group's
regional-clear permission does not control it.

`host.completed_image(surface)` returns `NC_E_NOT_FOUND` before the first successful frame.
After success it returns an ordinary immutable `ITexture`, with top-left UVs and
nearest filtering. Retained outputs remain unchanged after later frames, resize
or surface release. Failed rendering preserves the previous completed image.
Sampling an output requires a same-device import into a group with `import_images`
enabled. A group with `allow_transfers` can also copy or read
the image within its transfer budget. An explicit attachment exports
only the usages selected by the host. Imported images remain immutable.
See [copying an imported image](GPU_RENDERING.md#copying-an-imported-image).

Image rendering never acquires a native swapchain image, presents or clears the
window backbuffer. Every backend allocates a fresh output per completed frame.
Glow/WebGL use framebuffer-backed RGBA8 textures. WGPU uses color-only RGBA8
attachments and the generic executor, completing error scopes before publication.
Window passes retain their own format and depth attachment.

Vulkan uses a color-only RGBA8 render pass, framebuffer, command pool, command
buffer and completion fence with the same generic executor as window work.
Completed pixels transition to shader-readable layout. Publication currently
waits on the CPU; native acquisition/presentation semaphores do not participate.
Submitted owners are installed before submission and retained if submission or
waiting leaves completion uncertain. Abandoning an unsubmitted frame is recoverable.

## Native image ownership

Uploads return owned initialized images. Output creation returns a single-use
destination consumed by its frame; only successful finish publishes an immutable
image. Failure publishes nothing and permits a fresh attempt. There are no
caller-selected native image keys or explicit destruction calls.

GL/Vulkan output aggregates own their framebuffer and exact image. In-flight or
uncertain work retains that aggregate even for a frame containing only the host's
clear. Final release transfers an owned retirement packet to the driver; its
framebuffer retains its image until attachment destruction. Sampled images and
per-import accounting have their own owners. A retained completed image survives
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

Platform acceptance exercises generated COM calls, several groups sharing each
target kind, regional clears, target rejection, immutable outputs and surface
release. Glow also reads native pixels in the platform test. Backend suites read
native image pixels for Glow, WGPU and Vulkan.

The [EGL callback tests](../../crates/platform/src/platform/window/egl/tests/callbacks.rs)
exercise group closure and controller drop during context selection. They
also cover the first and final extent reads, both block orders, frame
abandonment and a backend failure concurrent with group revocation.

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

Execution, presentation and late deletion reselect the retained context.
The core never holds a state borrow across a native provider call.
A selection failure permanently disables dispatch for that generation.
The frame executor requests exactly one swap after a successful window
frame and none for an image, failed preparation or abandonment.
