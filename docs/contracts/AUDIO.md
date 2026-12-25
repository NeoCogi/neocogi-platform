# PCM audio

Canonical declarations live in `schemas/neocogi/audio`, alongside the renderer
and platform schema folders. The independent namespace is `neocogi.audio`;
generated Rust bindings, PCM conversion/validation, limits and diagnostics belong
to `neocogi_platform_contracts::audio`. Platform discovery imports those contracts
for its audio service methods. Audio itself imports no renderer/window namespace.
`neocogi-platform::audio` implements native SDL and browser Web Audio. Audio and window hosting are built into the SDK and the existing platform
root/library; neither has a feature flag. Audio can be opened without creating a
window. Glow is the default renderer; selecting another requires disabling
default features. No additional audio crate or plugin is deployed.
Linked Rust applications can import the canonical values and interface wrappers directly
from `neocogi_platform::audio`; dynamic callers use the contracts crate.

Build scripts select `Module::Audio` for independent audio projections. COM/IDL
compatibility uses derived contract signatures; rebuild providers and generated
consumers together after toolchain or namespace changes. The former platform-owned
audio declarations and Rust module are removed rather than retained as compatibility aliases.

Qualification generates an audio-only caller and verifies its source graph reaches
only `neocogi.audio`, then compiles independent audio/platform/renderer projections
from the packaged schemas and calls the real audio provider through COM. Native
platform activation also exercises its imported audio signatures with dummy audio
and an invalid video driver, including stream use after the platform root drops.

## Rust types and system queries

Numerical parameters belong to the Rust enum variant:

```rust
PcmType::UnsignedInteger(8)
PcmType::SignedInteger(16)
PcmType::FixedPoint(32, 16)
PcmType::FloatingPoint(64)
```

Integer/fixed storage supports packed 8/16/24/32 bits. Fixed fractional bits range
from zero through width-1. Floats support IEEE binary32/binary64. `PcmFormat`
combines the variant with `PcmByteOrder::{LittleEndian, BigEndian}`, without
independent width/scale fields. `AudioChannels::{Mono, Stereo}` determines layout;
stereo samples are left, right, without implicit native byte order or padding.

`audio::capabilities()` or `Platform::audio_capabilities()` returns an immutable
`IAudioCapabilities`. Rust readers return ordinary vectors of concrete supported
PCM, byte-order and layout variants. The header combines `AudioBackend`, typed
`AudioSupport` for each direction and inclusive `AudioLimits`. Available support
carries an access policy and `AudioDeviceCount::{Unknown, Known(count), Failed(status)}`.
Unsupported APIs report Unavailable; there are no masks or sentinel counts.

Both browser directions require callable AudioContext and AudioWorkletNode
constructors. Capture also requires mediaDevices and callable getUserMedia.
A missing, non-callable or throwing prerequisite makes that direction
unavailable. Each open checks again before requesting microphone permission.
A failed check yields an owned backend failure. Prior snapshots stay unchanged.

Queries never open a microphone/window or running context. SDL initializes only
its audio subsystem for enumeration. Browser counts remain Unknown, with explicit
microphone permission/secure-context and output user-activation policies.
Capabilities describe application-side conversion, not hardware precision or a
guarantee that opening succeeds. Default system devices are opened. Codecs,
mixing, device selection, duplex-clock synchronization and hotplug renegotiation
remain outside this portable service.

## Ownership and lifecycle

The application owns one COM host as for other services. Opening returns an
exclusive `IAudioOpenRequest`; native construction completes immediately, while
browser permission/worklet initialization may remain Pending. Poll from the
application event/async loop. Failed carries its status; message returns bounded,
independently owned text. A matching typed take transfers one Ready stream once;
a wrong-direction NOINTERFACE preserves it. Playback/capture QI cannot recover the
opposite capability. Ready streams start Paused. Poll, either take and cancel
first observe any completed opening and any untaken stream failure. Failure
takes precedence over cancellation and preserves the first status and text.
Cancel affects only Pending and healthy Ready requests. The message getter
returns the last observed diagnostic without polling. After transfer a device
failure belongs to the stream and the request remains Taken.

Diagnostic normalization limits both UTF-8 length and retained `String` capacity
to 4096 bytes. Oversized input storage is released after copying only a complete
scalar prefix, including when a short or empty input has excess spare capacity.
This is a retained-storage bound; converting the caller/browser input may allocate
before normalization. Status and text remain independently owned after request
or device release.

