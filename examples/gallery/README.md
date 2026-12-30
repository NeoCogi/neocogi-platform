# NeoCogi Render Gallery

Eleven interactive scenes use the same public rendering contracts, shaders, controls and procedural artwork in a native window and a WebGL 2 canvas. The application starts in Orbital. Choose **S** for [Skinning](#skinning), **A** for [Ambient occlusion](#ambient-occlusion), **9** for [Meadow](#meadow) or **8** for Ring Light. In Ring Light, press **Enter** to see the particles that the planet hides.

![Ring Light on native GLES, with the NeoCogi wordmark and the brightness control](assets/ring-light.png)

## Native

From the repository root, build a linked provider or deploy a shared library. Choose `glow` for GLES 3, `vulkan` for Vulkan or `wgpu` for native wgpu.

```sh
cargo xtask build --backend glow
target/debug/gallery --scene meadow
target/debug/gallery --scene skinning
target/debug/gallery --scene occlusion

cargo xtask build --dynamic --backend vulkan --profile release
target/release/gallery --backend vulkan
```

The dynamic launch checks the installed provider's descriptor. The executable can switch providers by staging another build into the same profile. Keep `lib/nc_serialization` and `lib/nc_platform` with the application, using the platform's shared-library prefixes and extensions. Every native build includes the gallery.

## Controls and techniques

Click a row or use **1–9**, **S**, **A** or the **↑** and **↓** keys to switch scenes. Drag the slider, scroll, or use **←** and **→**. Click the mode button or press **Enter** to toggle the second view. **Space** pauses animation. **R** resets the selected scene, including its camera, and **Esc** requests close once per press.

| Key and launch name | Try this | Rendering techniques |
|---|---|---|
| 1 `orbit` | Drag the sculpture, change the twist, toggle wire outlines | 144 mapped instances, normalized colors, indexed strips and fixed-index restart |
| 2 `coast` | Move the tide line, hide contours, drag to pan | Shader helpers, derivatives, discard, two depth ranges and depth bias |
| 3 `materials` | Drag the lighting, change roughness and switch ceramic to marble | Cube reflections, array layers, 3D noise, swizzle, explicit mip level and filtering |
| 4 `garden` | Steer the sun, then inspect the shadow map | Depth-only pass, slope-scaled depth bias, immutable attachment import and filtered shadow comparison |
| 5 `picking` | Click a flower, adjust spacing and switch to ID colors | RGBA8 and R32Uint outputs, stencil masking, asynchronous one-pixel readback and integer neighbor fetches |
| 6 `print` | Zoom, tilt the sheet and mirror the output | Padded buffer-to-image transfer, generated mip levels, 4× multisample resolve, scaling and flipped blit |
| 7 `trails` | Vary spread and switch from comets to sparks | Transform feedback, primitives-written query, interleaved vertex input replay and additive blending |
| 8 `glitter` | Compare occluded and X-ray views at the same time | 1,360 instanced billboard quads, paired orbit seeds, vertex texture sampling, occlusion and additive glints |
| 9 `meadow` | Slide the divider across a seed head, lift the camera and zoom in | Alpha test, 4× alpha-to-coverage, alpha blending and 2×2 supersampling |
| S `skinning` | Orbit the koi, vary the bend and inspect joint weights | Four influences per vertex, nine joint matrices and indexed 3D geometry |
| A `occlusion` | Watch the amber sphere pass under an arch and isolate the ambient shadows | Instanced shadow maps, a depth atlas and cosine-weighted visibility |

Sun Garden renders a 1024 × 1024 D16 shadow map. The [scene](src/scenes/garden.rs) creates one static vertex buffer and one geometry per visit. The geometry keeps the vertices alive after the temporary buffer handle drops. Both passes read the same 28-byte vertex records and the same light parameters, uploaded once per frame. The light pipeline reads position and writes depth. The camera pipeline also reads color and normals, then samples the stored depth. Switching to raw depth uses a screen triangle and leaves the grove intact.

A slope-scaled bias in the light pass prevents steep faces from shadowing themselves. The camera pass uses the face normal to fade direct light at grazing angles and averages four linearly filtered depth comparisons for softer edges. Press **Enter** to inspect the same stored depth with a nearest sampler. D16 supports both paths across the gallery backends and uses 2 MiB per map.

Ring Light takes inspiration from NVIDIA's [Shiny Sprites Using Quads](https://download.nvidia.com/developer/SDK/Individual_Samples/samples.html#cg_ShinySprite). The planet pass stores normalized distance alongside RGB. The vertex shader samples the center and four neighboring locations for each particle, fading the whole billboard as it passes behind the planet. Its orbit generator, shaders and images are original to this example. The header uses the complete [NeoCogi artwork](assets/neocogi.png). The build resamples it to a 216-pixel square and embeds the resulting texels.

### Meadow

![Meadow on native GLES with alpha testing on the left and four-sample alpha-to-coverage on the right](assets/meadow.png)

Press **Space** to freeze the wind and camera. Drag horizontally across the grass to compare the same blades on either side of the divider. Drag vertically to change camera height. The zoom slider magnifies the rendered pixels up to 6×. Press **Enter** to switch pairs or launch with `--alternate` to start with the second pair.

| Pair | Left | Right |
|---|---|---|
| Test / A2C | Discard fragments below 50% alpha and write depth for the rest. | Convert alpha into a coverage mask on a 4× multisampled target. Covered samples write depth before the color resolve. The mask pattern depends on the device. |
| Blend / SSAA | Blend back to front against the terrain without writing grass depth. Sorting by clump center can misorder crossing blades. | Run the cutout test at 1280 × 800 and average each 2 × 2 block into one 640 × 400 image pixel. |

The [scene](src/scenes/meadow.rs) takes inspiration from NVIDIA’s [Antialiasing with Transparency](https://download.nvidia.com/developer/SDK/Individual_Samples/samples.html#AntiAliasingWithTransparency). It uses portable, full-scene supersampling for the reference view. Both sides share one perspective camera, a depth-tested hillside and 280 clumps of grass. Each clump consists of two intersecting planes with a procedurally generated alpha texture. The sky and distant ridges form a procedural backdrop.

The gallery allocates the targets once per visit. Both views, the optional resolve and the final comparison run in one ordered batch. Meadow reports unavailable if the device lacks the required color, depth, blending, filtering, 4× resolve or alpha-to-coverage support.

### Skinning

| Koi | Weights |
|---|---|
| ![A red and white koi swimming under shafts of light in the native Gallery](assets/skinning.png) | ![Blended joint colors on the same koi from head to tail](assets/skinning-weights.png) |

Open `--scene skinning` or `?scene=skinning`. Pause with **Space** and drag horizontally to follow the spine from nose to tail. Move **Bend** to zero for the bind pose. Press **Enter** to replace the scales with a blend of joint colors. Adjacent colors overlap where the surface bends.

The [mesh and pose generator](src/scenes/skinning.rs) builds the body, fins, eyes and tail once. Each frame the CPU follows a traveling wave down the spine and uploads nine joint transforms relative to the bind pose, plus the camera settings. The [vertex shader](src/scenes/skinning.sexp) indexes the palette with four unsigned bytes per vertex. It blends those transforms with normalized weights, applying translation to positions and leaving it out of normals. The artwork follows the original surface coordinates as the fish swims.

This original model illustrates the techniques in NVIDIA’s [Improved Skinning](https://download.nvidia.com/developer/SDK/Individual_Samples/samples.html#glsl_skinning) and [Matrix Palette Skin](https://download.nvidia.com/developer/SDK/Individual_Samples/samples.html#HLSL_PaletteSkin).

### Ambient occlusion

| Shaded | AO only |
|---|---|
| ![A moving amber ball and glazed arches above a stone floor](assets/occlusion.png) | ![Grayscale visibility on the same floor, steps and arches](assets/occlusion-ao.png) |

Open `--scene occlusion` or `?scene=occlusion`. Follow the contact shadow beneath the amber sphere as it travels under the left arch. Pause with **Space**, drag to orbit and press **Enter** to remove the surface colors and direct light. The darker regions receive less light from the sky. Move **Strength** to zero to remove the effect, then raise it to exaggerate the shadows in the corners.

The [scene](src/scenes/occlusion.rs) adapts NVIDIA’s [Ambient Occlusion using Hardware Shadow Maps](https://download.nvidia.com/developer/SDK/Individual_Samples/samples.html#ambient_occlusion) to an ordered render batch. One instanced draw projects the [3D model](src/scenes/occlusion/arcade.rs) from 64 directions over the upper hemisphere. Each projection gets a 256 × 256 tile in a 2048 × 2048 D16 atlas. The light and camera passes share one immutable projection table and the same sphere displacement.

The [camera shader](src/scenes/occlusion.sexp) averages filtered depth comparisons with cosine weights. A blend of the projected sky area and an open floor reference keeps downward-facing surfaces dark. Geometry outside the camera view can still block light. The fixed set of directions gives a stable approximation, with some visible steps in soft shadows. The gallery reports the scene as unavailable if the device lacks the required atlas, depth comparison or depth bias support.

### Ownership and timing

The [standalone runner](../../docs/architecture/COMPONENTS.md#standalone-application-lifetime) owns one window for the whole tour. Gallery processes input through the close request in order. A veto keeps the active canvas and queued input. Acceptance stops polling and recording. The last native capture and any pending query are still read. Star Trails validates the primitive count and feedback shape without creating replay geometry during teardown. Intermediate waits still prepare the next frame.

The window owns one device. Each frame uses one ordered render batch with a final window pass and optional capture. Garden samples its earlier depth pass. Ring Light samples one color pass from both shader stages. Print draws to multisampled paper, resolves, crops and displays the resulting plane. Each binding names the operation index returned by the batch, its attachment and its point. If the drawable changes before issue, the whole batch is rejected and the animation clock rolls back.

[GalleryWork](src/work.rs) keeps up to two attempts and three reports per attempt. Print registers its two startup transfers individually before any subsequent work can fail. After a resize the scene reuses that setup. Every accepted submission remains in the queue through terminal observation, including a failed submission or one from a previous scene. The host polls in order, keeps the first failure and delivers successful results only to the matching scene generation. A native capture prevents another draw until an intermediate `finish` or terminal drain consumes the image. Browser ticks yield while work is pending.

Picking stores color and integer IDs together and samples them in the same batch. It exports the ID texture only after registering a successful presentation. A rejected window leaves the last accepted IDs selectable. One outstanding attempt per Picking generation keeps a click tied to that version. A click before the first accepted frame waits for it. While a one-pixel read is pending, the latest new click is queued and input polling continues.

A scene without its required capabilities stays in the list with a reason. Star Trails still runs its primary draw on devices without transform feedback, including native wgpu. Its status explicitly identifies the missing reflected trails. On supported devices the count is the completed query result.

## Repeatable runs

```sh
target/debug/gallery --tour --frames 5 --capture-dir tmp/gallery
target/debug/gallery --tour --alternate --frames 5 --capture-dir tmp/gallery-alt
cargo test -p neocogi-render-gallery
cargo test -p neocogi-platform-examples --no-default-features --features static,glow,test-support --test gallery -- --ignored --test-threads=1
```

`--frames N` advances by 1/60 second for each accepted frame and drains outstanding work between frames. `--tour` visits all scenes and requests flower 15 after the first Picking frame. Allow at least three frames to see the completed selection and the captured particle replay. `--capture-dir` writes the last frame of each scene as a top-left RGB PPM. Both the tour and capture options default to 60 frames per scene. A single scene accepts `--alternate` too.

## WebGL 2

Use the workspace version of `wasm-bindgen`, installed by `cargo xtask install-wasm-bindgen`. The web host loads the same gallery from a requestAnimationFrame callback.

```sh
cargo build --locked --release -p neocogi-render-gallery-web --target wasm32-unknown-unknown
mkdir -p target/gallery-web
cp examples/gallery/web/index.html target/gallery-web/
wasm-bindgen --target web --out-dir target/gallery-web/pkg target/wasm32-unknown-unknown/release/neocogi_render_gallery_web.wasm
```

Serve `target/gallery-web` as static files with the correct WebAssembly MIME type. Add `?scene=meadow` to the page URL to open Meadow or `?scene=glitter` for Ring Light. WebGL progress requires returning control to the browser between frames. The native blocking capture loop is excluded from the Wasm build.

The [page](web/index.html) can request the same exit as Escape by dispatching
`window.dispatchEvent(new Event("neocogi-gallery-request-close"))`. A listener
for `neocogi-gallery-close` can call `preventDefault()` synchronously, display a
save dialog and request close again when ready. Never call into the Wasm
wrapper from that listener. The host schedules completion ticks, then clears
its reference and frees the wrapper once outside the callback. Browser tab
closure, navigation and page termination provide no guaranteed final tick or veto.
