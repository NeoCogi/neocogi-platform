# Renderer limits for the API design

[Ownership and lifetime guide](RENDERER_OWNERSHIP.md) · [Object matrices](RENDERER_OBJECTS.md)

**Design baseline.** The portable vertex profile below covers GLES 3.0, WebGL 2, Vulkan and native wgpu. The other common limits use core ES 3.0 and WebGL 2 as their reference. Use the common values to design content. The [vertex contract](../contracts/GPU_RENDERING.md#vertex-input) applies to every device. Historical implementation links describe `73b7f06`.

Three kinds of number answer different questions.

1. **Shape** determines the size of a fixed table, for example four color selections in a target.
2. **Capability** determines whether a particular operation works on this device, for example the sample counts for an RGBA8 target at a given size.
3. **Occupancy** determines whether a particular physical slot is available, for example a graphics submission slot still in flight.

A standard's minimum value for a maximum specifies what a conforming implementation must support in that dimension. Use the tightest applicable limit when several APIs constrain a field. A maximum alignment requirement works in the other direction. The standards do not set an application frame count, number of cached pipelines, GPU memory budget or submission queue length.

## 1. Common graphics limits

The [current `GpuLimits`](../../crates/platform-contracts/schemas/neocogi/renderer/gpu.ncidl)
has 32 hardware and representation fields below and two [device lifetime limits](#2-object-counts-and-lifetime-limits). The last column follows [initial limits](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/capabilities.rs#L8), [device negotiation](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/execute.rs#L236) and [the shader writer](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/render/compiler/variant.rs#L121). Values are inclusive unless indicated. A KiB is 1024 bytes and a MiB is 1,048,576 bytes.

### Vertex input, varyings and capture

The principal references are [ES 3.0.6 implementation limits](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=286), [shader limits](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=289), [transform feedback](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=292) and the [WebGL 2 attribute rules](https://registry.khronos.org/webgl/specs/latest/2.0/#WEBGLRENDERINGCONTEXT).

| Field | Common | Meaning and implementation at `73b7f06` |
| --- | ---: | --- |
| `attributes` | 16 | Locations 0–15 across all slots. A matrix takes one location per column |
| `streams` | **8** | Slots 0–7 for vertex and instance data combined |
| `max_stride` | **252 bytes** | The portable layout is fetched directly |
| `max_element_index` | 16,777,215 | Each non-restart index must also fit the shortest bound vertex stream. This ceiling does not limit the number of indices |
| `vertex_output_components` | 64 | Upper bound before writer-specific deductions. Current SPIR-V path subtracts 5 from device capacity before clamping to 64 |
| `fragment_input_components` | 60 | Before entry-specific deductions. Current implementation caps at 64 when supported. Use 60 for this profile |
| `feedback_buffers` | 4 | Separate capture mode, at most four separate attributes. Current provider may report zero |
| `feedback_components` | 64 | Components per interleaved output record. Zero when unavailable |
| `feedback_separate_components` | 4 | Components per separate output record. Zero when unavailable |

The linked interface is bounded by both stages, varying packing, occupied built-ins and the common **60 varying components or 15 vec4 rows**. Counting only named variables is insufficient. A vertex buffer can supply multiple attribute locations.

[WebGL 2 fixed-index restart](https://registry.khronos.org/webgl/specs/latest/2.0/) treats all-ones indices as restart tokens. For U8, U16 and U32 the reserved native values are 255, 65,535 and 4,294,967,295. NeoCogi can preserve ordinary 255 and 65,535 when restart is disabled by widening the private index representation. Validate logical indices once per new index set. Also check physical width, the widened byte count and the shortest remaining stream. See [geometry rules](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/docs/contracts/GPU_RENDERING.md?plain=1#L1762). This index handling is independent of vertex fetch.

### Portable vertex layouts

Use **one direct layout** across all four backends. [wgpu's default limits](https://docs.rs/wgpu/30.0.1/wgpu/struct.Limits.html#method.defaults) provide eight buffers and sixteen attributes. [Vulkan guarantees sixteen of each](https://docs.vulkan.org/spec/latest/chapters/limits.html#limits-minmax). [WebGL caps stride at 255 bytes](https://registry.khronos.org/webgl/specs/latest/1.0/#VERTEX_STRIDE). The largest multiple of four that fits is 252, satisfying [WebGPU layout](https://www.w3.org/TR/webgpu/#validating-gpuvertexbufferlayout) and [binding alignment](https://www.w3.org/TR/webgpu/#dom-gpurendercommandsmixin-setvertexbuffer) rules.

| Layout property | Required behavior |
| --- | --- |
| Slots | One stride and step mode per used slot. Holes are allowed. Slot 8 is out of range even when it is the only slot. Several slots may reference the same buffer |
| Record stride | 4–252 bytes inclusive in multiples of four. Match bound and declared strides at draw time |
| Stream start | The effective byte offset into the buffer must be a multiple of four |
| Field | Align its record-relative offset to `min(4, field_bytes)`. Require `offset + field_bytes ≤ stride`. Two `Snorm8x2` fields fit at offsets 0 and 2 |
| Vertex rate | `Vertex` uses the vertex index, equivalent to GL divisor 0 |
| Instance rate | `Instance` advances once per instance, equivalent to GL divisor 1. A nonempty range drawing N instances needs at least N records in every required instance slot |
| Shader input | One attribute per reflected location. Match the shader value family and lane count. A [format-specific input](../contracts/SHADER_COMPILATION.md#vertex-input-types) also requires its exact encoding. Use uniforms or shader literals for constants |
| Feedback reuse | A 64-word interleaved capture occupies 256 bytes per record. It can be captured where supported. Rebinding it as vertex data requires a layout of at most 252 bytes per record |

[wgpu step modes](https://docs.rs/wgpu/30.0.1/wgpu/enum.VertexStepMode.html) and [Vulkan without optional divisor support](https://docs.vulkan.org/spec/latest/chapters/fxvertex.html#VkVertexInputBindingDivisorDescription) determine the two rates. There is no arbitrary divisor, CPU expansion, implicit lane fill or hidden constant stream.

### Direct vertex formats

The 40 encodings below use [GLES attribute types](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=38), [required Vulkan vertex formats](https://docs.vulkan.org/spec/latest/chapters/formats.html#features-required-format-support) and [wgpu 30 vertex formats](https://docs.rs/wgpu/30.0.1/wgpu/enum.VertexFormat.html). For unpacked formats append `x2`, `x3` or `x4` for a listed vector width. `Unorm10_10_10_2` is the full packed name. Multibyte data is little-endian. The GPU fetch unit delivers the indicated value to the shader.

| Storage format | Lanes | Shader scalar | Count |
| --- | --- | --- | ---: |
| `Uint8`, `Uint16` | 1, 2, 4 | `u32` | 6 |
| `Sint8`, `Sint16` | 1, 2, 4 | `i32` | 6 |
| `Unorm8`, `Unorm16` | 1, 2, 4 | `f32` in [0, 1] | 6 |
| `Snorm8`, `Snorm16` | 1, 2, 4 | `f32` in [−1, 1] | 6 |
| `Float16` | 1, 2, 4 | `f32` | 3 |
| `Float32`, `Sint32`, `Uint32` | 1, 2, 3, 4 | `f32`, `i32`, `u32` respectively | 12 |
| `Unorm10_10_10_2` | 4 packed in one word | `f32` in [0, 1], X in low ten bits and W in high two | 1 |

### Shader binding tables

See [ES 3.0.6 stage limits](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=289) and [combined limits and alignment](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=291).

| Field | Common | Meaning and implementation at `73b7f06` |
| --- | ---: | --- |
| `textures_per_stage` | 16 | Texture and sampler pairs per stage. 32 combined. A texture unit is one pair in this API |
| `uniform_blocks_per_stage` | 12 | Uniform blocks per stage. 24 combined and 24 indexed UBO binding points |
| `total_bindings` | 56 | NeoCogi rows across vertex and fragment. 2 × (16 + 12). Separate namespaces, never a pool of 56 interchangeable bindings |
| `uniform_bytes` | 16,384 | Maximum portable size per uniform block in bytes. The reflected range must fit |
| `uniform_alignment` | 256 | Offset in bytes. Current GL startup checks that the device requirement divides 256. A range's length need not be 256 |

Standalone shader uniforms have separate ES minima of 1024 vertex components or 256 vec4 vectors, and 896 fragment components or 224 vec4 vectors. Do not add them to the application's UBO slots.

| Backend | What reduces the public table? | Example |
| --- | --- | --- |
| [Direct GLES 3 and WebGL 2](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/glow/context.rs#L147) | Checks per-stage and combined counters and reserves 10 ordinary uniform vectors for private values in its calculation | 16 pairs and 12 blocks per stage fit the reference values |
| [Vulkan](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/generic.rs#L104) | Descriptor sets, per-stage budget, sampled images, samplers, and one reserved uniform block | A raw 12-block stage limit can leave 11 public blocks |
| [wgpu](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/wgpu/mod.rs#L79) | Granted device limits, one private block, two binding indices per texture pair, and the backend binding map | wgpu's GL backend allows at most 8 pairs per stage in this implementation |

A device with 8 pairs and 11 blocks reports at most 38 logical rows under the current formula. A shader referring to texture slot 12 still fails even if it uses only one texture. The slot number matters. The common layout therefore describes a portable **target** for direct ES and WebGL. Other implementations must report reductions and check each requested layout.

### Images, rasterization and outputs

See [ES 3.0.6 dimensions, raster ranges and framebuffer limits](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=286), [texel offsets](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=290), [sample limits](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=293) and [WebGL 2 framebuffer and format restrictions](https://registry.khronos.org/webgl/specs/latest/2.0/).

| Field | Common | Meaning and implementation at `73b7f06` |
| --- | ---: | --- |
| `max_2d` | 2048 | Per side in texels. 12 levels for a full 2048² chain. Current device limit can be larger |
| `max_cube` | 2048 | Per face side. Six faces share byte accounting. The dimension alone does not imply a 2048² RGBA8 cube fits |
| `max_3d` | 256 | Per axis. 9 levels for a full 256³ chain. Depth shrinks with mip level |
| `max_layers` | 256 | Layers of a 2D array. Layer count remains fixed across mip levels |
| `min_line_width` | 1 | Pixels. Current provider reports its supported interval |
| `max_line_width` | 1 | Wider lines require an explicit capability |
| `min_point_size` | 1 | Pixels. Fixed-size path also works at 1 |
| `max_point_size` | 1 | Larger points depend on the reported range and shader support |
| `max_lod_bias` | 2 | Magnitude for implicit texture bias. Common range −2 to +2 |
| `min_texel_offset` | −8 | Inclusive constant spatial offset |
| `max_texel_offset` | +7 | Inclusive constant spatial offset |
| `max_render_width` | 2048 | Common explicit RGBA8 target width. Also require format, framebuffer and viewport support. Window size is a separate drawable query |
| `max_render_height` | 2048 | Same for height. A minimized window can have zero drawable extent |
| `max_color_targets` | 4 | Four color locations, four draw buffers and four color attachments in the common layout. Depth and stencil handled separately. Current clamp ≤4 |
| `max_color_attachment_bytes_per_sample` | 0 sentinel | No common aggregate byte counter in ES 3.0. Zero skips this extra cap. Respect any nonzero provider cap and each format's eligibility |
| `max_samples` | 4 ceiling, 1 default | ES minimum for the maximum is 4. Query supported counts for every selected format, usage and resolve path. One sample is the base case |
| `max_buffer_bytes` | `MAX_BUFFER_BYTES` or smaller | Signed native extent rounded down for 16-byte uniform alignment. The device can report a smaller buffer limit |
| `max_texture_bytes` | `MAX_IMAGE_BYTES` or smaller | Signed GL transfer extent. Validate both canonical and expanded uploads |

Four outputs can require identical blend state or fewer active outputs depending on the provider. [Vulkan's current color-target check](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/generic.rs#L334) can reduce the limit to one. A supported sampled format need not be renderable, blendable, filterable, resolvable or readable. Use [format and feature probes](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/capabilities.rs#L89) in addition to these numbers. In particular check the format-specific sample sets **by intersection**, since a scalar maximum cannot describe holes.

**Worked memory checks.** A 2048 × 2048 RGBA8 plane needs 16 MiB at one sample. Four planes need 64 MiB before any multisample storage, resolves or staging. Plan for each allocation in the application.

## 2. Object counts and lifetime limits

GLES, WebGL, Vulkan and wgpu report the same two device limits. The
[constants](../../crates/platform-contracts/src/render/abi/helpers.rs)
define renderer policy. The driver still negotiates swapchain image count
and physical memory limits independently.

| `GpuLimits` field | Constant | Value | Scope |
| --- | --- | ---: | --- |
| `append_buffers` | `APPEND_BUFFER_COUNT` | 3 | Reusable CPU vectors with matching GPU buffers, reserved at device creation. Each starts at 4 KiB or the smaller word-aligned device limit. A smaller peer catches up to the largest when selected. [Retained slices](../contracts/GPU_RENDERING.md#shared-upload-storage) can keep displaced allocations alive |
| `max_graphics_submissions_in_flight` | `MAX_GRAPHICS_SUBMISSIONS_IN_FLIGHT` | 2 | Shared by window and offscreen graphics. A batch occupies one slot until the backend observes completion. [Admission and retry](../contracts/GPU_RENDERING.md#graphics-submissions-in-flight) apply before issue |

The third buffer lets the CPU record while two submissions are outstanding.
An individual submission can use several buffers, for example after growth.
Standalone transfers, fences, receipt handles and recording scopes consume
no graphics slots.

The following constraints come from the operation shape, storage lifetime or backend implementation.

| Scope | Set value | What consumes it and how capacity returns |
| --- | --- | --- |
| Window | 1 device | Created with the window. Teardown revokes execution before the host disappears |
| Device | 1 active recording, 1 current view | Take or resolve each view before starting the next. End or abort the frame before batch execution |
| View | One root | The stack grows fallibly. Reset restores the root and clip |
| Geometry | 8 stream positions, 1 optional private index store | Geometry owns vertex references and private indices. Instance data comes from the view and shares the eight-slot limit. Final release drops mesh ownership immediately. Device shutdown revokes surviving meshes. Draws retain the versions they captured |
| Immutable buffer | One version | Exact initialization at creation |
| Transient buffer | One logical interval | Appends share an open backing. Growth starts a fresh allocation as often as needed |
| Writable buffer | One current version | Initially zero. Successful writes publish a new version while consumers retain older versions |
| Private geometry indices | One current set | Full replacements validate the original width and count, including any physical expansion |
| Authored texture | One current version | Dynamic and streamed updates reuse only idle, uniquely held storage. Device writes publish fresh storage |
| Attachment | One committed head per plane | Exports, reads and native work may retain earlier versions |
| Explicit batch | Nonempty, at most one window pass, final if present | Each operation has a representable ordinal |
| Query and capture processing | Backend dependent | A wgpu pass must fit one native query set. Vulkan checks the maximum byte size of each transform feedback range |
| Host results and receipts | Application controlled | Outstanding work owns its inputs. A live receipt can retain completed results |
| Private asynchronous helpers | 1 import read and 1 multi-plane export per device | Separate from public receipts. Export issues strips in groups of up to 16, with a 4 MiB allowance each |
| GL uniform copies | 16 per native buffer | Bounded cache of padded ranges |
| Pipeline variants | 64 per pipeline | The direct vertex profile removes the separate converted-stream cache. Eviction of a variant preserves references held by existing work |
| Backend clear pipelines | 64 per Vulkan stencil cache or wgpu clear cache | Clear corresponding lookup on a miss at capacity |
| Vulkan idle descriptor pools | 32 pools, 8192 sets, 8192 of each descriptor category | Counts idle retained capacity across pools. In-use pools follow native prepared owners |

See [buffer versions](../../crates/platform/src/gpu/resource/buffer.rs),
[texture storage](../../crates/platform/src/gpu/resource/texture.rs),
[attachments](../../crates/platform/src/gpu/resource/attachment.rs),
[completion](../../crates/platform/src/gpu/endpoint/completion.rs) and the
[common constants](../../crates/platform-contracts/src/render/abi/helpers.rs).

## 3. Application resource policy

The application chooses its total memory use and rendering workload.
The renderer validates descriptors, checked sizes, access rights and
backend capabilities. It retains exact resources through completion and
can reject reuse of occupied physical storage. Independent allocations
have no aggregate device quota. See [drawing targets and resource lifetime](../contracts/RENDER_SURFACES.md#application-resource-policy).
