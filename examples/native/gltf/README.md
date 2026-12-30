# Native glTF examples

These examples run through the public platform, shader compiler and graphics COM
contracts. `gltf_damaged_helmet` displays a textured rigid mesh;
`gltf_brainstem` loops the model's first animation and skins its vertices on the GPU.
Both use the reference viewer's **Cannon Exterior HDR environment** for diffuse
lighting, roughness-dependent metal reflections and a blurred skybox. Exposure and
environment intensity default to one, with the reference +Z orientation and
Khronos PBR Neutral tone mapping.

```sh
cargo xtask fetch-gltf-examples
cargo xtask build --backend glow
target/debug/gltf_damaged_helmet
target/debug/gltf_brainstem
```

| Input | Action |
| --- | --- |
| Left drag | Arcball rotation about the initial model center |
| Right or middle drag | Pan in the camera plane |
| Mouse wheel | Zoom, bounded relative to the model size |
| R | Reset orientation, pan and fitted distance |
| Space | Pause/resume animation |
| B | Show/hide the skybox while retaining environment lighting |
| Escape or window close | Exit |

Both examples load `nc_viewer` and one scene provider from `lib/` beside the
executable. The [static and dynamic modes](../README.md) select how the host
acquires Platform. All plugins use one linked COM host.

## Converting and loading NCB scenes

After fetching the models, run the headless converter once for each desired
asset. It accepts a local GLB or glTF and an optional destination. The default
output is a sibling with the extension `.ncb`. The tool refuses to overwrite an
existing file. No graphics device or display is needed.

~~~sh
cargo xtask build --backend glow
target/debug/gltf_to_ncb examples/native/gltf/assets/BrainStem.glb
target/debug/gltf_to_ncb examples/native/gltf/assets/DamagedHelmet.glb
cargo xtask build --backend glow
target/debug/gltf_brainstem --ncb
target/debug/gltf_damaged_helmet --ncb
~~~

