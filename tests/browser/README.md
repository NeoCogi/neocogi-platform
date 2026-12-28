# Browser platform regression

This final test cdylib owns one COM host and exports asynchronous run_platform_input_tests.
It calls the production platform's installed DOM listeners and WebGL executor.
Repeated mutable-upload checks yield browser tasks until ordinary maintenance
observes actual WebGL fence completion; the page awaits that export before audio.
An asynchronous export exercises real AudioWorklet playback and fake-microphone
capture, including typed capabilities, bounded queues, denial and late cancellation.
The reusable platform test helper is a Rust function; only this final artifact
owns the JavaScript entry point.

Install a Chrome/Chromium executable and the CLI matching the workspace's pinned
wasm-bindgen version:

~~~sh
cargo xtask install-wasm-bindgen
cargo xtask test-browser --browser /path/to/chrome
~~~

The runner builds neocogi-browser-tests for wasm32, discovers the actual Cargo
artifact from JSON output, generates web bindings, serves disposable files on
localhost, and runs Chrome with a fresh temporary profile and software WebGL.
Use --wasm-bindgen /path/to/wasm-bindgen for a non-PATH installation. The CLI
version must match the workspace manifest exactly.

The HTML imports bindings inside its error boundary. Module/export failures,
exceptions, rejected promises, a missing result element and a stuck RUNNING state
all reject. A pending iframe keeps the page loading until asynchronous checks
finish. Chrome has 80 seconds to capture the page, including software WebGL
and real-time audio on shared runners. The process supervisor allows another
10 seconds for startup and shutdown. Success requires a clean exit and exactly
one result element containing only `PASS`.

Chrome imports several generated JavaScript snippets in parallel. The fixture
serves static files over HTTP/1.0 without keep-alive so idle connections
release the server workers needed by the remaining imports. The pending
iframe waits for the explicit completion signal on its own connection.

On a timeout, the result names the last stage started (startup, bindings, wasm,
clipboard, input, gallery or audio). The timestamp is the stage start in
milliseconds since page navigation. A failure preserves the first error and
its stage. CI annotates the stage and the job log contains the captured DOM.
Generated bindings, server and profile are removed after execution. The
headless test disables Chromium sandboxing only for its trusted local fixture.
It does not reuse a personal browser profile.

Coverage includes canonical signed derivatives on window/texture targets, exact
post-callback drawable admission with growth/shrink, sentinel-pixel preservation
on rejection and successful next-frame recovery, as well as
mip-zero texel reads with adversarial coordinates, sampled and zero-initialized
storage pixels, actual WebGL context loss, DOM composition/paste, keyboard,
fractional wheel, pointer chords/cancellation and listener teardown. Synthetic
ordinary/keypad arithmetic and Enter events also cross public COM polling for
press, repeat, release, all sixteen modifier snapshots and empty text arguments.
The native SDL acceptance exercises the same logical values and both modifier sides.
Synthetic pointer capture is stubbed because trusted browser input is required for that
primitive. These checks do not claim interactive OS IME, clipboard permissions,
or every browser/GPU combination.

CI runs the same runner using the executable reported by the
[Chrome setup action](https://github.com/browser-actions/setup-chrome).
Compilation remains an additional check, not a replacement for browser execution.
