# Drawing targets and resource groups

`IRenderSurface` selects where a resource group's commands draw: a view of the
window's existing framebuffer or an independently rendered image. Creating either
kind acquires no frame, clears no pixels and presents nothing. Both the window
and its separate graphics host expose the surface and group factories. COM
compatibility uses derived contract signatures. This pre-release change replaces
the old constructors without compatibility aliases.

## Window and endpoint identity

The public window exposes rendering and resource factories on one COM
identity. [Forwarding](../../crates/platform/src/platform/forward.rs)
retains the corresponding projections of an independently allocated
[endpoint](../../crates/platform/src/gpu/endpoint/mod.rs). Before input
registration the window checks the shared endpoint identity, its separate
graphics host, and the canonical driver of every renderer and factory.
Transport statuses and owned outcomes pass through unchanged. A window
query cannot recover the endpoint, a drawable or its backend constructor.

The device owns reusable preparation storage, native execution and the
weak texture and surface registries. Input delivery and the SDL event pump
stay outside that ownership graph. Metadata queries observe the same
physical generation even when rendering has detached mutable state for
a callback. The endpoint retires prepared work before restoring ownership,
preserving the primary failure unless a recoverable retry depends on cleanup.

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
use neocogi_platform::{platform::window, render::abi::{check_outcome, IRendererAbi}};

// SAFETY: the source owns the dedicated physical objects on this thread
// and keeps them valid and exclusive through the last dependent release.
let mut report = unsafe { window::attach_graphics(&root, source.as_com_ref()) }?;
check_outcome(&report, "attach graphics")?;
let endpoint = report.take_endpoint().into_result()?;
let renderer = endpoint.query::<IRendererAbi>()?;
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
the complete required dispatch and let the endpoint drive presentation.
After a failed selection or swap, retire the generation. Never retry an
ambiguous presentation. A new physical generation needs its own source.

For a full window, implement `IHostWindow` and call the unsafe
`window::attach_window(&root, &host)`. Check the report and take its window.
The host supplies the same kind of source, registers input only after
successful graphics setup and returns a unique registration owner. Failed
registration must leave no live route. The window drops the registration
before its graphics references even if the host survives. Input sinks and
the independent read-only extent are borrowed for the callback. Return
only an independent text clipboard without host or graphics capabilities.
Graphics-only attachment leaves all input and clipboard handling to the host.

On Wasm call [`window::attach_canvas(&root, &canvas)`](../../crates/platform/src/platform/window/canvas.rs)
and take the endpoint as above. The page owns input and DOM lifetime.
Set both CSS dimensions independently of the backing width and height.
Size queries and submission synchronize the backing store with CSS pixels
and device pixel ratio. Restoring attributes after a failed resize cannot
restore discarded pixels. Each Wasm instance rejects duplicate live attachments.
The page must ensure exclusive access across instances and JavaScript.
Let context loss events reach the canvas. Observe loss on the old renderer
before attaching a restored generation. Old resources remain retired.

## Select the target before creating a group

Call `IRenderSurfaceFactory::create_surface(RenderSurfaceDesc)`, then
`IRenderResourceGroupFactory::create_group(limits, surface, permissions)`. The returned
`IRenderResourceGroup` exclusively controls one group; delegate its restricted
`resources()` factory to drawing code. Several groups may select the same surface.
They retain separate ownership, quotas, permissions and closure state; sharing a
target does not share resources.

The generated COM boundary rejects unknown enum tags with `NC_E_INVALID_TAG`.
Image descriptors with invalid or over-budget dimensions return
`NC_E_INVALID_ARG` before publication. This is the shared descriptor-size policy;
group quota admission and native allocation failures belong to their own operations.

| Descriptor | Dimensions | Submission | Depth |
| --- | --- | --- | --- |
| `RenderSurfaceDesc::Framebuffer` | No size payload; `size()` follows the window's physical pixel size | Submit recorded blocks in the window renderer's ordered frame | Uses the window's depth attachment |
| `RenderSurfaceDesc::Image(Size)` | Bounded nonnegative physical pixel size | Query the surface for `IRenderer` and submit an independent image frame | Color only; depth permissions reject at group creation |

A framebuffer view exposes no independent `IRenderer`. The window renderer owns
frame acquisition, the initial whole-frame clear and presentation. View commands
join its normal order; regional clears affect only the recorded view rectangle.
`resize()` rejects, and `completed_image()` returns `NC_E_NOT_FOUND`. Releasing
the public view does not invalidate groups already created for it.

