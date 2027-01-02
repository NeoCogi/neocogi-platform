# NeoCogi Platform renderer SDK

Typed COM interfaces for GPU resources, graphics recording, shader compilation,
PCM playback/capture and SDL/browser hosting. Link this crate for a static
implementation. Dynamic applications use `neocogi-platform-contracts` and load
`neocogi-platform-dylib` instead.

## Rendered examples

| Damaged Helmet | BrainStem |
| :---: | :---: |
| <img src="docs/images/damaged-helmet.png" alt="Damaged Helmet seen diagonally from slightly above, with metallic materials and HDR lighting" width="440"> | <img src="docs/images/brainstem.png" alt="BrainStem rendered with GPU skinning and the Cannon Exterior skybox" width="440"> |

Captured from the actual Glow renderer. Damaged Helmet uses a slightly elevated
diagonal camera; BrainStem shows the animated model at its initial pose. Both use
Cannon Exterior HDR lighting, filtered reflections and a skybox.

Damaged Helmet: theblueturtle_ and ctxwing ([license](docs/licenses/DamagedHelmet-LICENSE.md)).
BrainStem: Keith Hunter, © Smith Micro Software, Inc.
([license](docs/licenses/BrainStem-LICENSE.md), [Poser EULA](docs/licenses/LicenseRef-Poser-EULA.txt)).
Cannon Exterior: Greg Zaal ([CC0](docs/licenses/Cannon_Exterior-LICENSE.md)).
Images, credits and license notices are included in this crate archive.

## Static Rust integration

Audio, window hosting and shader compilation are built in. **Glow is the default
renderer**. For the `0.5.0-alpha.1` release from crates.io, add these dependencies
to the application once the packages are indexed.

<!-- example: sdk-default-registry -->
```toml
[dependencies]
neocogi-platform = "=0.5.0-alpha.1"
neocogi-com-sdk = { version = "=0.5.0-alpha.1", default-features = false, features = ["std", "runtime"] }
neocogi-com-host = { version = "=0.5.0-alpha.1", default-features = false }
```

For a local Platform checkout, use this block and adjust the path as needed.

<!-- example: sdk-default-checkout -->
```toml
[dependencies]
neocogi-platform = { path = "../neocogi-platform/crates/platform", version = "=0.5.0-alpha.1" }
neocogi-com-sdk = { version = "=0.5.0-alpha.1", default-features = false, features = ["std", "runtime"] }
neocogi-com-host = { version = "=0.5.0-alpha.1", default-features = false }
```

The application owns one COM host, registers the linked platform descriptor, and
acquires its typed root. This complete example compiles a vertex shader through
the built-in COM service without opening a window:

```rust
use neocogi_com_sdk::{ComBytesExt, ComArc, NcCopyFromBufferOffset};
use neocogi_platform::render::{
    abi::{GpuShaderStage, ShaderCompileRequest, ShaderCompilerFactoryAbi, ShaderTarget},
    platform::PlatformAbi,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = neocogi_com_host::initialize_runtime();
    let descriptor = neocogi_platform::platform::plugin_descriptor();
    // SAFETY: The complete descriptor and implementation stay linked for process lifetime.
    let plugin = unsafe { runtime.register_plugin_descriptor(descriptor) }?;
    let platform: ComArc<PlatformAbi> = plugin.acquire_root()?;
    let factory = platform.query::<ShaderCompilerFactoryAbi>()?;
    let compiler = factory.create(ShaderTarget::GlslEs300).into_result()?;
    let source = b"(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0))))";
    let result = compiler.compile(
        ShaderCompileRequest {
            stage: GpuShaderStage::Vertex,
            max_output_bytes: 4 * 1024 * 1024,
        },
        NcCopyFromBufferOffset::new(0, source),
        NcCopyFromBufferOffset::new(0, b"vs"),
    )?;
    println!("Compiled {} GLSL ES3 bytes", result.code().into_result()?.to_vec()?.len());
    Ok(())
}
```

For Vulkan or WGPU, replace the SDK dependency with an explicit renderer
selection. For example, use this Vulkan dependency from crates.io.

<!-- example: sdk-vulkan-registry -->
```toml
[dependencies]
neocogi-platform = { version = "=0.5.0-alpha.1", default-features = false, features = ["vulkan"] }
```

The corresponding local dependency keeps the checkout path.

<!-- example: sdk-vulkan-checkout -->
```toml
[dependencies]
neocogi-platform = { path = "../neocogi-platform/crates/platform", version = "=0.5.0-alpha.1", default-features = false, features = ["vulkan"] }
```

Use `ShaderTarget::SpirV` for Vulkan. For WGPU, replace `"vulkan"` with
`"wgpu"` and use `ShaderTarget::Wgsl`.
For drawing, `Platform::create_window` returns one exclusive window. Poll
for input and borrow `host()`, `encoder()` and `device()` in turn for setup,
recording and submission. The device closes with the window. The repository examples below provide
complete input/render loops. Native handles remain inside the provider.
Use one Platform root for concurrent SDL windows. Closing its last window
or dropping its last untaken success releases the SDL input pump. An idle
root and retained clipboard can coexist with the next input owner.

## Releasing GPU resources

The application controls handle lifetime on the device's owner thread.
Release a scene by dropping its handles, shared clones and replayable
blocks. Keep a bound resource alive through the draw that needs it.
The draw captures its inputs, so dropping a handle later does not invalidate
recorded work. A mesh can still own a vertex buffer after its public
handle is gone.

