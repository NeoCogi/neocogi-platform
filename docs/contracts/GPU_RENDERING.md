# Generic graphics resource and recording contracts

The renderer ABI describes buffers, geometry, sampled textures, samplers, shaders,
graphics pipelines and bounded draw commands. Semantic meshes, cameras and
materials belong to callers. GPU payloads use explicit bytes, vertex formats and
uniform layouts; Rust or generated ncidl record layout never defines GPU layout.
Rust callers can publish initialized bytes with `source::Bytes` and typed pipeline
arrays with `source::PipelineDesc`; these helpers define no semantic geometry.
[Triangle](../../examples/native/triangle.rs) records a shader-generated triangle
without a vertex stream. It uses the same device, pipeline and frame operations
as the viewer.

The standalone [glTF examples](../../examples/native/gltf/README.md)
similarly own their scene import, arcball camera, materials and animation. Their
64-byte vertex streams and 64-matrix uniform palettes exercise indexed, textured,
depth-tested drawing and GPU skinning through these same generic contracts.
Scene/node/skin semantics remain outside the renderer.
Their image-based lighting similarly packs RGBE radiance, filtered environment
levels and BRDF data into ordinary 2D images; the example owns HDR decoding,
material atlases and skybox semantics. This does not extend the portable texture
formats, mip count or sampled-slot limits.

## One device owns execution and resources