Streams retain SDL/browser lifetime independently of the platform root/windows.
Cancellation/drop closes untaken devices and invalidates pending completion.
On SDL, explicit close, cancellation and final owner release close the device
before releasing its audio subsystem guard. Explicit close reads the final
counters from the stopped callback. Repeated close preserves those counters.
Tracks from late permission are stopped without publication. Close is idempotent;
final release also stops tracks, disconnects nodes and unregisters callbacks before
releasing their Rust closures. Partial construction owns cleanup across every await.
The pending browser open owns the worklet module URL. It revokes that URL
once the module settles or the request is cancelled or dropped. Pending opens
retain no frame-sized queues. After the final await, cleanup transfers once to
the paused graph, including partial connection failure. Capture reserves a
Rust queue and playback allocates a worklet ring. Late promise handlers may
retain JavaScript handles until settlement.

Setup acquires the message port once. A port getter exception fails setup.
A send exception on write, release, reset or stats immediately retires the
graph because delivery is uncertain. No send is retried. Queue charges, output
copies, stats flags and reset generations commit only after successful sends.

Start/pause retain PCM and are idempotent in completed phases. Browser promises
expose Starting/Pausing. A rejected browser control or terminal processor error
records the first failure and immediately stops capture tracks and begins context
close. The failure message is available without polling stream state. A late
completion cannot restart a failed or closed stream. Clear requires Paused and preserves lifetime counters;
browsers expose Clearing until a generation acknowledgement. Pending controls
reject conflicts with Pending. Closed/Failed are terminal except for close.
`AudioInfo` contains either Playback queue/starvation data or Capture queue/overrun
data, never irrelevant counters for both directions.

## PCM and bounds

Rates span 8000–192000 Hz, queues 128–65536 complete frames, and each transfer at
most 4096 frames. Complete admission precedes initialization and permission.
Samples must decode to finite normalized [-1,1]. Unsigned silence is the midpoint.
Signed integers divide by 2^(bits-1), fixed point by 2^fractional_bits. Capture
rounds the scaled amplitude to nearest with halfway cases away from physical
silence. Unsigned encoding adds the midpoint after rounding. For example, at
8 bits, −1/256 and +1/256 encode as 127 and 129. All integer and fixed-point
formats saturate at the endpoints. Signed decoding aligns packed values exactly in
rs-math3d's wide fixed representation before float conversion. Wire widths and
fractional precision remain runtime PCM metadata; they do not select a new
public Rust sample type. The encoder keeps its explicit rounding rule rather
than adopting the math library's ties-to-even fixed conversion. Backends process float32;
integer32/floating64 storage does not promise bit-perfect 32/64-bit device precision.

Rust `write_f32`/`read_f32` use ordinary sample slices/vectors with the chosen
encoding. Raw transfers use explicitly encoded PCM bytes, zero offsets and whole
frames. Invalid requests write/consume nothing. Playback commits all or returns
Limit without waiting for space. Capture returns available complete frames,
including zero, initializing only that prefix. Excess newest capture frames drop.

SDL requests the largest power of two up to 512 frames that fits the queue.
Before Ready, both directions require the requested rate and channel count and
a positive obtained callback length within capacity. A mismatch closes the
paused device and reports `AUDIO_E_BACKEND`. Smaller queues can require more
frequent scheduling. Late producers and consumers can still lose frames.

SDL callbacks reserve queues before opening, allocate no Rust storage and invoke
no application/COM code. Application copies use SDL's required short device lock.
The bundled private AudioWorklet uses bounded output storage and capture credits
including messages in flight. Consumption returns output credits; idle statistics
allow one outstanding request. Epochs reject old reset packets. Browser backlog
can conservatively overestimate consumed output. No npm/Node or separately
installed worklet asset is required.

## Qualification

```sh
cargo test --locked -p neocogi-platform-contracts --features build-support,test-support
cargo test --locked -p neocogi-platform --test audio -- --include-ignored
cargo test --locked -p neocogi-platform --test gpu_backend_features
cargo xtask test-browser --browser /path/to/chrome
```

Native qualification uses isolated SDL dummy devices and invalid video.
The ignored library test for callback negotiation selects both drivers in
its own child process before SDL starts. The parent bounds shutdown and
requires completion after the device closes and reopens. An ambient audio
driver is unnecessary for the renderer acceptance commands. The
additional capture test requires SDL's optional disk driver. It reads known
float32 samples from a temporary file through COM and verifies the unsigned
bytes without a physical microphone. Browser acceptance uses fake devices/permission in a fresh
profile and tests actual worklet PCM, denial, late cancellation and track teardown.
A real-time load-event barrier prevents DOM capture from outrunning asynchronous
audio. Dynamic acceptance opens both directions from one relocated platform
library without a window. The external archive consumer independently generates
platform bindings and exercises PCM enum payloads through COM on nightly/stable.

Underlying rules follow the [SDL device-lock contract](https://wiki.libsdl.org/SDL2/SDL_LockAudioDevice)
and [Web Audio specification](https://www.w3.org/TR/webaudio/). The headless runner
uses Chrome's [wall-clock timeout](https://developer.chrome.com/docs/automation-and-testing/headless-cli#timeout).
