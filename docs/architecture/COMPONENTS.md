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

The assembly namespace isolates changes to bootstrap interfaces. Window
creation now transfers a device, so callers and providers must use the
same Platform signature. Backend code can import its own contracts
without importing window events or audio. The Rust
`render::shader::ast` reader validates the frozen tables before emission.

`neocogi-platform` re-exports the canonical types. Its
[compiler](../../crates/platform/src/render/compiler) parses both source
languages, resolves and optimizes a typed arena-backed AST, selects the entry
point and computes reflection. The [backends](../../crates/platform/src/gpu/backends)
own CPU emission. Glow and WebGL share GLSL ES 3.00. Vulkan owns SPIR-V and
WGPU owns WGSL. The [device](../../crates/platform/src/gpu/endpoint) owns one
native driver and its identity. It keeps CPU recording in `RenderState` and
typed resource tables in `ResourceManager`. Applications receive the device
and a separate input window. The platform's
[window adapters](../../crates/platform/src/platform/window) supply physical
drawables. Only trusted adapters transport native handle pairs or GLES
entry points. See [drawing targets and embedding](../contracts/RENDER_SURFACES.md).
Public texture and sealed block handles keep a registration alive. The device
owns the corresponding native images and command payloads. Submitted work can
retain snapshots through retirement. A handle alone can never extend native
execution beyond device teardown. Texture size and identity remain readable.
This also applies to graphics-only attachments.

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
