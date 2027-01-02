# UI workspace integration notes

The [UI workspace](https://github.com/NeoCogi/neocogi-ui) owns the frontend
behavior described below. Its renderer integration must use the same generated
COM contracts as the platform, including the exclusive device ABI.

For a 2D color atlas use
`GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D)` in the
pipeline binding. The shader declaration, stage and slot must match
the pair that the compositor binds for the widget.

## Passing a frame through the compositor

The application owns its windows and borrows one device from the host. The UI runtime
and compositor retain their selected surfaces, resource handles, immutable
images and geometry buffers. They borrow the device for each phase. Rebuild
the compositor and runtime schemas together with their implementations.
The separate 0.4 UI contracts cannot consume a 0.5 platform object.

The device keeps the recording stack and the current binding tables across
views. Start each view with its own bindings. A sealed block owns the exact
binding ranges captured by its draws. A widget can release the original
handles after recording. The compositor can repeat a block within a stream.
Each occurrence executes separately and produces its own ordered
results. Neither side needs to track native slots, binding offsets inside
the block or the previous frame's scratch capacity.

1. Borrow `IRenderHost` from the device for maintenance, surface selection,
   atlas import and texture preparation. Use color slot zero and a pipeline
   with depth writes disabled. Omit regional depth clears to preserve scene
   depth. Begin one frame and return the host borrow.
2. Borrow `IRenderEncoder` from the same owner. Lend the encoder and the
   frame to the compositor. It opens one view per contribution and lends
   each widget just that view and a reborrow of the encoder. A widget can
   retain its own resources. End or cancel the view before
   returning. The compositor takes each committed block in painter order.
3. Return the blocks to the application. On a recording error abort the
   frame and discard the collected blocks. Otherwise resolve the last
   view, end the frame and return the encoder before submitting the stream.

For changing widget vertices and uniforms, allocate fixed `Upload` buffers
when the widget is created. Acquire one page per buffer for the attempt.
Append each complete value and bind its returned range. Include uniform
alignment gaps in the creation size. Keep a range if two draws need the
same value. A retained block pins its page even after GPU completion.
Release obsolete blocks before relying on `maintain_result` for progress.

Only the application calls `create_batch`. Add scene passes and blits
before the final `add_window_pass` containing the ordered UI layers.
For a sampled offscreen output, pass its returned operation index,
attachment point and attachment to `bind_pass_texture`. Keep the window
operation index for result lookups. Retain the report before inspecting
`accepted()`. Re-record on a pre-issue size retry. Drain accepted work
even if a layer disappears or an immediate operation reports an error.

For a [standalone application](../architecture/COMPONENTS.md#standalone-application-lifetime),
handle `PollStatus::Close` on its own window. To exit the application,
return `Update::RequestQuit` after ending or aborting recording. An editor
can veto in `on_quit_requested` and continue with the same compositor and
pending receipts. Once accepted, stop recording and poll only for completion.
Drop UI resources during shutdown and invalidate outstanding application
callbacks. A host embedding the compositor retains its own close policy.

The [generated consumer](../../tests/typed-buffers/schemas/tests/typed_buffer.ncidl)
and [native test](../../tests/typed-buffers/src/tests/compositor.rs) exercise
this boundary independently of the UI checkout. A compositor prepares an
atlas through the host, lends each widget the encoder and a view, and returns
the sealed layers to the application. The test aborts a rejected frame before
checking the overlap order of two layers on the next frame.

The [viewer](../../examples/viewer/implementation/src/presentation.rs)
demonstrates lending the encoder and view while keeping submission in the
application. See [device ownership](GPU_RENDERING.md#one-device-owns-execution-and-resources)
and [target selection](RENDER_SURFACES.md#select-a-surface).

## Embedded input and host updates

An embedded preview leaf declares keyboard bits `focus | Tab stop | embedded
scope` (`1 | 2 | 512`). While focused, ordinary Tab and menu/window navigation
keys reach the leaf instead of the outer manager. Ctrl+Tab, with optional Shift,
leaves the scope through the editor's normal focus traversal. Outer menus and
modal eligibility still take priority. `WidgetProperties` uses the pre-release v1 baseline;
hosts and UI plugins must be rebuilt together.

Logical keyboard identity uses Rust enum payloads: `KeyCode::Character(u32)`
carries a validated Unicode scalar and `KeyCode::Function(u8)` carries 1 through
24; named commands carry no extra value. `KeyStroke` combines that identity with
`KeyAction::Pressed { repeat }` or `KeyAction::Released` and an independent
modifier snapshot (Alt=1, Ctrl=2, Shift=4, Super=8). A repeated release cannot be
constructed. Unknown wire tags reject at the generated COM boundary; invalid
scalar/function values and unknown modifier bits return `NC_E_INVALID_ARG`
before input delivery. Key identity describes shortcuts; committed text still
arrives separately through `UiInput::Text`, including IME and paste.

`UiInput::PointerLeft` reports that the pointer left the native drawable or
browser canvas. Clear hover while keeping the last position, held buttons,
capture, and keyboard focus. The exit is ordered with motion and button
transitions. The browser tests the live CSS content box before rounding
to pixels. While captured, crossing the right or bottom edge or moving
past the left or top queues motion, exit, then any button changes. A late
DOM leave cannot repeat that exit. Reentry arms another exit. Focus loss,
unexpected capture loss and release without measurable coordinates use
`UiInput::Cancel`.

Platform producers must supply conforming keys and buffers. A sink calls
`UiInput::validate` on the decoded event and borrowed buffer before changing
state. Every buffer starts at offset zero and only Text may carry bytes.
Invalid keys, malformed UTF-8 and oversized direct calls return
`NC_E_INVALID_ARG` without displacing any pending event.

Each text event atomically carries a complete UTF-8 payload of up to 4 MiB.
Browser input can deliver a complete DOM insertion. SDL2 delivers individual
text packets of at most 31 bytes, with no grouping for an original native IME
insertion. Each packet is admitted independently. A larger payload is discarded
as a unit. Its position in the input queue returns
`PLATFORM_E_INPUT_LIMIT` (`-1008`) from `window.poll()` without invoking the
input sink. Continue polling to receive subsequent transitions.

Use one application host for concurrent SDL windows. The host keeps the
event pump even when no windows are open. Dropping the host releases the
pump once all windows are gone. A clipboard alone cannot retain the pump.
A competing root in that provider gets `PLATFORM_E_BACKEND` and may retry
after release. Coordinate independently loaded SDL providers in the host.
See [SDL input ownership](../architecture/COMPONENTS.md#sdl-input-ownership).

The SDL host registers one input route per live public window after device
creation succeeds. A duplicate live ID returns a busy error without changing
its queue. Routes stay sorted by SDL ID for logarithmic event and clipboard
lookup. Insert and remove can move later queues. Delivery detaches the event
before calling a listener. Closing the window removes its route before device teardown. A reused ID starts empty.

Each Platform window route can retain 4,096 ordinary transitions and 8 MiB of owned
queued text. The first overflow reserves one `UiInput::Cancel` after the admitted
prefix. Input arriving before that cancellation is dequeued is discarded on that
route. Window close keeps its FIFO position. SDL quit is a separate host request.
On overflow cancellation, clear held input and resume admitting new transitions.
Pointer gestures need a fresh down. A repeat needs a fresh admitted press of the
same physical key, identified by SDL's scancode or the browser's bounded DOM code.
The delivered key and modifier snapshot remain logical. Presses and releases
with no physical identity may still deliver logical input. They cannot authorize
repeats during recovery, and a suppressed browser repeat loses its text default.
The Platform resets its wheel state and any active browser composition before
the callback. SDL owns native IME preedit. SDL text packets delivered after
recovery are admitted as new standalone transitions.
An attempted cancel is consumed even if the input sink reports failure. The
entry and byte limits cover Platform queues, with one detached transition in delivery.

Keypad arithmetic maps to `KeyCode::Character` with the corresponding `+`, `-`,
`*`, or `/` scalar. An ordinary key has the same identity when the host reports
that operator as the logical character. Keypad Enter maps to `KeyCode::Enter`.
Press, repeat, release and the current modifier snapshot are preserved. Behavior
for NumLock-dependent digits and navigation and locale-specific decimal keys is
unspecified.

SDL2 reports its layout keycode and the modifier snapshot separately. A browser's
`KeyboardEvent.key` can already incorporate Shift. For example, SDL2 can report
`=` with Shift where the browser reports `+` with Shift. Portable shortcuts
can handle this difference while SDL2 remains the native input backend.

The shared application host supplies `AppState::after_update` after all editor
event callbacks return and before rendering. Preview compilation, resource
installation, input delivery, and offscreen rendering belong at that boundary.
`AppState::text_input_area` selects the single native IME placement after both
UIs have updated; an embedded host translates preview coordinates into its
pane's committed screen rectangle. Neither operation belongs inside painting.

Clipboard callers pass a shared completion with `SharedBorrow::from_arc(&completion)`.
A synchronous implementation borrows the callback for the call. Browser work
retains its own `ComArc` before returning and releases it after delivery. The
caller can release its owner as soon as the request returns.

For both operations an outer error means no completion will arrive. Native
acceptance follows validation and receiver acquisition. Browser acceptance
requires the Promise below. Accepted requests return outer success even if
the receiver rejects the single delivery attempt. Only the receipt reports
the backend result. Never repeat a write because a receiver retired.

Browser input validation and fallible retention precede JavaScript access.
A missing capability, throwing getter or call, non-callable method or non-Promise
result returns `PLATFORM_E_BACKEND` immediately with no receipt. An accepted
Promise delivers one receipt, including a backend failure with empty text on
rejection. Never retry an uncertain write. A cut removes its source only on a
successful receipt.

A retained clipboard keeps its host service available according to the active
driver's lifetime rules. Browser access follows the page's clipboard
permissions. A successful read can contain empty text. A fresh SDL error,
including a selection timeout after bytes arrived, produces a failed receipt
with empty text. The SDL adapter can report the transfer status SDL exposes.

With SDL2's Windows driver, the clipboard uses the private hidden SDL window's
Win32 HWND. The window has no renderer or application input route. A native read
opens the clipboard with bounded retries and copies validated `CF_UNICODETEXT`
into owned UTF-8, preserving CRLF. The decoded UTF-8 read is capped at 1 MiB.
Missing and empty text both succeed with empty bytes. A blocked open or malformed
native text produces a failed receipt.

A write prepares unlocked movable memory before emptying the clipboard. The
payload converts lone LF to CRLF and retains existing CRLF. Win32 takes ownership
of the memory when `SetClipboardData` succeeds. The 1 MiB UTF-8 limit also
applies after normalization, excluding the final NUL. Overflow at this step
completes once with `NC_E_OUT_OF_RANGE` and empty text before the adapter
opens the clipboard, preserving the prior selection. A failed publication can leave
the clipboard empty after `EmptyClipboard`. The editor keeps its cut source
on failure. Both operations release native locks and close the clipboard before
invoking completion.

Closing the application window destroys its device. The receipt test keeps
the clipboard alive and checks that only the private window remains.

Run the independent-process checks on an isolated interactive Windows desktop
with SDL2 development and runtime libraries and a working renderer. The tests
change clipboard contents. Preserve and restore the prior contents even on
failure. With WGPU, run the following from the workspace.

```powershell
$env:SDL_VIDEODRIVER = "windows"
cargo test --locked -p neocogi-platform --no-default-features --features wgpu --lib -- windows_text_conversion_boundaries windows_clipboard_native --include-ignored --test-threads=1
```

Verify that the conversion, native receipts and native write failures tests
all ran. The independent Win32 peer prints a separate test result.

On Linux with SDL's X11 driver, a successful write confirms X11 selection
ownership and a live responder holding the complete text on SDL's actual
display. The responder serves paste requests while a clipboard projection is
retained, including after release of the application window and its SDL event
pump. It serves a selection until another client replaces it or the service
ends. Persistence
after final release depends on an external clipboard manager. Reads use a
separate requestor connection. Both directions support bounded UTF-8 and X11
incremental transfers up to 1 MiB. A read with a stalled owner or a failed
text conversion delivers a failed receipt. Socket and protocol waits are
bounded. The configured display's non-loopback name resolution and ordinary
Xauthority file reads use the operating system. An expired setup cannot publish
a selection. X11 loads the system `libxcb.so.1` on demand.

With SDL2's Wayland driver, reads use the SDL clipboard while its currently
focused window has a live public Platform input route. The application must
continue polling that route. When the route is unavailable, including after
release of the last public window,
the read completes with `PLATFORM_E_BACKEND`. SDL2 provides no compositor
ownership acknowledgement for writes. A valid write completes once with
`PLATFORM_E_BACKEND` and empty text, leaving the selection untouched.
An editor keeps the source text when a cut receives that failure.

## Asset and paint lifetime

Appearance publication retains the immutable `IAssetBundle::image()` identity.
Each GFX session therefore keeps its own atlas allocation through color,
metric, tint, and slicing edits. A resource rebuild supplies a new image and causes
one upload per affected session. The surface regression counts actual source reads
through repeated preparation, rendering, failed frames, and resizing.

The demo host polls input even when the drawable size is zero. Its native loop waits
16 milliseconds between suspended iterations because this path does not present a
frame and therefore receives no swapchain pacing. Resize and close requests are
checked on the next iteration. Browser hosts use animation callbacks for both
active and suspended iterations. `NEOCOGI_DEMO_FRAMES` counts only successfully
rendered frames; suspension does not consume the limit.

Foreign UI painting and GFX compositor intake have independent frame budgets: at
most 65,536 calls, 64 MiB of input bytes, and 16 Mi units of primitive work. Calls
that clip away still count. Checks precede retained copies and text/vertex scans;
polygon recording accepts at most 4,096 points and charges the square of its point
count to bound ear-clipping work. These budgets reset with the frame, not with
individual widget paint scopes. Exceeding a limit returns `NC_E_OUT_OF_RANGE`.
Final clipped vertex/batch limits remain separate.

Within an active frame, GFX draw errors preserve complete vertex/batch coverage
and keep that frame active. A caller can continue recording or submit earlier
completed work, subject to the remaining frame budget, or call `cancel()`. Multi-primitive draws
can retain complete earlier primitives if a later primitive fails; this does
not promise whole-operation rollback. Attempted calls retain their budget charges.
`begin()` returns `NC_E_BUSY` until the active frame ends through `submit()` or
`cancel()`. Both ending operations release retained resources; the next valid
`begin()` resets frame contents and budget while reusing buffer capacity.

For a texture quad, CPU vertex and batch capacity are reserved before either
recorded length changes. Failure returns `NC_E_OUT_OF_MEMORY`, appends neither
the quad nor its batch, and releases the temporary texture reference. A successful
capacity increase can survive the other reservation's failure. The texture already
exists; these reservations do not allocate GPU storage. Ordinary UI replay cancels
on every draw or submission error and propagates the original status.

Solid replay stages at most 256 triangles on the UI stack and converts one
triangle at a time in GFX, replacing full-range retained conversion buffers.
These intake checks cover the COM drawing boundaries; internal manager chrome
recording still uses its existing infallible helper API.