An image surface accepts blocks from any group bound to that exact surface.
Matching size or device identity does not authorize another image surface to use
them. The window rejects image-target blocks; an image renderer rejects
framebuffer-target blocks. Both check closed groups and selected targets after
foreign stream/resource calls and before native execution or output allocation.
A group closed during preparation takes precedence over every target mismatch
in the frame. Retrieval still authenticates each accessor as it returns.
The window also rechecks its actual drawable extent after the last foreign
callback and before frame acquisition. If a callback resizes the backing (including
a browser CSS/DPR synchronization through `window.size()`), an old-size submission
returns an owned `NC_E_INVALID_ARG` failure before its clear/draw. Recording is
never reinterpreted at a substituted extent. The callback's own resize is not
rolled back; the next submission uses the new size. Unchanged-size queries remain
available during preparation.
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
WSI rejection of the frame returns an owned `RENDER_E_WINDOW_RETRY` when subsequent frames can use a
recovered generation. Query the current extent and record a fresh frame. Zero
drawable dimensions defer reconstruction until the window can present again.
An accepted suboptimal present can complete successfully. Device or surface
loss and uncertain acquired-frame ownership produce terminal backend errors.
Surface identity is authenticated through the creating device's local registration;
an external implementation cannot substitute matching public metadata.

## Grant operations independently

`RenderGroupPermissions` describes operations without assigning a UI or
application role. Disabled operations return `RENDER_E_PERMISSION`.

| Field | Operation permitted |
| --- | --- |
| `clear_color` | Explicit regional color clears |
| `clear_depth` | Explicit regional depth clears |
| `write_color` | Pipelines with a nonzero color write mask |
| `write_depth` | Pipelines that write depth |
| `read_depth` | Pipelines with a depth comparison other than `Always` |
| `write_resources` | Buffer and texture updates; initial creation remains allowed without it |
| `import_images` | The trusted host may import an authenticated immutable image into this group |
| `initialize_depth` | Insert a depth-one clear at the start of each recorded view, within its root rectangle |

`initialize_depth` requires `clear_depth`. All four depth fields require a depth
attachment. Inconsistent permissions return `NC_E_INVALID_ARG` at construction.
Clear and draw-write permissions are independent: allowing a clear does not allow
a pipeline to write that attachment, or conversely.

A UI compositor normally enables color writes, resource updates and image imports,
leaving depth tests, depth writes, depth clears and initialization off:

```rust
let permissions = RenderGroupPermissions {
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
and initial regional depth clearing, with imports disabled. Image resource groups must
choose color-only permissions explicitly. `none()` disables all optional operations.

## Independent image lifetime

Image sizes are physical pixels. Negative or oversized dimensions reject; a zero
component suspends rendering. Resize changes the next requested extent without
modifying completed images. Rendering requires an exact positive size and opaque
frame clear color. The initial whole-image clear is a host operation; a group's
regional-clear permission does not control it.

`completed_image()` returns `NC_E_NOT_FOUND` before the first successful frame.
After success it returns an ordinary immutable `ITexture`, with top-left UVs and
nearest filtering. Retained outputs remain unchanged after later frames, resize
or surface release. Failed rendering preserves the previous completed image.
Sampling an output requires a same-device import into a group with `import_images`
enabled; importing grants no permission to render back into that immutable image.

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
later surface work without retaining the renderer facade. See
[GPU rendering](GPU_RENDERING.md) for completion and device lifetime rules.

UI-specific input routing, asset publication and painter budgets remain documented
separately in [UI workspace integration](UI_INTEGRATION.md).

## Operation failures

The Rust `render` call returns `Result<(), RenderError>` for both window and image
renderers. The error owns the original status and explanation; later work,
renderer destruction and device destruction cannot change it. Raw COM callers
call `render_result` and read that operation's `IRenderOutcome`. There is no
separate renderer diagnostic lookup. For image rendering, publication also waits
for native retirement to succeed, preserving the previous image on failure.
Glow and WebGL observe retirement during explicit frame finish after releasing
the frame's target reference. A pending fence retains its submitted owners and
allows finish to succeed. A failed observation reaches the caller, with any
earlier rendering error taking precedence. Context loss still ends that WebGL
driver generation. COM also retires the detached state after dropping its
prepared snapshots. Abandonment services already issued work without publishing
an image.

## Acceptance checks

Platform acceptance exercises generated COM calls, several groups sharing each
target kind, regional clears, target rejection, immutable outputs and surface
release. Glow also reads native pixels in the platform test. Backend suites read
native image pixels for Glow, WGPU and Vulkan.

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
separately by `cargo tools test-browser`.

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