One application host serves all [peer windows](RENDER_SURFACES.md#window-and-device-identity).
Its rendering methods lend one interface at a time. [Linked hosts](RENDER_SURFACES.md#linked-host-attachment)
can open a graphics-only device without input registration. No child
object or extent observer can recover the device. A backend-specific compiler
can still use the [typed shader program](SHADER_COMPILATION.md#typed-program-and-writer-bindings)
and CPU writer without opening a display.

The [device](../../crates/platform/src/gpu/endpoint/mod.rs) owns the selected
native driver and the [submission queue](../../crates/platform/src/gpu/endpoint/completion.rs).
Each window has its own extent observer. [RenderState](../../crates/platform/src/gpu/record.rs) keeps the
current frame, view, command storage and ordered submission scratch space.
[ResourceManager](../../crates/platform/src/gpu/resource.rs) owns the initial
framebuffer target, storage keys and private blit resources.
Device methods have exclusive access to execution and mutation.

Borrow the render host or encoder from the application host, or use `query_mut` on a graphics-only device. The host
creates targets, maintains completed work and begins a frame.
The encoder lets drawing code create resources, record commands and seal blocks.
Lend one interface at a time. Borrowing the encoder gives a widget no access
to presentation. Reentering the device from its own callback would require
a second exclusive borrow. The device keeps both fields in place throughout
the call. Read a saved extent during a callback. Borrow the application host again
only after returning the projection. After close, extent reads fail with
`NC_E_DROPPED`.

This is a **trusted in-process API**. Pass the live, unmodified COM
projection returned by the platform or its SDK. Even an empty marker
must preserve the original object and vtable pair. Fabricating a pair
or using an expired pointer violates the ABI and can break memory safety.
See [trusted COM handles](../architecture/RENDERER_RESOURCE_LIFETIME.md#trusted-com-handles).

Each handle owns its typed payload. Shared clones keep that same object
alive. The device checks its concrete projection and physical owner directly
without calling application code. A resource from another device fails with
`RENDER_E_OWNER`. A genuine frame or view token from the same backend that
does not match the active recording scope fails with `NC_E_DROPPED`.
A weak binding identifies one specific payload.
No strong binding survives a provider callback. Final release immediately
invalidates weak bindings. A previously
recorded operation keeps its own references.

Dropping an exclusive [mesh](#geometry-ranges-and-instances) releases its
private index version, mesh metadata and stream references.
A recorded indexed draw still owns the exact vertex and index versions.
All built-in backends [release idle native storage](../architecture/RENDERER_RESOURCE_LIFETIME.md#final-native-release)
on final native drop, even if the application never makes another renderer
call. A drop can synchronously invoke the driver on the owner thread.
A native GLES destructor can select its original context through the
provider. The application chooses when to release its handles and should
schedule large releases outside latency-sensitive work. One mesh, block
or scene can release many allocations.

Applications choose how much storage and rendering work to request.
Check the device capabilities for each resource and handle allocation
failures. Recorded commands, native uploads and pending submissions can
outlive a public handle. Ending a recording supplies no completion evidence.
Release old results and avoid queuing work faster than the GPU can retire it.

### Application lifetime and automatic release

The [standalone host](../architecture/COMPONENTS.md#standalone-application-lifetime)
runs one application on one logical device for its entire lifetime. Permanent
device loss ends the run. The application owns its windows and borrows the device
through the host. Store resources as ordinary application fields. COM owners release
their references automatically on drop. No manual cleanup pass is required.

**The host guarantees application destruction before host and device
destruction.** This order also applies on failed initialization, forced
release and unwinding. Only orderly shutdown promises drain and shutdown
callbacks. A native host must keep the providers loaded through final release.
Embedders managing independent windows or graphics-only devices must impose
this order themselves.

**The application must confine device-bound objects to that session.** This
includes frames, recordings, batches, views, pending results and references
captured by callbacks. Do not let globals, caches, tasks, cycles or returned
values keep any of them alive beyond the application. Detach late callbacks.
A count or a copied screenshot can outlive the session.

[Device destruction](../architecture/COMPONENTS.md#device-destruction)
ends execution, settles outstanding work according to
the backend and releases device-owned state. With the contract satisfied
there is no application resource left to pin the physical device. Actual
GPU completion and the driver's return of memory follow backend rules.

An escaped handle violates the contract. A short borrow cannot prevent a
separate COM owner from escaping. Retention alone remains memory-safe under
the existing ABI, owner-thread and provider requirements. An escaped handle
can retain memory, a physical context, a hidden window or an exclusive
drawable reservation. In that case the host cannot guarantee timely release
or immediate reattachment. Resource descriptors remain readable. A new
device rejects the old resources with `RENDER_E_OWNER`. Final release
can select the original live GLES context. It cannot resume execution or
revive a lost context.

Pipeline, instance, uniform, texture and sampler bindings weakly observe
public resources. Each draw checks current liveness and
captures exact slot contents, complete bindings, persistent uniform ranges
and bounded view/clip state. Owner expiry prevents later capture, while already
recorded work retains its backing through GPU completion. Pipelines retain shader
artifacts independently of public shader owners. Weak expiry is not a callback
or proof of GPU completion. Retirement releases only storage whose actual owners
and completion requirements are satisfied.

Read-only Device buffers require an exact `&IGpuDataSource`.
All other linear allocations reject initial data. Ordinary
immutable image creation through `IRenderDevice::create_image` accepts `InitialGpuData<'_>`.
Pass `InitialGpuData::None` to initialize zero pixels or
`InitialGpuData::Some(source.as_com_ref())` to supply exactly the image bytes.
The optional source is borrowed for this synchronous call. The caller retains
ownership throughout the upload.

One application host lends one device for the full run. Its windows can share
resources. A window surface selects a specific presentation target. Public
handles expose no driver identity. An independently opened graphics device
has its own native core and cannot consume another device's resources.
Portable byte sources and compiler artifacts remain independent of a driver.

Use `IRenderHost::maintain` to poll pending work between frames. It acquires,
clears and presents no target. Native transaction exits also service completed
work. An incomplete submission keeps the resources it uses. Dropping the last
owner of an idle resource requires no maintenance call. Release GL resources
while their provider can still make the owning context current.

Create resources directly through the device's exclusive `IRenderEncoder`.
Keep the concrete owner returned by each constructor. Borrow
`IGpuBuffer` through `owner.query_ref::<IGpuBufferAbi>()?` for binding
and copy input. The common buffer interface exposes only `desc()`. Each object implements exactly one leaf interface.
Rebuild providers and clients together for this ABI.

| Constructor | Owner | Contents | Copy destination | Host readback |
|---|---|---|---|---|
| `create_immutable_buffer(desc, source)` | `IImmutableGpuBuffer` | Exact initialization once | No | Yes |
| `create_writable_buffer(desc)` | `IWritableGpuBuffer` | Initially zero | Yes | Yes |
| `append_buffer(usage, data)` | `ITransientGpuBuffer` | Exactly one append | No | No |

`GpuBufferDesc { byte_len, usage }` describes one logical allocation from
one byte to `max_buffer_bytes`. Combine `GpuBufferUsage::VERTEX` and
`UNIFORM` for shader input. `NONE` permits transfers alone. Any other
bit is invalid. A binding must match its declared role. Private indices
belong to geometry. The application retains its own copy of transient
input if it needs the original bytes again.

A writable buffer can change versions only between recordings. Instance
and uniform bindings check readiness when bound. A draw requires the
public owner to remain live until capture. Later writes leave captured
ranges and the descriptor unchanged. Ending or abandoning a recording
releases its temporary bindings, even if a sealed block remains live.

`create_texture` returns an exclusive `IGpuTexture`. Its `desc()` reports
the visible usage subset, including on imports. Texture usage still
requires a nonempty set of permissions. Both descriptor getters return
values and survive device shutdown. Neither getter selects a context.
Ordinary immutable images use `create_image` on the device.

`GpuVertexStreamInfo` supplies the byte offset, byte stride and record
count for a geometry or instance binding. Stride must be positive and at
most `limits.max_stride`. Count must be positive. Check
`offset + stride * element_count <= initialized` with checked arithmetic,
including padding of the final record. Pipelines define attribute layout
and must agree with stream stride. Unbound slots use `GpuVertexStreamInfo::EMPTY`.

Resource handles own typed state for one device. Physical ownership,
usage and update mode determine which operations are available. Lending the
encoder lets the caller allocate resources on that device. Application-owned scene
objects can release their handles independently. Geometry retains its
vertex storage and sealed draws preserve the versions they captured.
An expired binding cannot be reused to record another draw.
If a storage or data provider drops the recording frame, the device discards
its pending commands before returning, including on provider failure.
Dropping a final GL owner can select its context and invoke the provider
recursively. The device checks for abandonment after cleanup and observes
any loss caused during selection. Draws
recheck the frame and bindings after selection and preserve the first error.
An earlier rejection or selection error takes precedence. Otherwise context
loss returns `RENDER_E_BACKEND`, even if the same callback dropped the frame.
Expiry alone returns `NC_E_DROPPED` for work that requires that frame.
An independent resource operation can still succeed after discarding the frame.

Block transfer, shader, pipeline and image creation finish callback-capable
cleanup before publishing an owner. A failed block allocation leaves the
committed view available for retry. Begin-view and command recording also
check health after reclaiming released command and batch storage. Cancellation,
expiration and frame abort take effect even if their cleanup reports loss.
They cannot reverse an earlier rejection. Framebuffer size and target queries
settle callbacks before returning.

Completion waits and polls preserve the queue result, including pending and
failed proofs. They release abandoned recording after the observation and
before returning. Loss during final native release stays latched for later
device work. It never changes an accepted receipt or causes another wait.

Static creation checks the descriptor before any bulk read.
The device reads the exact source length into
candidate storage and rechecks the length and storage availability before
publication. A read can release an older owner without affecting the
candidate. A failed read skips reselection and drops the unpublished
candidate. No partial handle escapes. The driver reserves persistent
buffer storage and the initial private index allocation before publication.
Later index replacements and transient uploads can fail at native preparation.

### Shared upload storage

Opening a device reserves three append slots on GLES, WebGL, Vulkan and
wgpu. Each starts at 4 KiB or the device's smaller word-aligned buffer
limit. A failed reservation fails device creation.

Vulkan writes each append directly into its final persistent mapping.
The slot has no CPU vector. Writes zero alignment gaps and the final
16-byte binding tail. The first consuming draw or standalone copy flushes
noncoherent memory before GPU access. A rejected preparation can retry
from the same bytes.

wgpu reserves a mapped staging buffer alongside each device destination.
Appends write directly into staging. Preparation unmaps it and records
one GPU copy of the initialized prefix, rounded up to a zero-padded word.
GLES and WebGL upload from a reusable CPU vector per slot at first use.

One cursor serves all vertex and uniform appends across encoder borrows.
Each append takes a nonempty input at offset zero. The physical base is
aligned to 256 bytes for uniforms or four bytes otherwise. Gaps are zeroed.
The logical length excludes gaps and padding. Bounds checks use that length.
The renderer adds the private base once when recording the physical address.

An open prefix can grow several times during one recording. When the next
append cannot fit, the device replaces that slot with one large enough
for the new input, normally doubling capacity up to the device limit. Earlier
slices stay on their original allocations until their last consumers finish.
Only after the owner, storage and first write succeed can the device
advance the cursor or displace a slot. Failure leaves the previous prefix
usable and the slot order unchanged.

Capturing a pass pins its slices. Later passes can append disjoint ranges
until submission freezes the prefix. An explicit copy can freeze it earlier.
Each linear upload covers the entire initialized prefix from byte zero,
including alignment gaps, plus the required native padding. For example,
three vertex bytes followed by five uniform bytes at offset 256 give a
261-byte prefix. wgpu copies 264 bytes and GL writes 272 bytes with padding.
The two public slices still expose only three and five bytes respectively.
Texture regions and ordered GPU copies keep their own offsets and extents.

Successful preparation allows another use of the same version. It does
not establish GPU completion. A failed upload retains the input needed
to retry the whole prefix. Once a backend accepts a vector upload, the
device clears the pooled vector and retains its capacity. Clearing does
not erase memory.

The next stream reuses an idle slot, discards abandoned input and assigns
a fresh content identity. A smaller slot grows to match the largest when
selected. Each must be free of both logical and native users before reuse.
Neither presentation nor the start of a recording invalidates a slice.

A handle, geometry, pending transfer or replayable block can keep a whole
allocation alive. If all three slots are pinned, the renderer replaces
the least recently selected slot. Prior users retain its allocation.
A displaced CPU vector survives until upload acceptance or the last
owner drops. The three slots bound reusable storage. Live older allocations
can raise memory use beyond those slots. Use immutable buffers for long-lived
assets. The device releases its scratch storage at shutdown.

### Texture sizes and transfer layout

`GpuTextureFormat::info()` describes the 65 logical storage encodings.
The [format table](../../crates/platform-contracts/src/render/abi/format.rs)
records bytes per texel or block, component count, scalar family, sRGB
transfer and the color filtering and rendering rules from
[ES 3.0 tables 3.13 and 3.14](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=143).
It describes the encoding independently of the driver's supported uses.
The renderer supports `Rgba8Unorm`, `Rgba8Srgb` and these color encodings
on devices with the required native support.

| Encoded components | Texture formats |
| --- | --- |
| Eight-bit unsigned normalized | `R8Unorm`, `Rg8Unorm`, `Rgb8Unorm`, `Rgb8Srgb` |
| Eight-bit signed normalized | `R8Snorm`, `Rg8Snorm`, `Rgb8Snorm`, `Rgba8Snorm` |
| Binary16 | `R16Float`, `Rg16Float`, `Rgb16Float`, `Rgba16Float` |
| Binary32, nearest only | `R32Float`, `Rg32Float`, `Rgb32Float`, `Rgba32Float` |
| Packed 16-bit | `Rgb565Unorm`, `Rgba4Unorm`, `Rgb5A1Unorm` |
| Packed 32-bit | `Rgb10A2Unorm`, `R11G11B10Float`, `Rgb9E5Float` |
| Signed integer, nearest only | `R`, `Rg`, `Rgb` or `Rgba` followed by `8Sint`, `16Sint` or `32Sint` |
| Unsigned integer, nearest only | The same channel counts with `8Uint`, `16Uint` or `32Uint`, plus `Rgb10A2Uint` |

The multi-byte uncompressed paths require a little-endian host. The device records
usable formats when it opens. Vulkan checks optimal tiling, sampled image
support, transfer destination and exact image limits. Filterable formats
also require linear sampling. Binary32 rejects linear minification,
magnification and mip filtering at `bind_texture`, even on a device
that can filter these formats. wgpu uses
guarantees for the enabled features and actual texture usage. GLES
uses the core color formats with byte-aligned unpacking.

Query `format` for the operation family
and `texture_support` for an exact descriptor, including width, height
and level count. Creation applies the same restrictions before any
data provider callback.

The three packed 16-bit layouts use the stored little-endian word
directly. Red occupies the most significant bits and the last component
occupies the least significant bits. GLES uses the matching packed upload
types. Vulkan checks each corresponding `PACK16` format. The wgpu
backend reports `Unsupported` for these layouts because its texture
formats do not include those encodings.

### Sampled depth images

The renderer supports raw depth and comparison reads for 2D,
array and cube images. Query `format(...).comparison` before using
[shadow reads](SHADER_COMPILATION.md#projected-sampling-and-depth).
Raw depth requires nearest filtering. The comparison sampler can
filter comparison results. Both read only the depth aspect. A stencil
image on its own has no sampled type. These capabilities describe
CPU-authored images independently of attachment support.

| Backend | CPU-authored depth formats |
| --- | --- |
| GLES | `Depth16Unorm`, `Depth24Unorm`, `Depth32Float`, `Depth24Stencil8` and `Depth32FloatStencil8` |
| WebGL 2 | Same except `Depth32FloatStencil8`, which forbids a non-null upload |
| Vulkan | Each of the five formats that passes the device's sampled and transfer checks |
| wgpu | `Depth16Unorm` on adapters with depth copies and comparison samplers |

For raw uploads the depth float must be finite and in [0,1]. Unused
bits in depth and stencil words must be zero. A malformed active texel
rejects the entire write before selecting a storage slot. Padding bytes
are ignored. `encode_pixels` clamps finite inputs during conversion.

The driver converts upload bytes during preparation. GLES and WebGL
expand 24-bit depth to a normalized 32-bit transfer word. Vulkan copies
the two aspects of a packed image from separate planes and transitions
them together. Each depth or stencil plane starts at a four-byte boundary,
including a 16-bit mip after an odd number of texels. A slot that needs
conversion also reserves the full size of the converted transfer. Each
representation must fit the image size limit.

### Compressed images

The renderer also supports the ten compressed encodings below.
Each level holds a complete rectangular grid of 4×4 blocks even when
its last row or column is partial. No component conversion or byte
swapping applies.

| Bytes per block | Compressed encodings |
| --- | --- |
| 8 | `EacR11Unorm`, `EacR11Snorm`, `Etc2Rgb8Unorm`, `Etc2Rgb8Srgb`, `Etc2Rgb8A1Unorm`, `Etc2Rgb8A1Srgb` |
| 16 | `EacRg11Unorm`, `EacRg11Snorm`, `Etc2Rgba8Unorm`, `Etc2Rgba8Srgb` |

GLES 3 uses its core compressed texture entry points. WebGL 2 requires
successful activation of `WEBGL_compressed_texture_etc`. Vulkan enables
`textureCompressionETC2` when available, then probes the storage and
sampling flags for each encoding. The wgpu profile requests
`TEXTURE_COMPRESSION_ETC2` when available. It checks the features
actually enabled on the device, including on externally supplied test
devices. Use `texture_support` to check a descriptor before supplying
encoded blocks.

wgpu requires the allocated base width and height to be multiples of four.
Each queue write covers whole blocks, including any partial block at
a lower mip. Shader coordinates still use the logical width and height.
A selected mip interval that begins with a partial block uses a private
image starting at the original level zero. It contains levels through
the last selected mip. A native texture view hides the earlier levels.
The device reserves the entire private image, and releasing one selection
cannot change a different selection's base mip.

For a 12×8 ETC2 RGB8 texture with four levels, the block counts are
6, 2, 1 and 1. Storage uses 80 bytes. Selecting just level two gives a
3×2 image. Its private allocation includes the first nine blocks,
requiring 72 additional bytes. A second draw sharing that exact live
selection reuses the same native backing.

For example, a 12×8 image has a 6×4 mip at level one. A patch at
`(4, 0)` of size 2×4 consumes one full block. A 2×4 patch at `(0, 0)`
would end inside a block before the right edge, so validation rejects
it before a provider read. Updates to a dynamic texture preserve
the other block. The driver uploads the resulting complete levels
on realization and on refresh.

The eleven unpacked RGB formats report `Emulated`. The physical format
is the corresponding RGBA format, probed at device creation. Only native
initialization and refresh expand the data. Every texel keeps its three
encoded components and gains an alpha of one in the same scalar type. This also applies to
zero-initialized texels. The sRGB conversion still occurs once in the
sampler. The original three-channel bytes and pitches remain visible to
the application.

The canonical and expanded payloads must each fit `max_texture_bytes`.
The renderer checks both before reading the provider. For example, a 2×1
RGB8 texture with two levels has three texels. Its provider supplies nine
bytes. Its expanded native upload occupies twelve bytes. Each streamed
slot or independently uploaded selection can require its own backing.

Textures can allocate any
positive number of levels up to the complete chain. Omitted initial
data for writable storage zeroes the entire allocation.

`desc.level_extent(mip)` validates dimensions and the mip chain.
Images use `GpuTextureDimension::D2`, `D3`, `Cube` or `D2Array`.
The [shader type](SHADER_COMPILATION.md#image-dimensions) must match.
A cube has six square faces ordered +X, −X, +Y, −Y, +Z, −Z.
Each face begins with its T=0 row. The dominant direction component
selects the face. The table gives the face-local axes before dividing
by the magnitude of that component and mapping [−1, 1] to [0, 1].

| Face | S | T |
| --- | --- | --- |
| +X | −Z | −Y |
| −X | Z | −Y |
| +Y | X | Z |
| −Y | X | −Z |
| +Z | X | −Y |
| −Z | −X | −Y |

GLES allocates every mip with immutable storage. A cube upload addresses
each face separately, while arrays and volumes use a single 3D upload
per level. Vulkan and wgpu use 2D storage with a cube or array view.
Their volume storage uses one layer with spatial depth.

The wgpu GL adapter infers storage from the shape. It interprets
a one-layer array as a 2D image and a square array with a multiple of
six layers as cube storage. Its `texture_support` rejects these shapes,
including a later square mip that could become the base of a selected
interval. For example, an 8×4 array with six layers can have levels
8×4, 4×2 and 2×1 on this adapter. Including the 1×1 level rejects
the descriptor.

At each mip halve each spatial axis with a minimum of one. Volume depth
shrinks, array layer count and cube face count stay fixed. Texture
storage excludes stencil-only renderbuffers and volumes with
[depth](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=140)
or [ETC2/EAC](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=161)
encodings.

`desc.texture_bytes(limit)` checks the complete canonical payload. Mip
levels, then slices, then rows are contiguous starting at zero. Rows
start at the top and pixels run left to right. Compressed data consists
of unchanged 4×4 blocks, rounding each axis up before multiplication.
A cube with 256² RGBA8 faces and nine levels needs 2,097,144 bytes.

`desc.footprint(region, layout)` checks one region and computes independently
the texture byte offset, storage strides, active bytes per row, block row
count and exclusive end of the pitched image. The caller checks
`image_end` against the logical byte capacity. For a 5×3×2 RGBA8 transfer
with offset 8, row pitch 32 and slice pitch 96, the last active byte ends
at 188. A compressed region starts on a block boundary and may end with
partial blocks only at the right or bottom mip edge.

#### Encoding a tight upload

`encode_pixels(src: PixelSlice<'_>, format: GpuTextureFormat, dst: &mut [u8])`
converts interleaved components directly into the canonical bytes. It
checks the exact count, component family and integer ranges before
writing. No intermediate buffer is allocated. All words use little-endian
order and all channels appear in R, G, B, A order when present.

```rust
let mut packed = [0; 2];
encode_pixels(PixelSlice::U8(&[255, 0, 0]), GpuTextureFormat::Rgb565Unorm, &mut packed)?;
assert_eq!(packed, [0, 248]);
```

| Source | Destination and interpretation |
|---|---|
| `U8` | Unsigned normalized and sRGB bytes. Supplied sRGB bytes are already encoded. Packed normalized colors quantize from the byte range. |
| `F32` | Linear color, normalized channels or depth. Clamp normalized values and round to the nearest representable value, ties to even. Convert RGB to sRGB when requested, keeping alpha linear. |
| `I32` and `U32` | Corresponding integer formats, including 10/10/10/2 unsigned. Each component must fit exactly. |
| `DepthStencil` | Pairs of normalized depth and an 8-bit stencil. |
| `Blocks` | Whole ETC2 or EAC blocks copied unchanged. |

The 16-bit packed colors put red in the high bits and the last channel
in the low bits. The 32-bit packed colors put red in the low bits.
Depth24 uses the low 24 bits of a zero-extended word. D24S8 puts depth
in the high 24 bits, D32FS8 uses an IEEE float and a second zero-extended
stencil word. All depth inputs must be finite and clamp to [0,1].

Binary32 colors keep their bits. Binary16 and the
[unsigned 11- and 10-bit floats](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=21)
round once from binary32, with ties to even. All three preserve
positive infinity and represent NaN with a quiet NaN. Binary16 preserves
negative infinity. Unsigned values clamp negative inputs to zero and
finite overflow to the largest finite value.
The [shared-exponent encoding](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=142)
requires finite RGB, clamps to [0,65408] and rounds half up on the shared
mantissa grid. Nonfinite normalized inputs fail.

Use `GpuTextureDesc::sampled_2d` for one level of tightly packed texels.
Set `mip_count` before creation to include more levels. For example,
a 5×3 RGBA8 base has room for a 2×1 level and a 1×1 level. Their byte offsets
are 0, 60 and 68. The exact initial payload is 72 bytes.

```rust
let desc = GpuTextureDesc {
    mip_count: 3,
    ..GpuTextureDesc::sampled_2d(
        Size { width: 5, height: 3 },
        GpuTextureFormat::Rgba8Unorm,
        GpuTextureUpdate::Dynamic,
    )
};
let mut pixels = vec![0; desc.texture_bytes(MAX_IMAGE_BYTES as u64)? as usize];
pixels[68..].copy_from_slice(&[0, 0, 255, 255]);
let last = desc.level(2)?.bytes(&pixels)?;
assert_eq!(last, &[0, 0, 255, 255]);
```

`desc.levels()` checks the complete chain before iteration. The
iterator supplies the extent, offset and tight row and slice strides
used by all three native upload paths. Each level is defined during
realization and refreshed on reuse of idle backing storage. Initialization
never infers lower levels from the base.

`upload_texture(texture, region, layout, source)` accepts a nonempty
rectangle at the selected level with z = 0 and depth = 1. For width W and height H,
check row_bytes ≥ 4 × W and slice_bytes ≥ H × row_bytes. The required byte
extent is `offset + (H - 1) * row_bytes + 4 * W`. Extra bytes are allowed.
Read the complete bounded source once, recheck its length and
destination after callbacks, then copy only active pixels. A dynamic upload
preserves other pixels. A streamed upload zeroes them. Invalid pitches,
short data, failed selection and allocation failure leave the texture intact.

### Selecting a mip interval

A `Static` image releases its initialization bytes when the driver accepts
the upload, including compressed, converted and multi-level images.
A cancelled preparation keeps the source for retry. Use `desc.view()`
to sample the complete chain. A restricted static interval returns
`RENDER_E_UNSUPPORTED` at bind time. Upload an independent image if the
application needs a different base level.

Dynamic and streamed textures keep editable authoring data to apply
rectangular uploads and create independent mip intervals.

Pass a `GpuTextureView` value in each `bind_texture` call. The default
exposes only level zero. Use `desc.view()` for the complete chain,
`GpuTextureView::level(2)` for the blue pixel above or an explicit
nonempty interval for a subset.

```rust
let selection = GpuTextureView { base_mip: 1, mip_count: 2, ..Default::default() };
encoder.bind_texture(view.as_com_mut(), GpuShaderStage::Fragment, 0,
                     texture.as_com_ref(), selection, sampler.as_com_ref()).into_result()?;
```

Here shader level zero is the 2×1 image. Binding checks the interval
against the texture and rejects invalid swizzle tags. Each mapping takes four selectors in
output RGBA order. Each selects R, G, B, A, Zero or One. For example,
`[GpuSwizzle::B, GpuSwizzle::G, GpuSwizzle::R, GpuSwizzle::One]`
swaps red and blue and forces opaque alpha on a successful read.
The binding keeps weak references to
the resources. A nonempty draw captures the current texture revision.
A complete selection uses that revision directly. A subrange shares
its CPU bytes and uploads the selected levels to a
separate native image. This allows simultaneous views of one texture
even where base and maximum levels are texture parameters.

Repeated captures of the same live interval and revision share the
native image. The lookup itself holds only weak references. A successful
upload clears the lookup and leaves recorded draws intact. The caller
has no additional view handle to release.

### Sampler state

`GpuSamplerDesc::default()` selects nearest filtering, disables mip
selection, clamps U/V/W to the edge and uses the interval [−1000, 1000].
Magnification and minification are independent. The renderer
supports all six combinations of `min_filter` and `mipmap_filter`, all
three wrap modes on each axis and finite, ordered LOD bounds. A shadow
comparison can be described independently, but pairing one with a color
image rejects the recording.

```rust
let sampler = encoder.create_sampler(GpuSamplerDesc {
    min_filter: GpuFilter::Linear,
    mag_filter: GpuFilter::Nearest,
    mipmap_filter: GpuMipmapFilter::None,
    address_u: GpuAddressMode::Repeat,
    ..Default::default()
}).into_result()?;
```

With `GpuMipmapFilter::None`, minification still uses `min_filter`.
GL has two non-mip minification tokens. On WebGL 2, ANGLE can select an
in-level filter before applying the LOD clamp. If the entire interval
requires minification (`min_lod > 0`), the backend sets both filters to
`min_filter`. If it requires magnification (`max_lod <= 0`), both use
`mag_filter`. Intervals spanning both choices keep the two filters.

Vulkan and wgpu use nearest
mip selection with both bounds clamped to [0, 0.25]. Positive LODs can
still select minification and always round to level zero. For mipmapped
sampling they clamp to [0, 32], covering every representable mip.
An explicit shader LOD selects the filter even on a single-level texture.

## Appending and reading linear bytes

Each append returns its own owner. Offsets in all operations are
relative to that owner's first byte. Keep each weakly bound input alive
through its dependent draws. Geometry captures immediately. A draw
captures the selected revision even if the caller later drops the owner.

```rust
for matrix in matrices {
    let data = encoder.append_buffer(
        GpuBufferUsage::UNIFORM, NcCopyFromBufferOffset::new(0, matrix),
    ).into_result()?;
    encoder.bind_uniform_buffer(
        view.as_com_mut(), GpuShaderStage::Vertex, 0,
        data.query_ref::<IGpuBufferAbi>()?,
        GpuBufferRange { offset: 0, byte_len: matrix.len() as u64 },
    ).into_result()?;
    encoder.draw(view.as_com_mut(), 3, 1, 0).into_result()?;
}
```

Check `GpuFeature::BufferAppend`. GLES3 and WebGL2 upload the initialized
prefix at preparation. Vulkan flushes noncoherent append mappings before
first use. wgpu copies from mapped staging as described under
[shared upload storage](#shared-upload-storage). Host reads always use [ordered transfers](#ordered-buffer-transfers).

The 0.5 Rust inspection API exposes `BufferVersion::byte_len()` for the
initialized backing prefix. The previous `BufferVersion::bytes()`,
`UniformData::bytes()` and public `VersionBytes` have been removed.
Use `UniformData::offset()` and `byte_len()` for a binding. Keep authored
input or request a permitted ordered snapshot to inspect contents. The
typed COM methods and layouts are unchanged.

Persistent buffers, including private index and metadata uploads, release their initialization payload on a
successful mapped write (Vulkan), checked upload (GLES and WebGL) or
accepted scoped submission (wgpu). A fresh writable buffer starts with
zero bits, without a matching host vector. A cancelled initialization
keeps its original payload for the next attempt.

Native wgpu reserves an unmapped destination for each immutable buffer
and private index store. Creation issues no copy and needs no submission,
wait or later maintenance. The first native consumer stages the source
bytes with the existing upload path. It rounds the copy up to four bytes
and zeroes the padding. The consuming submission retains the staging
allocation and destination until completion. A cancelled preparation
leaves the bytes available for retry. A ready alias reuses the same
destination without recording another copy.

wgpu releases one-shot upload staging after the consuming submission.
Cancelling a one-shot upload discards its staging and keeps the original
input for retry.

Each native wgpu readback or occlusion staging buffer has one mapping
generation at a time. The executor starts its callback only after submission
and retains all outstanding generations independently of the receipt.
A callback can update only that generation's result. Dropping a receipt or
failing one query leaves the remaining callbacks observable. Successful
reads unmap after the CPU copy or on final release. A failed map discards
its staging allocation. The next use may allocate a replacement.

Native wgpu texture uploads use whole format blocks and 256-byte row
alignment. Checked sizes include the final padding. A transfer can span
several staging buffers to respect the device limit. These buffers share
one queue submission and stay alive until its completion.

On wgpu's GL adapter compressed subimages need an exact byte count.
The provider also reserves tight CPU bytes for these regions. Only after
validation and owner preparation does it enqueue the tight writes,
immediately followed by the dependent queue submission. This path
counts as issued from the first write.

Rendering, including synchronous image rendering, stages uploads during
preparation. All copies precede their consumers in the same submission.
An explicit texture preparation outside rendering submits any required
copy immediately. A ready alias needs no work. Cancellation issues no queue commands.

## Ordered buffer transfers

The host queries `IRenderTransfer` and `IRenderCompletion` on the same
exclusive device. Check `GpuFeature::BufferCopy` first. The driver copies
between native allocations. Choose four-byte offsets and lengths for
portability. A small patch may still copy most of the old allocation on
the GPU to preserve a recorded revision.
Transfers require an idle recorder and same-device operands. All buffer
types can supply a copy. Only an exclusive writable borrow may receive
one. Transient sources remain open when validation rejects a copy.

| Host method | Required byte ranges |
|---|---|
| `copy_buffer_result(src, dst, region)` | Distinct objects, positive length and both checked ends in bounds |
| `copy_within_buffer_result(buffer, region)` | One exclusive root and disjoint ranges, including adjacent ranges |
| `read_immutable_buffer_result(src, range)` | A positive bounded interval of an immutable buffer |
| `read_writable_buffer_result(src, range)` | A positive bounded interval of the current writable revision |
| `IRenderCompletion::readback(work, output)` | A completed read, with output offset relative to the result |

For example, copy bytes 4 through 7 into bytes 0 through 3,
then keep the submission until its final status is known.

```rust
let region = GpuBufferCopy { src_offset: 4, dst_offset: 0, byte_len: 4 };
let work = device.query_mut::<IRenderTransferAbi>()?
    .copy_buffer_result(src.query_ref::<IGpuBufferAbi>()?, dst.as_com_mut(), region)
    .into_result()?;
check_outcome(&work, "copy buffer")?;
let state = device.query_mut::<IRenderCompletionAbi>()?
    .poll(work.as_com_ref()).into_result()?;
```

A writable buffer owns its current revision. Each ordered write prepares a
new revision. Existing readers retain older revisions as long as needed.
Each copy preserves untouched data. A rejected issue leaves the old version
unchanged. A successful issue selects the new revision.
Wait for completion before binding it, reading it as a transfer source,
or preserving its bytes in a partial destination write. These operations
return `RENDER_E_BUSY` while pending. A failed wait permanently invalidates
that generation with `RENDER_E_BACKEND`. A later successful retirement
releases owners but cannot change this outcome. A full overwrite with an
independent source can recover the allocation without touching invalid
bytes. Submit a read before overwriting or copy into another persistent
buffer to keep an independently addressable version.

Buffer copies and feedback stores target a new native allocation. The
GPU preserves the unaffected prefix and suffix. GLES, WebGL and Vulkan copy
arbitrary byte intervals. wgpu requires both offsets and the byte count to
be multiples of four. A valid but unsupported range returns an unaccepted
`RENDER_E_UNSUPPORTED` receipt. No private read or CPU merge occurs.
This restriction applies only to device copies. An explicit readback may
start or stop at any byte on every backend.

All physical backends snapshot native storage. Vulkan prefers CPU-cached
host-visible memory for buffer and pixel readback. It falls back to any
compatible host-visible memory and invalidates noncoherent mappings after
the fence signals, before reading the first byte.
GLES and WebGL copy to a private buffer and restore the application's
bindings before returning. GLES maps it after completion. WebGL polls
and uses `getBufferSubData` only once the sync signals.

wgpu stages only the enclosing aligned words in a request-local
`COPY_DST | MAP_READ` buffer. Each request can progress independently.
The result excludes the leading and trailing bytes outside the selection.
The device retains the queue proof and mapping even if the caller drops
a pending receipt. The receipt owns the completed result.

Readback snapshots the exact submitted range. Dropping or modifying the
source after acceptance cannot change it. Reading a pending
result returns `RENDER_E_BUSY`. After completion the host can read the
same bytes repeatedly without issuing new work.

## Ordered texture transfers

Check `GpuFeature::TextureCopy`, the per-format `copy_src`, `copy_dst` and
`readback` results, then `texture_support` for the exact descriptor. The
[driver commands](RENDERER_QUALIFICATION.md#ordered-device-copies) support
single-level 2D `Rgba8Unorm` images with these roles.

| Image | Creation and rights |
|---|---|
| `Static` | Supply the exact initial bytes once. Add `COPY_SRC` to permit a GPU copy or an explicit readback. |
| `Device` | Supply no initial bytes. Include `COPY_DST`. The initial contents are zero. Add `COPY_SRC` to permit reads. |
| Imported attachment | Keep the stored native revision and its declared `SAMPLED` and `COPY_SRC` rights. Always read-only. |

`SAMPLED` is required for shader access. Dynamic and streamed images
support application uploads and sampling. Additional levels, arrays,
cubes, volumes, compressed textures and other formats still support their
advertised sampling and upload operations. Ordinary textures with unsupported
copy usages fail creation before reading the provider.

| Method on `IRenderTransfer` | Operation |
|---|---|
| `copy_texture_result` | Copy an equal-sized rectangle between distinct textures of the same format. |
| `copy_within_texture_result` | Copy between disjoint rectangles of one texture. |
| `copy_texture_to_buffer_result` | Pack active rows and preserve the rest of the writable buffer. |
| `copy_buffer_to_texture_result` | Unpack active rows into a new image revision. |
| `read_texture_result` | Request a GPU readback with zero prefix and padding through the last active byte. |

A GPU pack or unpack requires four-byte alignment of the linear offset
and every used row stride. A one-row rectangle never advances the pitch.
A rejected copy leaves the current revision intact. A partial write preserves
all untouched texels or bytes on the GPU, including row gaps. Queue acceptance
publishes the replacement. Earlier captures keep the previous native allocation.
Vulkan checks sampling and transfer usage together and can upload a cold
source in the same command buffer as the copy.

### Copying an imported image

The image identifies the exact stored revision even after another render
or the release of the surface. The normal GPU copy rules apply to RGBA8.
Color attachments with `COPY_SRC` also support explicit readback in the
advertised format, including `R32Uint` for picking. Readback accepts byte
offsets and padded rows. Poll or wait for completion before requesting the
bytes. A GPU copy never triggers a hidden download and re-upload.

### Generating mipmaps

Build levels in application memory before sending an immutable texture.
The optional SDK helper validates the descriptor, the inclusive interval
and the full tightly packed storage before writing. It preserves the base
and all levels outside the requested range. Current backends report
`mip_generation` as `Unsupported` and reject `generate_mipmaps_result`.

```rust
let mut pixels = vec![0; desc.texture_bytes(usize::MAX as u64)? as usize];
// Fill level zero here. The descriptor includes at least two levels.
neocogi_platform_contracts::render::mip::generate(
    desc, 0, desc.mip_count - 1, &mut pixels,
)?;
```

The helper averages normalized R8, RG8, RGB8, RGBA8, both eight-bit
sRGB formats and packed 565, 4444, 5551 and 10/10/10/2. It weights
source texels by covered area or volume and averages RGB in linear light.
Alpha stays linear. Layers and cube faces stay independent. Volumes shrink
in Z. The [Print example](../../examples/gallery/src/scenes/print.rs)
uploads the completed chain once.

## Device capabilities

`IRenderEncoder::capabilities` returns a detached, immutable `IGpuCapabilities`.
A report can outlive the device and carries no execution or resource authority.
Read it after opening the device. Offline shader compilation remains independent.
Each new device needs its own report.

Both profiles expose the format and allocation queries directly on
`IGpuCapabilities`. No device, window or resource reference is retained.

```rust
let caps = encoder.capabilities().into_result()?;
let desc = GpuTextureDesc::sampled_2d(
    Size {width:64,height:32}, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic,
);
let format = caps.format(desc.format, desc.dimension, 1).into_result()?;
let texture = caps.texture_support(desc, 1).into_result()?;
let buffer = caps.buffer_support(GpuBufferDesc {
    byte_len: 4096,
    usage: GpuBufferUsage::VERTEX,
}).into_result()?;
```

`format` reports individual operations for a dimension and positive
sample count. Unsupported tuples have all operations disabled. A zero
sample count is invalid. The per-descriptor checks combine size, shape,
usage and update policy for a device allocation with the required initial
data. A valid vertex buffer reports `Native` for its binding role and size.
Check `GpuFeature::BufferCopy` independently for transfer support
before submitting device copies. Texture copy flags require
`GpuFeature::TextureCopy` and the corresponding per-format operations.
A render-attachment flag on a device allocation is invalid.
With `RENDER_ATTACHMENT` in a descriptor, `texture_support`
checks host allocation through `IRenderTargets::create_attachment`.
The encoder keeps rejecting the flag even when this query succeeds.

```rust
let report = encoder.capabilities().into_result()?;
let limits = report.limits().into_result()?;
let triangles = report.topology(GpuPrimitiveTopology::Triangles).into_result()?;
let feedback = report.feature(GpuFeature::TransformFeedback).into_result()?;
```

`limits` reports upper bounds. Check `max_2d` for 2D images and array layer extents,
`max_layers` for the number of array layers, `max_cube` for a cube face and
`max_3d` for all three axes of a volume. Every image must also fit `max_texture_bytes`. The selected format and native allocation
can constrain it further. The dimension comes from the current ES context,
Vulkan physical device or granted wgpu device. Check before data callbacks
and on resize, including the nonzero side of a suspended surface.

The two stage budgets are `vertex_output_components` and
`fragment_input_components`. Both report user-visible 32-bit components,
up to 64 in this profile. The Vulkan output count already excludes
position and point size. The fragment count precedes any deductions for
built-ins. On wgpu a row costs four components even for a single float.
A point list uses one additional producer row and front facing consumes
one consumer row. [Shader linking](SHADER_COMPILATION.md#typed-program-and-writer-bindings)
describes the per-stage packing checks.

The [portable layout](../architecture/RENDERER_LIMITS.md#portable-vertex-layouts)
supports 16 attributes across eight vertex and instance streams, a highest
element index of 0x00ff_ffff and strides of 4–252 bytes in multiples of four.
Devices expose up to 16 texture and sampler pairs and 12 uniform blocks
per stage. Query `textures_per_stage` and `uniform_blocks_per_stage`
on the actual device before choosing slots. Each block can bind up to
16 KiB at a 256-byte aligned offset. Windows and convenience images have
one color slot. Offscreen targets support up to four. Explicit attachments
can request four samples on supported devices. The common buffer and image
ceilings reflect signed native size parameters and buffer alignment.
A backend can report a smaller supported allocation.

A query returns `GpuSupport::Native` for direct execution, `Emulated` for
an exact alternative path or `Unsupported` for a known unavailable operation.
The generated ABI rejects an unknown tag with `NC_E_INVALID_TAG`. A valid
operation without an implementation has status `RENDER_E_UNSUPPORTED`
(−1008). An allocation can still fail. See
[renderer qualification](RENDERER_QUALIFICATION.md) for the tested scope.

## Explicit offscreen targets

Query `IRenderTargets` on the same exclusive device. A host attachment identifies renderable
storage. A target selects which slots and subresources a pass writes.
Two targets may share storage. Blocks still belong to the exact surface
passed to begin_view.

```rust
use neocogi_platform::gpu::source::TargetDesc;

let desc = GpuAttachmentDesc::color(size);
let mut targets = device.query_mut::<IRenderTargetsAbi>()?;
let color = targets.create_attachment(desc).into_result()?;
let source = TargetDesc::color(color.clone()).source()?;
let target = targets.create_target(source.as_com_ref()).into_result()?;
drop(source);
let info = targets.target_info(target.as_com_ref()).into_result()?;
```

`GpuAttachmentDesc::color` requests one sample, one RGBA8 unorm
level and layer, `Device` update and `RENDER_ATTACHMENT | SAMPLED`.
Check `limits().max_render_width` and `max_render_height` as well as
the byte limit. The framebuffer and viewport can be smaller than a
sampled texture. Vulkan also checks the exact format and output usage.
An attachment with neither `SAMPLED` nor `COPY_SRC` is private to the host.
Select at least one color, depth or stencil attachment. Each color uses a distinct
location below `GpuLimits.max_color_targets`. GLES 3 exposes
four. Vulkan and wgpu limit this count to one without independent write
masks. Check `format(format, GpuTextureDimension::D2, 1).attachment`
and `texture_support` for the exact request. The format query reports
`color_alignment` and `color_bytes_per_sample`. Starting at zero, visit
occupied slots in ascending order. Round up to the alignment before
adding each cost. wgpu rejects a total above the device's
`max_color_attachment_bytes_per_sample`. A limit of zero means the
device imposes no additional byte check. The native
wgpu GL adapter exposes one location because its current driver layer
renumbers sparse clears and write masks. This adapter also uses the
texture upload format directly for pixel reads. It exposes only
`Rgba8Unorm`, `Rgba8Srgb`, `Rgba32Uint` and `Rgba32Sint` as possible
targets so the read format and type work on ES contexts.
Standalone GLES preserves the original indices. The wgpu DX12 backend converts clear values to
`f32`. Its 32-bit signed and unsigned integer textures remain available
for sampling, but cannot serve as attachments because a clear would
round IDs such as `0x01000001`. `COPY_DST` is unavailable for attachment creation.
The device rejects an invalid aspect, duplicate slot,
duplicate writable subresource, different extent or mixed sample counts. It reads the
source length once and authenticates each handle before requesting
the next row. The source can drop immediately. Releasing the attachment
handle relinquishes export access while the target retains the storage.
Recreate the target to change its dimensions.

### Four-sample rendering and color resolve

Check `limits().max_samples` and `format(format, GpuTextureDimension::D2, 4)`.
A device exposes four samples only for supported normalized colors and
depth or stencil formats. Integer targets remain single-sampled. The
exact descriptor must fit the device extent and allocation limits,
including the private resolve storage. Use one mip, one layer,
`Device` updates and only `RENDER_ATTACHMENT`. All selected attachments
must have the same sample count.

```rust
let mut desc = GpuAttachmentDesc::color(size);
desc.samples = 4;
desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
let support = caps.texture_support(desc.texture, desc.samples).into_result()?;
if support != GpuSupport::Unsupported {
    let color = targets.create_attachment(desc).into_result()?;
    let source = TargetDesc::color(color).source()?;
    let surface = targets.create_target(source.as_com_ref()).into_result()?;
    assert_eq!(targets.target_info(surface.as_com_ref()).into_result()?.samples, 4);
}
```

`GpuPipelineInfo.multisample` defaults to full raster coverage. Set
`coverage` to `Some(GpuCoverage { value: 0.25, invert: true })` to
retain the complement of the quarter-coverage mask. Supply a finite
fraction. The device clamps it to [0, 1] before selecting samples.
GLES uses native sample coverage. Query `GpuFeature::Coverage`. The
wgpu GL and Metal adapters ignore fixed sample masks in wgpu-hal 30,
so the renderer rejects pipelines specifying them. Alpha-to-coverage
and resolve have separate capabilities.
Vulkan and wgpu on Vulkan or DX12 round the fraction
times four to the nearest integer, select that many low bits and
optionally invert the mask. `alpha_to_coverage` also masks samples
using the alpha from a four-component float output at location zero.
Both operations require a multisampled attachment set.

Use `Clear` or `DontCare`. Individual samples cannot survive into the
next pass. Depth and stencil require `Discard`. Color `Store` retains
an immutable resolve. GLES blits each occupied location individually
from private renderbuffers. Vulkan and wgpu resolve during the render
pass. The private single-sample result is visible to the host only
through `blit_result`, which reports `GpuFeature::Resolve` as emulated.
This second step permits independent destination versions and partial
writes. `Discard` invalidates the result.

To resolve into a single-sample target, use matching color formats,
identical source and destination rectangles, `Nearest` and no flips.
Outside the rectangle the destination keeps its previous pixels.
Scale, flip, present, read back or export the single-sample destination
in a subsequent operation. Direct pixel reads, image exports and
window blits from multisample storage are unavailable. Exporting
four-sample storage or `Stencil8` returns `RENDER_E_UNSUPPORTED`.
Exporting a single-sample texture without export rights returns
`RENDER_E_PERMISSION`.

### Depth-only and combined passes

Query `format` for a single-sample `D2` depth format. Native GLES and
Vulkan can render to `Depth16Unorm`, `Depth24Unorm` and `Depth32Float`
when supported by the device. wgpu currently exposes `Depth16Unorm`
on devices with depth copies and comparison samplers. Use one level
and layer. Omit `COPY_SRC`. Depth textures support sampling. Raw depth copies and readback are unavailable.

```rust
let mut desc = GpuAttachmentDesc::color(info.size);
desc.texture.format = GpuTextureFormat::Depth16Unorm;
let depth = targets.create_attachment(desc).into_result()?;
let z = GpuAttachmentInfo { point: GpuAttachmentPoint::Depth, mip: 0, layer: 0 };
let source = TargetDesc { attachments: vec![(z, depth.clone())] }.source()?;
let prepass = targets.create_target(source.as_com_ref()).into_result()?;
let mut pass = GpuPassInfo::color(info.size, 1, block_count, [0.0; 4]);
pass.colors.fill(ComOption::None);
pass.depth = ComOption::Some(GpuDepthOps {
    load: GpuLoad::Clear, store: GpuStore::Store, clear: 1.0,
});
```

A depth-only pipeline uses `GpuBlendState::no_color()`, a fragment
entry without color outputs and a depth attachment. Enable depth writes
and select the depth comparison in the pipeline.
Clear values must be finite and within [0,1]. `DontCare` initializes
depth to one. A pass must specify depth operations exactly when a
depth attachment is selected.

To reuse the result, select the same depth storage alongside a color
attachment of equal size and use `GpuLoad::Load` on depth. The new
target needs blocks recorded against it. Alternatively, export the stored
depth with `completed_attachment` and import the immutable snapshot on
the same device. A color-only target and `RenderSurfaceDesc::Image` can
sample this snapshot as `texture_depth` or `texture_shadow`. Sampling
does not supply a local depth attachment. A subsequent discard prevents
another load or export and leaves existing snapshots readable.

### Stencil and packed depth

`GpuAttachmentPoint::Stencil` accepts `Stencil8`. This is a render-only
eight-bit plane with a private packed backing allocation. The device
reserves space for up to eight bytes per pixel. Use only
`GpuTextureUsage::RENDER_ATTACHMENT`. The hidden depth component is
inaccessible to application handles, host loads and image exports.

For both aspects, select one `Depth24Stencil8` or `Depth32FloatStencil8`
attachment at `GpuAttachmentPoint::DepthStencil`. Both entries in
`target_info` report the same format. Selecting separate depth and
stencil allocations returns `RENDER_E_UNSUPPORTED`. Use one D2 level,
one layer and one sample for preservation. Four-sample storage is transient.
Check `texture_support` with the exact usage.

| Backend | Stencil storage |
| --- | --- |
| GLES and Vulkan | Stencil8 via D24S8, D24S8 and D32FS8 where probed |
| wgpu | Stencil8 via private Depth24PlusStencil8 and render-only D32FS8 if granted |

Specify both `pass.depth` and `pass.stencil` for packed storage. Each
aspect has independent load, clear and store operations. `DontCare`
initializes stencil to zero and depth to one. A stored stencil can be
loaded after discarding depth, and a stored depth can be loaded after
discarding stencil. Loading either discarded aspect fails before the
first stream callback. When `SAMPLED` is supported, a packed export
requires stored depth. The sampling view exposes depth alone. Raw
packed copies and pixel reads from rendered storage are unavailable.

```rust
pass.stencil = ComOption::Some(GpuStencilOps {
    load: GpuLoad::Clear, store: GpuStore::Store, clear: 0xa0,
});
let face = GpuStencilFace {
    compare: GpuCompare::Equal,
    reference: 0xa5,
    read_mask: 0xff,
    write_mask: 0x0f,
    pass: GpuStencilOp::IncrementClamp,
    ..Default::default()
};
pipeline.stencil = ComOption::Some(GpuStencilState { front: face, back: face });
```

Record `encoder.clear_stencil(view.as_com_mut(), 5, 0x0f)` before
drawing. Only pixels in the current clip change from `0xa0` to `0xa5`.
The example test accepts those pixels and stores `0xa6` on depth
success. A regional clear uses its own mask independently of the
current pipeline. Vulkan and wgpu use a private triangle, with color
and depth writes disabled. GLES uses its masked clear. All three
apply the same target clip.

The device clamps each face reference to 255 and keeps the low eight
bits of masks and clear values. Compare the masked reference against
the masked stored byte. Choose `fail` on a failed stencil comparison,
`depth_fail` on a failed depth comparison, or `pass` when both pass.
The selected operation computes a whole byte before merging the write
mask. `IncrementClamp` and `DecrementClamp` saturate. `IncrementWrap`
and `DecrementWrap` wrap modulo 256. Other operations keep the byte,
zero it, replace it with the reference or invert it.

Check `GpuFeature::SeparateStencil` for separate functions and operations.
Without `SeparateStencilReferenceAndMasks`, the effective face references
and masks must match. This restriction applies to wgpu and WebGL 2.
Stencil defaults to disabled. Rebuild all consumers of `GpuPipelineInfo`
and implement `IRenderEncoder::clear_stencil` in forwarding encoders.

### Render into a color mip or layer

Use `GpuAttachmentInfo::mip` for the level and `layer` for the array
layer, cube face or volume slice at that level. Use zero for a 2D
layer. The selected extent determines the pass dimensions.
Array and cube layers keep their count. A volume with depth four has
four slices at mip zero, two at mip one and one at mip two. The
following example writes two layers of a single texture.

```rust
let mut desc = GpuAttachmentDesc::color(Size { width: 256, height: 128 });
desc.texture.dimension = GpuTextureDimension::D2Array;
desc.texture.depth_or_layers = 2;
desc.texture.mip_count = 2;
desc.texture.usage = GpuTextureUsage::RENDER_ATTACHMENT;
let array = targets.create_attachment(desc).into_result()?;
let select = |slot, layer| GpuAttachmentInfo {
    point: GpuAttachmentPoint::Color(slot), mip: 1, layer,
};
let source = TargetDesc {
    attachments: vec![(select(0, 0), array.clone()), (select(1, 1), array.clone())],
}.source()?;
let target = targets.create_target(source.as_com_ref()).into_result()?;
assert_eq!(targets.target_info(target.as_com_ref()).into_result()?.size,
           Size { width: 128, height: 64 });
```

Each selected plane has its own native 2D images. The renderer reserves
all writes before issue and advances the array revision once. A failed
pass leaves both layers unchanged. `Load` and `Discard` apply separately
to each plane. Unselected planes survive an edit. Reading or blitting a
single stored plane does not require initializing the rest of the texture.

Each plane is a separate native image. Set `usage` to `RENDER_ATTACHMENT`
alone for multi-level and non-D2 targets. The aggregate attachment reports
`Emulated`. Render, read or blit a selected plane through its surface.
`completed_attachment` can export a single-level D2 image. The renderer
never reads back a set of planes to assemble another texture.

### Route color outputs

A target can leave gaps, including at slot zero. Each location keeps
its index in the shader, target and pass, regardless
of the order in which the host supplied the attachments. For example,
to write a base color at 0 and a normal at 2, use the following setup
on a device with at least three slots.

```rust
let normal = targets.create_attachment(desc).into_result()?;
let at = |slot| GpuAttachmentInfo {
    point: GpuAttachmentPoint::Color(slot), mip: 0, layer: 0,
};
let source = TargetDesc {
    attachments: vec![(at(2), normal.clone()), (at(0), color.clone())],
}.source()?;
let pair = targets.create_target(source.as_com_ref()).into_result()?;
let mut pass = GpuPassInfo::color(size, 1, block_count, [0.0, 0.0, 0.0, 1.0]);
pass.colors[2] = ComOption::Some(GpuColorOps {
    load: GpuLoad::Clear,
    clear: GpuClearColor::Float([0.5, 0.5, 1.0, 1.0]),
    store: GpuStore::Store,
});
```

Use `blend.color_outputs = 0b0101` on the pipeline for this fragment entry.

```lisp
(struct Colors (base vec4 (location 0)) (normal vec4 (location 2)))
(fragment fs () (returns Colors)
    (return (Colors (vec4 1.0) (vec4 0.5 0.5 1.0 1.0))))
```

An ordinary pipeline can write a subset of the selected locations.
A slot without a corresponding output keeps its initialized contents.
A regional `clear_color` requires a normalized color at location zero
and affects only that location. Every occupied
location requires its own pass operations even when no draws use it.
The device validates every load before calling the stream. It reserves
every destination before execution and accepts all stores and discards
together after successful submission. A busy attachment or a driver
failure preserves all previous revisions.

For picking, replace the normal above with an unsigned object ID.
Use a `u32` output at location 2. Set the clear to the background ID.
Read one pixel using a four-byte row or export the stored ID texture
and use `texture_u32` with a nearest sampler in another pass.

```rust
let mut id = GpuAttachmentDesc::color(size);
id.texture.format = GpuTextureFormat::R32Uint;
let picking = targets.create_attachment(id).into_result()?;
let source = TargetDesc {
    attachments: vec![(at(0), color.clone()), (at(2), picking.clone())],
}.source()?;
let target = targets.create_target(source.as_com_ref()).into_result()?;
pass.colors[2] = ComOption::Some(GpuColorOps {
    load: GpuLoad::Clear,
    clear: GpuClearColor::Uint([0; 4]),
    store: GpuStore::Store,
});
```

`GpuFeature::MixedAttachmentBlend` permits a common blend equation
for the normalized outputs while integer outputs bypass blending.
The global channel write mask still applies to every output.

Release the targets borrow before recording views.
After closing the frame, choose the input for this pass. The same three
forms apply to synchronous rendering, receipt submissions and batch adds.
Supply the exact positive extent and a nonzero invocation for each form.

| Input | `block_count` | Borrow |
| --- | --- | --- |
| `RenderBlocks::Empty` | 0 | No provider or block is required |
| `RenderBlocks::One(block.as_com_ref())` | 1 | The caller owns the sealed block through the call |
| `RenderBlocks::Stream(stream.as_com_ref())` | Any count, including zero | The provider lends each occurrence in order through `view(invocation, index)` |

A mismatched direct count returns `NC_E_INVALID_ARG` before reserving block
storage or reading the provider. Direct and streamed blocks share the same
handle, bounds, target and dependency checks. Only captured versions survive
the call. Rebuild providers and consumers together for these ABI signatures.

```rust
let pass = GpuPassInfo::color(info.size, 1, 1, [0.1, 0.2, 0.3, 1.0]);
let mut targets = device.query_mut::<IRenderTargetsAbi>()?;
let work = targets.submit_result(target.as_com_ref(), pass, RenderBlocks::One(block.as_com_ref()))
    .into_result()?;
check_outcome(&work, "offscreen pass")?;
let image = targets.completed_attachment(color.as_com_ref()).into_result()?;
let exported = targets.image_info(image.as_com_ref()).into_result()?;
```

For `Clear` use `GpuClearColor::Float` with finite components for
normalized formats. The renderer clamps values to the storage range.
Use `Sint` or `Uint` for the corresponding integer formats. Each stored
component must fit its bit width. A wrong class returns `NC_E_INVALID_ARG`.
`DontCare`
initializes uncovered pixels to transparent black. `Store` makes the
new immutable image available in queue order. `Discard` invalidates
the attachment without affecting earlier snapshots. `Load` preserves
the last stored image, including pixels outside the new draws. It
returns `RENDER_E_STATE` before the first store and after discard.
`completed_attachment` returns
`NC_E_NOT_FOUND` before the first store and after discard, or
`RENDER_E_PERMISSION` without export rights. `image_info` reports exactly
the declared `SAMPLED` and `COPY_SRC` bits. Set one or both on the
attachment descriptor before creation. For example, a picking target
can export `R32Uint` IDs with `RENDER_ATTACHMENT | COPY_SRC`. Its
import can be read but cannot be bound to a shader. `format().attachment` describes
native storage. `texture_support` for the combined descriptor reports
`Emulated` when `COPY_SRC` requests the staged transfer path above.

Each pass prepares a distinct destination. A `Load` pass retains its
source until the copy completes. GL blits from a separate read
framebuffer. Vulkan transitions the two images for a copy, restores
the source for shader reads and starts the destination pass with
`LOAD`. wgpu records a texture copy before the render pass. Thus
a draw may sample the previous version of its own attachment safely.
The copy uses the entire image, even for a small regional update.

Exports, imports and pending work may retain older versions of a plane.
A writer prepares independent storage for the new version. A rejected
submission leaves the previous contents unchanged. A successful receipt permits polling
through `IRenderCompletion`. Use `render_image` and `completed_image`
only on the separate convenience image surface. Use `target_info` on a framebuffer
surface to inspect the selected window formats and sample count. The
`presentation` field describes the physical color image. Query again
after resizing or changing the swapchain. `Depth24Plus` describes an
opaque depth attachment and carries no permission to read stencil.

### Submit several render passes together

Use a batch when a failed window acquisition should leave an earlier pass
unissued. A batch belongs to one device. Add explicit attachment targets
and blits in program order, then optionally add one final window pass.
A resizable image surface remains a standalone destination. A submitted batch must be nonempty.

```rust
let mut batch = device.create_batch().into_result()?;
let shadow_index = device.add_pass(
    batch.as_com_mut(), shadow_target.as_com_ref(), shadow, RenderBlocks::Stream(casters.as_com_ref()),
).into_result()?;
let camera_index = device.add_window_pass(
    batch.as_com_mut(), window_surface.as_com_ref(), camera, RenderBlocks::Stream(scene.as_com_ref()), ComOption::None,
).into_result()?;
let work = device.submit_batch_result(batch.as_com_mut()).into_result()?;
```

During camera recording, bind the stored output of the shadow pass by
its ordinal and exact attachment. The camera stream can be
recorded ahead of time when the application knows the order.

```rust
device.bind_pass_texture(
    view.as_com_mut(), GpuShaderStage::Fragment, 0, shadow_index,
    GpuAttachmentPoint::Depth, depth.as_com_ref(), GpuTextureView::default(),
    comparison.as_com_ref(),
).into_result()?;
```

This binding needs a sampled single-level, single-sample 2D attachment.
Use the corresponding color point for a color input. A future, discarded,
missing or mismatched output fails validation. A subsequent write to
the same storage does not redirect a binding. Replaying the block needs
a compatible producer at the same ordinal in that batch. Use an ordinary
texture import to retain pixels from an earlier submission.

Each streamed add reads the supplied stream once, passing the caller's nonzero
invocation unchanged. The device authenticates and retains the immutable
blocks during the receiver borrow. A failure preserves all earlier indices.
Dropping the builder cancels unsubmitted work. Submission consumes the
builder on success or rejection. Recreate it before retrying.

The device checks the local implementation and physical owner of each
borrowed block before retaining it. A peer window can share the same core,
format and size, so a matching device alone cannot authorize replay.
Pass construction checks the exact target, declared bounds and dependencies
of each block against the accepted operations. The list only grows, so these
guarantees hold until submission. The builder retains the decoded attachment
operations and ordered blocks. It reserves their list before reading the
stream. Each occurrence replays independently, even when several
entries share one immutable block. Dropping a builder releases its list
immediately. The final release of a GL dependency may synchronously call
the context provider, which can itself release another builder.

Submission consumes the builder. The renderer prepares each operation
against the staged outputs of preceding operations. It seals the captured
upload versions, resolves actual images and prepares query storage and
native representations before issue. A rejected
request publishes no outputs. If a failure occurs after native work may
have started, the executor retains every required owner until it observes
completion or establishes that teardown is safe.

All pass types use the same collection step. An invalid contribution or
failed callback releases the entire prefix before returning. Only a complete
list moves into pass construction. No stream callback is repeated. After lowering, native
commands and uploads keep the actual resources they use, independently
of the original stream, public blocks and submission receipt.

A standalone pass checks every required color, depth and stencil load
against committed contents before asking the stream for any blocks.
An explicit list checks loads against the preceding stores in order.
A packed depth/stencil blit can supply a later depth sample from the
same storage and plane. It grants no stencil sampling capability.

Load and blit read the latest stored version at that point in program order.
Aliased targets share one private history per storage, mip and layer. Every
write reserves another physical image through completion, even if the
pass discards it. The previous committed head stays alive until publication.
Immediate success publishes all changes together. A partial failure
publishes none of these new heads.

A stale window at add returns `RENDER_E_WINDOW_RETRY` before any draw.
A stale window at submit rejects the whole list. Only a device size or
acquisition check can produce this retry. A stream returning the same
code yields `RENDER_E_STATE`.

### Graphics submissions in flight

Every device reports `GpuLimits::max_graphics_submissions_in_flight = 2`
and `GpuLimits::append_buffers = 3`. Two graphics submissions can overlap
while the CPU records into another [append buffer](#shared-upload-storage).
A window, an image or a mixed batch shares the same two slots. Each batch
counts once, even with multiple passes, a presentation blit or no draws.
Standalone transfers, completion markers and readbacks use independent
tracking. Recording a frame or dropping a receipt never frees a slot.

When both slots are occupied, the backend checks completion before
issuing new work. A receipt request that still cannot proceed returns
`accepted() == false` and status `RENDER_E_BUSY`. A native synchronous
call can wait for the oldest submission. WebGL returns `RENDER_E_BUSY`
even for synchronous calls. Yield to the browser before retrying.
Rebuild any consumed batch from the retained blocks. Never retry work
that may already have issued.

Vulkan records ordered passes in one command buffer. Offscreen-only
work skips acquisition and presentation. A synchronous Vulkan image
call waits for its own new graphics submission before publication.
wgpu submits staging copies with the passes and tracks their queue
index. GLES and WebGL fence all graphics operations in the batch
together. A later failure cannot undo commands already issued.
Completion releases a graphics slot even when another owner still needs
the submission's data, such as a query or pending staging map.

One receipt covers every operation. Read `accepted()` even when `status()`
reports an error. A preflight rejection has no pollable entry. An
accepted failure keeps its first error and a registered failed completion.
The device retains unproven work until it obtains proof or shuts down.
Rejected receipts have no completion state. Only the queue holding the
corresponding proof can advance pending work. After resolution the receipt
owns its immutable CPU result. Reading that result never drives a queue.
Sharing or copying a nonempty feedback buffer still requires the original
native device. These rules do not authorize escaping application lifetime.

Keep the receipt until terminal observation to collect errors, captures,
query values or feedback. `GpuResultIndex.pass_index` selects the operation
including blits in the numbering. Use `camera_index` in the example above
and zero for the single-pass methods.

### Submit a window pass

The device accepts a single window pass through `submit_window_result`.
Use finite linear RGBA values for `GpuLoad::Clear`. The renderer passes
these through to the attachment without an intermediate byte conversion.
The driver handles clamping and encoding according to the actual format.
The Vulkan and wgpu drivers choose a format the contract can
represent. An unknown GLES default framebuffer format prevents explicit
submission. The host chooses a finite normalized depth clear. All views share the
resulting depth until another authorized clear or draw changes it.
The following example uses the full drawable extent and one recorded block.

```rust
let pass = GpuPassInfo::window(size, invocation, 1, [0.08, 0.1, 0.12, 1.]);
let receipt = device.submit_window_result(window_surface.as_com_ref(), pass, RenderBlocks::One(block.as_com_ref()), ComOption::None)
    .into_result()?;
let status = receipt.status().into_result()?;
```

Check both acceptance and the immediate status before polling the receipt. The queue reserves
a receipt before issuing work. Completion covers GPU work
through the submitted frame. Display timing remains under the compositor.

The window has no preserved history. Color must use `Store` and depth must
use `Discard`. Both loads accept `Clear` or `DontCare`. The latter initializes
color to zero or depth to one. `Load` fails with `RENDER_E_STATE`.
Only color slot zero and depth are available. Stencil is unavailable.

To capture a frame, check `target_info` on the window before submitting.
Pass `ComOption::Some(rect)` to `submit_window_result` if `window_capture`
is supported. Supply a nonempty top-left rectangle in drawable pixels.
The driver checks the selected surface again after preparing the frame.
An unavailable copy returns `RENDER_E_UNSUPPORTED` before acquisition.
The renderer reserves the host result and private transfer storage
before acquiring the window image. For direct capture, wgpu records the copy in the render
encoder after the pass and tracks that submission's index. GLES reads
the back buffer into a preallocated pixel pack buffer before swapping.
The same frame draws, copies and presents once. No front-buffer history
is required. A subsequent presentation cannot change the saved bytes.

After the receipt completes, use `IRenderCompletion::readback` on that
receipt. The result contains exactly `4 * width * height` bytes of RGBA8
in top-left order. Raw sRGB values stay encoded. Alpha is linear and
reads as 255 on an opaque RGB buffer.

GLES supports direct capture from single-sampled RGB8 and RGBA8
default buffers, including their sRGB variants. wgpu requests `COPY_SRC`
only on advertised RGBA8 or BGRA8 surfaces with that usage and reorders
BGRA bytes after mapping. Vulkan requests `TRANSFER_SRC` only for
supported four-byte RGBA and BGRA surfaces. Such swapchains disable
clipping so that even obscured pixels have defined contents. The copy
runs in the frame command buffer between the pass and the signal for
presentation. Both the graphics fence and the capture receipt retain
the staging allocation. A rejected presentation therefore cannot free
an outstanding transfer, even on a clear-only frame. Rebuilding a
swapchain selects the usages again.

When the window permits rendering but lacks a copy source, Vulkan
and wgpu can select a readable RGBA8 intermediate. `target_info`
reports `window_capture = Emulated`, `colors[0]` names the actual
RGBA8 attachment and `presentation` names the physical window format.
This path requires matching linear or sRGB encoding and a complete
image within the texture allocation limit, even for a one-pixel crop.
Vulkan also checks the actual depth format and extent. wgpu reuses
the configured opaque window depth view. If either attachment cannot
be represented exactly the renderer leaves capture unsupported. The
host can still draw a normal frame or blit to the window.

The chosen path applies to all window submissions for that surface
configuration. The intermediate requires a full color image. After preparing
both passes, the device executes the
executes the input blocks once into the intermediate and records the
requested copy there. A single fullscreen draw samples that version into
the acquired image, followed by one presentation. An sRGB attachment
decodes when sampled and the final sRGB destination encodes once.
The receipt retains the source until both the readback and presentation
draw complete. A subsequent resize or generation change cannot alter the
captured bytes.

The ordinary `render_window` helper remains available.

### Present a stored image

Use `IRenderDevice::blit_window_result` to present a selected rectangle
from an offscreen surface. Query `window_blit` on the framebuffer.
The renderer reports `Emulated` because it draws a textured
triangle. It needs only a renderable window, including on a surface
without transfer support. `window_capture` is independent.

```rust
let work = device.blit_window_result(window_surface.as_com_ref(), src.as_com_ref(), region).into_result()?;
check_outcome(&work, "present offscreen image")?;
```

The operation accepts a stored normalized color at any selected source location
and the same rectangle, flip and filter settings as an offscreen blit.
The window destination must be `Color(0)`. Its destination rectangle
must fit the current drawable. The device initializes the full window
to transparent black, draws inside the destination rectangle and
presents once. RGB-only windows have opaque alpha. The destination
format performs any sRGB conversion. The private cache owns a pipeline
and clamp samplers for each used output format. Each submission snapshots
its source and rectangle transform. The source stays private. Poll the
transfer through its completion receipt.

### Blit between offscreen surfaces

Check `GpuFeature::Blit` and submit a `GpuBlit` through `IRenderTargets`.
Both surfaces must belong to this device. For color, select any occupied
location on each explicit target, or `Color(0)` on a convenience
image surface. Two distinct slots of one target can be the endpoints.
Only the destination storage advances. The operation rejects the
window at either endpoint. Like host readback,
a blit uses the authority of the surface even if the attachment is private.

Check `blit_src` for the source format and `blit_dst` for the destination
with `IGpuCapabilities::format`. For depth and stencil these fields
guarantee a whole-image copy at equal size. Choose the same format and
point at both ends, use `Nearest` and disable flipping. Select `Depth`
for a pure depth format, `Stencil` for `Stencil8` and `DepthStencil` for
a packed format. A packed source with either aspect discarded returns
`NC_E_NOT_FOUND`. A successful copy stores both aspects together.

GLES and Vulkan with both native blit format flags also support
subrectangles, scaling and flips for these planes. wgpu requires a
whole image. Nearest selection uses integer destination pixel centers.
A regional depth or stencil copy groups these selections into short
magnifications or consecutive runs so rounding cannot sample an adjacent
texel at a large offset. Coordinates including the far edge may be at
most 32,768. A request beyond this limit returns `RENDER_E_UNSUPPORTED`
before issuing any commands.
Overlapping regions of the same plane return `NC_E_INVALID_ARG`.
Outside a partial write the previous stored values survive. Missing
depth initializes to one and missing stencil to zero before the result
becomes visible. These operations do not grant CPU readback.

Both color endpoints must belong to the same numeric class. A transfer can expand an `R16Sint` value to `Rgba8Sint`,
for example. Missing green and blue channels are zero and missing alpha
is one. Use `Nearest` for signed and unsigned integers. A class mismatch
or linear integer filter returns `NC_E_INVALID_ARG` before writing.
A missing format capability returns `RENDER_E_UNSUPPORTED`.

```rust
let point = GpuAttachmentPoint::Color(0);
let region = GpuBlit {
    src: point,
    dst: point,
    src_rect: Rect { x: 0, y: 0, width: 64, height: 32 },
    dst_rect: Rect { x: 4, y: 8, width: 128, height: 64 },
    flip_x: true,
    flip_y: false,
    filter: GpuFilter::Linear,
};
let copy = device.query_mut::<IRenderTargetsAbi>()?
    .blit_result(src.as_com_ref(), dst.as_com_ref(), region).into_result()?;
check_outcome(&copy, "blit")?;
```

This example doubles both dimensions and mirrors the image horizontally.
Rectangles must be nonempty and in bounds. Destination pixel centers
map into the directed source rectangle. Use `Nearest` to select one
texel or `Linear` to interpolate adjacent texels. The source must have
stored contents. Two selections of the same attachment cannot have
overlapping source and destination rectangles.

The destination always receives a new version. A partial update copies
the previous contents first, or starts from transparent black when
there is no initialized image of the current size. A full overwrite
can omit the preservation copy. Rejected submissions leave the previous
version intact. Keep the receipt to poll or wait for completion.

All providers report `Emulated` for color blits. They use a private
draw clipped to the destination rectangle, with one pipeline per
destination format and a separate one for presentation. Linear
filtering uses a clamp sampler at level zero. Nearest filtering uses
a typed texel load. No CPU pixel round trip is required.

For a source span `n` and destination span `d`, number the destination
pixels `i = 0..d`, reversing the index for a reflected axis. The source
index relative to the rectangle is `(i * n + n / 2) / d` using unsigned
integer division. This keeps a one-pixel source at x = 4096 inside its
rectangle even when stretched to 8192 pixels. Float rounding in a
native blit can otherwise read the neighboring ID. The renderer rejects
a nearest operation if the numerator could exceed 32 bits and rejects
any destination whose exclusive edge exceeds 2²³, where fragment
centers lose precision.

### Read pixels from an offscreen surface

The renderer reports `GpuFeature::PixelReadback` for single-sample
color targets. A host can read a stored color attachment even when the
attachment has no export rights. No texture handle
is required. The same call accepts a convenience image surface. The
window framebuffer cannot be read through this operation.

```rust
let rect = Rect { x: 4, y: 2, width: 8, height: 3 };
let layout = GpuImageLayout { offset: 2, row_bytes: 40, slice_bytes: 120 };
let read = device.query_mut::<IRenderTargetsAbi>()?
    .read_pixels_result(target.as_com_ref(), GpuAttachmentPoint::Color(0), rect, layout)
    .into_result()?;
check_outcome(&read, "capture pixels")?;
// Keep the receipt. After poll or wait reports Complete, read any subrange.
let mut bytes = NcOutputBuffer::new();
device.query_mut::<IRenderCompletionAbi>()?
    .readback(read.as_com_ref(), bytes.output(0, 114)).into_result()?;
```

Coordinates start at the top left. The rectangle must be nonempty
and entirely inside the stored image. The layout follows the same
pitch rules as a texture transfer. Here the three 32-byte rows start
at offsets 2, 42 and 82. The result ends at 114. Prefix and inter-row
padding read as zero. Native padding is never exposed.

An absent or discarded image returns `NC_E_NOT_FOUND`. A convenience
surface whose last stored size differs from its current extent returns
`RENDER_E_STATE`. An accepted read retains the exact source, even after
subsequent rendering, resize or public handle release. Release completed receipts to free their pixel data.

The returned bytes use the selected texture format, including packed
components and sRGB encoding. GLES copies into a private pixel pack
buffer and checks the mapping after the sync signals. It reads four
8-bit components per normalized pixel or four 32-bit components per
integer pixel, then packs the requested channels into the host layout.
The expanded GL staging allocation must fit the signed transfer size. GLES excludes `Rgb10A2Unorm` from render
targets because an 8-bit read cannot recover all ten bits. Vulkan restores the source for shader reads and
invalidates noncoherent staging memory after the fence signals. wgpu
waits for both the queue and the mapping callback. A failed mapping
produces a stable failed completion and exposes no partial data.

## Queries on submitted blocks

The renderer supports `GpuQuery::AnySamplesPassed`,
`AnySamplesPassedConservative` and `PrimitivesWritten`. Check the matching
`GpuFeature::Occlusion`, `ConservativeOcclusion` or `PrimitiveQuery`.
Native GLES, Vulkan and wgpu on Vulkan use an exact visibility test for
both boolean queries. The wgpu GL adapter exposes only the conservative
test, which can return a false positive. A primitives-written query counts
complete primitives emitted into transform feedback. With no active
capture its answer is zero, even when the draw produces visible pixels.

Start and end
queries on the same view. Either visibility test may
overlap one primitives-written query. Opening two visibility tests or
two primitive counts rejects the view. A push or pop preserves both
scopes. Reset and end_view require balanced scopes. Cancellation, expiration
and frame abort discard open scopes.

```rust
let operation = device.begin_query(view.as_com_mut(), GpuQuery::AnySamplesPassed).into_result()?;
device.draw(view.as_com_mut(), 3, 1, 0).into_result()?;
device.end_query(view.as_com_mut(), operation).into_result()?;
```

Seal the block and submit it through `IRenderTargets::submit_result` or
`IRenderDevice::submit_window_result`. The convenience methods without a
submission receipt return `RENDER_E_STATE` for a block containing queries.
Check immediate acceptance and observe successful completion before reading.
A pending result returns `RENDER_E_BUSY`. A result read never polls the GPU.
Window capture and query results can share a receipt.

```rust
let mut completion = device.query_mut::<IRenderCompletionAbi>()?;
let index = GpuResultIndex { pass_index:0, block_index: 1, operation };
let visible = completion.query_result(work.as_com_ref(), index).into_result()? != 0;
```

The operation is local to the block. The block index is its zero-based
position in this invocation. Submitting `[B, A, A]` where only `A` has
operation 0 creates results at `(1, 0)` and `(2, 0)`. Those results can
differ when the first execution writes depth. A subsequent `[A]` has only
`(0, 0)` on its own receipt. Invalid indices return `NC_E_OUT_OF_RANGE`.
Dropping scene handles leaves completed results readable. The device
retains accepted work through retirement. When abandoning a receipt, use
`maintain` to retire completed native work.

Only user draws contribute. Each visible draw command inside an occlusion
scope gets a separate native slot. The boolean result combines those slots
with OR, so driver clears and internal fullscreen draws cannot change it.
An empty scope returns zero. Vulkan resets the pool before the pass.
wgpu resolves one set and maps a separate staging copy. GLES polls query
availability after its fence. Delayed results keep the whole submission
pending, including any pixel readback.

Each submitted occurrence has its own result slots and command index map.
A retained receipt keeps completed results available. Dropping it early
does not release staging still in use by the GPU. Native backends check
the query count against their representation and capabilities. In particular,
wgpu must fit the queries of a pass into a native query set.

## Transform feedback

Query `GpuFeature::TransformFeedback` before requesting a capture.
GLES checks capture limits at context creation. Vulkan requires `VK_EXT_transform_feedback`,
the enabled feature, a usable stream zero and sufficient layout support. Each capture slot must fit the device’s
`maxTransformFeedbackBufferSize`. Native wgpu reports `Unsupported` and
zero feedback limits. Check shader support separately when supplying
[an external writer](SHADER_COMPILATION.md#vertex-outputs-for-transform-feedback).

`GpuFeedbackMode::Interleaved` allows one output with up to
`feedback_components` (64) 32-bit components per vertex. `Separate`
permits up to `feedback_buffers` (4) independent outputs of at most
`feedback_separate_components` (4) components each. Location selectors
name individual logical leaves, including matrix columns. A selector
must be present exactly once in the list. Only shaders that write
`PointSize` may capture it.

`PipelineDesc::source` derives the count from the ordered selectors.
For a vertex shader writing clip position and a vec2 at location 16,
the following declaration gives a 24-byte record.

```rust
let mut desc = PipelineDesc::default();
desc.state.feedback = ComOption::Some(GpuFeedbackState {
    mode: GpuFeedbackMode::Interleaved,
    varying_count: 0,
});
desc.feedback_varyings = vec![GpuFeedbackVarying::Location(16), GpuFeedbackVarying::Position];
let source = desc.source()?;
let pipeline = device.create_pipeline(surface.as_com_ref(), source.as_com_ref(),
    vertex.as_com_ref(), fragment.as_com_ref()).into_result()?;
device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result()?;
let operation = device.begin_transform_feedback(
    view.as_com_mut(), GpuFeedbackPrimitive::Triangles,
    NcCopyFromBufferOffset::new(0, &[144]),
).into_result()?;
device.draw(view.as_com_mut(), 4, 2, 0).into_result()?;
device.end_transform_feedback(view.as_com_mut(), operation).into_result()?;
```

Each instance contributes three complete vertices. Its fourth vertex
is ignored, so the two instances fill exactly 144 bytes. Separate mode
would need two capacities of 48 and 96 bytes. Capacities are positive
multiples of four. The recorder rejects overflow before issuing commands.
Each submitted occurrence independently reserves the full capacities,
including empty captures. Storage lives as long as the native work or
any retained result needs it.

Begin on a bound pipeline with the same independent points, lines or
triangles as the requested primitive. Indexed geometry, connected
topologies, program changes and regional clears are invalid during active
capture. `pause_transform_feedback` permits ordinary draws, clears and
pipeline changes. Bind the original live pipeline before
`resume_transform_feedback`. End can close either state. Queries and
captures share operation numbers. A block can contain both, with separate
limits.

On active draws the device invokes a specialized vertex stage with
rasterizer discard and the original nonindexed vertex order. It captures
canonical position before the target's clip conversion. This happens even
under an empty clip. If visible raster work remains, a second invocation
uses the ordinary linked pair. This
keeps the full varying budget available to the raster pass and applies
blending, stencil and visibility testing exactly once. Each segment writes a disjoint
range. GLES and Vulkan with stream queries verify the emitted primitive
count after completion. The fixed list calculation supplies the count
on Vulkan devices without this query capability.

Use the same submission and block index as for [query results](#queries-on-submitted-blocks).
After successful completion, the application can reuse each nonempty stream.

```rust
let index = GpuResultIndex { pass_index:0, block_index: 0, operation };
let mut completion = device.query_mut::<IRenderCompletionAbi>()?;
let info = completion.feedback_info(work.as_com_ref(), index, 0).into_result()?;
if info.element_count != 0 {
    let vertices = completion.feedback_buffer(
        work.as_com_ref(), index, 0,
    ).into_result()?;
    drop(completion);
    let stream = GpuVertexStream {
        buffer: vertices.query_ref::<IGpuBufferAbi>()?, offset: 0,
        stride: info.stride, element_count: info.element_count,
    };
    // Use the stream in a new geometry on this device.
}
```

The immutable vertex buffer exposes just the written prefix.
Zero records still have a stride and return `NC_E_NOT_FOUND` for a buffer.
After the fence and primitive-count checks succeed, the receipt keeps the
original GPU capture. Each handle shares that allocation and can outlive
the receipt. Three captured `vec4` positions expose 48 bytes even if the
capture reserved more. Registering another handle and drawing from it
perform no vertex readback or upload. A failed handle registration can
be retried while the receipt is alive.

Use `read_immutable_buffer_result` for an explicit CPU readback.
`store_feedback_result(work, index, slot, dst, dst_offset)` copies
the written prefix directly from the GPU capture. The operation
requires a same-device writable buffer. The offset must
be four-byte aligned and the entire prefix must fit. It preserves other
bytes, returns a separate submission and orders even an empty store.

## GPU completion

Query `IRenderCompletion` on the exclusive device when `GpuFeature::Fence`
is available. The device maintains frame completion and native resource retirement
through `IRenderHost::maintain_result`.

`IRenderCompletion::fence_result` inserts a point after all earlier graphics work
on the device. The immediate `status()` reports the outcome of issue.
Read `accepted()` to determine whether the device took responsibility for retirement. A rejected fence has no work to poll. An accepted fence can still
fail asynchronously. Keep the exclusive submission handle and use the same
device for all observations.

```rust
let mut queue = device.query_mut::<IRenderCompletionAbi>()?;
let submission = queue.fence_result().into_result()?;
let status = NcStatus::from_code(submission.status().into_result()?);
if status != NC_OK {
    return Err(status);
}
let work = submission.as_com_ref();
match queue.poll(work).into_result()? {
    GpuCompletion::Pending => { /* keep the handle and poll on a later tick */ }
    GpuCompletion::Complete | GpuCompletion::Failed => {
        let outcome = queue.completion_result(work).into_result()?;
        // Read the final status and diagnostic here.
    }
    _ => return Err(NC_E_INVALID_TAG),
}
```

`wait(work, 0)` and `poll(work)` never wait for GPU progress. Native
`wait` accepts a timeout in nanoseconds. Expiry returns `Pending`.
WebGL rejects positive timeouts with `RENDER_E_UNSUPPORTED`. `wait_gpu`
orders subsequent commands without waiting on the CPU. GL uses a server
wait, Vulkan uses a memory barrier for batches and pairs a queue signal
and wait for independent fences, and wgpu
uses its single ordered queue. This covers rendering work, not scanout.

`completion_result` returns `RENDER_E_BUSY` until completion has been
observed. Once resolved, the receipt always reports the same status and
data. A successful observation can use the observing device's shared
success object. The immediate status never changes. A rejected receipt,
an unknown implementation or a pending receipt from another queue returns
`RENDER_E_OWNER`. Retaining a completed receipt does not prevent another submission.
The backend records the first actual native fence attempt. A failure
before it returns an unaccepted receipt without a report or fallback
marker. The error code alone cannot identify this boundary. A pixel
read that may have issued retains its source and staging storage
until completion or terminal teardown. A fallback fence only proves
retirement. It cannot turn a failed read into usable pixels.

The device retains pending proofs, mappings and unresolved query readers
even if the application drops its receipt. Once all results resolve, the
receipt owns explicit readback bytes, query answers and any nonempty
native feedback buffers. Exported handles and in-flight work independently
retain the allocations they use. Dropping the last owner releases them.
Maintenance and further submissions poll only outstanding work. A failed
wait preserves its first diagnostic while the device continues to seek
proof of retirement. Shutdown retires or safely abandons native work.

The native wgpu implementation observes loss delivered by the device-lost
callback. wgpu 30 can itself terminate execution on a fatal HAL error inside
`Device::poll`. In that case control never returns to the renderer and a
completion report cannot be delivered.

## Geometry, ranges and instances

Create one `IGpuGeometry` for a mesh or a collection of submeshes with the
same vertex streams. Pass a `GpuGeometryDesc` to
[create_geometry](../../crates/platform-contracts/src/render/geometry.rs).
Its `streams` slice uses the slot number as the subscript. Leave a hole
with `None`. The helper expands up to eight entries into authenticated
buffer borrows in a single call. Slot numbers range from 0 to 7 on every device.
Omit `indices` for direct ranges or supply a `GpuIndexDesc` with
`GpuIndexData::U8`, `U16` or `U32` and an independent write policy.
The default primitive is independent triangles with restart disabled.
Other supported modes include
points, lines, line strips, line loops, triangle strips and triangle fans.
Set the same `GpuPrimitiveState` on the geometry and pipeline. Restart
requires indexed geometry. The helper borrows the buffers and input only
until that call returns. All resources must belong to the same device.
Rebuild clients and native plugins together for this ABI.
The [Vulkan measurements](../benchmarks/geometry-2026-12-25.md) cover the
dynamic viewer deployment and the cost of recording both glTF examples.

Each stream starts at a **byte offset** in a logical buffer. Geometry retains that
version strongly. Several meshes may share it. Replacing a writable version or
dropping the public owners leaves the mesh unchanged. Retarget an
occupied slot with `set_geometry_stream` using a new buffer and offset
with the original stride and count. This preserves the validated index
bounds. A change of stream shape requires new geometry. Layout belongs
to the pipeline. A failed validation leaves the previous stream installed.
After a successful swap the mesh borrow ends before releasing the old
stream. An abandoned frame is discarded independently. Context loss during
release reports `RENDER_E_BACKEND` and leaves the new stream installed.

Each geometry requires a nonempty range table that stays fixed for its lifetime.
`GpuDrawRange { first, count }` selects vertex records for direct geometry
or private index elements for indexed geometry. Ranges can overlap, leave
gaps or have zero count. The checked end must fit the storage, including
for an empty range. With no streams, direct ranges fit a signed 32-bit end.
For indexed meshes, supply a nonempty typed slice at creation. The device
validates **every** index once, including gaps. Each real vertex index must fit the
shortest remaining vertex stream and be below `1 << 24` even with no streams.
With restart disabled, 255 and 65,535 are ordinary vertex indices. U8
widens to U16. On a target with mandatory fixed restart, U16 widens to
U32 when the stream capacity allows index 65,535, including future
updates. Read `geometry_info`, `geometry_range` and `geometry_stream`
to inspect the original descriptor. A hole returns `NC_E_INVALID_ARG`
and a slot outside the eight-entry table returns `NC_E_OUT_OF_RANGE`.
The original and widened index data must fit the
supported buffer size. Geometry creation reserves the initial native index store.
Subsequent edits build independent immutable versions. Each recorded draw
keeps the version and the physical range it selected.

A captured index binding owns the whole physical allocation and its element
format. The first element belongs to the draw range. For example, ordinal
zero can start at element three, byte six for U16 or byte twelve for U32.
A backend that expands a strip or reorders triangles may first remap the
range into its private list. Vulkan and wgpu bind from byte zero and draw
the physical element interval. GLES and WebGL convert the physical first
to a byte offset once at draw time. Vertex and instance stream offsets
remain independent.

### Vertex input

Each reflected location requires one field from the
[40 direct formats](../architecture/RENDERER_LIMITS.md#direct-vertex-formats).
For example, a 16-byte record can supply position and normalized color.

```rust
let attributes = [
    GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32x3),
    GpuVertexAttribute::stream(1, 0, 12, GpuVertexFormat::Unorm8x4),
];
```

`format.info()?` gives the byte size, lane count and shader scalar family.
The latter two must match the shader exactly. A [format-specific vertex input](SHADER_COMPILATION.md#vertex-input-types)
also requires the same storage encoding. For example, a `vec4` accepts both
`Snorm8x4` and `Unorm8x4`, while `snorm8x4` requires `Snorm8x4`. Use
uniforms or shader literals for constants and construct extra lanes in the shader.

Declare every used layout once. Align the logical offset and stride to four bytes
and each relative field offset to `min(4, field_bytes)`. The field must end
within its stride. Binding checks the end of the last complete record, including
padding, against initialized bytes. Invalid layouts fail before pipeline publication.
The renderer never repacks vertex data. Draws retain each original buffer revision
and its byte offset until the last consumer releases them.

`GpuStepMode::Vertex` advances per vertex. `GpuStepMode::Instance` advances
once per instance starting at record zero. A nonempty range drawing N instances
requires N records in each instance stream. To share data across instances,
repeat a record during asset preparation or index shader data explicitly.
A 256-byte interleaved feedback record exceeds the vertex stride limit even
when capture itself is supported. Use separate outputs or select fewer components.

### Depth state

`GpuPipelineInfo.depth` groups the viewport interval, depth comparison,
write enable and polygon offset. Its default maps clip depth to [0, 1],
uses `Always`, disables writes and applies no offset. A nontrivial depth
test, depth writes, bias and fragment depth require a local depth attachment.
Changing the viewport interval works with a color-only target.

```rust
let state = GpuPipelineInfo {
    depth: GpuDepthState {
        near: 0.25,
        far: 0.75,
        compare: GpuCompare::Less,
        write: true,
        bias: Some(GpuDepthBias { factor: 1.0, units: 2.0 }).into(),
    },
    ..Default::default()
};
```

The device rejects nonfinite endpoints and clamps
each endpoint to [0, 1] before testing order. Equal endpoints give a
constant window depth. Native GLES and Vulkan advertise
`GpuFeature::ReversedDepthRange`. wgpu and WebGL require near ≤ far.
The viewport applies `near + z * (far - near)` after clipping.
For the interval above, depth 0.25 becomes 0.375 before polygon offset.
An explicit fragment depth replaces the interpolated value.

`GpuFeature::DepthBias` enables a slope factor and a constant in units
of the native depth resolution. Both must be finite. Filled triangles
require a depth attachment for an offset. Points and lines ignore it.
wgpu accepts only units exactly representable as a signed 32-bit
integer. Other values return `RENDER_E_UNSUPPORTED`.

### Primitive assembly

The drivers issue independent point, line and triangle lists with native
restart disabled. The built-in vertex writers default to one-pixel points. Custom writers
must produce the same default, including `PointSize` on Vulkan. A pipeline
can be reused for direct and indexed draws of any width with matching
primitive state. Native wgpu sees lists with no strip index format.

Query `GpuFeature::PointSize` before supplying
a `point_size` vertex result. `min_point_size` and `max_point_size` give
the supported range in framebuffer pixels. GLES uses the current
context's aliased range. Vulkan enables
[largePoints](https://docs.vulkan.org/spec/latest/chapters/features.html#features-largePoints)
when available and exposes the corresponding range. A one-pixel-only
device rejects programmable sizes and reports both bounds as one.
The fixed-size default still works on wgpu. WGSL rejects explicit
point size and point coordinates. Only point-list pipelines may read
`point_coord`. A point's upper-left corner always has coordinate (0, 0),
including for an offscreen GL pass where the native Y axis is reversed.

The drivers compile the other modes to independent lists. For each
range, start at its first element. With restart enabled, the maximum value
of the original index width ends the current segment. Discard incomplete
primitives at each boundary. For example, a U8 strip
`0 1 2 3 255 4 5 6` emits `012 213 456`. Each odd triangle exchanges its
first two vertices. A two-vertex loop emits both directed edges. Keep
degenerates and preserve the final vertex in each assembled primitive.

Flat values come from the final ES vertex. Vulkan and first-provoking wgpu adapters
rotate each triangle `(a, b, c)` to `(c, a, b)` after winding correction.
Geometry can predate its pipeline, so those drivers also compile ordinary
triangle geometry this way. Procedural triangle lists need the rotation
only when the fragment shader consumes flat data. Reversing line endpoints
can change coverage. Vulkan and first-provoking wgpu adapters reject flat-consuming line
pipelines with `RENDER_E_UNSUPPORTED`. Native wgpu takes the convention
from its device at creation. Its GL adapter uses the last vertex, like GLES.

Each compiled range reserves space for its longest possible list, including
future edits that remove markers. Overlapping ranges count separately.
For a source length N, a triangle strip or fan needs at most 3 × max(N−2, 0)
elements. The complete physical list must fit the buffer size limit.
The device reserves the worst-case list and the compiled range table.
Each complete replacement recompiles all affected ranges. Earlier draws
keep their physical base, range count and captured generation.

Lowered direct draws use an implicit index sequence beginning
at the requested first vertex. Nonempty lowered draws must fit the device
element-index limit. A procedural draw caches its most recent sequence
by topology, first vertex and count for the current view. Geometry builds
it once at creation. Instance numbers remain unchanged.

### Recording and editing

| Operation | Units and effect |
|---|---|
| `bind_instance_buffer(view, slot, buffer, stream)` | Keep the public buffer alive through the draw. Check the initialized interval and instance count. |
| `draw_geometry(view, geometry, range_index, instances)` | Select one range by zero-based ordinal and capture the current versions. |
| `append_indices_u8`, `append_indices_u16`, `append_indices_u32` | Supply a complete same-width set at input offset zero. |
| `draw(view, vertices, instances, first_vertex)` | Record a procedural draw with no declared streams. |

At draw time, the pipeline determines the step mode of each slot. Its
vertex slots must exactly match the geometry. Each instance slot requires
a current view binding with enough remaining records. Both must match the
declared stride. Unused instance bindings are ignored. For an instance-only
pipeline, create geometry with an empty stream list. A zero count, zero
instances or empty clip still validates bindings and appends no draw.
Nonempty source ranges require sufficient instance records even when every
index is a restart marker or all segments end with incomplete primitives.

Native context selection may abandon a frame or expire a binding. After
the callback the renderer rechecks both before capture. Each command holds
only the selected versions and range. Replay never follows a public geometry
handle or rereads indices for validation. A geometry can release its range
table when the mesh owner drops, while earlier captures keep the buffers
they use through completion.

### Updating indices

`GpuIndexDesc { data, editable }` supplies the initial set. Enable
`editable` to replace it. Supply the complete set, including gaps, at
offset zero with its original element type and count. The renderer
validates and compiles a new immutable set before publishing its bytes
and ranges together. Invalid inputs and allocation failures leave the
previous selection intact. Older draws can replay their own selections.

```rust
encoder.append_indices_u16(
    mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 2, 1]),
).into_result()?;
```

## Typed Rust buffers

`TypedGpuBuffer<T, I>` retains the concrete ABI owner and caches its
validated descriptor for `desc() -> &GpuBufferDesc`. The application
supplies packed [GpuElement](../../crates/platform-contracts/src/render/buffer.rs)
records. Each array is dense. Alignment between appends is private.

```rust
let layout = TypedGpuBufferDesc::Vertex { element_count: triangle.len() as u64 };
let vertices = TypedGpuBuffer::create_immutable(encoder.as_com_mut(), layout, &triangle)?;
let stream = GpuVertexStream {
    buffer: vertices.as_input()?, offset: 0,
    stride: size_of::<Vertex>() as u32, element_count: triangle.len() as u32,
};
```

Use `TypedGpuBuffer::<Vertex, IWritableGpuBufferAbi>::create_writable`
for an exclusive `as_destination()` and `TypedGpuBuffer::append` for
changing input. Both persistent kinds offer `as_source()` for readback.
The consumer-defined `ITypedGpuBuffer<T>` exposes only element count,
stride and an underlying input borrow.

## Uniform ranges and native preparation

Uniforms use buffers with `UNIFORM` usage. A draw binds a checked nonempty
range through `encoder.bind_uniform_buffer(view, stage, slot, buffer, range)`.
Portable offsets are multiples of 256 bytes; the reflected block size must
match the selected range, which is at most 16 KiB. Draws retain the selected slot,
including its native allocation, without copying fresh uniform bytes.
Rust `UniformBinding.data` holds `UniformData` by value. Its read-only range
shares the captured buffer version across draws until a new version is written.
Each draw captures one record per vertex stream, sampled
pair and uniform range. Each collection reserves only the slots it needs.
Native padding remains private to the backend.
Callers can keep one upload allocation for many distinct draw values.

Creation and update publish complete CPU logical resources/versions. Native
allocation, driver compilation and upload remain fallible preparation work.
Failure there rejects the frame and leaves the logical version retryable; it
cannot silently roll version B back to A or rewrite previously captured A draws.

Ordinary immutable `ITexture` images from `create_image` and completed
image surfaces support sampling and copies
from the image. The trusted graphics host can import one as an
immutable `IGpuTexture` on the same device. Check `texture.desc()` for the
actual export usage. Sampling requires `SAMPLED`. Copy and read operations
require `COPY_SRC`. An encoder borrow alone cannot import an image.
The imported resource exposes no conversion back to
`ITexture`, native key or renderer capability, and cannot be uploaded to.

At the Rust backend boundary, native images are opaque owned values. Every safe
`RendererBackend::create_texture(size, pixels)` validates the actual RGBA slice
before native work; absent data is initialized to zero. The checked extent is
width × height × 4 bytes within the supported image size. No caller-generated image
key or explicit destruction call exists.

`create_render_texture(size)` returns an unpublished single-use output. The caller
moves it into `texture_frame`; successful `finish` returns `Some(image)` for that
output and `None` for a window. Failure or abandonment publishes no image. An
immutable image cannot be passed back as a draw target. The exact image and
framebuffer follow every actual native use, including a zero-block host clear
and uncertain submission. A retained completed image never changes on later
frames, resize, or surface release.

A public COM image owns its immutable texture record. Import borrows that
record directly and captures the native pixels. Each native use retains
the backing independently through its last use.

Synchronous image rendering prepares the output and allocates its complete
COM owner before issuing work. Publication waits for successful execution
and mandatory cleanup. A failed attempt preserves the previously completed
image, including its identity and contents.

`IRenderHost::prepare_texture` completes fallible native preparation before a
compositor publishes a candidate asset revision.

## Portable shader profile, revision 3

Canonical fragment/texture coordinates have their origin at the top left; signed
Y derivatives increase downwards on both window and offscreen targets. GL/WebGL
window adaptation normalizes `dFdy` independently of fragment-position use, including
varying-only shaders. The ES300 writer emits `dFdy`. At program construction
the adapter scans original identifiers once, preserving comments and quoted
text. Its high-precision overloads call the native derivative directly.
Only position reads require a height uniform. X derivatives and unsigned `fwidth` retain their native
values. The device fixes its compiler's output format at construction, while the existing native
program variant owns window/image coordinate, winding, depth and differential-axis adaptation.

S-expressions are the canonical source. The shader COM plugin validates and returns
its configured format with typed portable reflection; requests contain no target:
WGSL for WGPU, GLSL ES300 for GL/WebGL, or guarded SPIR-V for Vulkan.
The renderer checks the required report header against the expected stage and
backend target before requesting that artifact. See
[shader compilation](SHADER_COMPILATION.md) for the complete boundary. No public native binary bypasses the
profile. Vertex and fragment stages support read-only uniform blocks and paired
non-comparison sampled 2D float textures/samplers. The renderer also
supports signed and unsigned integer pairs, depth and shadow inputs, volumes, cube maps and 2D arrays. Storage, atomics, compute,
and workgroup state are rejected, including
unused declarations. The renderer supports statically indexed arrays
of paired textures through individual bindings, reported as
`GpuFeature::SamplerArray` with `Emulated` support. Fragment discard
and fragment depth replacement use native instructions in all three
writers and report `Native` support.

The compiler preserves sparse color locations 0–3 and the signed,
unsigned or floating component types of each output. For example, writing a
float color and a picking ID at locations 0 and 2 preserves the hole at 1.
Window and image pipelines still provide one four-channel normalized target.
These accept one `vec4<f32>` at location zero. Each explicit target
requires the matching scalar family (`f32`, `i32` or `u32`) and at
least as many lanes as it stores. Extra lanes are ignored. Mismatches
return `RENDER_E_UNSUPPORTED` before native preparation, even with
writes disabled. A missing attachment or a
mask that differs from the reflected outputs is `NC_E_INVALID_ARG`.
A fragment entry may also return an `f32` depth, or return depth
alone or `void`. Set `GpuPipelineInfo.blend` to `GpuBlendState::no_color()` whenever the
entry has no color result. The pipeline rejects any enabled channel in
that case before native preparation. Both depth result shapes require a
depth attachment even for `Always` with depth writes disabled. A
replacement depth participates
in the target's ordinary depth comparison. Only the authorized pipeline
state enables storage writes. A discarded fragment writes neither color
nor depth.
Location leaves use f32, i32 or u32 scalars or vectors.
Vertex and interstage declarations may group those leaves into
matrices and arrays. Bind a separate attribute for each vertex input column
in array index order. A `mat3` at location 13 uses locations 13, 14 and 15.
Shader linkage compares aggregate origins and dimensions, component shapes,
interpolation and sampling qualifiers.
Pipelines select the statically read fragment locations after validating
all declarations. An unread flat output neither reserves a row nor restricts
line topology.

Dynamic array and uniform-buffer accesses remain within valid storage. Each direct
writer emits guards returning zero for out-of-range reads and skipping out-of-range
local writes. The same checks appear in generated WGSL, ES300, and SPIR-V. Exact
texel reads and dimension queries default to relative level zero.
Each operation can be the only use of its image. Reflection retains a
complete pair even if no filtering operation uses the sampler.

The renderer accepts a floating-point sampling LOD and an
optional integer level on exact reads and size queries. With
`GpuMipmapFilter::None` only relative level zero is available. Nearest
and linear mip selection expose the complete selected interval for
integer operations, independent of the filtering LOD clamps.
An invalid level returns zero before querying dimensions. An invalid
coordinate then returns zero before fetching a texel. Neither failure
applies the swizzle, even if it contains `One`. Level count queries
remain unavailable. Fragment-coordinate
adaptation recognizes complete builtin identifier tokens and preserves ordinary
identifiers containing the same text.

S-expression input is limited to one MiB. The selected artifact plus entry
name is limited to four MiB per shader. The writer consumes the typed
program. The shader retains the provider report, received code and decoded
program for specialization. Pipelines can share those objects. See the
[shader import rules](SHADER_COMPILATION.md#typed-program-and-writer-bindings).
Reflection is independently bounded to 16 vertex attribute locations,
up to 64 logical varyings and the shader profile's per-stage binding counts.
Generated GLSL checks output size before growing storage. Unrepresentable
sizes return `NC_E_OUT_OF_RANGE`. Failed fallible allocations return
`NC_E_OUT_OF_MEMORY`. Compiler scratch has separate structural limits.

### Rasterization

`GpuPipelineInfo.rasterization` controls face selection, line width,
dithering and rasterizer discard. The default keeps both orientations,
uses counter-clockwise front faces and one-pixel lines, and leaves both
switches off. A viewport or an offscreen Y correction preserves the
declared winding. `GpuCullMode::FrontAndBack` culls
polygons only. Points and lines still rasterize.

```rust
let rasterization = GpuRasterizationState {
    cull: GpuCullMode::Back,
    front_face: GpuFrontFace::Ccw,
    ..Default::default()
};
```

Query `limits().min_line_width` and `max_line_width` for the inclusive
aliased range in pixels. Nonpositive and nonfinite widths are invalid.
A positive width outside the range returns `RENDER_E_UNSUPPORTED` before
resource allocation. `GpuFeature::LineWidth` reports whether lines wider
than one pixel are available. GL uses the context range. Vulkan
enables wide lines if the selected device supports them. If its range
starts at zero, use the first positive width step or one pixel when
no step is available. wgpu supports only width one. Hardware may quantize intermediate
widths.

Query `GpuFeature::Dither` before enabling dithering. Only GL
supports this control. `GpuFeature::RasterizerDiscard` suppresses all
fragments while keeping vertex work. GL and Vulkan have native switches.
wgpu emulates the observable effect with an empty scissor and restores
the next command's clip, including for clears. Shader `discard` applies
to one invocation and has its own `GpuFeature::Discard`.

### Color routing and blending

`GpuPipelineInfo.blend` contains both masks and the optional pair of
equations. `color_outputs` has one bit per declared fragment color
location. `color_write` selects the red, green, blue and alpha channels
in bits 0–3. Disabling all writes from a color-producing shader keeps
its location bit. A depth-only shader uses zero for both masks.

`GpuBlendState::default()` replaces all components at location zero.
Use `GpuBlendState::equations(color, alpha)` for independent RGB and
alpha equations. `Add`, `Subtract` and `ReverseSubtract` carry their
`src` and `dst` factors. `Min` and `Max` compare the unscaled terms.
The wgpu driver supplies two unused One factors for these modes.

```rust
let blend = GpuBlendState {
    constant: [0.15, 0.5, 0.8, 0.6],
    color_write: 0b0111,
    ..GpuBlendState::equations(
        GpuBlendEquation::Add {
            src: GpuBlendFactor::ConstantColor,
            dst: GpuBlendFactor::OneMinusConstantColor,
        },
        GpuBlendEquation::Max,
    )
};
```

This mixes 15% source red, 50% source green and 80% source blue.
The write mask preserves destination alpha. All four constants must
be finite. Pipeline creation clamps them to [0,1].

Pipelines report `GpuFeature::BlendConstant` and add
`ConstantColor`, `ConstantAlpha`, their complements
and `SrcAlphaSaturate`. The latter computes `min(src.a, 1 - dst.a)` for
RGB and one for alpha, following [ES 3.0 table 4.2](https://registry.khronos.org/OpenGL/specs/es/3.0/es_spec_3.0.pdf#page=194).
Before pairing a constant color factor with a constant alpha factor in
one RGB equation, query `GpuFeature::MixedConstantRgbFactors`. Native
GLES and Vulkan accept either order. WebGL 2 and wgpu reject that
combination before native preparation. The alpha equation remains
independent. wgpu replicates the alpha value across RGB when the RGB
equation uses a constant alpha factor. GL and wgpu restore the dynamic
constant on each blended draw. Vulkan bakes it into the pipeline.

Unknown wire tags and factor values return `NC_E_INVALID_TAG` at the
generated COM boundary before native mapping or pipeline creation.

### Shader binding groups

Binding groups are 0 for vertex sampled pairs, 1 for vertex uniforms, 2 for
fragment sampled pairs and 3 for fragment uniforms. Slots start at zero in each stage and class. Vertex and fragment modules may be compiled independently. Both
may use uniform slot zero in the same pipeline. GLSL block names and their
global member names include the stage and slot. A sampled slot uses texture binding `2*slot` and sampler binding
`2*slot+1`. Uniform binding equals slot. Only GL reflection supplies generated native block and sampler names; non-GL
items expose their portable slot/layout metadata without native names.

`total_bindings` counts logical pipeline rows. Each pair counts once.
With both stages full the upper bound is 56 rows. GL uses texture units 0–15 and
16–31, and block indices 0–11 and 12–23 for vertex and fragment
respectively. GL checks
the stage and combined limits of the selected context.

Vulkan and wgpu reserve one private uniform descriptor per
stage at binding 12 so a `depth_range` input always fits. On Vulkan
only stages reading `depth_range` use this descriptor. On wgpu stages
with active textures also use it. A stage that needs it adds a private
144-byte block in its uniform group. The draw captures an
immutable buffer at offset zero. Identical consecutive stage contents
in one recorder can share the same captured buffer.
The private slot is absent from public reflection and bindings.

| Byte offset | Contents |
| --- | --- |
| 0 | Four unsigned four-vectors of available level counts |
| 64 | Four unsigned four-vectors of channel selectors |
| 128 | Near, far, far minus near, zero as four floats |

Vulkan reports `TextureSwizzle` as `Native`. The GL and wgpu
shader implementations report `Emulated`. Vulkan uses image views for channel selection and the accessible mip
interval. The default binding reuses the image's existing view. A
nonidentity mapping or a disabled mip filter on a multilevel image
creates a view owned by the prepared draw. Cancellation or retirement
destroys that view before releasing the image. The image allocation
and texture storage stay shared. For an explicit integer level the
shader checks `OpImageQueryLevels` before querying dimensions. Even
when it reads `depth_range`, Vulkan leaves the first two tables zero. Rebuild compiler providers and SPIR-V consumers together.

On wgpu and GL, slot `s` uses vector `s / 4`, lane `s % 4` in both tables. Unused words
are zero. Map R, G, B, A, Zero and One to 0 through 5, storing successive
selectors in three bits each from the least significant bit. The default
depth vector is `[0, 1, 1, 0]`. GL reads `gl_DepthRange` directly
and stores the texture tables in ordinary
stage-specific uniforms. It caches locations at link time, skips inactive
rows and reserves uniform vector capacity before exposing the slot limits.

A device with 12 uniform buffers
per stage can grant 11 public blocks. Vulkan accounts for both
descriptor sets of each class and the total stage resource budget.
wgpu uses the limits granted at device creation. Its GL adapter in
wgpu-hal 30 has 16 shared texture and sampler slots across both stages,
so it grants at most eight pairs per stage. The draw test fills both
stages together and reads back a pixel with separate contributions
from each of the four binding groups.

A shader can compile offline and still fail device import
with `NC_E_OUT_OF_RANGE` when it requires a higher slot. Binding the
first unavailable slot to a view returns `NC_E_INVALID_ARG` and rejects
that recording session.

`GpuShaderBinding` combines stage and slot with `GpuBindingKind::Uniform(u32)`
or `SampledTexture(GpuSampledType)`. A uniform carries a byte length that must match
the shader's positive reflected block size exactly. A texture instead carries
its topology and sample type. Pipeline admission compares the complete binding against
reflection and rejects missing, duplicate or mismatched bindings before publication.
A [texture array](SHADER_COMPILATION.md#arrays-of-paired-textures) contributes
one `GpuShaderBinding` and one `bind_texture` call per paired slot. Even if
GL removes an inactive member, the public layout and the draw still
require that member. Import checks the end of the interval against the
actual device limit. Each element may use its own texture and sampler.

In wgpu a float shader can sample both RGBA8 and R32Float. The former
uses a filterable binding and the latter requires a nonfiltering sampler
and texture binding on the baseline device. Each native pipeline
variant includes a mask of the slots that require nonfiltering access,
with vertex slots in bits 0–15 and fragment slots in 16–31. Alternating
these two formats at one slot reuses two variants across texture updates.
A pipeline caches up to 64 native variants. A successful
insertion at capacity evicts the oldest entry. A failed creation leaves
the cache intact. Prepared commands retain their own references through
queue completion.

For an ordinary 2D atlas the pipeline declaration is

```rust
GpuShaderBinding {
    stage: GpuShaderStage::Fragment,
    slot: 0,
    kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
}
```

`GpuSampledType::FLOAT_2D` pairs `GpuTextureDimension::D2` with
`GpuSampleType::Float`. For a signed integer image such as `Rg16Sint`
use `GpuSampledType { dimension: GpuTextureDimension::D2, sample: GpuSampleType::Sint }`.
Unsigned storage uses `GpuSampleType::Uint`. The shader declaration,
pipeline signature and resolved binding must agree on both fields.
Query `GpuFeature::IntegerTextureSampling` for sampler operations.
Integer binding layouts use the corresponding native integer sample
type with a nonfiltering sampler. WGSL supports integer loads and
dimensions. The writer rejects [integer sampling operations](SHADER_COMPILATION.md#integer-textures)
on that target before native pipeline creation. The ABI also distinguishes
raw depth and shadow inputs. Check the format and usage on the device.

The encoder validates the view and sampler before changing a binding.
It records the type implied by the immutable descriptors alongside weak
handles. Uploads can replace bytes without changing that type. Each draw
compares it with the current pipeline, even after a pipeline switch and
for an empty range. This separates the filter checks from per-draw work.

Integer and raw depth sampling require nearest minification and
magnification and either disabled or nearest mip selection. The same
filter restriction applies to nonfilterable float storage. Comparison
requires a depth aspect and a comparison sampler. Both kinds of depth
input read a scalar and require the identity color swizzle.

Uniform bytes use explicit column-major layouts whose member offsets, matrix
column strides and array strides agree with std140. Differing layouts reject.
GL/WebGL privately round uniform allocation ends and selected binding lengths to
sixteen bytes for std140. For example, a reflected four-byte block still requires
`Uniform(4)` and a four-byte public range; a range at offset 256 ending at logical
capacity 260 uses native capacity 272 and native range length 16. Private tail
bytes start at zero and are never exposed by CPU reads or counted as public
capacity. Persistent writes preserve both the native name and its private tail.
When padding overlaps other logical bytes, GL copies just the selected range
to a separate native allocation. A 20-byte block followed by vertex positions
at offset 20 binds a zero-tailed 32-byte copy at offset zero. Each slot caches
up to 16 such copies by content revision, offset and logical length. A write
invalidates the slot's copies. Prepared draws retain their own references
until retirement. Signed native-size overflow
rejects before allocation. Each uniform input must match its reflected byte
length. Vertex streams have explicit byte offsets, stride,
step mode and formats. WebGL uses separate native targets for vertex data and private indices.

Native GLES3 maps an idle store from offset zero through the initialized
prefix and its std140 tail with `glMapBufferRange`. It initializes every
mapped byte and checks both GL errors and the boolean from `glUnmapBuffer`.
WebGL2 uses `bufferSubData` from offset zero and zeroes the same tail.
Both paths restore the caller's copy-write binding and preserve the current VAO.

Every GL/WebGL CPU texture upload establishes the same complete unpack state,
including in-place refresh of dynamic and streamed native slots. The adapter
uses the active texture unit, unbinds pixel-unpack buffers, clears row/image
strides and skips, and disables WebGL flip, premultiplication and color
conversion. Upload restores the original texture binding, pixel-unpack buffer
and unpack parameters while the generation remains live. Refresh retains
the native name and the existing version and completion ownership.
WebGL 2 caps stride at 255 bytes, while WebGPU requires four-byte stride
alignment. The common stride limit is 252 bytes.
See the [WebGL 2 attribute rules](https://registry.khronos.org/webgl/specs/latest/2.0/#5.3)
and [WebGPU vertex layout validation](https://gpuweb.github.io/gpuweb/#validating-gpuvertexbufferlayout).

## Scoped graphics authority

The host selects attachments and the final visible local root. Nested viewport
mapping and effective clipping are independent. Every recorded draw and regional
clear remains within the immutable physical root after checked DPI conversion.
A pipeline cannot bind another target, sample UI attachments, change submission
order or acquire native frame state. The graphics profile exposes no storage
writes or compute that could bypass attachment scissoring.

Aborting releases pending command storage. Ending the frame preserves
transferred immutable blocks. Invocation-bound painter and view objects
cannot regain authority through a later widget's valid public token.

Choose an [application resource policy](RENDER_SURFACES.md#application-resource-policy).
Create a surface for each destination. The surface supplied to
`create_pipeline` determines a detached output layout, while the surface
passed to `begin_view` identifies the actual recording target.
Pipeline state selects attachment writes, comparisons and masks. A
convenience window pass clears the whole depth attachment to one. An
explicit pass chooses its own load operations. All subsequent views share
that depth until a clear or draw changes it. Convenience images are color-only.

A view records no implicit clear. To reset a 3D region, immediately call
`clear_depth(view.as_com_mut(), 1.0)`. A UI overlay can preserve scene depth by omitting that command
and using `Always` with depth writes disabled. The application is responsible
for enforcing its widget policy when lending an encoder.

## Frame and view lifetime

The [viewer](../../examples/viewer/implementation/src/presentation.rs) shows
the complete owner loop. An application can repeat the view steps for multiple
widgets in painter order.

1. Observe or synchronize the drawable size while idle. Call `maintain` and
   `begin_frame` on the device or a temporary host borrow. The returned
   `ComBox<IRenderRecordingFrameAbi>` owns this recording's lifetime.
2. Borrow the encoder. Call `begin_view(frame, surface, root)` and lend
   the encoder and the returned view to the drawing code. The application
   keeps the frame, surface and device. Only one view may be active.
3. Call `end_view(view)` with a balanced stack to seal the commands. Use
   `view_state(frame)` to inspect the result and `take_block(frame)` to take
   the immutable block once. Keep it alive through submission. A healthy
   `cancel_view(view)` releases unfinished commands and leaves no block.
4. Call `end_frame(frame)` after resolving the last view. If recording or
   `end_frame` fails, discard any blocks collected by the application and
   call `abort_frame(frame)` or drop the frame.
5. Once `end_frame` succeeds, return the encoder borrow. Submit the stream
   with `render_window` or `render_image`. Recording is already idle if
   submission fails. On `RENDER_E_WINDOW_RETRY`, synchronize the drawable
   size and record a fresh frame. A positive window extent that disagrees
   with the physical drawable before issue qualifies even if it was wrong
   from the start. Wait while the drawable is zero. Invalid pass arguments
   and failures after issue never request a retry. See [window submission](RENDER_SURFACES.md).

`FrameKey` and `ViewKey` are weak references to individual private handles.
A live handle also needs the matching active recording state. The state machine replaces them on a
transition and releases them on reset. A dropped frame invalidates all its
pending work. The next device operation that checks recording state discards
it. Geometry creation and index updates perform this check on entry,
including when the encoder rejects a nonzero creation offset. Arguments
rejected by the generated decoder never enter the encoder. Resource
calls check again after storage selection and static buffer reads,
before propagating any failure. Dropping the last view owner releases its handle. The frame still knows whether the view was unfinished,
committed, cancelled or rejected. An expired view carries no recording authority.

An unfinished or untaken committed view prevents `end_frame`. Use
`expire_view(frame)` to discard it explicitly. The first command error
rejects the view and releases its pending commands. Cancellation cannot erase
that error. A rejected frame requires abort or drop.

The device reuses the view stack and temporary binding tables. Each begin
installs a fresh root. Stack and command arrays grow with fallible
reservations. Ending or abandoning recording releases temporary bindings.
`reset(view)` restores the root mapping and clip and keeps bindings and
recorded commands intact. Immutable blocks own captured resources independently.

Each block stores its vertex streams, sampled pairs and uniform ranges in
three contiguous arrays. A draw names only its own ranges, including private
shader inputs. A clear contributes no bindings. Empty draws still validate
bindings. They leave no producer or resource references behind. In Rust,
use `block.draw_at(command_index)` or `block.draws()` to borrow the captured slices.

The root in `encoder.view_info(view)` gives the visible rectangle in widget-local
coordinates. Its initial viewport is `(0,0,width,height)` relative to that root.
The runtime derives both from committed content geometry and clipping; caller
tokens or supplied painter rectangles cannot redefine them. Direct input
borrows a sealed block for the call. `IRenderStream::view` lends a block
for one receiver borrow. The renderer owns a snapshot before requesting the
next occurrence, so a later callback can release the previous block.

A UI compositor owns its shader, packed vertex layout and geometry expansion. It records
UI triangles and ordinary immutable images through the same generic command
vocabulary as callers. Shared triangle-aligned vertex buffers span UI operations;
drawing contributions seal the preceding UI block and retain their original painter
positions. A UI overlay that skips depth clears, tests and writes preserves
the depth from earlier draws. Image surfaces accept only blocks bound to
that exact target. The device authenticates each borrowed block and checks its
bounds. Recorded draws retain the immutable pipeline and its
[linked shaders](SHADER_COMPILATION.md#linked-raster-stages). A callback may release original scene handles without revoking
captured commands. The last drawable check still applies. Vulkan checks
the actual swapchain size during native preparation. Failed collection
drops the partial list. Successful collection moves its allocation through
pass construction to native preparation.

Normalized graphics positions use positive Y upward and depth in `[0,1]`.
Sampled texture row zero and fragment-position Y use the top-left convention.
The GL executor privately normalizes direct presentation versus offscreen image
storage, including fragment coordinates and front-face winding. It restores
complete pipeline/binding state per draw. The renderer keeps the physical
context alive while it releases native allocations. Deleting a native GL
object requires selecting its own context. Selection failure or observed
WebGL loss tears down that physical owner terminally; restoration requires a new
core. The physical owner observes the actual canvas's loss event
even when loss and restoration happen between Platform calls. A failed owner
cannot resize the restored canvas. The page controls whether the browser
restores the canvas. Immediate health and native error
checks also detect loss and preserve the first reported terminal cause. Supported
operations reselect their context after late cleanup on another context.
A bare GL dispatch table is not a lifetime guard.

WGPU prepares explicit layouts, pipelines and immutable bindings before acquiring
the target. Regional replacement uses private scissored clear pipelines, and
ordered views preserve shared depth through load/store passes. Submission retains
native allocations until the queue's
completion callback is observed. That callback owns only an atomic completion
flag; UI-thread resource owners stay in the executor's completion collection.

The Vulkan backend requests core 1.1. Its window and offscreen paths use
the same list of required core device commands in `vulkan/dispatch.rs`.
All of those commands currently belong to core 1.0. Each new device
resolves only those entries and loads KHR_swapchain separately when needed.
Resolution of vkDestroyDevice through the parent instance precedes device
creation. A missing required command then releases the new device before
returning an error. All other slots retain ash's unavailable-command handlers.
Add new core device calls to the typed list and exercise the dispatch tests.
Moving beyond 1.1 also requires changing the instance request.

Vulkan prepares buffers, sampled images, descriptor sets and compatible
pipelines before target acquisition. Native allocations retain the physical
device core. Submitted blocks remain alive through their graphics fence,
including presentation failure. Physical allocation and sampler counts
decrease only after native destruction. Each buffer version owns its native storage. The
final-prepared-owner rule still permits at most 32 idle descriptor pools and
8192 sets, uniform buffers, sampled images and samplers of total retained capacity
each. Checkout resets a compatible pool before
publishing any new set handle; matching covers set, uniform, image and sampler
capacity, without retaining a pipeline or resource identity. Descriptor allocation
misses, terminal failure and shutdown release unused pools. Image format/usage, dimensions and attachment
limits are checked before native creation. Native preparation errors remain
fallible rather than invalid Vulkan calls.

Each Vulkan graphics slot has a persistent command buffer, fence and
acquire semaphore. Its current use owns all recorded draws, attachment
images, staging, capture and descriptor allocations. Four descriptor
sets per draw are allocated in one call per block, in painter order.
Planning deduplicates uploads by exact source revision. For appends,
mapped bytes are already written. Flushes and copy commands follow
admission of the entire batch. Publication
of physical initialization follows successful graphics submission,
even if presentation then fails. Public results still require success.

An unsubmitted recording has no fence to wait on. Discard its commands
before releasing provisional owners. Failure after acquiring an image
disables further use of that generation. A queue call with an uncertain
outcome keeps the slot occupied until completion or terminal shutdown.
A receipt references the generation it observed. Once that generation
has retired, an old receipt cannot wait on a new use of the fence.

Presentation wait semaphores belong to swapchain images.
Reacquisition orders their reuse because
a graphics fence alone does not prove presentation consumed its semaphore.
See the [Khronos synchronization guidance](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html).
This backend retains the conventional device-idle swapchain teardown used by
unextended Vulkan; it does not enable presentation-completion fences from
`VK_EXT_swapchain_maintenance1`.

Standalone initialization and transfers have independent completion
lifetimes. In a render operation, Vulkan and wgpu defer initialization
until the dependent graphics submission. The executor retains native
buffer, image and uniform owners until it observes completion. Explicit scoped buffer creation and
checked mapped writes return native allocation errors without mapped-helper panics.
A wgpu append destination starts with one staging buffer of matching
capacity. A cancelled plan keeps the unmapped source for immediate retry.
After submission the executor requests an asynchronous write mapping.
Only successful remapping and queue completion together return the
staging buffer for further appends. If remapping fails, or an application
abandons a cancelled prefix, the next exclusive reuse starts at zero
with fresh mapped staging. Appending never waits for a remap.

Every WGPU error scope is popped, including failures after capturing imported
ordinary-image initialization. Each candidate's scopes finish before its native
slot becomes Ready. A failed candidate leaves its own slot retryable and preserves
every successful sibling target variant. No global cache rollback exists. A scoped
validation error alone does not indicate device loss. Initialization and frame
submission share one scoped queue boundary that installs exact owners before
submit. A submit error may have consumed pending writes: it marks the compatible
core unavailable and retains uncertain owners until final idle/loss teardown.
Another facade cannot reuse that core's Ready slots to bypass failed initialization.
Vulkan installs its transfer owner before submission. Rewrites also retain the
published slot owner to prevent premature reuse. An uncertain
submit or wait makes that executor terminal. It retains commands, staging and
destinations until proven idle or device loss at teardown. A failure status
alone never permits reusing that executor.

Each GL/WebGL frame owns one private vertex array, including clear-only frames.
Draws share it until finish, abandonment or the next maintenance after a forgotten
frame. Initial allocation preserves the host's buffer bindings, including
the current VAO's element binding. Before polling
fences and releasing completed owners, each executor deletes its array while its draws
still own all referenced buffers. A timeout retains the work but
allows a new frame. Native tests can isolate separate executors on a shared test core.

GL prepares every pass in one ordered operation before the first user
upload, clear, copy or draw. The plan reserves command and binding arrays,
frame arrays, programs, samplers, texture storage and private uniform ranges.
An interior 20-byte uniform followed by nonzero neighboring data needs a
separate 32-byte store. Rejection for insufficient backing preserves the
input for retry. Repeated uses within the plan share one write. Up to 16
weak cache entries per source can find still-live private ranges across plans.
This lookup never caps the number of distinct bindings or pins idle storage.

GLES, WebGL, Vulkan and wgpu store prepared commands and their vertex, texture and
uniform bindings in flat arrays per occurrence. GL includes per-stage
metadata. wgpu creates each nonempty bind group for its exact resources
and shares only empty groups on the pipeline. The last owner releases the
prepared arrays along with their native resources.

Preparation reserves arrays for the actual submitted blocks and attachment
references. Each submitted operation retains its native owners until
completion, including an upload issued before a later draw failed.

Vulkan keeps the last upload position on each native buffer or image slot.
The position is a hint into the current list of its own type. Reuse requires
the same live source at that position. Cancellation, an unwind or different
draw order can leave a stale hint, which simply misses. There is no
device-wide upload index to retain high-water capacity across frames.

GL/WebGL likewise fences preparatory uploads even when no frame is acquired.
Frame abandonment never requires a later successful frame to retain that storage.

CPU admission/preparation rejection emits no native target commands. After native
execution starts, immediate APIs cannot promise rollback. Errors propagate;
native hosts suppress explicit failed-frame swaps. This in-process contract does
not sandbox native code, bound arbitrary shader execution time or isolate device
faults. Applications must plan for both host and native memory use.


## Immutable native preparation data and identity

Captured versions, admitted block roots/commands and shared uniform storage expose
only read access. Dropping public COM ownership or obtaining a unique Rc never
allows descriptors, shader artifacts, byte storage or command authority to change.
Encoder uploads select a writable slot. Earlier captures retain their exact
data. Editable input descriptors and owned compiler-import DTOs remain ordinary
authoring data before admission. Native pixel uploads also check the actual slice
against its extent before allocating or passing pointers to GL.

The common resource, command and recording types are parameterized by one concrete
`NativeResources` family. That Rust type selects native storage and a physical core.
Authored COM declarations use derived contract signatures and contain no native
handles. Each immutable version owns its native slot, and each pipeline version owns its target
variants. Prepared objects retain the native allocations used by each draw,
including uniform payloads.
The device assigns storage IDs and revisions to distinguish content across
in-place writes. The device borrows each handle's typed payload directly.
Small host-only regional-clear variants are driver state, with no application
resource identities.

Every source, imported image, prepared block and consumed output checks its actual
retained core against the selected driver. Peer windows share a core. A
separately opened driver has its own core even on the same GPU. Terminal
native loss invalidates previously Ready slots and rejects future native realization.

[Final native release](../architecture/RENDERER_RESOURCE_LIFETIME.md#final-native-release)
runs on the last owner's thread without a renderer deletion pass. Each
allocation owns the physical dependencies needed to release it. A drop
does not poll or wait for pending GPU work. Issued work retains its own
references through completion or terminal teardown.

On wgpu the executor alone owns the submission queue. Shutdown stops
submission and services outstanding work before releasing device state.
A late private owner can release its own physical dependencies after the
executor closes. It cannot submit commands or present.

GLES and WebGL verify the owning generation for each native deletion. Reestablish the owning context after provider callbacks before
issuing more native commands. Observe and delete all signalled syncs
before releasing their resources. A selection failure
latches loss for that generation. Stop dispatch and never delete those
objects on another context, including a restored canvas. At shutdown
native GLES finishes outstanding work while its owners remain alive.
WebGL leaves completion to the browser and never calls finish on close.

A batch installs all replacement images and its proof before dropping
any displaced owner. Failed work can reserve physical slots without
publishing new contents. Loss during deletion affects subsequent
operations. It cannot revoke a committed result or request replay.

Vulkan resources own their handles and memory directly. Only the execution
owner holds the queues. Queue work retains every allocation it uses.
Each deletion destroys the handle before releasing memory. Clients cannot
rely on a particular destructor order. A detached private allocation retains
its physical dependencies until final release.

A failed attempt to issue a Vulkan marker or standalone read keeps its
native dependencies. A proven later marker covering all commands on the
same queue permits their release. Earlier completions cannot do this.
A failed report stays failed even after its private storage is safe.

After the last possible issue, Vulkan shutdown holds all outstanding
owners through one device-wide wait. Device loss permits teardown without
validating any results. On any other inconclusive error shutdown yields
and retries. Persistent failure can block shutdown indefinitely. This
loop never runs during an ordinary frame, a close veto or an application
receipt wait. A late native release has no queue access and never repeats
the wait.

A persistent buffer version retains its native allocation. Reuse requires that
all logical captures and native prepared/submitted owners release it. Vulkan
allocations stay mapped until native destruction; writes flush noncoherent memory
before reuse. Their pointers never cross the public buffer ABI.
Metadata alone cannot retain the physical core.

WGPU presentation construction, resize and lost/outdated recovery use one checked
fallible target transaction. Extents are validated against the actual device before
surface configure/depth allocation. The candidate configuration and depth owner
are installed only after native scopes succeed. Before a destructive configuration
attempt the presentation state becomes NeedsConfiguration. Failure retains a retry
template, and even a frame requesting the previous size must reconfigure before
acquisition. Acquisition itself also scopes unexpected native errors. Presentation
has a separate scoped phase after successful recording/submission validation;
its native errors return through finish and require reconfiguration. Oversized
precheck failures preserve a complete existing assembly and return errors.

## Vulkan presentation failure boundary

Vulkan selects a complete swapchain generation before specializing window blocks.
The internal Rust frame accepts authenticated logical snapshots via `draw_block`.
It checks device and destination even for empty work. Offscreen recordings must
select the exact output. Rust applications replay through SDK/COM streams.
Only finish can draw or clear, and abandoning the frame releases its unissued
owners. The Vulkan driver checks the drawable and selected generation before
specialization, then checks the native attachment signature before acquiring. The open Rust frame also reobserves the surface at
finish because the caller can resize the window while holding the frame. The
synchronous COM path selects its extent after the last foreign callback and
uses that generation through native preparation and acquisition. Acquisition
and presentation handle subsequent WSI invalidation. An unfinished window
frame can drop before acquisition without consuming an image.

Destructive reconstruction marks presentation unavailable before waiting or
replacing resources. Complete success restores Ready or Acquired, whichever
phase initiated the rebuild. Failed destructive reconstruction disables later
native work. A zero extent defers runtime reconstruction and acquisition.
If a rebuild fails after image acquisition, `PresentationState::finish`
preserves the original error and leaves presentation unavailable. If the
frame is dropped while the image is still acquired, `VulkanFrame::drop`
also disables presentation to prevent reuse of its synchronization objects.

Out-of-date acquisition owns no frame token. After successful recovery
`RENDER_E_WINDOW_RETRY` allows the caller to record a fresh frame only
when no user work has been issued. Acquisition precedes execution of
the intermediate pass as well.
A subsequent retirement error takes precedence over that retry.
Out-of-date presentation occurs after submission and still queues the
semaphore wait. Even when reconstruction succeeds, the frame returns
`RENDER_E_BACKEND` because replay could repeat earlier GPU writes. Device loss, surface loss, generic upload
completion and offscreen submission retain their own failure states.
Presentation wait semaphores are owned per swapchain image. Replacement and
teardown use the device-idle convention for unextended Vulkan, which has no
native presentation fence. [Khronos Vulkan Guide](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html)

WGPU window construction preserves the non-sRGB output policy by choosing an
actually advertised surface format. A preferred sRGB format's non-sRGB partner
is used only if advertised; otherwise another advertised non-sRGB format is
selected. A surface with no compatible format rejects explicitly. Format-name
similarity alone grants no native capability; this policy changes no shader colors.

Owned operation errors use `IRenderOutcome` at the COM boundary. A report owns its
status and at most 4096 UTF-8 bytes for that call. Rust adapters read that same
immutable report and return `RenderError { status, message }`; transport failures
receive a local fallback while reported operation failures retain their original
code. Error text survives the report, renderer and later operations. No Rust
String layout is exposed in the ABI. Successful unit results may reuse an
immutable success report containing no device or target state.

Failure normalization bounds both UTF-8 length and retained `String` capacity to
4096 bytes. Oversized input allocations, including spare storage behind short or
empty text, are released after copying a complete scalar prefix. This bound
applies after normalization; input conversion and context/status formatting may
allocate first. Audio uses the same private text-storage policy while retaining
its own status normalization and lifecycle.

Creation reports own each successful result until the corresponding mutable
`take_*` call transfers it. A second take fails with `RENDER_E_STATE`.
[Host creation](RENDER_SURFACES.md#window-and-device-identity) and
`attach_window` transfer the application host once through `take_host`.
Borrow the device through that host and take its first window through
`take_initial_window`. Each additional window report transfers one peer
through `take_window`.
[Graphics-only attachment](RENDER_SURFACES.md#linked-host-attachment) via
`attach_graphics` or `attach_canvas` instead produces a device report with
`take_device`. Dropping a report releases its untaken owner. Failed reports
retain readable owned error data and expose no partial resource.

Window construction, ordinary image uploads, shader creation, window/image frame
submission, host image import/preparation and maintenance use this contract.
The generated methods end in `_result` and return the per-call report inside
`ComResult<_, NcStatus>`. Use `.into_result()?` to propagate transport failures.
The Rust convenience methods check both the transport and the report, retain
the operation name and return `Result<T, RenderError>`.
`IRenderDiagnostics` and the device-wide last-error slot have been removed.

Synchronous host calls release prepared references and service native
retirement before returning. Receipt-based calls retain the submitted
owners until completion. An operation failure other than
`RENDER_E_WINDOW_RETRY` takes precedence over cleanup. A retirement failure takes
precedence over a success or retry outcome. Image submissions publish a new completed image only
after both steps succeed; failure preserves the previous completed image.
Destructor-only cleanup attempts retirement without emitting a new error.

Explicit Vulkan frame finish observes submitted fences after releasing frame-local
references and returns the first retirement failure using the same precedence.
The immediate Rust frame and synchronous COM convenience paths both
report that observation. Ordered receipt APIs use the submitted fence. Dropping a frame before finish releases unissued work without acquiring an image.
