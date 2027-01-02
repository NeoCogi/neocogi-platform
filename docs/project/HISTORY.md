# 0.5.0-alpha.1 (unreleased)

`render::app::ApplicationSession` hosts exclusive COM applications. The new
`neocogi.application` namespace preserves the existing window ABI. Linked
`SingleWindow` users should return `Update::Continue` or `Update::Idle` without
a payload, return a result from the close hook and accept a window borrow in
drain and shutdown. Keep resources in application state until automatic release.
Only detached CPU data may leave the session.

Device destruction no longer empties application-owned GPU handles.
An escaped handle can delay native release and reattachment. See the
[application lifetime contract](../contracts/GPU_RENDERING.md#application-lifetime-and-automatic-release)
for the guarantees, including the rules for embedded hosts.

Linked Rust callers should replace `neocogi_platform::render::compiler` with
`neocogi_platform::gpu::compiler`. The SDK now re-exports the contracts
crate's `render` module directly. Shader types remain in `render::shader`.
The move preserves the COM interfaces and CPU-only compilation.

Renderer resource policy now belongs to the application. Window creation
and attachment no longer accept a budget, and the host budget query has
been removed. Rebuild providers and consumers together. See the
[resource lifetime and migration notes](../contracts/RENDER_SURFACES.md#application-resource-policy).

This provisional candidate updates Windows clipboard ownership for exclusive
windows. Completed transform feedback now reserves vertex storage
before returning a buffer. Package checks cover Windows path separators,
stable SDK test compilation and versioned documentation links.

All Platform packages use COM and NCIDL `0.5.0-alpha.1`. Regenerate bindings and
rebuild hosts and providers together for ABI v4. Native plugins export
`nc_get_plugin_descriptor`. Registration and loading return a plugin handle
whose `acquire_root` method selects a typed root.

Contracts introduces `neocogi.shader`, `neocogi.backend` and `neocogi.assembly`.
Downstream exhaustive matches on `build::Module` must handle `Shader`, `Backend`
and `Assembly`. Generate these alongside local renderer and Platform projections
when using the new interfaces. The renderer and Platform signatures have
changed. Rebuild clients and plugins together.

A full window owns one private device. The creation report transfers only
the window. Closing it ends input and rendering together. Existing extent
observers return `NC_E_DROPPED`. Graphics-only attachments still transfer
a device to the host.
Use [the borrowed host and encoder](../contracts/GPU_RENDERING.md#frame-and-view-lifetime)
for setup and recording, then submit through the device. A window or child
resource cannot recover execution access during a callback. Closing a group
during storage selection revokes pending writes and resource creation. Each
submission validates all groups and targets before native preparation.

The shared frontend now checks and optimizes an arena-backed shader AST.
Each backend owns its CPU writer, with one shared GLSL emitter for Glow
and WebGL. Linked hosts can [attach](../contracts/RENDER_SURFACES.md#linked-host-attachment)
native drawables or a WebGL2 canvas. Packaging still selects one renderer
inside Platform. The workspace's Linux x86-64 GNU `min-size` platform library
now requires glibc 2.36 for packed relative relocations.

Shader compilation reports now require `header()` for stage and target. The
report signature changed while COM ABI v4 stayed in place. Rebuild providers
and consumers together, including any locally generated bindings.

Generated methods return `ComResult`. Use `.into_result()?` to propagate a
transport error from Rust. Shared owners use `ComArc`, exclusive owners use
`ComBox`, and borrowed results expire with the receiver borrow. In particular,
callers borrow sealed blocks from render streams and the original driver
resource from typed buffers. Uploads require exclusive access. Browser clipboard
requests retain the shared completion only for asynchronous delivery.

Native dynamic examples link the COM host as an `rlib` and load plugins
from the executable's `lib/` directory. Ship `nc_serialization` for NCB and
JSON alongside `nc_platform` for rendering, shader compilation and audio.
Run `cargo xtask build --dynamic --backend glow` (or `vulkan` or `wgpu`)
to prepare a complete deployment. Use the same command without `--dynamic`
to link Platform. The conventional xtask now owns the former tools commands.
It selects Cargo artifacts and reapplies the complete file inventory on each
invocation, even on a cache hit. This replaces automatic artwork staging,
the example plugin macro and build-script retirement of the Platform mirror.
Raw compilation and partial Cargo cleanup leave staged plugins and artwork alone.
The deployment tasks now build Platform in a private Cargo cache. Scripts
packaging their output should take all five shared libraries from `lib/`.
Direct Cargo builds of `neocogi-platform-dylib` keep their usual output path.

Applications now own deployment. The contracts crate only supports schema
generation in build scripts. This repository installs its examples through
a private task that updates named files and preserves unrelated files.

Cargo now builds the serializer for the viewer's target and profile, including
the full `min-size` optimizations. Cross-builds no longer need a COM checkout.

Both model hosts load `nc_viewer` with either `nc_gltf` or `nc_scene_ncb`.
`gltf_to_ncb` converts assets into typed NCB documents with the original JPEG
or PNG bytes and animation keys. Select the converted model with `--ncb`.
A viewer session borrows the scene during preparation and retains a pose after
GPU upload. All new crates are private examples. The task stages the scene and
viewer libraries from the target build. Cross-checking native examples requires a target linker.

SDL playback and capture now close the device before releasing the last
audio subsystem guard. This also applies when an untaken request is cancelled
or the final stream owner is dropped.

# 0.4.0

The contracts, renderer SDK and shared-library shim advance together to
`0.4.0`. The tag `v0.4.0` identifies the source release.

This release promotes `0.4.0-alpha.4` with the same runtime code, NCIDL
schemas and COM/IDL `0.4.0` dependencies. Upgrade all three Platform
packages together.

# 0.4.0-alpha.4

The contracts, renderer SDK and shared-library shim advance together. The tag
`v0.4.0-alpha.4` identifies the source release.

Platform uses the published COM/IDL `0.4.0` packages. Rebuild hosts and
providers and regenerate Rust bindings from the same toolchain. COM `0.4.0`
uses native plugin discovery family 3 and core generation 21.

# 0.4.0-alpha.3

The contracts, renderer SDK, and shared-library shim advance together. The tag
`v0.4.0-alpha.3` identifies the source release.

Native SDL and browser windows deliver the ordered `UiInput::PointerLeft`
transition when the pointer exits. Consumers can clear hover while keeping
keyboard focus, held buttons, and capture. Rebuild generated input consumers
and providers together. COM and IDL remain on `0.4.0-alpha.2`.

# 0.4.0-alpha.2

The contracts, renderer SDK and shared-library shim advance together to
`0.4.0-alpha.2`. The tag `v0.4.0-alpha.2` identifies the source release.

Synchronous Vulkan COM submissions use the surface generation selected after
the final foreign callback through native preparation and acquisition. This
avoids a redundant surface capability query on each window frame. Direct
Rust frames still check the surface at finish to detect resizes made while
the frame is open. COM and IDL dependencies remain at `0.4.0-alpha.2`.

# 0.4.0-alpha.1

The contracts, renderer SDK and shared-library shim advance together to
`0.4.0-alpha.1`. The tag `v0.4.0-alpha.1` identifies the source release.

Renderer resource ownership is now explicit in `IRenderResourceGroup` and
`IRenderResourceGroupFactory::create_group`. These replace the render client
domain and factory. View coordinates now use `RenderViewRoot.local` and
`RenderViewInfo.root`.

## COM/IDL 0.4.0-alpha.2

The workspace uses the published `0.4.0-alpha.2` cohort. The portable ABI base
is now `neocogi-com`; Rust interface consumers and providers use
`neocogi-com-sdk`. Regenerated bindings use the new SDK path and expose
`Wrapper` types for Rust method access. Byte and string conversions use
`ComBytesExt` and `ComStringExt`.

Final applications initialize their linked host with `initialize_runtime()`.
Provider bootstrap receives a `RuntimeHandle` from that host. The native shim
exports `nc_get_plugin_descriptor_v3`. Provisional ABI v3 uses core generation
21, including distinct shared and boxed provider lifetime headers. Rebuild
the complete composition. IDL encoding v14 and NCB documents at wire version 1
retain their formats. Host snapshot/restore still requires an explicitly
registered or loaded `nc.serialization` provider.

## Input and clipboard

Text commits carry at most four MiB of UTF-8. The native host delivers each SDL2
text packet independently. Each window has a bounded input queue and reports an
ordered cancel after overflow so consumers can reset held input.

Retained clipboard capabilities release application windows independently.
X11 can service clipboard transfers independently of SDL event polling, and
Win32 receipts report native Unicode text transfer results before delivering
completion. SDL2 Wayland writes fail explicitly because the backend cannot
confirm publication.

## Rendering and tools

Shader writes preserve operand evaluation order across indexed stores.
Backends report frame retirement failures, and WebGL context loss retires
its device generation. The glTF examples validate finite camera and scene
samples and honor mirrored transforms and opaque double-sided materials.
Archive qualification builds independent COM callers from the extracted
packages, and the native profiler verifies the artifacts it measures.

# 0.3.0-alpha.2

The coordinated contracts, SDK and shared-library packages now target
`0.3.0-alpha.2` and pin COM, host, serialization and IDL to the published
`0.3.0-alpha.1` cohort. Core and macros resolve to that same COM release. The
independent package consumer and packaged setup examples use the same versions.
Upgrade all three Platform packages together and rebuild generated providers
and consumers; Rust type compatibility with the COM `0.2.0` cohort is not promised.

The COM host now acquires persistence codecs from its own `nc.serialization`
catalog provider. Applications that use host snapshot/restore must explicitly
register or load a serialization provider before persistence; the host no longer
supplies an implicit codec. ABI family 2, core generation 19, IDL encoding v14
and NCB wire v1 retain their existing authorities.

# 0.3.0-alpha.1

This alpha advances the coordinated contracts, SDK and shared-library packages
to `0.3.0-alpha.1`, using the released COM/IDL `0.2.0` toolchain. Upgrade all three
Platform packages together and regenerate providers and consumers. The minor
version marks incompatible contract identities, renderer feature selection and
compiler APIs since Platform `0.2.0`.

The release includes the builtin renderer-owned shader compiler, optional
Python-like frontend, unconditional audio/window hosting and default Glow
renderer described below. Tag `v0.3.0-alpha.1` identifies this source release;
crate publication is a separate step.

## COM/IDL 0.2.0

The workspace and independent package consumer pin COM, host, serialization and
IDL to the published `0.2.0` release. Core and macros use the same locked release;
unrelated dependencies retain their locked versions. This supersedes the
alpha.6 dependency pins below. Rebuild generated consumers and providers together
for the coordinated COM toolchain upgrade.

## COM/IDL 0.2.0-alpha.6

The workspace and independent package consumer moved COM, host, serialization
and IDL to `0.2.0-alpha.6`, superseding the alpha.4 dependency pins below. The
lockfile also updates COM core and macros to the same release; unrelated
dependencies retain their locked versions. Rebuild generated consumers and
providers together after this toolchain upgrade.

Wire-validation tests now borrow their initialized wire values for
`decode_inline`, matching the updated COM API while retaining malformed-tag
coverage for renderer and input contracts.

## Builtin audio/window hosting and default Glow

Audio and window hosting are unconditional SDK services; their feature flags are
removed. Glow is the default renderer, matching the shim and examples. Exactly
one renderer is required; Vulkan, WGPU and WebGL builds disable default features
first. The earlier empty-default and additive GPU-only SDK modes are superseded.
Contracts-only callers retain the separate implementation-free contracts crate.
Shader Python remains the only optional shader feature and stays default-off.

## Built-in compiler and renderer-selected writers

The compiler is always part of the SDK. Separate compiler and output Cargo flags
are removed; `shader-python` is the only shader feature and stays default-off.
Vulkan implies SPIR-V, WGPU implies WGSL and Glow/WebGL imply GLSL ES 3.00.
The virtual test renderer supplies WGSL; empty production defaults provide no
writer or native graphics dependencies. Tools, examples, CI and package consumers
select renderers and rebuild their compiler checks around those feature graphs.

## Packaged platform guides and screenshots

SDK and shim READMEs now contain static/dynamic COM setup, backend/frontend
selection, repository example commands, screenshots and the explicitly limited
Naga comparison. Both source archives include their local images, credits,
license notices and measurement report; archive checks require those assets.
The SDK owns canonical copies, also used by the root README.

The native glTF capture fixture writes PNGs directly from the real renderer.
Damaged Helmet uses a slightly elevated diagonal documentation camera while
interactive reset and regression cameras retain their behavior. The capture
command is documented in the native glTF guide.

## COM/IDL 0.2.0-alpha.4

The SDK, host and IDL compiler moved together to `0.2.0-alpha.4`, including
the independent package consumer. Authored schemas remove deprecated
`#[version(...)]` attributes. Compatibility uses contract-derived identities and
exact signatures; rebuild generated consumers and providers together.
The one platform shim exports the SDK loader's `nc_get_plugin_descriptor_v2`
discovery symbol; a regression checks that spelling against the SDK constant.

Generated data values use the new COM serializer/deserializer protocol. Focused
tests exercise renderer, input and audio values through NCB and JSON factories,
including malformed documents and retained source/field diagnostics. The explicit
codec dependency is test-only; platform libraries continue using the SDK facade.

## Optional Python-like shader frontend

`shader-python` now explicitly enables the Python-like parser. It is disabled by
default, including backend and test-support builds, and forwarded by the existing
platform shim. Disabled builds return a source-located diagnostic for Python input.
Examples default to S-expressions; the matching example flag selects Python-like
Triangle without linking an SDK into dynamic hosts. CI and package/browser tools
opt in explicitly for frontend coverage. Shader profiling accepts `--shader-python`.

## Python-like shader frontend

The built-in COM compiler accepts both S-expressions and an indentation-based,
Python-like shader syntax. Both retain original line/column errors and share the
typed validation, optimizations and WGSL/GLSL ES3/SPIR-V writers. No dependency or
Python runtime is added. Typed records, bindings, functions, fixed arrays, infix
operators, lexical assignments and loops lower to the existing IR. Parameter
writes copy values privately; augmented assignment evaluates target indices once.
Triangle now uses the Python-like source, and the native/WebGL corpus covers both
frontends' snapshot, bounds and control-flow behavior.

## Portable shader projection performance

WGSL, GLSL ES3 and SPIR-V now share bounded aggregate-helper expansion and direct
member/index path lowering. Uniform selection reads a leaf without copying the
palette; immutable SPIR-V values use SSA, while real mutable snapshots retain
their own storage. Bounds, captured indices, eager arguments and conditional
evaluation retain their semantics. Structural budgets and real native/WebGL
pixels exercise the same aggregate corpus, and the applications share one exact
production shader inventory with qualification tests.

`cargo xtask profile-shaders` validates that inventory, builds normal min-size
libraries, compares all three applications with a preserved reference and retains
raw samples, perf counters and optional Intel instruction/spill diagnostics.
On the qualified Intel Arc/Mesa system, Vulkan BrainStem improves from 14.8 to
83.3 FPS with zero shader spills; all backend comparisons pass. The complete
Vulkan library is 415,432 bytes. See the shader contract for conditions and all
backend measurements.

## Normal platform library packaging

The shim now exposes only its normal `nc_platform` cdylib. Backend features select
the implementation inside `libnc_platform.so` (target-specific suffix/prefix on
macOS/Windows). The backend-named library-example targets are removed; ordinary
`cargo build -p neocogi-platform-dylib` builds the deployable library. Dynamic
examples use `cargo xtask stage-platform` to stage that one output and identify
its backend through the descriptor.
Optional `--backend` verifies the compiled backend rather than choosing another
file. Package qualification builds and loads the shim as a consumer's registry-style
dependency outside the repository workspace on nightly and stable.

## S-expression shader COM plugin

The renderer's Naga frontend/writers are replaced by the platform crate's bounded
S-expression parser, typed IR, whole-module validation, and direct WGSL, ES300,
and SPIR-V writers. Shader compilation is built into each platform backend's
existing COM plugin and library. `ShaderCompilerFactory` is queried from its
platform root; no separate feature, plugin registration, or library is introduced.
The complete min-size Vulkan platform bundle targets less than 512 KiB with
rebuilt std and immediate-abort panics. All shader fixtures and examples use the
new frontend. The workspace follows `channel = "nightly"`.

# 0.2.0

This release promotes `0.2.0-alpha.2` to `0.2.0` with coordinated versions for
`neocogi-platform-contracts`, `neocogi-platform` and `neocogi-platform-dylib`.
There are no runtime, API or schema changes from alpha.2. Upgrade the package
set together; internal registry dependencies remain pinned to the exact release.
All NCIDL declarations remain version 1.

All three crates are published as `0.2.0` after all eight
[CI jobs](https://github.com/NeoCogi/neocogi-platform/actions/runs/42822747992)
passed for the tagged source. Tag `v0.2.0` identifies the published source
commit `55fbd04`. See the [release guide](RELEASING.md) for qualification
and publication order.

# 0.2.0-alpha.2

This tag advances the three coordinated package versions and includes the
post-alpha.1 CI repairs: the workflow's YAML process filter, macOS cleanup of
zombie-only process groups, GL completion ownership assertions before teardown
polling, and bounded observation of asynchronous HTTP listener shutdown.
All three crates are published as `0.2.0-alpha.2`. NCIDL declarations remain version 1;
the published renderer and audio runtime contracts are unchanged.
Tag `v0.2.0-alpha.2` identifies the published source commit `13f8fbd`.

# 0.2.0-alpha.1

This alpha replaces the former package set with three coordinated releases:
`neocogi-platform-contracts`, `neocogi-platform` and `neocogi-platform-dylib`.
The minor-version advance marks incompatible Rust API, generated contract and
namespace changes since `0.1.0-alpha.2`. Upgrade the package set together and
regenerate bindings; NCIDL declarations remain version 1 during alpha.

- Canonical schemas, generated bindings, shared values, limits and build support
  have one contracts owner. The implementation SDK and final library shims use
  those exact types. Dynamic callers no longer compile renderer/Naga code.
- Shader compilation belongs to the renderer and returns only its backend's
  selected shader artifact. Dynamic examples load one explicitly staged Platform
  at runtime and can verify its backend through the descriptor.
- PCM playback, microphone capture and capability queries support native SDL
  and browser Web Audio. Audio owns the sibling `neocogi.audio` namespace.
  Audio, input and rendering contracts use Rust enum payloads for typed values.
- GL uniform backing extents, mutable texture unpack state, final drawable-size
  admission, owned diagnostics, keypad shortcut aliases and browser process
  deadlines include focused regressions.
- Rust repository tools replace Python scripts. Numerical kernels use
  `rs-math3d` 0.21.0. Current contract docs own worked examples; upgrade steps
  and earlier designs are recorded below.

The [release guide](RELEASING.md) defines package inputs and qualification;
the [documentation index](../README.md) points to current contracts and usage.

# Alpha contract upgrade reference

The current release set is `neocogi-platform-contracts`, `neocogi-platform` and
`neocogi-platform-dylib`. The entries below record earlier layouts and APIs;
current behavior belongs to the linked contracts. All NCIDL declarations retain
version 1 during alpha, so rebuild generated wrappers and providers together.

- Replace former package names and aliases with the contracts crate for schemas,
  generated bindings, shared types, limits and validation; the SDK for renderer,
  compiler, audio and hosting implementations; and the shim for final platform
  libraries. Dynamic applications use contracts without an SDK dependency.
  Static applications enable their SDK backend and hosting features, initialize
  one COM host and register `platform::plugin_descriptor()`. See
  [component ownership](../architecture/COMPONENTS.md).
- Build scripts use the contracts crate's `build-support` feature and
  `build::{Module, sources, build}`. Select `Module::Renderer` for shader and GPU
  declarations; `Module::Shader` and the separate shader namespace are removed.
  Applications choose their own deployment tasks. Canonical schema bytes
  are reconstructed in each consumer's OUT_DIR. See
  [component ownership](../architecture/COMPONENTS.md) and
  [native staging](../contracts/NATIVE_LAYOUT.md).
- Build the shim's normal library before running dynamic applications, using
  the same profile and target. Dynamic examples need only `dynamic`; the library's
  feature selects the backend and optional `--backend` verifies its descriptor. The renderer owns compilation inside that platform library; remove
  external compiler registration and deployment. Current two-command invocations
  are in [native staging](../contracts/NATIVE_LAYOUT.md) and the
  [native examples](../../examples/native/README.md).
- Remove `ShaderCompileRequest.target`: output is fixed at compiler construction.
  Use `header()` for stage and target and `code() -> INcBytes` for the sole
  selected artifact. Read sizes and counts directly from each export.
  Rust snapshots use one `ShaderCode` enum;
  `PreparedShader::new` takes the expected target before entry bytes. Replace
  `GpuDevice::new(core, compiler)` with fallible `GpuDevice::new(core)`. Standalone
  CPU compilation uses `shader-compiler` plus selected output features; backends
  enable their own output. See [shader compilation](../contracts/SHADER_COMPILATION.md).
- Replace optional initial buffer data, update methods, separate `IGpuTexture`
  and copied per-draw uniforms with persistent `IGpuBuffer` resources. Choose
  static storage with exact initial bytes, or zero-initialized dynamic/streamed
  storage with `upload`/`read`; bind uniform ranges through
  `bind_uniform_buffer`. The [GPU contract](../contracts/GPU_RENDERING.md)
  contains the typed vertex example, transfer units and storage lifetimes.
- Audio moved from `neocogi.platform` to sibling `neocogi.audio`, authored under
  `schemas/neocogi/audio`. Use `neocogi_platform_contracts::audio` and
  `Module::Audio` for independent projections. Platform discovery imports those
  service types. See [PCM audio](../contracts/AUDIO.md).

For consumers already targeting this package set, the
[repository tools guide](../../xtask/README.md) describes temporary local-source
overlays and configuration inherited by child Cargo processes.

# Bounded owned diagnostic storage

Audio/render diagnostic normalization now bounds retained String capacity as
well as visible UTF-8 length. A shared private scalar-safe prefix helper releases
oversized input storage, including spare capacity behind short/empty messages.
Distinct status policies and per-operation ownership remain unchanged. Contract
and real COM request/report regressions cover storage, UTF-8 and retained exports.
The bound applies after normalization; input conversion may allocate first.

# Final drawable extent admission

Window submission now checks actual physical backing dimensions again after
foreign stream callbacks, alongside final group/target admission. Reentrant
browser CSS/DPR synchronization or native resizing cannot make an old-size frame
clear/draw a differently sized target. Failure is owned InvalidArg; unchanged
queries and the next correctly sized frame remain usable. Native/browser COM
acceptance covers growth/shrink, sentinel pixels, final-callback ordering and recovery.

# Owned browser process deadlines

The Rust browser runner now owns a Unix process group or Windows job, including
descendants that outlive their direct parent. Both output streams spool to owned
temporary files; one deadline covers execution and bounded output collection
without pipe-reader joins. Normal parent exit also triggers descendant cleanup
while preserving the parent's status. Real Rust subprocess regressions cover
timeout, early parent exit, live descendant cleanup and large diagnostics.

# Persistent texture upload state

Dynamic and streamed GL/WebGL texture refreshes now use the same complete unpack
initializer as first realization. Valid application PBO, stride, skip and browser
conversion state cannot reinterpret tightly packed CPU RGBA bytes. Native and
browser acceptance exercise repeated completed uploads, exact pixels and reuse
of the existing one/three native slot names under contaminated application state.

# Private native uniform extents

GL/WebGL now preserve the distinction between exact logical WGSL uniform bytes
and std140's private final block rounding. Persistent uniform buffers initialize
their bounded native tail once, refresh logical bytes in place and bind the
required native extent. Public reflection, descriptors, range checks, CPU reads
and quota semantics remain exact. Shared native/browser acceptance exercises
small scalar blocks, all creation policies and offset-at-capacity ranges through
the actual compiler and generated COM recording path.

# Rust enum payloads in platform and renderer contracts

Keyboard keys carry their character/function payload directly. Presses own their
repeat flag; releases have none. Surface descriptors select a framebuffer view
without a size or an image with its own dimensions. SDL, DOM input, native
examples and surface acceptance use these Rust enums. Invalid payload values
still reject before delivery/publication, while unknown raw tags reject at the
generated boundary. Shader bindings carry byte lengths only for uniform blocks.
Blend state carries equations only when enabled, and min/max equations carry no
scaling factors. All three native adapters and WebGL consume the same typed
descriptors. Alpha declarations retain version 1; callers and providers must
rebuild together.

# Typed platform audio

The platform now exposes PCM playback, microphone capture and capability queries
on SDL and browser Web Audio. Audio-only Rust consumers enable `audio` without
graphics/Naga. Concrete `PcmType` variants carry widths and fixed scales; support,
enumeration and directional queue snapshots use typed enums. The ten canonical
schemas remain in the contracts crate and alpha versions remain 1. Browser
completion is explicit; cancellation/final release stops late microphone tracks.
See the audio contract for ownership, bounds and qualification.

# Rust repository tools

The unpublished `xtask` member replaces the Python scripts with
`cargo xtask` commands for sample downloads, release archive qualification,
browser execution, LLDB source-map generation and local-source overlays. Their
regressions now run under `cargo test -p xtask`. CI, application
diagnostics and documentation use these Rust commands. HTTPS, gzip/tar, hashing,
manifest/HTML parsing and loopback serving run in Rust; the browser workflow keeps
its explicit Chrome/Chromium and matching wasm-bindgen prerequisites. Native
build/run commands and the three-crate release set remain unchanged. Debuggers
source generated native LLDB commands instead of importing a Python hook.

# Contracts package naming

`neocogi-platform-contracts` replaces `neocogi-platform-schema` in
`crates/platform-contracts`. The name covers its authored schemas, generated Rust
bindings, shared types, limits and validation as well as build support. Rust
imports and generated external paths use `neocogi_platform_contracts`; the SDK
continues to expose the same shared contract types. This is a package rename:
NCIDL namespaces, interface identities and alpha version 1 declarations remain
unchanged. Older entries retain their historical package names.

# Runtime backend selection for dynamic examples

The single-library workflow in Unreleased supersedes the multiple deployed
variants described here.

Native dynamic examples now compile with only --features dynamic. The application
loads the sole deployed platform library or accepts --backend glow/vulkan/wgpu
when several are present. Build scripts stage all known prebuilt platform variants;
changing a runtime choice does not rebuild the example. Static assemblies retain
one backend Cargo feature. Schema APIs, version 1 contracts and renderer-owned
shader formats are unchanged. This supersedes dynamic backend features below.

# Dedicated schema and contract package

`neocogi-platform-schema` now owns the nine authored schemas, generated Rust
contracts and backend-neutral Rust/build helpers. The implementation SDK depends
on this crate and exposes its exact render types. Dynamic applications and build
scripts depend only on the schema crate; the private source-include workaround
is removed. The release set is three packages: schema/contracts, SDK, and final
platform shims. This supersedes the two-package layout described below. Alpha
schema versions stay 1.

# One backend shader export

Compiler results now expose only `code() -> INcBytes`, tagged by `ShaderTarget`.
Text targets use UTF-8 and SPIR-V uses little-endian words. The former three code
getters are removed; bounded import still authenticates the backend format and
owns one decoded Rust `ShaderCode`. Versions remain 1 during alpha. Dynamic
example build graphs also exclude host-side renderer/compiler features through
the dedicated schema crate, without a provider build edge.

# Renderer-owned shader compilation

Shader declarations now belong to `neocogi.renderer` and `render::abi`, with Rust
snapshots and readers in `render::shader`. The renderer owns its compiler as
`render::compiler`; there is no
external compiler plugin or shared library. Each device binds compilation to its
backend format once. Requests contain stage and output limit only; results retain
the target so backends reject incompatible artifacts. Native deployments ship one
backend-specific platform library. All NCIDL versions remain 1 during alpha;
consumers and providers rebuild together when contracts change. This supersedes
the external compiler and request-target arrangements described in older entries.

# Native builds with ordinary Cargo

The library-example packaging described here is superseded by the normal
`nc_platform` library target in Unreleased above.

Dynamic examples used two standard Cargo commands: build the shim package's
backend-named library examples, then build/run the application with the same
backend/profile/target. The application's Rust build script stages the exact
prebuilt pair and tracks inputs and deployed outputs for rebuilds. The Python
plugin builder is removed. Missing libraries return a profile-specific Cargo
preparation command before model import or HDR processing. See NATIVE_LAYOUT.md
and the native example README for the current invocation.

# Backend-specific shader artifacts

The shader request now selects WGSL, SPIR-V or GLSL ES300, and success owns only
that representation. Device families choose their immutable format; importers
check target agreement and charge entry plus selected code bytes. The prior
three-output shader request/report ABI is superseded without compatibility
aliases. Rebuild SDK callers and both providers together. Optional compiler output
features enable only required Naga writers; GL keeps its guarded SPIR-V roundtrip
as temporary scratch. Compiler and platform deployment filenames both identify
the selected backend. Current contracts are in SHADER_COMPILATION.md and
GPU_RENDERING.md; older entries below describe earlier behavior.

# Two-package SDK consolidation

The current pre-release layout supersedes the eleven-package release set with
`neocogi-platform` and `neocogi-platform-dylib`. Implementations, shared contracts,
schema generation and stable build-script staging are SDK modules. The final
shim package supplies platform and independent compiler discovery roots, with
backend-suffixed deployed platform filenames. Examples and fixtures remain
unpublished. Older entries below describe the historical architecture and retain
their former names for context; current contracts are in COMPONENTS.md,
NATIVE_LAYOUT.md and RELEASING.md.

# Dependency compatibility and revision history

NeoCogi UI depends on compatible NeoCogi Platform packages. The repositories can
evolve independently; a Platform revision does not require a corresponding UI
commit. Manifests and lockfiles select reproducible dependencies, and integration
tests qualify supported combinations.

Consumer manifests and lockfiles select their Platform dependencies independently
of repository commit pairing. Upgrade related Platform packages together and
resolve shared Rust contract types from one Cargo source. See
[component ownership](../architecture/COMPONENTS.md) for current package roles.
The Platform manifests pin the published COM, host and IDL packages to `0.1.0`;
these dependency choices do not require synchronizing repository commits.

Static consumers must resolve compatible shared Rust types. Dynamically loaded
plugins must satisfy the COM SDK's interface, ABI and threading checks as well as
the behavior required by their consumers. Matching package names, version labels
or interface IDs alone do not establish compatibility. Qualify upgrades through
the affected static, shared-library and browser integration paths.

## Historical lookup

Historical commit trailers record `NeoCogi-Revision-ID` and the companion
repository. UI trailers also identify the Platform commit used at the time.
Where available, reciprocal links in `refs/notes/neocogi-companions` identify
historical combinations. These notes are optional lookup metadata, not Cargo
build inputs or a requirement for new commits.

```sh
git fetch origin refs/notes/neocogi-companions:refs/notes/neocogi-companions
git log --show-notes=neocogi-companions
```

To reproduce an old build, use that revision's manifests, lockfile and toolchain;
the historical links can help locate the repositories used. Current source
manifests and lockfiles remain authoritative for normal Cargo builds.
The [COM SDK](https://github.com/NeoCogi/neocogi-com) owns COM/IDL documentation.
