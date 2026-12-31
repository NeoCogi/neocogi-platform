# Repository tools

This directory is the unpublished `xtask` Cargo package. From
the repository root, `cargo xtask` expands to
`cargo run --locked --package xtask --`. Rust unit and CLI tests run with
`cargo test -p xtask`.

Checkout-dependent commands select the NeoCogi Platform workspace through Cargo
at invocation. They read sources from the selected workspace and run Cargo with
the caller's configuration, including settings in a workspace subdirectory.
A built tools executable can also run from elsewhere with `--workspace PATH`.
That path selects the source workspace and the Cargo configuration directory.
Relative user-supplied paths still resolve from the caller's directory. Help,
`local-sources`, `lldb-source-map` and an explicit `fetch-gltf-examples --output`
work outside a workspace without Cargo discovery.

| Command | Behavior |
| --- | --- |
| `cargo xtask build --backend glow [--dynamic] [--profile dev] [--target TRIPLE] [--shader-python] [--offline]` | Build all native applications, then deploy their target plugins, local artwork and optional shared Platform. Repeats deployment on cached builds. [Output selection](../docs/contracts/NATIVE_LAYOUT.md#output-selection) includes detached exports. |
| `cargo xtask stage-platform --backend glow [--profile dev] [--target TRIPLE] [--shader-python] [--offline]` | Build and install the selected Glow, Vulkan or WGPU Platform from Cargo's reported shared library. Use the application's profile and target. Repeat to switch backends or restore a missing library. See [deployment and output selection](../docs/contracts/NATIVE_LAYOUT.md). |
| `cargo xtask profile-shaders --backend vulkan --output DIR [--reference DIR] [--perf] [--intel-stats]` | Validate every production shader and aggregate workload, build the normal min-size library and applications, then measure repeated fixed-frame native runs. Retains artifacts, raw logs and a JSON report outside Cargo's build directories. |
| `cargo xtask fetch-gltf-examples [--output DIR]` | Download the pinned models/HDR over Rust HTTPS, verify SHA-256, then atomically install each file. All three destinations must be missing or regular files before fetching. Move links and other entries aside first. Verified regular files need no network. |
| `cargo xtask check-packages [--offline] [--allow-dirty] [--stable-toolchain stable]` | Construct and inspect the three release archives, extract outside the checkout, and test them with two generated COM consumers and a dynamically loaded platform library. Never publishes. |
| `cargo xtask install-wasm-bindgen` | Install `wasm-bindgen-cli` at the exact workspace pin using Cargo. |
| `cargo xtask test-browser [--browser PATH] [--wasm-bindgen PATH]` | Build the real Wasm fixture, generate web bindings and execute DOM/WebGL/audio tests in headless Chrome/Chromium with fake microphone devices. |
| `cargo xtask lldb-source-map EXECUTABLE [--output FILE]` | Translate Cargo's adjacent `.trim-paths.json` into native LLDB commands; absent sidecars produce no commands. |
| `cargo xtask local-sources --platform CHECKOUT` | Print a temporary Cargo patch overlay for published libraries without modifying manifests, lockfiles or global configuration. |

The two native deployment commands share a private Platform build cache in
`<target-dir>/.neocogi-platform/`. All backends include the full renderer and gallery.
The Python shader frontend remains optional via `--shader-python`. Use the library under the application's
`lib/` directory for launch and packaging. A direct Cargo build of
`neocogi-platform-dylib` still produces its usual profile-level library.

Tools require Cargo and Rust, without Python, curl, shell command evaluation or
external tar/gzip programs. Browser execution additionally requires Chrome or
Chromium and the matching wasm-bindgen CLI. Package builds retain their ordinary
native prerequisites, such as SDL2 development libraries. Downloads are explicit;
application builds and build scripts never invoke these tools.

Shader qualification requires fetched glTF assets, `glslangValidator`, `spirv-val`
and a working native display/GPU. Choose `vulkan`, `glow` or `wgpu`; each invocation
validates that renderer's encoding and the virtual WGSL fixtures before building
the selected Platform library and staging the serialization, viewer and scene plugins.
Run all three backends to cover every output writer.
The default is three 300-frame samples per application, with a three-frame warmup
and fixed glTF animation time 1. Measurements include process startup/teardown;
they are not GPU-only frame times. No builds run during timed workloads.

Shader qualification defaults to S-expression input. Add `--shader-python` to
enable that optional frontend in the library, select Python-like Triangle source,
and include its pixel/compilation corpus. The report records this choice. The
browser test command explicitly enables the fixture's optional frontend so its
regressions stay covered; ordinary SDK and example defaults leave it disabled.

```sh
cargo xtask fetch-gltf-examples
cargo xtask profile-shaders --backend vulkan --output /tmp/shaders-current \
  --reference /tmp/shaders-previous/candidate --perf --intel-stats
```

Add `--no-frame-cap` to skip the 8 ms delay between successful glTF frames
for profiling. Both reference and candidate viewers must support the flag.
The same setting applies to warmups, timed runs and driver diagnostics.
Triangle already runs without this delay. The JSON field `no_frame_cap`
records the choice. Presentation can still block.

The optional reference must be a trusted deployment of the same three programs,
including their matching plugins under `lib/` and assets. Runs alternate reference
and candidate. A candidate/reference median elapsed-time ratio above 1.2 fails;
`--max-slowdown`, `--frames` and `--runs` set explicit qualification conditions.
The report directory must be new or empty and disjoint from both effective Cargo
directories, including the final target and intermediate build directories.
This check covers nesting in either direction and resolves aliases and missing
path components before creating the report. Qualification then uses
private final and intermediate directories for the corpus, provider and three
explicitly named applications. The workspace receipts must match the selected
package, manifest, target kind and features and point to files in that run's
final directory for applications and Platform. The serializer, viewer and both
scene providers each supply a cdylib receipt in the private intermediate
directory. The profiling task stages all five libraries from verified
receipts and uses the same artwork inventory as the native build task.
It copies the three executables into the same private draft and checks
the SHA-256 of each staged file against
its source before publishing `candidate/`.

The report records the selected compiler, workload options, producing receipts,
asset and deployment hashes and warmed environment caches where available.
A trusted prior deployment may come from an earlier report format. Temporary
Cargo and draft deployment directories are cleaned up on failure, and build
diagnostics remain in `build-logs/`. The candidate deployment, logs, emitted
shader artifacts and individual samples survive developer `cargo clean`.

`--perf` requires Linux perf permissions and records task-clock/context switches
for each timed run. `--intel-stats` requires an Intel Mesa driver providing
`INTEL_DEBUG=vs,fs` diagnostics; a separate uncached run checks every reported SIMD
variant for zero spills/fills and at most 4096 native instructions. Report version 3 stores timing and shader failures in
`failures` before deciding exit status. A requested Intel log needs a complete
record. Each `SIMD… shader:` summary must give unsigned 32-bit width,
instruction count and `spills:fills` values. Incomplete summaries fail with
application, stage, raw log path and line, even alongside valid records. These are qualification gates for the shipped
workloads, not universal limits on accepted user shaders. A complete Vulkan
library over 768 KiB (786,432 bytes) produces a warning and remains
eligible for profiling. The target applies with or without `shader-python`.
Other vendors should use their native
shader profiler and retain equivalent evidence.

Package inspection rejects paths outside the versioned root, links, duplicate
members, missing regular manifests/notices, nonregistry dependencies and duplicate
schema ownership before extraction. Only contracts, SDK and final shims are
release packages; this tools package and application/test fixtures stay private.
The SDK and shim READMEs must link to their version's repository guides.
Qualification checks the extracted links, local files and contract headings
offline. Verify the public tag separately before publishing.
Qualification packages the complete release set together in each run's private
Cargo target and build directories. It inspects and unpacks each archive using
the same owned compressed bytes. Extracted builds use separate private Cargo
directories. The run keeps those outputs under Cargo's configured target and
removes them and its external workspace at the end of qualification. The fixture
generates bindings independently of example deployment.
The shim is resolved as a nonmember registry dependency, built as a normal
library, then loaded through its real COM export by both consumers. The stable
option checks the default SDK test targets and builds and runs the library
and both callers on stable. On Windows it also checks each SDK backend,
the default shim and the SDK tests with only wgpu enabled. For Windows
qualification with dynamic SDL2, set `NEOCOGI_PACKAGE_SDL2_DLL` to the
absolute path of the matching DLL. The tool places it beside each verified
provider in the private target for the duration of the run. See the
[release guide](../docs/project/RELEASING.md) for the loader rules.

After Cargo succeeds, the runner reads every JSON message. It checks the unique
browser cdylib receipt against the selected workspace package and manifest,
requires `shader-python` and uses its single existing Wasm file even with a
relocated target directory. Sidecars are ignored.

The browser runner requires exactly one `<pre id="result">PASS</pre>` in the
captured DOM. Missing/stuck/failed or duplicate results, mismatched binding tools,
failed processes and timeouts all fail. Its loopback server,
generated bindings and fresh browser profile are disposable and shut down on
success or failure. A load-event completion barrier uses real wall time so capture
and worklet processing finish before DOM capture. Chrome captures the page
after at most 80 seconds. A pending page reports the current stage and its
start time. The supervisor enforces a 90-second process deadline.
The server uses HTTP/1.0 for static files so idle connections from completed
imports release workers for the rest of the generated JavaScript modules.
The worker that serves files is joined before fixture files are removed.
`tiny_http` closes its accept listener asynchronously; shutdown regressions wait
for actual connection refusal under a finite deadline. They cover idle listeners,
served assets and the asynchronous completion barrier.

That deadline covers spawning, execution and collection of both diagnostic
streams. Output spools concurrently to temporary regular files, so inherited
handles never require waiting for pipe EOF or joining reader threads. The tool
terminates its Unix process group or Windows job before returning, including
when the direct child exits normally while descendants remain. Unix polling
keeps the leader unreaped until group termination to prevent PID reuse; Windows
assigns the child to its job atomically at creation. Windows tooling uses the
workspace's nightly Rust process-attribute API for this assignment. This
private tooling requirement does not change the published SDK's stable support.
On macOS, an unreaped zombie-only group can report `EPERM` when signalled.
The tool accepts that result only after inspecting the group through libproc,
finding its owned leader and confirming all remaining members have exited.
Live members, denied inspection and incomplete snapshots remain failures.

For trimmed native debugging, generate a command file after building:

```sh
cargo xtask lldb-source-map target/debug/triangle --output /tmp/neocogi-source-map.lldb
lldb target/debug/triangle
```

Then run `command source /tmp/neocogi-source-map.lldb` in LLDB after selecting the
target, or place that command in CodeLLDB's `preRunCommands`. Explicit debugger
maps retain precedence because generated mappings append. Paths are quoted as
LLDB arguments; control characters and unsupported/corrupt metadata reject
before output. This replaces the former Python debugger import hook.

`package-consumer/` exercises local generation with a canonical import.
`package-local-consumer/` generates all six canonical namespaces with Contracts
as a build-only dependency and includes two additional namespaces under explicit
aliases. Qualification copies both fixtures outside the checkout
before invoking Cargo there. It compares the eight shared screenshots,
benchmark and license files byte for byte in the extracted SDK and shim.

## Checking native GL and glTF ownership on Linux

Run memory tools outside the sandbox. Build ordinary debug tests with
`cargo test --locked --no-run` and use the exact executables Cargo reports.
Run each case in its own process with `--test-threads=1`. Keep the first
Memcheck log without project suppressions.

```sh
cargo test --locked -p neocogi-platform --features test-support --lib --no-run
cargo test --locked -p neocogi-platform-examples --lib --test gltf_scene --no-run

# Set PLATFORM_TEST to the first build's library test executable.
export SDL_VIDEODRIVER=offscreen
valgrind --tool=memcheck --leak-check=full --num-callers=40 -s \
  --errors-for-leak-kinds=definite,possible --error-exitcode=97 \
  "$PLATFORM_TEST" sdl_context_memory_control --include-ignored --test-threads=1
```

Compare the SDL-only control with `frame_arrays_end_before_indexed_buffer_retirement`
and `native_completion_owns_resource_and_command_charges`. Use the same SDL
and driver for all three. For an isolated offscreen comparison, build the SDL
sources bundled with the locked `sdl2-sys` using CMake with
`-DSDL_SHARED=ON -DSDL_OFFSCREEN=ON -DSDL_DBUS=OFF -DSDL_IBUS=OFF`.
Set `LD_LIBRARY_PATH` for just those runs and verify SDL selection with `ldd`.
Keep any installed SDL leaks visible in the original logs.

For glTF, compare the examples library test
`file_operations_prepare_only_their_declared_libraries` with `gltf_to_ncb`
and the `gltf_scene` test `--exact checked_source_child --nocapture`. Set
`NEOCOGI_SOURCE_CHILD` to a single case such as `valid`, `position` or `74`
so Memcheck runs the importer itself. A rejected input exits the converter
with status 1 and an owned diagnostic. Memcheck errors exit with 97.

After verifying the control stacks, repeat with
`--suppressions=xtask/native-tests.supp` before the executable. These
opt-in rules match only possible losses in two external Rust stacks.
Check each named `-s` entry against the control, including bytes and blocks.

| Rule | Origin | Observed on x86-64 debug builds |
| --- | --- | --- |
| `libtest-completion-thread` | Rust test runner initializes its current thread while receiving a completed test | One 64-byte block in test executables |
| `com-host-native-registration-index` | The process-wide COM host reserves its native plugin identity map before loading a scene | One 116-byte block in the registration control, importer child and converter |

Investigate any change in counts or stacks before accepting a run. Compiler
or dependency changes can invalidate the Rust symbol patterns. Neither rule
matches definite leaks, invalid accesses or SDL allocations.

## Using local sources in a consumer workspace

Use an overlay in a consumer that already targets the current contracts, SDK and
shim package set. Run the following from that consumer's checkout, pointing at
the Platform checkout whose sources should replace the registry packages:

```sh
cargo run --locked --manifest-path /path/to/neocogi-platform/xtask/Cargo.toml -- local-sources \
  --platform /path/to/neocogi-platform > /tmp/neocogi-local.toml
cargo check --offline --config /tmp/neocogi-local.toml --workspace --all-targets
```

Overlay generation leaves manifests, lockfiles and global configuration alone.
Cargo resolution may refresh the consumer's local lockfile while applying
patches; those development resolutions should not replace its published-source
lockfile. Omit `--offline` when missing ordinary dependencies need downloading.

Tests that launch Cargo need the overlay in inherited configuration: a top-level
`--config` argument is not forwarded to their child processes. For a consumer
using the ordinary registry cache, an isolated Cargo home can hold the temporary
configuration while sharing that cache:

```sh
neocogi_cargo_dir=$(mktemp -d)
cp /tmp/neocogi-local.toml "$neocogi_cargo_dir/config.toml"
ln -s "${CARGO_HOME:-$HOME/.cargo}/registry" "$neocogi_cargo_dir/registry"
CARGO_HOME="$neocogi_cargo_dir" CARGO_NET_OFFLINE=true cargo test --workspace
```

Run the consumer's appropriate test selection and retain the isolated directory
until all child Cargo processes finish. This is a local integration workflow;
release qualification uses the [extracted package consumer](../docs/project/RELEASING.md).
