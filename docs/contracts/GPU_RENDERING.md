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

The application owns a single [exclusive window](RENDER_SURFACES.md#window-and-device-identity).
Its rendering methods lend one interface at a time. [Linked hosts](RENDER_SURFACES.md#linked-host-attachment)
can open a graphics-only device without input registration. No child
object or extent observer can recover the device. A backend-specific compiler
can still use the [typed shader program](SHADER_COMPILATION.md#typed-program-and-writer-bindings)
and CPU writer without opening a display.

The [device](../../crates/platform/src/gpu/endpoint/mod.rs) owns the selected
native driver, the sole public identity, the extent observer and the
[submission queue](../../crates/platform/src/gpu/endpoint/completion.rs). [RenderState](../../crates/platform/src/gpu/record.rs) keeps the
current frame, view, command storage and ordered submission scratch space.
[ResourceManager](../../crates/platform/src/gpu/resource.rs) holds typed tables
for buffers, pages, shaders,
samplers, pipelines, surfaces and recording handles. Device methods have
exclusive access to the renderer and its resources.

Borrow the host or encoder from the window, or use `query_mut` on a graphics-only device. The host
creates targets, maintains completed work and begins a frame.
The encoder lets drawing code create resources, record commands and seal blocks.
Lend one interface at a time. Borrowing the encoder gives a widget no access
to presentation. Reentering the device from its own callback would require
a second exclusive borrow. The device keeps both fields in place throughout
the call. Read a saved extent during a callback. Borrow the window again
only after returning the projection. After close, extent reads fail with
`NC_E_DROPPED`.

An exclusive geometry handle owns its [mesh](#geometry-ranges-and-instances).
Its device keeps a weak index keyed by canonical COM address. Only that
device may resolve the handle, even when another device shares its driver.
The device borrows the mesh for local work and rechecks ownership after
provider calls. A driver never looks up a mesh. A draw captures the actual
vertex and index versions, range and primitive.

Dropping the geometry unlinks the address, seals its private index page
and releases its resource count and metadata immediately. Shared buffers
and in-flight versions keep their own charges. The final release may select
a native context. During an operation, the device settles any resulting
abandonment and checks for context loss. An idle release has no return
status and leaves loss latched for subsequent device work. On shutdown,
the device synchronizes first, detaches the index and takes each surviving
payload once. An old shell cannot retain the drawable or contact the provider.

For other registered resources the device authenticates the canonical COM
address in the table for that interface. Each concrete COM object owns
one private handle. Shared clones keep that same object alive. A recorded binding
stores a weak reference to that generation. Its lookup briefly reads the
slot and checks the exact owner in the issuing table. A provider callback
can drop the owner. No lookup holds it alive across a callback.

Final release of a table handle invalidates the binding and sends its fixed
slot number to the device through that table's unbounded channel. Sending
can allocate message storage. The device unlinks a queued row before running
its cleanup. A reused COM address can already identify a new object in another
row. A vacant slot can be reused only after the previous release was consumed.
Neither form of reuse can revive an old binding.

Reclamation follows operations, with no fixed delay in frames. A release
can free quota within the same call, before a later admission or during
maintenance. An idle device can retain queued storage until its next such
operation or shutdown. A release message carries no payload and provides
no evidence that the GPU has finished using an allocation.

This rule covers completed images and sealed blocks. The device stores
the payload under a weak registration. Releasing a stream permits reclamation
of its blocks before another view is charged. Admitted work has independent
snapshot references through completion. Closing the device retires its
storage even when an application retains a block or image.

[Device destruction](../architecture/COMPONENTS.md#device-destruction)
destroys all device-owned resources. The device shuts down the driver,
revokes surviving geometry and drops all table payloads, including those
awaiting collection. Every table disconnects its receiver before dropping
its rows. Late handle destruction can safely ignore a disconnected sender.
A surviving image can report its original size and driver identity. No
surviving handle can recover execution authority. Backend completion and
independently retained physical allocations follow their own lifetimes.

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

The device, its extent and driver-bound child handles expose the
same opaque `IRenderDriverIdentity` for one compatible native driver instance.
Independent devices/contexts return distinct retained tokens. Tokens own no native
core or renderer authority and are process-local metadata, not persistent IDs.
Matching public metadata never substitutes for construction-proven registration
and same-device registration. Portable byte sources and compiler artifacts
remain independent of a driver.

Call `IRenderHost::maintain` before allocating frame geometry.
It observes completion and reclaims safe storage without acquiring, clearing or
presenting a target. This entry remains reachable when quota pressure would reject
lowering before the normal renderer call. Actual in-flight owners remain charged;
public release does not promise immediate refunds. Native transaction exits also
maintain completed work on success and failure, including preparation without a
target. This changes neither CPU-frame abort nor actual GPU-completion rules.
Frame teardown may already observe a signaled fence and release its receipts;
frame return does not guarantee a nonzero pending balance. Retention assertions
must precede that observation, while refund assertions follow completion and
maintenance.

Create resources directly through the device's exclusive `IRenderEncoder`.
Each creation returns an exclusive owner. `create_buffer`
returns `IGpuBuffer` for a linear byte range. `create_texture` returns
`IGpuTexture` for image data. Their corresponding `buffer_info` and
`texture_info` methods return the creation descriptors. Use `create_image`
on the device for an ordinary immutable `ITexture`.

`GpuBufferDesc { byte_len, usage, memory }` fixes the capacity (1 byte to
64 MiB), legal operations and data flow for the lifetime of the buffer.
Combine `GpuBufferUsage` bits to describe simultaneous roles. Empty and
unknown masks are invalid. The application never allocates a standalone
index buffer. Check [transform feedback](#transform-feedback) before
requesting `TRANSFORM_FEEDBACK`.

| `GpuMemory` | Allowed usage | At creation | Reserved versions |
|---|---|---|---|
| Device | Any nonempty combination of VERTEX, UNIFORM, COPY_SRC | Exactly `byte_len` bytes | One immutable |
| Device | COPY_DST or TRANSFORM_FEEDBACK plus any of the above | Zeroes | Three writable by ordered operations |
| Upload | Any nonempty combination of VERTEX, UNIFORM, COPY_SRC | Empty | Three append pages |
| Readback | COPY_DST alone | Zeroes | Three ordered destinations |

`GpuVertexStreamInfo` supplies the byte offset, byte stride and record
count for a geometry or instance binding. Stride must be positive and at
most `limits.max_stride`. Count must be positive. Check
`offset + stride * element_count <= initialized` with checked arithmetic,
including padding of the final record. Pipelines define attribute layout
and must agree with stream stride. Unbound slots use `GpuVertexStreamInfo::EMPTY`.

Resource handles select typed registrations on one device. Physical ownership,
usage and update mode determine which operations are available. Lending the
encoder entrusts the caller with the shared budget. Application-owned scene
objects can release their handles independently. Geometry retains its
vertex storage and sealed draws preserve the versions they captured.
An expired binding cannot be reused to record another draw.
If a storage or data provider drops the recording frame, the device discards
its pending commands before returning, including on provider failure.
Deleting native storage can select a context and invoke that provider
again. The device checks for abandonment after cleanup and observes
any loss caused by releasing the last captured allocation. Draws
recheck the frame and bindings after selection and preserve the first error.
An earlier rejection or selection error takes precedence. Otherwise context
loss returns `RENDER_E_BACKEND`, even if the same callback dropped the frame.
Expiry alone returns `NC_E_DROPPED` for work that requires that frame.
An independent resource operation can still succeed after refunding it.

Block transfer, shader, pipeline and image creation finish callback-capable
cleanup before publishing an owner. A failed block registration leaves the
committed view available for retry. Begin-view and command recording also
check health after reclaiming released command and batch storage. Cancellation,
expiration and frame abort take effect even if their cleanup reports loss.
They cannot reverse an earlier rejection or refund attempted work on a live
frame. Framebuffer size and target queries settle callbacks before returning.

Completion waits and polls preserve the queue result, including pending and
failed proofs. They release abandoned recording after the observation and
before returning. Loss while releasing a capture stays latched for subsequent
device work. It never changes an accepted receipt or causes another wait.

Static creation reserves count and byte quotas before any bulk read.
Preparing a handle claims a slot before constructing its public object.
Only commit makes the registration visible. The device reads the exact
source length into the candidate's storage and rechecks the length and
storage availability before registration. If a successful source read
releases an older handle, reselection can reclaim its slot without changing
the candidate's slot. A failed read skips reselection. If the read released
the old handle and a candidate was already prepared, two notifications
remain queued. One releases the old payload and the other returns the
cancelled reservation without publishing any resource.
A failed read, changed length,
driver error or registration failure releases the candidate and its charges.
Before registration, the native driver reserves the complete physical storage
for every linear slot, including geometry-owned index slots. A native failure
returns `RENDER_E_BACKEND`. No partial handle escapes. Creation drains released
allocations to refund their charges without waiting for outstanding draws.

### Linear pages and storage costs

An `IGpuBuffer` describes the allocation. Its registered `IGpuBufferPage`
selects one particular generation. Keep the page alive for repeated binds.
A page can outlive its buffer. Geometry and recorded draws keep their
own references. A driver may reuse a slot only after the last capture,
prepared block, submission and native access have retired. When every
slot is pinned, acquisition returns `RENDER_E_BUSY`. Release unused owners
and run host maintenance before retrying. Neither draws nor appends poll
for completion or allocate another slot.

Use `acquire_upload_page` to open an idle Upload generation. It begins
empty even if the previous generation was full. For Device and Readback
use `current_buffer_page` to capture the selected generation. Every handle
counts against `resources`. `page_info` distinguishes initialized bytes
from capacity. `check_buffer_page` verifies the parent and device.

The `live_bytes` budget includes each slot's capacity. The separate
`linear_backing_bytes` budget limits the sum of requested CPU and native
storage including padding and staging. This is a reservation model.
Driver-private allocation overhead and actual residency can differ.
Vulkan reserves a 16-byte rounded native allocation. GL rounds uniform
buffers to 16 bytes. wgpu rounds to four and budgets an additional
padded staging allocation even for immutable creation mappings.
Vertex fetch reads these versions directly. Geometry metadata covers its
mesh allocation, reference counters, shell fields, one index entry and
the authored range table. Unused hash capacity and allocator overhead
are outside this logical byte charge.

`GpuTextureUpdate` still controls image updates. Static textures require
exact initial data. Dynamic and Streamed textures permit optional exact
data and otherwise start at zero. Dynamic preserves untouched texels,
Streamed replaces contents, and Device receives ordered writes. These
policies apply only to textures.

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

The canonical bytes stay available through recording. GLES and WebGL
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
selection incurs no additional backing charge.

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

The canonical and native payloads must each fit the 64 MiB limit. Reserve
both sizes together for each expanded slot, including dynamic spares,
the three streamed slots and independently uploaded mip selections.
For example, a 2×1 RGB8 texture with two levels has three texels.
Its provider supplies nine bytes. Its backing reserves 21 bytes,
including the twelve-byte native upload. A streamed texture of that
shape reserves 63 bytes before the provider is called. Each reservation
survives through final native retirement.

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
Charge and read the complete bounded source once, recheck its length and
destination after callbacks, then copy only active pixels. A dynamic upload
preserves other pixels. A streamed upload zeroes them. Invalid pitches,
short data, failed selection and occupied slots leave the texture intact.

### Selecting a mip interval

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
its CPU bytes and charges the device for the selected levels of a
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

Append the data needed by several draws to the same page. Pass the
returned range unchanged when binding. For example, two 64-byte matrices
on one UNIFORM page need at least 320 bytes.

```rust
let mut page = encoder.acquire_upload_page(buffer.as_com_mut()).into_result()?;
for matrix in [&first_matrix_bytes, &second_matrix_bytes] {
    let range = encoder.append_buffer(
        page.as_com_mut(), NcCopyFromBufferOffset::new(0, matrix),
    ).into_result()?;
    encoder.bind_uniform_buffer(
        view.as_com_mut(), GpuShaderStage::Vertex, 0, page.as_com_ref(), range,
    ).into_result()?;
    encoder.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result()?;
}
encoder.seal_upload_page(page.as_com_mut()).into_result()?;
```

An append takes a nonempty slice at input offset zero. The device aligns
the start to 256 bytes for any UNIFORM use, otherwise four bytes. Gaps
are zero and part of the readable prefix. Failure leaves the cursor and
old draws unchanged. The page and its range identify the data together.
A range by itself cannot identify which page supplied it.

Recording a draw freezes the selected interval, leaving the tail available.
Sealing closes the whole page. Preparation seals referenced pages before
native reads, even when conversion produced separate physical vertices.
Append after seal returns `RENDER_E_STATE`. Aborting a recording does
not undo successful resource edits. A live page or a replayable block
can pin a slot indefinitely.

`read_page(page, range, output)` reads exactly one nonempty initialized
interval of an Upload or immutable Device page. Give the output offset
zero and the exact range length. GPU destinations require ordered reads.
See [gpu.ncidl](../../crates/platform-contracts/schemas/neocogi/renderer/gpu.ncidl).

`GpuFeature::BufferAppend` and the upload path describe backend support.
Native GLES3 maps idle linear ranges and checks unmap success. WebGL2
uses `bufferSubData`. Vulkan writes persistently mapped storage and flushes
noncoherent intervals.

Native wgpu submits one initialization copy during creation of an
immutable public buffer, a completed feedback buffer or a geometry's
immutable index allocation. Geometry without an index allocation and
aliases of a ready backing need no such copy. A temporary internal
draw input belongs to rendering. For a logical length L, the primary
and one-use mapped staging each occupy N bytes rounded up to four.
Zero the padding. Reserve L logical bytes and L + 2N physical bytes
before reading the source, along with registration and a private
completion record. The buffer can be used in order on the same queue
immediately. The staging allocation retires on confirmed completion.

The 64 private creation records are independent of submission reports.
Maintenance and subsequent creation under pressure reclaim them even
without a frame. Only when pending initializations alone can free
enough room may creation wait for an earlier eligible copy. The wait
can include earlier queue work. Each wait must retire a record. A
validation failure or an inconclusive wait cannot justify another
source read or release an uncertain allocation.

wgpu uses separate MAP_WRITE staging for reusable slots. A reusable slot stays
busy until the copy retires and staging remaps successfully. CPU append
success does not guarantee native preparation will succeed. No pointer
to mapped memory crosses the ABI.

Each native wgpu readback or occlusion staging buffer has one mapping
generation at a time. The executor starts its callback only after submission
and retains all outstanding generations independently of the receipt.
A callback can update only that generation's result. Dropping a receipt or
failing one query leaves the remaining callbacks observable. Successful
reads unmap after the CPU copy or on final release. A failed map discards
its staging allocation. The next use may allocate a replacement within
the existing reservation.

Native wgpu reserves the full padded size of every pending texture
upload against `linear_backing_bytes`. Canonical pixels and any format
conversion keep their own charges. Copy rows use whole format blocks and
256-byte alignment. The reservation includes the final row's padding.
A single transfer can use several staging buffers to respect the device
limit. They share one queue submission and one aggregate byte limit.
The provider rejects an impossible layout or budget before acquisition.

On wgpu's GL adapter compressed subimages need an exact byte count.
The provider also reserves tight CPU bytes for these regions. Only after
validation and owner registration does it enqueue the tight writes,
immediately followed by the dependent queue submission. This path
counts as issued from the first write.

Rendering, including synchronous image rendering, stages uploads during
preparation. All copies precede their consumers in the same submission.
An explicit texture preparation outside rendering submits any required
copy immediately. A ready alias needs no work. If preparation fails after
unmapping an upload page, maintenance completes its independent remap.
The next use retries the dirty revision. It can return `RENDER_E_BUSY`
while that page remains in use. Cancellation issues no queue commands.

## Ordered buffer transfers

The host queries `IRenderTransfer` and `IRenderCompletion` on the same
exclusive device. Check `GpuFeature::BufferCopy` first. The provider
reports `Emulated` for linear transfers. Its exact
staging data covers every supported writer, including earlier copies.
Destination preparation writes a preallocated idle version before issuing
an ordered fence. Byte ranges may be unaligned. A small patch can require
a full destination upload. Choose a positive `transfer_bytes` limit.
Transfers require an idle recorder and same-device operands. Copies take
a COPY_SRC page and a COPY_DST allocation. Readback pages additionally
allow `read_buffer_result` without COPY_SRC. No writable destination
permits direct CPU reads.

| Host method | Required byte ranges |
|---|---|
| `copy_buffer_result(src, dst, region)` | Distinct objects, positive length and both checked ends in bounds |
| `copy_within_buffer_result(buffer, region)` | One exclusive root and disjoint ranges, including adjacent ranges |
| `read_buffer_result(src, range)` | A positive bounded interval in the submitted page |
| `IRenderCompletion::readback(work, output)` | A completed read, with output offset relative to the result |

For example, issue a copy from bytes 4 through 6 into bytes 1 through 3,
then keep the submission until its final status is known.

```rust
let region = GpuBufferCopy { src_offset: 4, dst_offset: 1, byte_len: 3 };
let work = device.query_mut::<IRenderTransferAbi>()?
    .copy_buffer_result(src_page.as_com_ref(), dst.as_com_mut(), region)
    .into_result()?;
check_outcome(&work, "copy buffer")?;
let state = device.query_mut::<IRenderCompletionAbi>()?
    .poll(work.as_com_ref()).into_result()?;
```

The device pays for every retained version and readback under `live_bytes`.
It also pays for the requested interval under `transfer_bytes` until copy
completion or release of a retired readback. A device buffer reserves
three slots. Captured versions and native owners prevent reuse.
The driver drains retired storage before admission and checks the
destination again for installation. Each copy
retains the old revision and prepares a complete replacement with untouched
bytes preserved. Pinned slots return `RENDER_E_BUSY` when the ring is
full. A quota failure returns `NC_E_OUT_OF_RANGE`. A rejected issue
leaves the old version unchanged. A successful issue selects the
new revision. It can already be captured through `current_buffer_page`.
Wait for completion before binding it, reading it as a transfer source,
or preserving its bytes in a partial destination write. These operations
return `RENDER_E_BUSY` while pending. A failed wait permanently invalidates
that generation with `RENDER_E_BACKEND`. A later successful retirement
releases owners but cannot change this outcome. A full overwrite with an
independent source can recover the allocation without touching invalid
bytes. Prior page handles keep their original generation and outcome.

For wgpu, each Readback slot reserves a primary and separate write and
read staging buffers. Each is rounded to four bytes and charged upfront.
A read copies the primary to the slot's MAP_READ buffer, then waits for
both the queue and the mapping callback. Only the requested byte interval
goes into the receipt. The mapping is released before the next use of
that slot. A concurrent request can return `RENDER_E_BUSY`. The primary's
private copy-source permission never authorizes an application copy.
A failed or unobserved read mapping at proof destruction disables the
device before staging could be reused. Releasing a public receipt early
still leaves its private proof in the retirement queue.

Readback snapshots the exact submitted range. Dropping or modifying the
source after acceptance cannot change it. Reading a pending
result returns `RENDER_E_BUSY`. After completion the host can read the
same bytes repeatedly without issuing new work. A future writer that
modifies only native storage must either synchronize its exact bytes
through a native readback path or reject this transfer.

## Ordered texture transfers

The same host interfaces, usage checks and three-version limit
apply to textures. Providers report `Emulated` for
`GpuFeature::TextureCopy`. Read the per-format `copy_src`, `copy_dst`,
`readback` and `mip_generation` results and check `texture_support` for
the actual usage combination. Copy-only textures cannot be bound to a
shader. A `Device` texture created by `create_texture` must have `COPY_DST`, starts fully zeroed and
rejects provider bytes, maps and CPU uploads. CPU-authored textures can
include `COPY_SRC` alongside `SAMPLED` or use `COPY_SRC` alone.

| Method on `IRenderTransfer` | Operation |
|---|---|
| `copy_texture_result(src, dst, region)` | Copy equally sized boxes in the same format between distinct registrations |
| `copy_within_texture_result(texture, region)` | Use the old revision for both boxes. Require disjoint boxes on the same level or different mip levels |
| `copy_texture_to_buffer_result(src, region, dst, layout)` | Pack active rows, preserving all other bytes of the destination |
| `copy_buffer_to_texture_result(src, layout, dst, region)` | Unpack active rows after validating both strides, the last byte and any depth encodings |
| `read_texture_result(src, region, layout)` | Return the prefix and intermediate padding as zeroes. The result ends at the final active byte |
| `generate_mipmaps_result(texture, base_mip, last_mip)` | Filter from the base through the inclusive last level, preserving the base and any levels outside the interval |

Copies use `GpuTextureCopy { src, dst }` with a `GpuTextureRegion` for
each box. Buffer transfers and reads use the same `GpuImageLayout`
and block rules as a CPU upload. For example, a 6×6 mip of ETC2 RGB8
has two rows of two blocks. Selecting its rightmost two columns selects
one complete eight-byte block from each row. With `offset = 1`,
`row_bytes = 12` and `slice_bytes = 24`, the read result occupies
21 bytes. The two active intervals are `1..9` and `13..21`.
A copy to an existing buffer consumes 16 bytes of transfer quota and
preserves the other bytes. A readback reserves all 21 bytes until
the retired result is released.

Each write constructs a complete private destination from the previous
version and prepares it on the native driver. Canonical storage preserves
the exact packed bits, including compressed and combined depth/stencil
formats. Raw copies do no color conversion or swizzling.
Transfer admission charges the active bytes
changed, and the entire candidate consumes live storage including any
required upload conversion. A failed validation, allocation, preparation
or fence leaves the old contents and selected views intact.

### Copying an imported image

The renderer retains the imported revision. A shader
binding requires `SAMPLED`. A read or copy requires `COPY_SRC` and a
positive `transfer_bytes` limit. A destination must belong to the same
device and support the requested write.
The image always identifies the exact stored version, even if the host
renders to the attachment again or drops the surface.

For a single native image `read_texture_result` stages the requested
rectangle on the native queue. A [multi-plane snapshot](#render-into-a-color-mip-or-layer)
already has canonical bytes and follows the ordinary texture copy path. Poll or wait for its submission before asking for the bytes.
A copy to a texture or buffer needs the source pixels to prepare the
destination's canonical bytes. The renderer reads just that rectangle,
charges its tightly packed size against both transfer and storage
budgets and uses the ordinary private destination path. Both reads and
copies reserve additional live bytes for native staging. Vulkan packs
rows tightly. wgpu rounds each row up to 256 bytes. GL reads four
channels of one byte each for normalized formats or four bytes each
for integer formats. WebGL also needs a CPU copy of that pack buffer.
A failed wait keeps this charge until completion is proven. Native drivers
wait up to five seconds for the source. Browser calls only poll.

If the source is still pending the operation returns `RENDER_E_BUSY`
without changing the destination. Retry the call on a later event loop
turn. There is one pending rectangle per device. A matching source
registration and rectangle reuse that read. Another request for a
different imported rectangle can replace it once the read completes.
No destination handle survives the call. Dropping the import releases
an abandoned read's charges once the device observes completion.

### Generating mipmaps

Set `SAMPLED | COPY_DST` and `GpuTextureUpdate::Device`. Copy the desired
base level from a `COPY_SRC` resource and then generate at least one
lower-resolution level. Generation needs no export permission on this
texture. It reads the base internally and changes only the requested
levels. The host can submit the two operations consecutively on the same
queue. It must check both submission outcomes.

The staging path supports R8, RG8, RGB8 and RGBA8 unsigned normalized
color, both eight-bit sRGB formats and the four normalized packed
formats 565, 4444, 5551 and 10/10/10/2 where supported. It averages
each texel by its covered area or volume, in linear light, and encodes
the next level once. Alpha stays linear. A five-wide source reduced to
two texels contributes weights (2,2,1) and (1,2,2) over the respective
three source texels. Array layers and cube faces stay independent.
Volumes shrink in Z. Unsupported formats fail before allocating a slot.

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
    usage: GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_SRC,
    memory: GpuMemory::Device,
}).into_result()?;
```

`format` reports individual operations for a dimension and positive
sample count. Unsupported tuples have all operations disabled. A zero
sample count is invalid. The per-descriptor checks combine size, shape,
usage and update policy for a device allocation with the required initial
data. They check no live reservations. The report
describes the least direct requested operation. For example, a vertex
buffer that can also be copied reports `Emulated` while copies use
staging. Check `GpuFeature::BufferCopy` separately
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
`max_3d` for all three axes of a volume. Every image must also fit `max_texture_bytes`. Device quotas, the selected format and native allocation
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
can request four samples on supported devices. Linear buffers and textures each have a 64 MiB
ceiling.

A query returns `GpuSupport::Native` for direct execution, `Emulated` for
an exact alternative path or `Unsupported` for a known unavailable operation.
The generated ABI rejects an unknown tag with `NC_E_INVALID_TAG`. A valid
operation without an implementation has status `RENDER_E_UNSUPPORTED`
(−1008). Device capacity and live usage can still limit a supported operation. See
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
and layer. Omit `COPY_SRC`. Depth transfer support for CPU-authored
textures does not imply raw readback from a rendered depth image.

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

`texture_support` reports `Emulated` for a multi-level or non-D2
attachment. An exportable chain must fit both the canonical and the
physical texture size limits. For example, a 60 MiB RGB8 array that
would expand to 80 MiB exceeds the 64 MiB upload limit. A private
render target avoids that upload. The single-level D2 export retains
its native image. To
export the complete array above, also store both layers of mip zero.
`completed_attachment` returns `NC_E_NOT_FOUND` while any plane remains
undefined. Export outside a recording frame. The first export of a
multi-plane revision copies the planes into a canonical mip chain.
The device reserves one pending export and up to sixteen 4 MiB native
transfers. Finish one uncached export before starting another. A pending
read or another uncached request returns `RENDER_E_BUSY`. Retry the
original request after servicing completion, on a later event-loop turn
in a browser. A newer store or releasing the attachment handle cancels
the pending export. Device maintenance retires its in-flight copies. A repeated export shares the complete
revision while any copy is held. Importing it supports ordinary mip
views and authorized source transfers. All published snapshots remain
immutable after subsequent writes.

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
After closing the frame, submit the sealed stream. A clear-only pass
uses a zero block count and never calls the stream. Use a nonzero
invocation and the exact selected extent.

```rust
let pass = GpuPassInfo::color(info.size, 1, block_count, [0.1, 0.2, 0.3, 1.0]);
let mut targets = device.query_mut::<IRenderTargetsAbi>()?;
let work = targets.submit_result(target.as_com_ref(), pass, stream.as_com_ref())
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

The device retains at most three live native versions of each plane
and three distinct packed revisions of a multi-plane attachment.
Exports, imports and pending work may hold earlier versions. When all
slots are occupied, release unused snapshots and service completions
before retrying `RENDER_E_BUSY`. A rejected submission leaves the
previous contents unchanged. A successful receipt permits polling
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
A resizable image surface remains a standalone destination. A batch can
contain 1 through 256 operations. Blits and clear-only passes count.

```rust
let mut batch = device.create_batch().into_result()?;
let shadow_index = device.add_pass(
    batch.as_com_mut(), shadow_target.as_com_ref(), shadow, casters.as_com_ref(),
).into_result()?;
let camera_index = device.add_window_pass(
    batch.as_com_mut(), camera, scene.as_com_ref(), ComOption::None,
).into_result()?;
let work = device.submit_batch_result(batch.as_com_mut()).into_result()?;
```

During camera recording, bind the stored output of the shadow pass by
its ordinal and exact registered attachment. The camera stream can be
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

Each add reads the supplied stream once, passing the caller's nonzero
invocation unchanged. The device authenticates and retains the immutable
blocks during the receiver borrow. A failure preserves all earlier indices.
Dropping the builder cancels unsubmitted work. Submission consumes the
registered builder on success or rejection. Recreate it before retrying.

Draw and element limits cover the whole batch, including duplicate blocks,
clipped commands and feedback work. The existing stream block ceiling
also applies to their sum. The batch has at most 65,536 result operations.
One submission allows at most 4,096 visibility segments and 4,096 capture
writes, subject to the remaining device budgets. Batch records, replayed
commands, private attachment metadata and preparation arrays consume
`pending_bytes`. A builder also consumes a resource registration.
For each storage touched by a batch, the device pins one private handle
and charges one scratch row, its slot mapping and plane metadata. A blit
stages only its selected source and destination storage. Different color
locations can use distinct planes in the same row. The target keeps this
storage alive independently of the public attachment, whose release
still prevents requests that need that public handle.
When a list grows, both the original and replacement arrays must fit.
The device charges their actual capacities and the block references
before invoking the stream. Each occurrence reserves the replay cost
of its used commands and bindings. A failed add discards its candidate
and preserves earlier ordinals, storage and charges. Expired builders
free capacity before the next add or recording, including a builder
released inside a stream callback before replay admission. If releasing a
block selects a GL context and that callback releases another builder,
reclaim the builder before charging the next command or view.

An ordered pass moves its block list and the corresponding reservation
from the builder into preparation. Once the renderer has lowered the
last occurrence, the submission no longer owns the logical block or its
query ranges. Other owners can still replay it. The submission retains
its target references, replay cost and native resources until completion,
even if the application drops the receipt immediately. Query results
retain the data needed to read them independently of the recording.

After validating a standalone pass, the device retires completed native
work before charging the stream reference array. An explicit submission
does so before reserving its output and prepared pass arrays. This also
reclaims registrations released by retirement callbacks. The stream may
itself release a receipt, so refresh report ownership again before
admitting query results. None of these steps repeats a stream callback.

Synchronous window and image calls use the same per-occurrence cost.
For example, a stream returning one sealed block twice keeps one physical
block and reserves two uses. A pass holds that reservation until rejection
or retirement of its last native use. The device also charges the reference
array before asking the stream for blocks and charges its deferred copy
until lowering ends. A cleared inspection array can be reused at the same
capacity. Pending work can reclaim those idle bytes before any admission
without an extra application call. Collect signalled work before the
next synchronous inspection. If an immediate GL upload fails after
writing, its completion record keeps the original capacity and replay
cost even when no draw was reached.

A standalone pass checks every required color, depth and stencil load
against committed contents before asking the stream for any blocks.
An explicit list checks loads against the preceding stores in order.
A packed depth/stencil blit can supply a later depth sample from the
same storage and plane. It grants no stencil sampling capability.

Load and blit read the latest stored version at that point in program order.
Aliased targets share one private history per storage, mip and layer. Every
write reserves another physical image through completion, even if the
pass discards it. The previous committed head stays alive until publication.
More than three simultaneous versions of a plane within this request,
including that head, returns `NC_E_OUT_OF_RANGE`. Temporary pressure from
earlier owners returns `RENDER_E_BUSY`. Immediate success publishes all
changes together. A partial failure publishes none of these new heads.

A stale window at add returns `RENDER_E_WINDOW_RETRY` before any draw.
A stale window at submit rejects the whole list. Only a device size or
acquisition check can produce this retry. A stream returning the same
code yields `RENDER_E_STATE`. Vulkan records the ordered passes into
one command buffer with a generation-specific proof for one of two
graphics slots. An offscreen-only submission skips acquire and present.
A receipt call can return `RENDER_E_BUSY` before submission if both
slots are occupied. A synchronous call can wait for the oldest slot.
Only the synchronous image convenience waits for its own new graphics
submission before publishing the image.
wgpu submits staging copies and the encoded passes together and tracks
the returned queue index. GLES and WebGL replay in order and retain the
work through graphics completion. Once immediate rendering has begun,
a later error cannot undo visible effects.

One receipt covers every operation. Read `accepted()` even when `status()`
reports an error. A preflight rejection has no pollable entry. An
accepted failure keeps its first error and a registered failed completion.
The device retains unproven work until it obtains proof or shuts down.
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
let receipt = device.submit_window_result(pass, stream.as_com_ref(), ComOption::None)
    .into_result()?;
let status = receipt.status().into_result()?;
```

Check both acceptance and the immediate status before polling the receipt. The queue reserves
a receipt before issuing work. Holding all 64 receipts rejects another
frame with `RENDER_E_BUSY` before presentation. Completion covers GPU work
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
reads as 255 on an opaque RGB buffer. The same 64 MiB result budget
covers window capture and offscreen reads together.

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
configuration. The device charges the full color image to its private
blit budget. After preparing both passes, the device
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
let work = device.blit_window_result(src.as_com_ref(), region).into_result()?;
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
most 32,768. At most 4,096 rectangles may be needed after grouping
both axes. A request beyond these limits returns `RENDER_E_UNSUPPORTED`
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
attachment has no export rights. No texture registration
is involved. The same call accepts a convenience image surface. The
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
subsequent rendering, resize or public handle release. Pending and live
completed host pixel results together may use up to 64 MiB per device.
A single larger footprint returns `NC_E_OUT_OF_RANGE`. When earlier
receipts occupy the available capacity, release unused receipts and
service completions before retrying `RENDER_E_BUSY`.

The returned bytes use the selected texture format, including packed
components and sRGB encoding. GLES copies into a private pixel pack
buffer and checks the mapping after the sync signals. It reads four
8-bit components per normalized pixel or four 32-bit components per
integer pixel, then packs the requested channels into the host layout.
This staging allocation has a separate 64 MiB limit. Use smaller
rectangles for large images. GLES excludes `Rgb10A2Unorm` from render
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

Choose a nonzero `query_count` at device creation. Start and end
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
`maintain` to reclaim its retired charges before allocating more resources.

Only user draws contribute. Each visible draw command inside an occlusion
scope gets a separate native slot. The boolean result combines those slots
with OR, so driver clears and internal fullscreen draws cannot change it.
An empty scope returns zero. Vulkan resets the pool before the pass.
wgpu resolves one set and maps a separate staging copy. GLES polls query
availability after its fence. Delayed results keep the whole submission
pending, including any pixel readback.

The device limit bounds both operations per recorded block and live
submitted results across receipts. Recording reserves command metadata.
Each submitted occurrence reserves its own result count and storage.
The device retires completed receipts abandoned by callbacks before
checking these limits. It charges the host result, command index map
and known native storage separately, including both wgpu buffers.
Prepared commands retain their charges through GPU retirement even
if no receipt survives. The device allows up to 65,536 operations and 4,096 queried draw segments
per submission. The latter fits one wgpu query set. Passes also sum
the source draw and element costs of each occurrence against the device's
`frame_draws` and `frame_elements`. The aggregate draw and regional clear
count cannot exceed `MAX_RENDER_BLOCKS`. All checks precede acquisition
and attachment writes.

## Transform feedback

Query `GpuFeature::TransformFeedback` and choose a positive
`feedback_bytes` budget. Zero disables destination creation and capture
even if a feedback-capable pipeline compiles. GLES checks all three
limits at context creation. Vulkan requires `VK_EXT_transform_feedback`,
the enabled feature, a usable stream zero and sufficient buffer and
stride limits. Native wgpu reports `Unsupported` and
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
including empty captures. Reservations remain charged until both the
native work and retained results retire.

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
uses the ordinary linked pair. The frame pays for both invocations. This
keeps the full varying budget available to the raster pass and applies
blending, stencil and visibility testing exactly once. There are at most
4,096 capture segments per submission. Each segment writes a disjoint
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
    let page = device.query_mut::<IRenderEncoderAbi>()?
        .current_buffer_page(vertices.as_com_ref()).into_result()?;
    let stream = GpuVertexStream {
        page: page.as_com_ref(), offset: 0,
        stride: info.stride, element_count: info.element_count,
    };
    // Use the stream in a new geometry on this device.
}
```

The new registration contains just the written prefix. It uses Device
updates with VERTEX and COPY_SRC usage. A transfer still needs capacity.
Zero records still have a stride and return `NC_E_NOT_FOUND` for a buffer.
Before returning a buffer, the device reserves its full native capacity.
Three captured `vec4` positions reserve a 48-byte vertex store. The first
draw may upload those bytes into that store. Native reservation failure
returns `RENDER_E_BACKEND` without a handle. A failed registration refunds
its provisional charges. The completed stream remains available for retry
through its receipt.

Registration and store currently copy the completed bytes through charged
host memory. `store_feedback_result(work, index, slot, dst, dst_offset)`
requires positive transfer capacity and a same-device Device destination
with TRANSFORM_FEEDBACK usage. The offset must
be four-byte aligned and the entire prefix must fit. It preserves other
bytes, returns a separate submission and orders even an empty store.
Ordinary copies still require COPY_DST.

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
observed, then returns the same immutable outcome. The immediate status
never changes. The device rejects a foreign or rejected handle with
`RENDER_E_OWNER`. Up to 64 pending or retained receipts may occupy the
table. A full table rejects new fences with `RENDER_E_BUSY` before issue.
The backend records the first actual native fence attempt. A failure
before it returns an unaccepted receipt without a report or fallback
marker. The error code alone cannot identify this boundary. A pixel
read that may have issued retains its source and staging allowance
until completion or terminal teardown. A fallback fence only proves
retirement. It cannot turn a failed read into usable pixels. Private
import reads and export strips reserve their owners independently
before issue and never create a public completion report. A different
source version or rectangle cancels eligibility for the previous read
even while its fence is pending. Maintenance can then release its
allowance without requiring the client to drop the old source.
Dropping a receipt makes its result inaccessible. The device retains its
native proof while work is outstanding. Maintenance and further submissions
poll this table, and shutdown retires or safely abandons native work.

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
page borrows in a single call. Slot numbers range from 0 to 7 on every device.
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

Each stream starts at a **byte offset** in a page. Geometry retains that
page strongly. Several meshes may share it. Acquiring another page or
dropping the public owners leaves the mesh unchanged. Retarget an
occupied slot with `set_geometry_stream` using a new page and offset
with the original stride and count. This preserves the validated index
bounds. A change of stream shape requires new geometry. Layout belongs
to the pipeline. A failed validation leaves the previous stream installed.
After a successful swap the mesh borrow ends before releasing the old
stream. An abandoned frame is refunded independently. Context loss during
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
The original and widened index data and the range table
each have a 64 MiB limit. Geometry creation reserves all native index slots.

An appendable version holds its own open allocation. A mesh may append
complete sets after ending a view or taking a block. First preparation
that reads the block seals its captured pages, even if a later block fails
validation. Filling or rotating a private page or dropping the mesh also
seals the initialized prefix. The allocation moves into immutable storage
once, without copying. Further appends need an idle slot. For example,
two U16 triangles occupy 16 bytes after padding and start at elements 0
and 4. Both draws can replay that prefix after the mesh is released.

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

Declare every used layout once. Align the page offset and stride to four bytes
and each relative field offset to `min(4, field_bytes)`. The field must end
within its stride. Binding checks the end of the last complete record, including
padding, against initialized bytes. Invalid layouts fail before pipeline publication.
The renderer never repacks vertex data. Draws retain each original page revision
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
elements. The total physical list is capped at 64 MiB per storage version.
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
| `bind_instance_buffer(view, slot, page, stream)` | Keep the public page alive through the draw. Check the initialized interval and instance count. |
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

One attempt consumes one `frame_draws` unit before native context selection.
A valid range also consumes `count * max(instances, 1)` from `frame_elements`.
An invalid owner or ordinal supplies no trusted count. Cancellation never
refunds attempted work. Selection may abandon a frame or
expire a binding. After a successful callback, the device checks these
again before capture. Each command holds just the selected versions and
range. Replay never follows a public geometry handle or reads indices to
validate the draw.

One logical vertex buffer, each public page and each geometry count once toward `resources`.
Private indices require no extra resource. The eight stream entries, range
table and every private index slot count toward `live_bytes`. Captured
versions retain their charges through completion. The range table can be
released as soon as the device collects the geometry.

### Updating indices

`GpuIndexDesc { data, sets_per_page }` takes the full initial set.
Zero makes the set immutable. Positive K reserves three private pages
of K complete sets each. The initial set occupies the first position.
Append the entire edited set, including gaps, with its original width
and count. Invalid indices, an incorrect offset or a failed reservation
leave the previous selection intact. If the active page is full or sealed,
append can rotate to a free page. With no free page it returns `RENDER_E_BUSY`.
Only a successful replacement releases geometry's previous selection.
Each draw adds its physical set base exactly once and performs no index scan.

```rust
encoder.append_indices_u16(
    mesh.as_com_mut(), NcCopyFromBufferOffset::new(0, &[0, 2, 1]),
).into_result()?;
```

## Typed Rust buffers

Use `TypedGpuBuffer::<T>::create_initialized` for exact immutable records,
or `create_upload` for repeated appends. A `GpuElement` must satisfy the
[byte representation contract](../../crates/platform-contracts/src/render/buffer.rs).
The application owns any required shader padding. A single append of
several elements packs them densely. Separate appends can have alignment
gaps. Use the returned byte range even when stride does not divide 256.

```rust
let mut vertices = TypedGpuBuffer::<Vertex>::create_upload(
    encoder.as_com_mut(), TypedGpuBufferDesc::Vertex { element_count: 6 },
)?;
let mut upload = vertices.acquire(encoder.as_com_mut())?;
let range = upload.append(encoder.as_com_mut(), &triangle)?;
let stream = upload.view(range).vertex_stream(0, size_of::<Vertex>() as u32, 3)?;
let mesh = create_geometry(&mut encoder.as_com_mut(), GpuGeometryDesc {
    primitive: Default::default(),
    streams: &[Some(stream)],
    indices: None,
    ranges: &[GpuDrawRange { first: 0, count: 3 }],
})?;
upload.seal(encoder.as_com_mut())?;
```

`GpuBufferView::vertex_stream` checks the view-relative interval before
converting to page coordinates. `TypedGpuBuffer::read` verifies the parent
and the exact output length. Typed and raw appends share one cursor.
If a raw prefix leaves the next aligned page offset unsuitable for T,
a typed append rejects it without advancing that cursor.
The SDK passes sixteen separate optional page arguments to the current
NCIDL interface, preserving holes in the Rust stream slice.

## Uniform ranges and native preparation

Uniforms use persistent buffers with `UNIFORM` usage. A draw binds a checked nonempty
range through `encoder.bind_uniform_buffer(view, stage, slot, page, range)`.
Portable offsets are multiples of 256 bytes; the reflected block size must
match the selected range, which is at most 16 KiB. Draws retain the selected slot,
including its charge and native allocation, without copying fresh uniform bytes.
Rust `UniformBinding.data` holds `UniformData` by value. Its read-only range
shares the captured buffer version across draws until a new version is written.
Pending command bytes cover the draw and one record per vertex stream, sampled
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
immutable `IGpuTexture` on the same device. Check `texture_info` for the
actual export usage. Sampling requires `SAMPLED`. Copy and read operations
require `COPY_SRC`. An encoder borrow alone cannot import an image.
The imported resource exposes no conversion back to
`ITexture`, native key or renderer capability, and cannot be uploaded to.

At the Rust backend boundary, native images are opaque owned values. Every safe
`RendererBackend::create_texture(size, pixels)` validates the actual RGBA slice
before native work; absent data is initialized to zero. The checked extent is
width × height × 4 bytes within the shared image budget. No caller-generated image
key or explicit destruction call exists.

`create_render_texture(size)` returns an unpublished single-use output. The caller
moves it into `texture_frame`; successful `finish` returns `Some(image)` for that
output and `None` for a window. Failure or abandonment publishes no image. An
immutable image cannot be passed back as a draw target. The exact image and
framebuffer follow every actual native use, including a zero-block host clear
and uncertain submission. A retained completed image never changes on later
frames, resize, or surface release.

A public COM image identifies an entry in the device's typed table.
Closing the device invalidates that registration. Retaining the public
metadata cannot keep the closed device or its pixels alive. An import
authenticates the borrowed interface address without a foreign call and
captures the native pixels. An internal import or a directly owned Rust
image can retain physical storage independently of the public name.
Each import's reservation follows that import through its last native use.

Synchronous image rendering reserves the COM wrapper and table space
before native preparation. The new record stays private until execution
and mandatory cleanup succeed. A failed attempt preserves the previously
completed image, including its identity and contents.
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

S-expression input is limited to one MiB. The selected artifact plus entry name is
limited to four MiB per shader and the remaining live bytes on the device.
Each writer directly consumes the typed program. During COM import the
provider and receiving copy each pay for their actual live code payload.
Shaders retain both
copies and the decoded program for specialization. Every dependent pipeline
shares those same reservations. The [shader import rules](SHADER_COMPILATION.md#typed-program-and-writer-bindings)
describe when each allocation is released. A successful compilation can still
exceed the device's remaining space during import. Reflection is independently
bounded to 16 vertex attribute locations, up to 64 logical varyings
and the shader profile's per-stage binding counts. Generated GLSL checks the output budget before growing its storage.
Exhausted quota returns `NC_E_OUT_OF_RANGE`. Failed bounded allocation
returns `NC_E_OUT_OF_MEMORY`. Compiler scratch has separate structural limits.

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
in one recorder share a single charge until the last use retires.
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
and texture charge stay shared. For an explicit integer level the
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
to a separate charged allocation. A 20-byte block followed by vertex positions
at offset 20 binds a zero-tailed 32-byte copy at offset zero. Each slot caches
up to 16 such copies by content revision, offset and logical length. A write
invalidates the slot's copies. Prepared draws retain their own references
until retirement. Signed native-size overflow
rejects before allocation. Each uniform input must match its reflected byte
length. Vertex streams have explicit byte offsets, stride,
step mode and formats. WebGL uses separate native targets for vertex data and private indices.

Native GLES3 refreshes idle linear allocations with `glMapBufferRange` for
writing, invalidating only the replaced interval. The backend initializes
any exposed uniform padding and checks both GL errors and the boolean from
`glUnmapBuffer`. A failed refresh requires a complete rewrite before reuse.
WebGL2 uses `bufferSubData` on the already classified buffer. Both refresh
paths restore the caller's copy-write binding and preserve the current VAO.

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

A frame accumulates attempted work per device across widgets and sequential
views. Cancelling a view or resetting its stack leaves these charges in place.
Aborting releases pending command storage. Ending the frame preserves
transferred immutable blocks. Invocation-bound painter and view objects
cannot regain authority through a later widget's valid public token.

At setup choose a [device budget](RENDER_SURFACES.md#set-one-budget-for-a-device).
Create a surface for each destination. The surface supplied to
`create_pipeline` determines a detached output layout, while the surface
passed to `begin_view` identifies the actual recording target.
Pipeline state selects attachment writes, comparisons and masks. A
convenience window pass clears the whole depth attachment to one. An
explicit pass chooses its own load operations. All subsequent views share
that depth until a clear or draw changes it. Convenience images are color-only.

A view records no implicit clear. To reset a 3D region, immediately call
`clear_depth(view.as_com_mut(), 1.0)`. This consumes one draw and three
elements. A UI overlay can preserve scene depth by omitting that command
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
before propagating any failure. Dropping a view alone
frees a live-view slot. The frame still knows whether the view was unfinished,
committed, cancelled or rejected. An expired view that a caller retains still
counts against the device's live-view limit.

An unfinished or untaken committed view prevents `end_frame`. Use
`expire_view(frame)` to discard it explicitly. The first command error
rejects the view and releases its pending commands. Cancellation cannot erase
that error. A rejected frame requires abort or drop. Attempted work counts
across all views of that frame, including cancellations.

The device reuses its view stack and temporary binding tables across views.
Each begin applies the current root and account limits, including when an
internal blit used a larger stack in the meantime. Ending or abandoning a
recording releases temporary bindings. An explicit `reset(view)` only restores
the root mapping and clip and keeps bindings, work and charges intact.
Immutable blocks own captured resources independently. Applications need
no additional reservation, handle recycling or cleanup protocol.

Each block stores its vertex streams, sampled pairs and uniform ranges in
three contiguous arrays. A draw names only its own ranges, including private
shader inputs. A clear contributes no bindings. Empty draws still validate
bindings and admission. They leave no producer or resource references behind.
In Rust, use `block.draw_at(command_index)` or `block.draws()` to borrow the
captured slices. The public per-command vectors and charge accessors are gone.
The generated COM protocol is unchanged.

A recording reserves one conservative base plus actual command and binding
capacity. During replacement both arrays must fit. Growth falls back to the
required length under pressure. Sealing removes optional spare space before
sharing the capacity charge with native commands and uploads. Each occurrence
of a block additionally counts its logical work including query operations,
excluding spare capacity. Dropping a native charge cannot release the last
logical query range and retaining the charge cannot pin its source page.

The root in `encoder.view_info(view)` gives the visible rectangle in widget-local
coordinates. Its initial viewport is `(0,0,width,height)` relative to that root.
The runtime derives both from committed content geometry and clipping; caller
tokens or supplied painter rectangles cannot redefine them. Sealed blocks have
exclusive owners through synchronous GFX submission. `IRenderStream::view`
returns a block borrowed from the stream. Preparation can keep authenticated
native snapshots after that borrow ends.

A UI compositor owns its shader, packed vertex layout and geometry expansion. It records
UI triangles and ordinary immutable images through the same generic command
vocabulary as callers. Shared triangle-aligned vertex buffers span UI operations;
drawing contributions seal the preceding UI block and retain their original painter
positions. A UI overlay that skips depth clears, tests and writes preserves
the depth from earlier draws. Image surfaces accept only blocks bound to
that exact target. The device authenticates each block through its typed
table and checks ownership, bounds and cumulative cost. It resolves
[linked shaders](SHADER_COMPILATION.md#linked-raster-stages) using immutable
snapshots. A callback may release original scene handles without revoking
captured commands. The last drawable check still applies. Vulkan checks
the actual swapchain size during native preparation. Scratch storage
releases every snapshot on return or unwind and retains vector capacity.

Normalized graphics positions use positive Y upward and depth in `[0,1]`.
Sampled texture row zero and fragment-position Y use the top-left convention.
The GL executor privately normalizes direct presentation versus offscreen image
storage, including fragment coordinates and front-face winding. It restores
complete pipeline/binding state per draw. The renderer keeps the physical
context alive while it releases native allocations. Deleting a native GL
object requires selecting its own context. Selection failure or observed
WebGL loss tears down that physical owner terminally; restoration requires a new
core and identity. The physical owner observes the actual canvas's loss event
even when loss and restoration happen between Platform calls. A failed owner
cannot resize the restored canvas. The page controls whether the browser
restores the canvas. Immediate health and native error
checks also detect loss and preserve the first reported terminal cause. Supported
operations reselect their context after late cleanup on another context.
A bare GL dispatch table is not a lifetime guard.

WGPU prepares explicit layouts, pipelines and immutable bindings before acquiring
the target. Regional replacement uses private scissored clear pipelines, and
ordered views preserve shared depth through load/store passes. Submission retains
native allocations and device-free byte/capacity receipts until the queue's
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

Vulkan prepares explicit buffers, sampled images, descriptor sets and compatible
pipelines before target acquisition. Native allocations retain only the physical
device core and opaque shared accounting. Submitted blocks remain owned through their
graphics fence, including presentation failure. Memory and sampler counts are
checked device-wide, including host images and UI allocations, and are refunded
only after native destruction. Buffer allocations belong to persistent resource slots,
not a global idle allocation pool. Final retirement destroys that storage. The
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
Planning deduplicates uploads by exact source revision. Mapped writes
and copy commands follow admission of the entire batch. Publication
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
published slot owner, preventing compatible executors from refreshing its same
staging or image before uncertain use has retired. An uncertain submit or wait
result makes that executor terminal and retains commands, staging, destination and
accounting until proven idle or device loss at teardown. A failure status alone
never permits releasing potentially queued storage or reusing that executor.

Each GL/WebGL frame owns one private vertex array, including clear-only frames.
Draws share it until finish, abandonment or the next maintenance after a forgotten
frame. Initial allocation preserves the host's buffer bindings, including
the current VAO's element binding. Before polling
fences and releasing completed owners, each executor deletes its array while its draws
still own all referenced buffers. A timeout retains the work and charges but
allows a new frame. Native tests can isolate separate executors on a shared test core.

GL prepares every pass in one ordered operation before the first user
upload, clear, copy or draw. The plan reserves command and binding arrays,
frame arrays, programs, samplers, texture storage and private uniform ranges.
An interior 20-byte uniform followed by nonzero neighboring data needs a
separate 32-byte store. Rejection for insufficient backing preserves dirty
bytes for retry. Repeated uses within the plan share one write. Up to 16
weak cache entries per source can find still-live private ranges across plans.
This lookup never caps the number of distinct bindings or pins idle storage.

GLES, WebGL, Vulkan and wgpu store prepared commands and their vertex, texture and
uniform bindings in flat arrays per occurrence. GL includes per-stage
metadata. wgpu creates each nonempty bind group for its exact resources
and shares only empty groups on the pipeline. All owners release before
these arrays become idle. The public account can cache two complete sets
of empty columns. Each position in the ordered batch can reuse either
set when its shape matches exactly. A third live use allocates normally.
The final public block uses the inline slot. Private blits do not consume
a public position. The index for additional positions and all
idle payloads share the pending limit. Pressure can evict that index even
while a frame is in flight. Returning columns never reallocates the index
or retains a resource. A cache miss costs the same as a cold allocation.

The arrays of prepared blocks themselves also consume pending bytes.
During lowering both the source and destination arrays must fit. When
GLES, WebGL or wgpu combines passes, its arrays of submitted blocks and
attachment references must also fit before the first upload or draw.
Those arrays stay charged while their native uses are outstanding.
Direct Rust frames replaying blocks use the recording device's account.
A direct clear with no device or block needs only fixed target storage.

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
faults. Logical byte limits are not a complete driver VRAM/RSS guarantee.


## Immutable native preparation data and identity

Captured versions, admitted block roots/commands and shared uniform storage expose
only read access. Dropping public COM ownership or obtaining a unique Rc never
allows descriptors, shader artifacts, byte storage or command authority to change.
Encoder uploads select a writable slot. Earlier captures retain their exact
data and charges. Editable input descriptors and owned compiler-import DTOs remain ordinary
authoring data before admission. Native pixel uploads also check the actual slice
against its extent before allocating or passing pointers to GL.

The common resource, command and recording types are parameterized by one concrete
`NativeResources` family. That Rust type selects native storage and a physical core.
Authored COM declarations use derived contract signatures and contain no native
handles. Each immutable version owns its native slot, and each pipeline version owns its target
variants. Prepared objects retain native allocations and opaque accounting receipts,
never the parent version or an application handle. Uniform payloads use the same mechanism.
The device assigns storage IDs and revisions to distinguish content across
in-place writes. Only its resource manager resolves logical registrations. Small host-only regional-clear variants are
driver state, with no application resource identities.

Every source, imported image, prepared block and consumed output checks its actual
retained core against the selected driver. The device creates its own driver and
issues its own token once. A matching backend type or metadata token alone
cannot establish compatibility. Terminal
native loss invalidates previously Ready slots and rejects future native realization.

On wgpu the executor alone owns the queue. A resource retains its native
handles, backing charges and physical device lifetime. The final owner
drops those handles directly. Shutdown stops submission and services
outstanding work before releasing device state. A later resource drop
cannot submit commands or present.

GLES and WebGL allocations also release directly. A last release may
call the context provider. Select the owning context after any callback
or release before issuing more native commands. Observe and delete all
signalled syncs before releasing their resources. A selection failure
latches loss for that generation. Stop dispatch and never delete those
objects on another context, including a restored canvas. At shutdown
native GLES finishes outstanding work while its owners remain alive.
WebGL leaves completion to the browser and never calls finish on close.

A batch installs all replacement images and its proof before dropping
any displaced owner. Failed work can reserve physical slots without
publishing new contents. Loss during final release affects subsequent
operations. It cannot revoke a committed result or request replay.

Vulkan resources own their handles, memory and charges directly. Only
the execution owner holds the queues. Queue work retains every allocation
it uses. The last owner destroys each handle before releasing memory and
refunding its reservation. The device drains logical releases in FIFO
order within each table, including further releases during destruction.
It revisits earlier tables when needed before quota admission. Clients
cannot rely on a particular destructor order. Native destruction remains
with the actual owners of each allocation.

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

Persistent buffer slots retain their native
allocation while the public buffer is alive. A slot becomes writable only after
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
[Full window creation](RENDER_SURFACES.md#window-and-device-identity) and
`attach_window` transfer the window once through `take_window`. Its device
is borrowed through the window for the lifetime of each projection.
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
