# NeoCogi Platform

A Rust workspace for native/browser platform services, portable GPU resources,
scoped graphics commands, shader compilation and backend execution. Public APIs
use typed COM interfaces. PCM playback, microphone capture and capability queries
use native SDL or browser Web Audio. Applications can use graphics directly or combine it
with [NeoCogi UI](https://github.com/NeoCogi/neocogi-ui).

## Workspace

| Package | Responsibility |
| --- | --- |
| `crates/platform-contracts` (`neocogi-platform-contracts`) | Schemas, generated bindings, shared types, limits, validation and build support |
| `crates/platform` (`neocogi-platform`) | GPU recording/backends, renderer-owned compiler, builtin audio and window hosting |
| `crates/platform-dylib` (`neocogi-platform-dylib`) | Thin platform shared-library entrypoints including the renderer compiler |
| `examples/native`, `tests/*` | Unpublished application and acceptance consumers |
| `xtask` | Unpublished Rust development and qualification tools, run with `cargo xtask` |

Platform and graphics implementations share native lifetime ownership. Native
windows, SDL/DOM objects and API handles remain private; callers receive typed
capabilities. The renderer accepts sealed generic commands and has no widget,
theme, camera, material or mesh model.

## Build and run

The checked-in toolchain selects the required nightly, standard-library sources
and WebAssembly target. Native builds require SDL2 development libraries; Vulkan
also needs the Vulkan loader. On Debian/Ubuntu these are `libsdl2-dev` and
`libvulkan-dev`. A native display or an appropriate software driver is needed
for execution.

Fetch dependencies first: some tests inspect every backend and the browser target
without network access, even when those dependencies are not used by the current build.

```sh
cargo fetch --locked
cargo check --locked --workspace --all-targets
cargo test --locked -p neocogi-platform-contracts --features build-support
cargo test --locked -p neocogi-platform --features test-support
cargo run --locked -p neocogi-platform-examples --bin triangle -- 3
```

For headless native GL qualification:

```sh
SDL_VIDEODRIVER=offscreen cargo run --locked -p neocogi-platform-examples --bin triangle -- 3
SDL_VIDEODRIVER=offscreen cargo test --locked -p neocogi-platform --features test-support --lib -- --include-ignored --test-threads=1
```

The SDK includes audio, window hosting and shader compilation, with **Glow as the
default renderer**. Select Vulkan or WGPU with `--no-default-features --features
vulkan` or `wgpu`; exactly one renderer is required. Browser hosting uses
`--no-default-features --features webgl` and `wasm32-unknown-unknown`.
Build scripts and contracts-only callers use `neocogi-platform-contracts`, which
has no SDK/native implementation dependency. Enable its `build-support` feature
for generation in build scripts. Each application owns its file deployment.
The built-in COM compiler accepts S-expressions and, with the optional
`shader-python` feature, Python-like shader programs,
lowers both into a typed arena-backed AST and sends the selected program to
the backend's CPU writer.
The platform root exposes `ShaderCompilerFactory` through QueryInterface.
Shader output is fixed by each renderer: WGPU uses WGSL, Vulkan uses SPIR-V and
GLES3/WebGL uses ES300. The compiler is built in; renderer features select the
available writers. `shader-python` is the only shader Cargo feature.

[Linked hosts](docs/contracts/RENDER_SURFACES.md#linked-host-attachment)
can supply a dedicated EGL/GLES3 binding, native display and window pair,
or WebGL2 canvas. The [native deployment guide](docs/contracts/NATIVE_LAYOUT.md)
covers the glibc 2.36 requirement for the workspace's Linux x86-64 GNU
`min-size` platform library.

Both native modes link the COM host (`neocogi-com-host`) as an `rlib`.
The executable owns one runtime. The SDK supplies the Rust ABI bindings
and ownership types.

| Example features | Platform, renderer, shader compiler and audio | NCB and JSON codecs | Scene import and animation in the viewers |
| --- | --- | --- | --- |
| `static,glow` (default), `static,vulkan` or `static,wgpu` | Linked into the executable | `nc_serialization` for NCB scenes | `nc_gltf` or `nc_scene_ncb` |
| `dynamic` | Loaded from `nc_platform` | Loaded from `nc_serialization` | `nc_gltf` or `nc_scene_ncb` |

Use `cargo xtask build --backend glow` for the native applications. Add
`--dynamic` to deploy a shared Platform or choose `--backend vulkan` or
`--backend wgpu`. Repeat this task whenever inputs change, even if the
compilation is cached. Plain Cargo compilation does not refresh a deployment.
The optional application argument `--backend vulkan` checks the selected library.

Each build includes the [interactive Render Gallery](examples/gallery/README.md).
Run `target/debug/gallery --scene meadow` to compare transparency techniques
on a 3D hillside. Press **S** for matrix palette skinning on a swimming
koi or **A** for ambient occlusion under a pair of arches. **Enter**
switches between the shaded model and the technique’s inspection view.

The native glTF examples include a textured DamagedHelmet and animated GPU-skinned
BrainStem, both with arcball rotation, pan and zoom.
Both use Cannon Exterior HDR lighting, filtered reflections and a skybox.

| Damaged Helmet | BrainStem |
| :---: | :---: |
| <img src="crates/platform/docs/images/damaged-helmet.png" alt="Damaged Helmet viewed diagonally from slightly above, with textured metallic materials and the Cannon Exterior skybox" width="440"> | <img src="crates/platform/docs/images/brainstem.png" alt="BrainStem rendered with GPU skinning and the Cannon Exterior skybox" width="440"> |

Captured from the examples using the Glow backend. Damaged Helmet is by
theblueturtle_ and ctxwing ([license](examples/native/gltf/DamagedHelmet-LICENSE.md));
BrainStem is by Keith Hunter, © Smith Micro Software, Inc.
([license](examples/native/gltf/BrainStem-LICENSE.md)). The Cannon Exterior environment
is by Greg Zaal ([CC0](examples/native/gltf/Cannon_Exterior-LICENSE.md)).

```sh
cargo xtask fetch-gltf-examples
cargo xtask build --backend glow
target/debug/gltf_damaged_helmet
target/debug/gltf_brainstem
```

Run these two commands separately for BrainStem with a linked COM host
and dynamically loaded serialization, Glow Platform, glTF and viewer plugins.

~~~sh
cargo xtask build --dynamic --backend glow
target/debug/gltf_brainstem
~~~

The task stages five libraries under `target/debug/lib/` on Linux.
Repeat the build task to restore missing files. Use `cargo xtask stage-platform --backend vulkan` to switch only Platform.
The host loads one scene provider and passes the scene to [the viewer plugin](examples/viewer/).
All crates under `examples/` are unpublished. See [native assembly and relocation](examples/native/README.md).

To run the same viewer with a converted scene, run the headless converter once
and add `--ncb`. The converter embeds the original JPEG or PNG bytes.

~~~sh
cargo xtask build --backend glow
target/debug/gltf_to_ncb examples/native/gltf/assets/BrainStem.glb
cargo xtask build --backend glow
target/debug/gltf_brainstem --ncb
~~~

Left-drag rotates, right/middle-drag pans, and the wheel zooms. Press R to reset,
Space to pause animation, B to toggle the skybox, or Escape to close. See the [example guide](examples/native/gltf/README.md)
for backend selection, bounded headless runs, supported glTF features and asset licenses.

Platform `0.5.0-alpha.1` pins the COM base, SDK, host, serialization and IDL
compiler to `0.5.0-alpha.1` (ABI v4). Regenerate bindings and rebuild the
host, providers and consumers together. Native plugins export
`nc_get_plugin_descriptor`. Shared dependencies
participate in one application Cargo graph.
Independent builds can reuse compatible artifacts through `CARGO_TARGET_DIR`.

See [documentation](docs/README.md), [component ownership](docs/architecture/COMPONENTS.md),
[audio contracts](docs/contracts/AUDIO.md),
[GPU contracts](docs/contracts/GPU_RENDERING.md), [shader compilation](docs/contracts/SHADER_COMPILATION.md),
and [dependency compatibility and revision history](docs/project/HISTORY.md).

See [release preparation](docs/project/RELEASING.md) for the package set,
self-contained build inputs and verification.

Asset downloads, package qualification, browser tests and local debugging helpers
are Rust commands. See [repository tools](xtask/README.md); no Python interpreter
is required.

## Shader execution comparison: limited sample

This fixed snapshot covers only the handful of shaders used by this repository's
Triangle, Damaged Helmet and BrainStem examples. It is a small, non-exhaustive
sample; results apply to these workloads and this hardware, without establishing
general shader-compiler performance.

Measured on 2026-11-12: Intel Arc Meteor Lake, Mesa 26.0.8, Linux 7.0.0-42,
rustc 1.102.0-nightly (`3ef0c22cd`). Both revisions used `min-size`, rebuilt std
and immediate-abort panics. The Naga 30.0.1 implementation is revision `1a27094`;
our optimized S-expression compiler is revision `488291b`. These are historical
measurements of those revisions.

| Backend / output | Example | Naga FPS | Our compiler FPS | FPS change |
| --- | --- | ---: | ---: | ---: |
| Vulkan / SPIR-V | Triangle | 949.4 | 942.4 | -0.7% |
| Vulkan / SPIR-V | Damaged Helmet | 77.8 | 77.9 | ≈0.0% |
| Vulkan / SPIR-V | BrainStem | 82.4 | 83.0 | +0.7% |
| GLES3 / GLSL ES3 | Triangle | 2,830.3 | 2,817.2 | -0.5% |
| GLES3 / GLSL ES3 | Damaged Helmet | 76.1 | 77.7 | +2.1% |
| GLES3 / GLSL ES3 | BrainStem | 74.6 | 75.1 | +0.7% |
| WGPU / WGSL | Triangle | 789.8 | 750.8 | -4.9% |
| WGPU / WGSL | Damaged Helmet | 76.1 | 75.1 | -1.4% |
| WGPU / WGSL | BrainStem | 67.9 | 67.7 | -0.3% |

FPS is 300 divided by the median elapsed time of three alternating runs per
implementation, following 60-frame warmups. Changes are relative to Naga and use
unrounded values. Timing covers the entire application process, including
startup, presentation and teardown, rather than compilation
throughput or isolated GPU time. glTF animation time was fixed at 1, HDR data was
cached, and builds ran separately from measurements. Both implementations used
SDL offscreen rendering for GLES3 and X11 windows for Vulkan/WGPU; compare within
each backend. Short Triangle runs and presentation pacing limit sensitivity to
small differences. WGPU still uses Naga internally for native translation.

[Saved measurements, individual samples and artifact hashes](crates/platform/docs/benchmarks/shader-examples-2026-11-12.json).
See [shader qualification](docs/contracts/SHADER_COMPILATION.md#performance-qualification)
and [the profiling tool](xtask/README.md) for the current measurement workflow.