The last owner of an idle native allocation releases it immediately.
No further frame or cleanup call is required. Dropping or replacing a large
scene can synchronously make many driver calls. Schedule that work between
frames or spread it out if latency matters. On GLES each final release
can make its own context current, even inside a provider callback. A host
supplying EGL must allow nested selection and keep the original binding
alive for all its dependents.

Pending uploads, draws and readbacks retain what they use until completion.
An unused immutable wgpu buffer has no pending copy. Its first use uploads the bytes.
If rendering pauses, use `maintain()` on the host to poll for completed
work. A single call can leave work pending. Drop does not wait for that
work or guarantee that the driver has returned memory to the system.

`render::app::SingleWindow` and `ApplicationSession` destroy application
state before the window and its device. Store resources as application
fields for automatic release. Embedded hosts must provide the same order.
Never retain handles in globals, caches, callbacks or results beyond the
application. Return detached data such as copied pixels instead.

Closing the device ends execution and settles work according to the backend.
An escaped handle violates the contract. It stays safe under the existing
COM, thread and native provider requirements, but can retain memory, a
hidden window or a drawable reservation until final release. No timely
reclamation or immediate reattachment is guaranteed in that case. A new
device rejects the old handle. Keep provider libraries loaded through
final release, including the original GLES context for late deletion.

## Feature selection

| Feature | Provides |
| --- | --- |
| `glow` (default) | Native GLES3 and its GLSL ES 3.00 compiler output |
| `vulkan` | Native Vulkan and SPIR-V output |
| `wgpu` | Native WGPU and WGSL output |
| `webgl` | Browser WebGL2 and GLSL ES 3.00 output on `wasm32-unknown-unknown` |
| `shader-python` | Optional Python-like source frontend, disabled by default |

Select exactly one renderer. Audio and windowing have no separate feature flags;
audio can be opened without creating a window. Native builds need SDL2 development
libraries and a working graphics driver; Vulkan also needs its loader. Browser
builds use `--no-default-features --features webgl` and the WebAssembly target.

## Host-supplied windows

For embedding, start with `platform::PlatformObject::new()` and read
`platform::window::requirements` before choosing native objects. The linked
SDK accepts a dedicated EGL/GLES3 binding with Glow, a matching display and
window with Vulkan or WGPU, or a WebGL2 canvas on Wasm. Native attachment
requires a trusted owner on the calling thread. Keep the generation
exclusive through the last dependent allocation. See the
[attachment and lifetime contract](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/docs/contracts/RENDER_SURFACES.md#linked-host-attachment)
before calling the unsafe native entry points.

## Built-in shader compiler

S-expressions are built in. `shader-python` adds typed `def` functions,
`@vertex`/`@fragment`, records, indentation and ordinary expressions without a
Python runtime or additional parser dependency. Backends and `test-support` leave
it disabled. See [the Python-like Triangle program](examples/triangle.pysh).

Both frontends share a typed arena-backed AST, validation and optimization.
The selected backend owns emission. Glow and WebGL share the GLSL writer.
Parse/type failures report original line/column, an excerpt and a caret. Results
and diagnostics own their exported data and remain valid after compiler release.
Compilation requests contain stage and output budget; the compiler's target is
fixed at construction. The platform root exposes `ShaderCompilerFactory` through
QueryInterface; the renderer retains its own compiler for its backend.

Outputs are UTF-8 WGSL/GLSL or little-endian SPIR-V words through one `code()` byte
buffer. Imports check target, encoding and bounds before retaining typed shader
data. The compiler is always built in, and `shader-python` is its only Cargo
feature. Available writers follow the selected renderer. Compilation can run
without opening a window. Disabling defaults requires selecting a renderer;
zero or multiple renderers are rejected at build time.

## Running the repository examples

Run these commands from the repository checkout; example packages and model files
are separate from this published SDK:

```sh
cargo xtask fetch-gltf-examples
cargo xtask build --backend vulkan
target/debug/triangle 3
target/debug/gltf_damaged_helmet
target/debug/gltf_brainstem
```

Substitute `glow` or `wgpu` to select another native backend. Left-drag rotates,
right/middle-drag pans, and the wheel zooms; R resets, B toggles the skybox, Space
pauses animation, and Escape closes the window. `--frames 3 --time 1` bounds a
glTF run at a fixed animation pose. Add `--shader-python` to use Python-like Triangle.

## Contracts and deployment

`neocogi-platform-contracts` owns the canonical schemas, generated ABI and shared
validation; `render` reexports those exact types. Build scripts depend on that
crate with `build-support` for schema generation. The application owns native deployment and asset naming.
This source uses COM/IDL `0.5.0-alpha.1`. Regenerate bindings and rebuild
the linked host, providers and consumers together for ABI v4.
Exact derived interface identities and signatures still govern individual calls.

Both Vulkan min-size builds share an advisory target of 768 KiB
(786,432 bytes), including the optional `shader-python` frontend. The
[shim guide](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/crates/platform-dylib/README.md)
reports historical shared-library sizes and the Linux `min-size` loader
requirements. See [API documentation](https://docs.rs/neocogi-platform/0.5.0-alpha.1/),
[the shader contract](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/docs/contracts/SHADER_COMPILATION.md)
and [the native example guide](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/examples/native/README.md)
for the full interfaces, grammar, limits, ownership and execution workflow.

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

[Saved measurements, individual samples and artifact hashes](docs/benchmarks/shader-examples-2026-11-12.json).
See [shader qualification](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/docs/contracts/SHADER_COMPILATION.md#performance-qualification)
and [the profiling tool](https://github.com/NeoCogi/neocogi-platform/blob/v0.5.0-alpha.1/xtask/README.md) for the current measurement workflow.
