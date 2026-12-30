# Renderer limits for the API design

[Ownership and lifetime guide](RENDERER_OWNERSHIP.md) · [Object matrices](RENDERER_OBJECTS.md)

**Design baseline.** The portable vertex profile below covers GLES 3.0, WebGL 2, Vulkan and native wgpu. The other common limits use core ES 3.0 and WebGL 2 as their reference, with NeoCogi policy for budgets. Use the common values to design content. The [vertex contract](../contracts/GPU_RENDERING.md#vertex-input) applies to every device. Historical implementation links describe `73b7f06`.

Three kinds of number answer different questions.

1. **Shape** determines the size of a fixed table, for example four color selections in a target.
2. **Capability** determines whether a particular operation works on this device, for example the sample counts for an RGBA8 target at a given size.
3. **Occupancy** determines how many live owners or bytes the device can currently afford, for example three outstanding versions of one plane.

A standard's minimum value for a maximum specifies what a conforming implementation must support in that dimension. Use the tightest applicable limit when several APIs constrain a field. A maximum alignment requirement works in the other direction. The standards do not set an application frame count, number of cached pipelines, GPU memory budget or submission queue length.

## 1. Common graphics limits

All 32 fields of [`GpuLimits`](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform-contracts/schemas/neocogi/renderer/gpu.ncidl#L1592) appear below. The last column follows [initial limits](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/capabilities.rs#L8), [device negotiation](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/execute.rs#L236) and [the shader writer](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/render/compiler/variant.rs#L121). Values are inclusive unless indicated. A KiB is 1024 bytes and a MiB is 1,048,576 bytes.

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
| Slots | One stride and step mode per used slot. Holes are allowed. Slot 8 is out of range even when it is the only slot. Several slots may reference the same page |
| Record stride | 4–252 bytes inclusive in multiples of four. Match bound and declared strides at draw time |
| Stream start | The effective byte offset into the page must be a multiple of four |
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
| `max_buffer_bytes` | 64 MiB | NeoCogi limit for one logical allocation. Native storage, widening, padding and staging have additional checks |
| `max_texture_bytes` | 64 MiB | NeoCogi limit for one complete logical allocation including mips, layers, faces, depth and format blocks |

Four outputs can require identical blend state or fewer active outputs depending on the provider. [Vulkan's current color-target check](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/backends/vulkan/generic.rs#L334) can reduce the limit to one. A supported sampled format need not be renderable, blendable, filterable, resolvable or readable. Use [format and feature probes](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/capabilities.rs#L89) in addition to these numbers. In particular check the format-specific sample sets **by intersection**, since a scalar maximum cannot describe holes.

**Worked memory checks.** One RGBA8 2048 × 2048 plane costs 16 MiB at one sample. Four cost 64 MiB before depth and historical versions. A single 2048 × 2048 RGBA8 cube at level zero costs 96 MiB and fails the 64 MiB texture check. A 256³ RGBA8 texture takes exactly 64 MiB at level zero. A full mip chain exceeds the cap.

## 2. Object counts and lifetime limits

These are design limits. The geometry, pipeline and resource-budget rows include direct fetch and the proposed geometry ownership changes. The [runtime contract](../contracts/GPU_RENDERING.md#geometry-ranges-and-instances) describes how the current renderer handles them.

| Scope | Set value | What consumes it and how capacity returns |
| --- | --- | --- |
| Window | 1 device | Created with the window. Teardown revokes execution before the host disappears |
| Device | 1 active recording, 1 current view | Take or resolve each view before starting the next. End or abort the frame before batch execution |
| View | 1 root included in stack limit | Push takes a slot. Pop returns it. A committed block keeps flattened values |
| Geometry | 8 stream positions, 1 optional private index store | Geometry owns vertex references and private indices. Instance data comes from the view and shares the eight-slot limit. Final release drops mesh ownership immediately. Device shutdown revokes surviving meshes. Draws retain the versions they captured |
| Read-only Device buffer | 1 fixed slot | Initial data at creation. No public writable page |
| Upload buffer | 3 fixed slots | Independent appendable generations. Multiple appends can use one open page until full or sealed |
| Device buffer with copy destination or feedback usage, or Readback buffer | 3 fixed slots | Initial logical zero contents. A write uses an eligible destination, with earlier contents pinned as required |
| Private geometry indices | 1 immutable or 3 reusable storage slots | Preserve validated ranges and account for physical expansion. Repeated sets within one page consume its declared capacity |
| Authored texture | Static 1, Dynamic ≤2, Streamed 3, Device current plus at most 2 previous | Immutable imports have one selected version. Updates are governed by the texture policy |
| Attachment plane | 3 outstanding image versions | Current head and other real owners count. Weak occupancy releases when the last image owner goes away |
| Whole attachment storage | 3 outstanding packed snapshots | Weak revision entries. A single native D2 export follows its image instead |
| Explicit batch | 1–256 entries, at most 1 window pass, final if present | Passes, blits and clear-only entries count. Builder consumed on authenticated submit |
| Stream or batch | 1,048,576 block occurrences | Includes repetitions. Budget and operation ceilings can reject much earlier |
| Device completion table | 64 live accepted records | Pending work or a live receipt can occupy a record. Retire work and release receipts |
| Query and capture processing | 4096 visibility segments and 4096 captures, 65,536 result operations | Per-execution structural limits alongside per-block and live result quotas |
| Host pixel results | 64 MiB aggregate | Pending and retained readable results share the cap. GLES packing has a separate 64 MiB staging ceiling |
| Private asynchronous helpers | 1 import read and 1 multi-plane export per device | Separate from public receipts. Export issues strips in groups of up to 16, with a 4 MiB allowance each |
| Vulkan window path | 2 in-flight command slots | A slot can be reused after its own completion. Presentation image count is negotiated independently |
| Vulkan standalone offscreen path | 1 command buffer and fence per lazy session | Shared across successive standalone jobs. No bound of one on the number of color outputs or passes |
| GL uniform copies | 16 per native buffer | Bounded cache of padded ranges |
| Pipeline variants | 64 per pipeline | The direct vertex profile removes the separate converted-stream cache. Eviction of a variant preserves references held by existing work |
| Backend clear pipelines | 64 per Vulkan stencil cache or wgpu clear cache | Clear corresponding lookup on a miss at capacity |
| Vulkan idle descriptor pools | 32 pools, 8192 sets, 8192 of each descriptor category | Counts idle retained capacity across pools. In-use pools follow native prepared owners |

Sources for these policies include [linear slots](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/buffer.rs#L160), [texture history](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/storage.rs#L36), [attachment slots](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/attachment.rs#L28), [batch entries](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/resource/batch.rs#L7), [block and image bounds](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform-contracts/src/render/abi/helpers.rs#L10), [completion table](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/completion.rs#L16), [query caps](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/query.rs#L18), [pixel readback](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/docs/contracts/GPU_RENDERING.md?plain=1#L1481), [export strips](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/endpoint/targets/snapshot.rs#L17) and [backend caches](RENDERER_OWNERSHIP.md#4-what-persists-between-frames).

## 3. Device budgets

Keep the [current defaults](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform-contracts/src/render/abi/helpers.rs#L273) as the common configuration. The [validator](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/budget.rs#L30) accepts the ranges below. These values are quotas, not the sizes of arrays to allocate up front.

| `RenderBudget` field | Set default | Allowed configuration | Charge lifetime |
| --- | ---: | --- | --- |
| `resources` | 1024 | 1–65,536 | Pages and builders count until collection. Standalone geometry counts until final release. Captures can keep backing bytes charged separately |
| `live_bytes` | 256 MiB | 1 byte–1 GiB | Charged versions, metadata, inputs and results until corresponding owners release them |
| `linear_backing_bytes` | 1 GiB | Positive u64 | Separate cumulative linear backing requests including CPU, native and staging allocations |
| `pending_bytes` | 8 MiB | 1 byte–64 MiB | Live command, replay, uniform and temporary payload charges. Can span frames |
| `frame_draws` | 16,384 | Positive u32 | Attempted draws and regional clears. Recording and execution have their own checks |
| `frame_elements` | 67,108,864 | Positive u64 | Attempted element work with instance multiplication and rules for clipped and zero-instance draws |
| `live_views` | 256 | Positive u32 | View handles held, including expired ones, until handle drop |
| `stack_depth` | 64 | 1–64 | Includes the root of the current view |
| `query_count` | 64 | 0–65,536 | Per recorded block and live results across submissions. Zero disables |
| `feedback_bytes` | 2 MiB | 0 to `live_bytes` | Reserved transform feedback including pending data. Zero disables |
| `transfer_bytes` | 32 MiB | 0 to `live_bytes` | Explicit transfers and retained readback. Zero disables |

The [internal blit account](https://github.com/NeoCogi/neocogi-platform/blob/73b7f06938d2bb2edf6c5a7602570b555225b096/crates/platform/src/gpu/budget.rs#L53) uses independent defaults with query, transfer and feedback quotas set to zero. Application objects cannot borrow that budget. Driver allocations, transient internal data, live logical bytes and charged backing requests use different measurements. Their sum is not a measurement of resident memory.

## 4. Admission rules for the common profile

1. Keep the common table shape stable. Freeze device capabilities after provider selection. Require the full portable vertex profile before admitting a device. For other ordinary numeric maxima, the usable common value is the smaller of the common ceiling and the reported device capability. Treat unavailable features, disabled budgets and the aggregate color sentinel according to the meaning of each field.
2. For intervals, intersect the ranges. For offsets, require divisibility by the binding and data-type alignments. For masks and formats, intersect the supported sets. For vertex input use the declared bytes directly. Validate widened private indices separately.
3. Validate the entire byte span with checked arithmetic. Each bound vertex or instance stream has a positive record count, `VERTEX` usage and `base + count × stride ≤ initialized_bytes`, including padding of the final record. Use an empty span only for an unbound slot. Match direct ranges to vertex capacity, indexed ranges to index count and each referenced vertex to vertex capacity.
4. Check creation, update and replay against their own counts and bytes. Excessive size cannot be fixed by waiting. Temporary occupancy can clear only when the blocking owners release or the relevant work retires. Reporting unsupported hardware separately prevents useless retries.
5. Use fixed arrays for small shape bounds where appropriate, such as four colors, eight stream positions or sixteen attribute locations. A 256-entry batch ceiling, a million possible block occurrences and an 8 MiB budget do not imply a requirement to allocate those maxima on every frame. Reuse reserved capacity where its owner and release point are known.

This profile establishes design values and their provenance. Applying new clamps to existing applications or changing backend allocation policy would be a separate implementation change.