The next `cargo xtask build` stages available artwork and all notices if the three original
downloads are complete or any conversion exists. Otherwise it withdraws the
whole inventory from the Cargo profile. Removing a conversion and rerunning the task
also removes its staged copy, even when the originals remain. Local caches
and unrelated files stay in place. An edited staged file stops the build.
Move it aside before retrying. Use a clean output for older staging receipts
and a fresh export directory for withdrawals outside the profile.
See [optional file inventories](../../../docs/contracts/NATIVE_LAYOUT.md#optional-file-inventories).
Without `--ncb`, each example defaults to the original GLB. An explicit
`--asset PATH` selects the NCB loader for a `.ncb` suffix or when combined with
`--ncb`. Other paths use the glTF loader. Selection never retries another loader.
The host parses these options with the standard library.

The private [scene document](../../scene-runtime/src/archive.rs) uses the
published serialization plugin's NCB codec. The `SCN1` schema holds indexed
geometry, material factors, original compressed JPEG/PNG streams, hierarchy,
skin bindings and animation keys. Textures retain their original bytes including
PNG alpha. The NCB has no dependency on the source GLB, JSON, external mesh
buffers or texture files. The HDR lighting panorama remains a separate viewer
input. Keep the original asset licenses with converted files.

The reader accepts at most 128 MiB of encoded data, 64 MiB of decoded RGBA8
per image and 128 MiB of decoded images per scene. It rejects invalid indices,
node orders, animation keys, unsupported versions and trailing data before
publishing a scene. Both loaders share the same pose evaluation code. Each
loader validates the imported scene once and reports file errors, including
invalid transforms, through an owned load diagnostic. Invalid path arguments
fail the call directly. Conversion validates before creating the destination.
Load, conversion and viewer failure messages retain at most 16 KiB of UTF-8.
File errors put the operation and cause before the path, which may be shortened
at a character boundary. The owned result survives release of the provider.

Both cameras initially fit the model's world-space bounds. **R** resets
orientation and pan and fits the model to the current drawable. A narrow
viewport may need a greater distance than the usual 100 scene radii. In that
case zooming out can return to the fitted distance, and both clipping planes
move with the camera. Horizontal scrolling leaves zoom unchanged.

Resize updates the projection and preserves orientation, pan, distance and
zoom limits. Focus loss and resize end active drags. A zero-size drawable
suspends rendering. If the viewer starts or resets while suspended, it fits
once on the first positive drawable and ignores drag and wheel gestures until
then. Escape, pause, background toggle and reset still work during suspension.

Each drawable frame computes its projection, world-space eye and sky basis
together, using wide intermediates for fitting, movement and projection.
Before graphics maintenance or recording, the viewer checks that every value
fits a finite `f32` GPU uniform. It returns an out-of-range diagnostic if the
camera exceeds that range. Each viewer stays open by default, and `--frames N`
exits after a positive number of rendered frames.
`--time SECONDS` fixes the animation pose for repeatable inspection. `--asset PATH`
loads a local compatible asset, and `--help` lists options without creating a window.
`--environment PATH.hdr` selects another Radiance panorama. `--exposure MULTIPLIER`
sets a positive linear exposure factor (default 1); `--no-skybox` hides the
background while retaining HDR reflections and material illumination.

For profiling, pass `--no-frame-cap` to either viewer. By default the viewer
sleeps for 8 ms between completed frames. The flag skips that delay while
keeping input polling, presentation and the wait on suspension or retry.
The driver or compositor may still limit frame rate. Rebuild the viewer plugin
and applications together when using dynamic loading.

For example, with the min-size Vulkan library staged and assets installed,
run the following command from the repository root.

```sh
cargo xtask build --dynamic --profile min-size --backend vulkan
target/min-size/gltf_brainstem --backend vulkan --no-frame-cap --frames 1000 --time 1
```

Before normalization the fragment shader divides the eye ray and geometric
normal by their largest absolute component. This keeps lighting stable when
the fitted scene changes units. For very large fitted views (absolute clip-w
translation above 1e30), all vertices also scale their clip coordinates by
2⁻⁶⁴ to keep reciprocal-w interpolation in range without changing the image
projection. An unusable ray falls back to the conditioned
surface normal, and an unusable geometric normal falls back to +Z. The GLES
regression compares a lit metallic triangle against a unit-scale render on
the same device. It requires equal coverage, at least 50 covered colors and
a mean absolute interior difference of at most 8 byte levels per RGB channel.

Every option with a value consumes the next argument. Place `--backend NAME`
before, between or after complete options. For example,
`--frames 3 --backend glow` runs three frames and
`--frames --backend glow 3` fails before loading plugins.

Choose `glow`, `vulkan` or `wgpu` with the build task's `--backend` option.
The executable accepts the same option to verify its backend.

```sh
cargo xtask build --backend vulkan
target/debug/gltf_brainstem --frames 3 --time 1
cargo xtask build --backend glow
SDL_VIDEODRIVER=offscreen target/debug/gltf_damaged_helmet --frames 3
```

Vulkan and WGPU need a window-system display; Linux CI uses Xvfb and Mesa drivers. The
examples are native; their browser targets have no viewer entry point. A browser
viewer would need asynchronous asset loading and a browser event-loop owner.

Fetch the models explicitly from the workspace root:

```sh
cargo xtask fetch-gltf-examples
```

The script pins Khronos glTF-Sample-Assets revision
`8f492390ddc7a2ae221a1369ef560589cf8c70fb`, checks SHA-256 before installing each
GLB, and reuses verified local files. Downloads go into the ignored `assets/`
directory beside this document. Builds and ordinary tests do not access the network.
The same command also fetches the separately pinned Cannon Exterior HDR. The
first start prepares its lighting atlas; subsequent starts reuse a source-keyed
local cache. See [HDR data and cache contracts](ENVIRONMENT.md) for the environment
revision, license, numerical filtering and cache validation.

DamagedHelmet is by theblueturtle_ (original) and ctxwing (rebuild/conversion).
See its [upstream model](https://github.com/KhronosGroup/glTF-Sample-Assets/tree/8f492390ddc7a2ae221a1369ef560589cf8c70fb/Models/DamagedHelmet)
and [license notice](DamagedHelmet-LICENSE.md), which includes CC-BY-4.0 and
CC-BY-NC-4.0 terms. BrainStem is by Keith Hunter, © Smith Micro Software, Inc.
See its [upstream model](https://github.com/KhronosGroup/glTF-Sample-Assets/tree/8f492390ddc7a2ae221a1369ef560589cf8c70fb/Models/BrainStem),
[license notice](BrainStem-LICENSE.md), and [Poser EULA](LicenseRef-Poser-EULA.txt).
The downloaded artwork retains its own license; the workspace software license
does not relicense these assets.

## Scene ownership and rendering

Private example crates separate file handling from rendering. The
[NCIDL scene contract](../../scene-contracts/schemas/neocogi/scene/scene.ncidl)
defines the CPU data, interface lifetimes and typed output ranges. The
[glTF implementation](../../gltf/implementation/) owns source parsing. Its
[cdylib](../../gltf/dylib/) exposes `neocogi.examples.gltf`. The independent
[NCB provider](../../scene-ncb/) exposes `neocogi.examples.scene_ncb`. Both
use the [scene runtime](../../scene-runtime/) for image decoding, validation,
animation and skin palettes.

The application registers the serialization factory once when required.
In dynamic builds, both viewers and the converter load the platform-specific
`nc_serialization` shared library from the deployment's `lib` directory. The
host loads the plugin at runtime, so inspecting only direct executable
dependencies misses it.
Conversion uses the same host and glTF importer without acquiring a viewer
or Platform. Each document read or write acquires its own codec format.
A failed document leaves the importer ready for another load.
The loader and converter accept JSON glTF and length-checked GLB 2 with a JSON
chunk and optional BIN chunk. A short buffer fails before decoding.
Neither GLB padding nor extra file bytes extend the declared buffer. Image
views require MIME information and cannot also name a URI.

### Local glTF references

The application selects the document path. Only this initial path can be
relative to the launch directory. For both loading and conversion, the glTF
provider resolves external buffers and images against the document's parent.
It never retries missing files in the working directory. The example supports
the following local subset.

| Reference | Interpretation |
| --- | --- |
| `mesh.bin`, `maps/a%20b.png`, `../shared/x.bin` | Resolve beside the document. Ordinary parent traversal and symlinks are allowed |
| `data:image/png;base64,…` and equivalent buffer data | Decode the embedded bytes |
| `file:/assets/a.bin`, `file:///assets/a.bin`, `file://localhost/assets/a.bin` | Absolute local Unix path. Unix also permits a bare `/assets/a.bin` |
| `file:///C:/assets/a.bin`, `file://localhost/C:/assets/a.bin` | Windows file URIs need a drive and root separator |
| `file:mesh.bin`, `file://host/a.bin`, `//host/share`, unsupported schemes | Reject. A file URI requires an absolute path and an empty authority or `localhost` (case-insensitive) |

Use lowercase `file:` and `data:`. Paths are percent-decoded once as UTF-8.
A relative path cannot acquire a root or drive prefix by decoding. Windows UNC
and device paths are unsupported. A rejected reference produces an owned
diagnostic and leaves the conversion destination untouched. NCB playback
uses the bytes embedded during conversion.

### Scene and viewer lifetimes

The plugin drives a local [single-window session](../../../docs/architecture/COMPONENTS.md#standalone-application-lifetime).
It accepts native close and nonrepeated Escape after input delivery returns.
A finite run ends at its requested presentation count. Shutdown returns only
the completed count and releases graphics before the window. The blocking
viewer interface and caller ownership of Platform stay unchanged.

`ISceneLoader` accepts a local UTF-8 path. Each load owns its diagnostic or a
shared `IScene`. Meshes, materials and images borrow from that scene. The
[viewer contract](../../viewer/contracts/schemas/neocogi/viewer/viewer.ncidl)
accepts a borrowed scene. The [viewer plugin](../../viewer/implementation/)
copies geometry in mesh order for pose sampling. It fetches each selected
material and each referenced image once, validates the references and assigns
local slots in first-use order. The viewer never requests unreferenced material
or image payloads from a provider. The file loaders still decode and validate
the full inventory, and NCB conversion preserves the original indices and data.

The [viewer](../../viewer/implementation/src/presentation.rs) creates one
[geometry](../../../docs/contracts/GPU_RENDERING.md#geometry-ranges-and-instances)
per visible primitive. It passes the CPU index slice directly to
`GpuIndexData::U32` in a `GpuGeometryDesc` with static indices and a single range over
the complete triangle list. Each geometry shares the 64-byte vertex records
and keeps them alive after the temporary vertex handle is released.
All four mesh pipelines use that same stream layout. Each frame updates
the uniforms and calls `draw_geometry(view, geometry, 0, 1)`. Animation
changes the palette without revisiting the indices. The sky uses a
procedural draw. Deploy matching Platform, viewer and application builds
because geometry changes the renderer ABI.

The host drops its scene before running the prepared session with a borrowed
Platform. The viewer checks all selected atlas layouts before loading the
environment or opening a window. It packs and uploads one atlas at a time,
then releases the CPU snapshot. Visible meshes and textures still count toward
the ordinary renderer limits. If setup fails, the viewer releases every completed
upload without submitting a frame. A session accepts one run and retains its
diagnostic on failure. Each exclusive `IScenePose` retains only the animation
rig and mesh bindings. The viewer samples the pose into reusable palette
storage each frame. Camera controls, lighting, GPU layout and rendering stay
in the viewer.

The default scene, or the first scene if none is selected, supplies indexed
triangle primitives with positions and normals. An absent `TEXCOORD_0` gives
zero UVs. Loading and conversion reject any other UV set declared on a
selected primitive, even if unused. Every material must reference only UV0.
Absent inverse bind matrices give one identity per joint. A declared
accessor must have a supported type, the expected count and readable storage.
Interleaved and sparse data are supported. The initial camera and reset fit the
indexed vertices at time zero after skinning. Unreferenced vertices are still
validated and preserved in both file formats.

The importer checks both animation accessors before reading either one. Each
LINEAR or STEP sampler needs a positive, matching key count. Use unnormalized
FLOAT scalars for time and FLOAT VEC3 for translation and scale. Rotation
accepts FLOAT VEC4 or normalized signed or unsigned byte or short VEC4.
Integer decoding scales individual components. Both providers normalize the
selected keys to unit orientations before shortest-arc interpolation, so
different key lengths cannot bias the pose. STEP uses the selected orientation.
The archive retains decoded components and needs no migration for this change.
Reconvert older archives from corrected originals if a sampler declared an
unsupported encoding. NCB stores decoded values and cannot recover its type.

Each skin has 1–64 joints. A skinned primitive must supply one four-component
pair of `JOINTS_0` and `WEIGHTS_0`. Rigid primitives may omit both. Joint indices
use unsigned bytes or shorts. UVs and weights use floats or normalized unsigned
bytes or shorts. The importer normalizes weights after checking all four
influences. It rejects incomplete pairs, additional sets even with zero weights,
and out-of-range indices. The SCN1 archive format is unchanged. Existing
archives cannot recover discarded influences. Prepare affected originals
with up to four influences per vertex, then convert them again.

### Animation and skinning

For matrix nodes, sampling uses the supplied local matrix directly.
TRS animation targets decomposed nodes. The first
clip loops in seconds. It preserves authored STEP and clamped vector keys, uses
wide intermediates to blend LINEAR translation and scale, and interpolates
rotations along the shortest quaternion arc. A nonfinite clock samples time
zero. The importer walks the complete node forest in linear time. Pose sampling
evaluates each parent before its children. Shared children and cycles reject even outside the
selected scene. Every scene lists each root at most once and each root must
be parentless. Scenes may reuse a root and distinct nodes may instance the
same mesh. Unsupported topology, morphing, required extensions, nonopaque
materials, alternate UV sets and CUBICSPLINE animation fail with a diagnostic.
This is a sample viewer for the pinned core assets, not a complete glTF importer.

### Numerical limits of scene transforms

Both glTF and NCB examples compute world matrices and joint palettes in
single precision. Author assets so that every local transform, parent product
and joint world matrix multiplied by its inverse bind matrix fits in `f32` at
every sampled time. This includes the initial pose used for camera bounds.

For example, four successive uniform scales of `1e20`, `5e19`, `1e-20` and
`1e-20` give a mathematical scale of `0.5`. The second product, `5e39`,
already exceeds the finite `f32` range. Later scales cannot recover the lost
value. Remove cancelling scales or change the asset's units.

Loaders check scene structure and authored values. For real-time playback,
the sampler composes each hierarchy once and copies requested matrices
without scanning components for finiteness or retrying at higher precision.
A successful palette read confirms the copy. Overflow may leave infinities
or NaNs in the result, and tiny values may underflow. Affected geometry
may disappear or render incorrectly. Conversion to NCB preserves these limits.
Key interpolation and the separate camera fit checks described above still apply.

### Winding and GPU data

Joint palettes contain `joint_world * inverse_bind`; rigid primitives use the
mesh node's world transform. A finite negative determinant of its sampled linear
basis selects clockwise front faces, including inherited and animated mirrors.
Zero and nonfinite determinants use the ordinary counterclockwise winding.
Skinned primitives use counterclockwise winding because a blended deformation
can change orientation within a mesh. Opaque double-sided materials keep both
rasterized faces and reverse the final mapped normal for back faces before lighting.
This world-space convention excludes the skinned
mesh node transform, avoiding its double application. Vertices are serialized
as position (12 bytes), normal (12), UV (8), u32 joints (16), f32 weights (16).
Matrices are explicitly encoded column-major, 64 bytes each; Rust struct layout
never defines a GPU payload.

The viewer retains the framebuffer surface, GPU buffers and textures for the
entire loop. Setup moves the lighting atlas into a single upload and retains
only its region layout and settings for lighting. Each frame uploads the
lighting uniforms once for both passes, along with camera, material and
palette uniforms. Each window poll can deliver one input. The viewer applies
that input after the callback returns and before handling close.
The shader applies inverse-transpose normals, base color, metallic/roughness,
derivative-based normal maps, occlusion and emissive maps. It conditions the
blended linear transform so the singularity test is independent of uniform model
scale. The signed inverse transpose preserves mirrored directions and per-vertex
magnitude until fragment normalization. Singular or ill-conditioned transforms
fall back to the authored object-space normal. The same fallback applies if the
transformed vector would overflow or have no normal-range `f32` component.
The normal map uses the original texture coordinates. To distinguish a
small UV scale from a degenerate basis, the shader divides both UV derivatives
by their largest absolute component before testing the determinant. Its sign
preserves mirrored UVs. A collapsed or nearly collinear basis, a subnormal
scale, or an unusable mapped direction keeps the geometric normal.

A missing emissive image contributes white, preserving an authored emissive
factor. An absent factor remains black and produces no emission.
An authored emissive image is decoded from sRGB and multiplied by its linear factor.

The material atlas contains four tiles. Ambient occlusion
(AO) occupies the red channel of the metallic/roughness tile. AO alone keeps
its own dimensions. When both maps exist, metallic/roughness determines the
tile size. Equal dimensions allow a direct lookup of AO red. When dimensions
differ, bilinear resampling in linear space can lose detail from a larger
AO map. The packer applies occlusion strength after sampling. Color texels
are decoded from sRGB before interpolation and data maps remain linear.

HDR diffuse convolution and GGX prefiltering supply
illumination and reflections, with split-sum BRDF integration and compensation
for multiple scattering. Radiance remains HDR until exposure and PBR Neutral tone
mapping are applied once. The same atlas and orientation supply the skybox, which
follows arcball rotation and ignores camera pan/distance.

This supersedes the original directional-light/hemisphere approximation. The
portable renderer still receives only single-mip RGBA8 2D images: RGBE preserves
HDR radiance, with decoding before manual bilinear interpolation. Materials repeat
within each tile, preventing neighboring maps from bleeding into each other;
environment longitude repeats and polar rows clamp. The native sampler uses
nearest texel reads because interpolating RGBE exponent bytes is invalid. These
semantics stay inside the examples. glTF sampler variations, native mipmapping,
and exact pixel matching to the reference viewer's GPU integration remain outside
the sample contract; its 128-sample finite CPU convolutions have lower filtering
precision. No renderer material/mesh/environment API is introduced.

Offline import/animation tests and optional downloaded-asset acceptance:

```sh
cargo test --locked -p neocogi-gltf -p neocogi-gltf-dylib
cargo test --locked -p neocogi-gltf -- --include-ignored
cargo test --locked -p neocogi-platform-examples --test gltf_scene
cargo test --locked -p neocogi-platform-examples --test gltf_scene -- --include-ignored
cargo test --locked -p neocogi-platform-examples --test gltf_camera
cargo test --locked -p neocogi-platform-examples --test gltf_viewer --features test-support
cargo test --locked -p neocogi-platform-examples --test gltf_environment --test gltf_material
SDL_VIDEODRIVER=offscreen cargo test --locked -p neocogi-platform-examples --test gltf_viewer --features static,test-support -- --include-ignored --test-threads=1
```

The optional GL acceptance test checks visible pixels for both models, visible
BrainStem deformation, changed pixels after rotate/pan/zoom, and exact reset.
It also verifies HDR illumination independently of skybox visibility, exposure
changes, skybox rotation and invariance under pan/zoom. Numerical regressions
cover HDR encoding, convolution energy, BRDF bounds, material packing/AO and
source-keyed cache corruption/bounds handling.
The camera fixture renders the same imported triangle at unit scale and at
`2e36` through native COM and compares their pixel coverage. A separate fixture
uses a finite scene at scale `1e38` to verify that an out-of-range fitted eye
returns an owned diagnostic before maintenance, recording, upload or rendering.
An actual fragment probe checks that the midpoint of RGBE-encoded radiance 1 and
8 is 4.5, catching incorrect interpolation of the encoded exponent bytes.
Set `NEOCOGI_GLTF_CAPTURE=/tmp/gltf-captures` to save documentation PNGs from
the real GL renderer. Damaged Helmet uses a slightly elevated diagonal view;
BrainStem keeps the initial view. This capture camera does not change the
interactive reset view or the acceptance assertions:

```sh
NEOCOGI_GLTF_CAPTURE=/tmp/gltf-captures SDL_VIDEODRIVER=offscreen \
  cargo test --locked -p neocogi-platform-examples --no-default-features \
  --features static,glow,test-support --test gltf_viewer \
  models_render_animate_and_respond_to_arcball_pan_zoom -- --ignored --test-threads=1
```

CI also runs both standalone executables on GL, Vulkan and WGPU.

Numerical kernels belong to rs-math3d 0.21: scene TRS/animation uses typed vectors
and quaternions, bounds use its box and checked vector norm, and GPU matrices use
its explicit column-major scalar export before little-endian byte encoding.
The arcball uses shared dot/cross/basis/normalization operations. The library's
OpenGL perspective is adapted to the renderer's canonical [0,1] depth by changing
only the two Z coefficients. Near/far clipping, aspect and field of view have
numeric regressions.

Example policy remains local: glTF LINEAR/STEP timing and shortest-arc spherical
interpolation, arcball gestures, RGBE encoding, GGX integration and cache identity.
There is no rs-math3d spherical interpolation API to replace that policy; its
dot, quaternion arithmetic and normalization implement the numerical operations.
Likewise the renderer retains its validated wide clipping and exact outward pixel
rounding; ordinary rectangle intersection/fixed quantization has different empty
and rounding semantics. No speedup for these consumers is claimed without a
matching workload measurement.
