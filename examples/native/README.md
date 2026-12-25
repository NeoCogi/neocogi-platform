# Native example assembly

The native applications are triangle, gltf_damaged_helmet and gltf_brainstem.
After parsing the command line, each launch uses one linked COM runtime and
one trusted `lib/` directory beside the executable. Dynamic applications check
both Platform and serialization before loading either library. They register
serialization and check its root signature once before acquiring Platform.
Static applications check the compiled backend first and need serialization
only for NCB playback. The viewers then load `nc_viewer` and the chosen scene
importer. Triangle loads neither. All three retain one Platform root.

Use `gltf_to_ncb INPUT.glb [OUTPUT.ncb]` to prepare a binary scene without a
window. The tool requires only the serializer and glTF plugin. Pass `--ncb`
to either example to use its converted asset, or `--asset PATH.ncb` to select
an explicit document. See the [conversion guide](gltf/README.md#converting-and-loading-ncb-scenes).

All examples use S-expressions by default. Opt into `shader-python` to select the
SDK's [Python-like Triangle shader](../../crates/platform/examples/triangle.pysh);
static builds also enable that frontend in their linked provider. The glTF mesh
and skybox retain their S-expression sources. Both frontends use the same COM
compiler and backend writers. See the [shader language contract](../../docs/contracts/SHADER_COMPILATION.md).

```sh
cargo run -p neocogi-platform-examples --bin triangle --features shader-python -- 3
```

For dynamic Python-like Triangle, enable the feature on both the library and the
application's source selection. The shader compiler stays in the Platform library.

```sh
cargo tools stage-platform --profile min-size --backend vulkan --shader-python
cargo run --profile min-size -p neocogi-platform-examples --bin triangle --no-default-features --features dynamic,shader-python -- --backend vulkan 3
```

Default features select static registration and Glow:

~~~sh
cargo tools fetch-gltf-examples
cargo run --locked -p neocogi-platform-examples --bin triangle -- 3
cargo run --locked -p neocogi-platform-examples --bin gltf_damaged_helmet
cargo run --locked -p neocogi-platform-examples --bin gltf_brainstem
~~~

Static builds select one assembly and backend feature. Dynamic examples need only
`--features dynamic`; the library's build selects its backend. To load shared objects:

~~~sh
cargo tools stage-platform --backend glow
cargo run --locked -p neocogi-platform-examples --bin triangle --no-default-features --features dynamic -- 3
cargo tools stage-platform --backend vulkan
cargo run --locked -p neocogi-platform-examples --bin gltf_damaged_helmet --no-default-features --features dynamic -- --backend vulkan --frames 3
cargo tools stage-platform --backend wgpu
cargo run --locked -p neocogi-platform-examples --bin gltf_brainstem --no-default-features --features dynamic -- --backend wgpu --frames 3 --time 1
~~~

For a min-size dynamic build, prepare the same profile before running:

~~~sh
cargo tools stage-platform --profile min-size --backend vulkan
cargo run --profile min-size -p neocogi-platform-examples --bin gltf_brainstem --no-default-features --features dynamic
~~~

Both commands must use the same profile and target. The first builds and
stages `nc_platform` under `lib/` beside the application. The second builds
and stages the serializer, both scene providers and `nc_viewer` there.
The `min-size` profile applies `opt-level = "z"`, fat LTO and immediate abort
to the viewer and its plugin artifacts. Cross-builds require the target linker
for these cdylibs, even during `cargo check`. See
[cross-build staging](../../docs/contracts/NATIVE_LAYOUT.md#cross-builds).

Optional `-- --backend vulkan` verifies the Platform descriptor. Use one
`--backend NAME` pair anywhere between complete options, including before
or after Triangle's positional frame count. Each value must immediately
follow its own flag. The deployment probe accepts the same placement
around `--audio` or `--serialization`. Help validates all arguments and skips
provider startup. For Triangle and the probe, combine `--help` only with
an optional backend pair. To change
backends or restore a deleted Platform, repeat `cargo tools stage-platform`
with the desired backend and profile. Raw library builds leave the deployment
unchanged. A plain application build never installs a Platform library.

Both [glTF viewers](gltf/README.md) accept `--no-frame-cap` to skip their 8 ms
delay between completed frames. Triangle has no such delay.

For repeatable shader performance checks, use `cargo tools profile-shaders
--backend vulkan --output /tmp/shaders-current` after fetching the assets. It
validates the exact Triangle, mesh and skybox sources for all three shader outputs,
then measures the three min-size applications. See [the tools guide](../../scripts/README.md)
for reference comparisons, Linux perf counters and Intel instruction/spill gates.

Startup checks each required library and reports its path and preparation
instructions when a file is missing. These checks run before
model import and HDR lighting preparation. It never starts Cargo from a build script
or application. Existing library validation still follows the SDK loader policy.

Use static,vulkan or static,wgpu for linked alternatives. Backend Cargo features
are only valid for static assembly. Dynamic loading occurs once during startup;
each acquired renderer/device retains its immutable backend and shader format.
SDL offscreen works for Glow. Vulkan/WGPU require a native display/adapter.

Triangle keeps the shared window for input and the exclusive device for all
rendering. Its 320×240 size is an initial window request. Each frame calls
`device.synchronize_size()` and uses the physical pixel size for both recording bounds and
submission, including when scaling or resize changes that size. Zero dimensions
suspend without consuming the requested frame count. Triangle polls before
every size query, including during suspension or retry. After 256 polls it
may yield to drawing and resume draining in order on the next iteration.
A close ends the run successfully and prints the actual completed count.
The optional positional count defaults to three and accepts zero. Shader
qualification checks for the full requested count and rejects a short run.
The executable and the linked and dynamic tests share this loop.

## Ownership and deployment

Static assembly registers the platform descriptor and acquires its typed root
through the SDK. That same root exposes `ShaderCompilerFactory` through
QueryInterface; the renderer owns its built-in fixed-format compiler.
Dynamic assembly loads the `nc.serialization` plugin, checks its typed
`ISerializationPluginAbi` factory and then acquires the selected Platform root.
The serializer provides both NCB and JSON. Only the final shared libraries export
discovery. `cargo tree` includes artifact dependencies even when they provide
only a shared library. The viewers link the [scene contracts](../scene-contracts/)
and acquire `ISceneLoader` from either `nc_gltf` or `nc_scene_ncb`.
Both loaders use the same CPU scene model and animation logic. Static
Platform also loads `nc_serialization` when the NCB loader is selected.
The host passes a borrowed scene to the [viewer service](../viewer/contracts/).
The viewer plugin owns all presentation code and the rendering loop.

Both modes link `neocogi-com-host` as an `rlib`. The executable initializes
one runtime and supplies its service tables to the plugins. Both sides use
`neocogi-com-sdk` for ABI calls and ownership. The dynamic loader and build
scripts use `neocogi-platform-contracts` for schema types and staging.
Renderer and compiler implementations stay in the selected Platform library.

Platform roots also expose typed PCM capabilities and playback/capture opening.
Audio lives in the same selected platform library and can be used without creating
a window. See [audio contracts](../../docs/contracts/AUDIO.md).

The host keeps loaded plugin code and metadata mapped for the life of the
process. Missing libraries stop startup before model import or HDR preparation.

To relocate a deployment, copy the executable, `lib/` and `assets/gltf/` from
the same Cargo profile into a fresh application directory. Both directories
are resolved relative to the executable, independently of the current directory.

| Target | Serialization | Dynamic Platform | glTF | NCB | Viewer |
| --- | --- | --- | --- | --- | --- |
| Linux | `libnc_serialization.so` | `libnc_platform.so` | `libnc_gltf.so` | `libnc_scene_ncb.so` | `libnc_viewer.so` |
| macOS | `libnc_serialization.dylib` | `libnc_platform.dylib` | `libnc_gltf.dylib` | `libnc_scene_ncb.dylib` | `libnc_viewer.dylib` |
| Windows | `nc_serialization.dll` | `nc_platform.dll` | `nc_gltf.dll` | `nc_scene_ncb.dll` | `nc_viewer.dll` |

The explicit asset download remains separate from compilation. With the pinned
artwork or a converted model present, Cargo stages the available sample assets
and license notices in individual slots. Converted scenes can be deployed
without their original files. Ordinary builds without artwork still compile. Viewers
then diagnose missing runtime assets. The sibling source-keyed IBL cache is runtime
data and is not a build-owned slot, so rebuilding does not prune it. No downloads
or lighting bake occur in build scripts.

See [glTF controls, rendering and asset terms](gltf/README.md) and
[native staging contracts](../../docs/contracts/NATIVE_LAYOUT.md).

## Verification

~~~sh
cargo test --locked -p neocogi-platform-examples
cargo test --locked -p neocogi-platform-examples --test triangle -- --include-ignored --test-threads=1
cargo test --locked -p neocogi-platform-examples --no-default-features --features dynamic --test triangle -- --include-ignored --test-threads=1
cargo test --locked -p neocogi-platform-examples --no-default-features --features dynamic --test graphs --test deployment
SDL_VIDEODRIVER=offscreen cargo test --locked -p neocogi-platform-examples --test gltf_viewer --features test-support -- --include-ignored --test-threads=1
SDL_VIDEODRIVER=offscreen cargo test --locked -p neocogi-platform-examples --no-default-features --features dynamic --test deployment -- --include-ignored --test-threads=1
~~~

For Vulkan/WGPU acceptance, build that library and set NEOCOGI_TEST_BACKEND=vulkan
or wgpu while running the same dynamic-only tests with a native display.
NEOCOGI_TEST_BACKEND states the expected build-selected backend for acceptance.
Ordinary deployment tests copy and rename actual executables/libraries, remove
Cargo loader paths, and acquire through COM without a GPU. Isolated children
exercise missing platform libraries and prove activation needs no compiler plugin.
Opt-in deployment acceptance renders all three real examples after relocation.
Static GL pixel acceptance retains animation, arcball, material/HDR and skybox
checks. Dependency regressions use the selected Cargo tree and verify that dynamic
applications enable no SDL, graphics-loader or compiler implementation dependency.
The descriptor acceptance test identifies the deployed backend automatically and
rejects mismatched explicit requests before model/HDR work.
The triangle regression renders a real framebuffer whose extent differs from its
initial request, checks recorded bounds and successful submissions, counts size
queries, and tests a suspended iteration. It does not require a particular monitor's
HiDPI setting; use a working native display/adapter or SDL offscreen with Glow.
