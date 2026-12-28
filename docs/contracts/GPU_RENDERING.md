# Generic graphics resource and recording contracts

The renderer ABI describes buffers, geometry, sampled textures, samplers, shaders,
graphics pipelines and bounded draw commands. Semantic meshes, cameras and
materials belong to callers. GPU payloads use explicit bytes, vertex formats and
uniform layouts; Rust or generated ncidl record layout never defines GPU layout.
Rust callers can publish initialized bytes with `source::Bytes` and typed pipeline
arrays with `source::PipelineDesc`; these helpers define no semantic geometry.
[Triangle](../../examples/native/triangle.rs) records a shader-generated triangle
without a vertex stream. It uses the same group, pipeline and frame operations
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
for groups, buffers, mappings, shared vertex storage, geometry, shaders,
samplers, pipelines, surfaces and recording handles. Device methods have
exclusive access to the renderer and its resources.

Borrow the host or encoder from the window, or use `query_mut` on a graphics-only device. The host
creates targets and groups, maintains completed work and begins a frame.
The encoder lets drawing code use a group, record commands and seal blocks.
Lend one interface at a time. Borrowing the encoder gives a widget no access
to presentation. Reentering the device from its own callback would require
a second exclusive borrow. The device keeps both fields in place throughout
the call. Read a saved extent during a callback. Borrow the window again
only after returning the projection. After close, extent reads fail with
`NC_E_DROPPED`.

An exclusive GPU handle keeps its registration alive. The device checks its
canonical address and a weak lifetime marker against its own table. Each
recorded binding includes that marker, so a later allocation at the same
address cannot revive a stale binding. Dropping a handle invalidates it
immediately. The device collects dead entries before allocating replacements
and during maintenance. No handle stores a reference back to the device.

This rule covers completed images and sealed blocks. The device stores
the payload under a weak registration. Releasing a stream permits reclamation
of its blocks before another view is charged. Admitted work has independent
snapshot references through completion. Closing the device retires its
storage even when an application retains a block or image. An expired
image still reports its original size and driver identity.

Pipeline, instance, uniform and texture bindings weakly observe public resources. Each draw checks current liveness and
captures exact slot contents, complete bindings, persistent uniform ranges
and bounded view/clip state. Owner expiry prevents later capture, while already
recorded work retains its backing through GPU completion. Pipelines retain shader
artifacts independently of public shader owners. Weak expiry is not a callback
or proof of GPU completion. Retirement releases only storage whose actual owners
and completion requirements are satisfied.

Static buffer creation requires an exact `&IGpuDataSource`. Dynamic and
streamed creation accept an optional source of the same exact length. Ordinary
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
and same-device/domain admission. Portable byte sources and compiler artifacts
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

Pass the group's `IRenderResources` first to both creation methods on
`IRenderEncoder`. Each method returns an exclusive owner. `create_buffer`
returns `IGpuBuffer` for a linear byte range. `create_texture` returns
`IGpuTexture` for image data. Their corresponding `buffer_info` and
`texture_info` methods return the creation descriptors. Use `create_image`
on the device for an ordinary immutable `ITexture`.

`GpuBufferDesc { byte_len, usage, update }` permits several simultaneous
uses, such as `GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM`. The driver
allocates one storage version with both native binding flags. Empty and
unknown masks are invalid. A copy destination or transform feedback
destination requires `Device` updates. Providers support both buffer
and texture copy destinations. Check [transform feedback](#transform-feedback)
before requesting a `TRANSFORM_FEEDBACK` destination. Index data belongs to geometry.

The linear capacity must be positive and at most 64 MiB. At geometry
creation and instance binding, `GpuVertexStreamInfo` supplies a byte offset,
byte stride and record count. Require a positive stride no larger than
`limits.max_stride`, a positive record count and a checked
`offset + stride * element_count <= byte_len`. Include the final record's
padding. Each binding can describe a different region and record size.
The pipeline supplies attribute layout and must agree with that stream's
stride. Unbound slots use `GpuVertexStreamInfo::EMPTY`.

Static resources require exact initial contents. Dynamic and streamed
resources accept an optional exact source and otherwise start at zero.

The group controller holds the only strong reference to its open state.
Closing or dropping it revokes admission even when clients retain resources.
Each operation checks the group and physical owner before selecting storage
and the group again when selection succeeds. A provider failure keeps its
own status. A successful selection that closes the group returns
`NC_E_DROPPED` before writing data, filling caller output or registering a
new owner. When storage selection or a static buffer source callback drops
the recording frame, the resource operation releases its pending commands
before returning, including on failure. A draw also checks that the recording
frame survived selection and preserves the first draw error.

Static creation reserves count and byte quotas before any bulk read. It
reads the exact length into the candidate's storage and checks the length,
storage and group again before registration. A failed read, changed length,
revocation or registration failure releases the candidate and its charges.
Before registration, the native driver reserves the complete physical storage
for every linear slot, including geometry-owned index slots. A native failure
returns `RENDER_E_BACKEND`. No partial handle escapes. Creation drains released
allocations to refund their charges without waiting for outstanding draws.

`GpuBufferUpdate` controls who writes a resource and how updates preserve data.
Buffer capacity is immutable. Creating a CPU-writable linear buffer reserves its
entire fixed capacity against the group's live byte limit before reading any
provider input. A limit violation returns `NC_E_OUT_OF_RANGE`.

| Linear buffer policy | Logical bytes charged at creation for length N | Update behavior |
| --- | --- | --- |
| Static | N | One read-only version |
| Dynamic | 4N | One editable CPU shadow and three fixed capture slots |
| Streamed | 3N | Three replacement slots, with omitted bytes initialized to zero |

Dynamic uploads and map commits patch the shadow. CPU reads and subsequent
maps see that revision immediately. Each capture slot tracks the union of
changes since its last use. A draw or ordered source transfer freezes the
latest bytes into one idle slot. Repeated consumers of that revision share
it. Multiple edits before capture use no extra slots. If all three older
versions remain in use, a new capture returns `RENDER_E_BUSY`. The latest
CPU edits remain available for retry. A draw failure follows the usual view
rejection rules. Complete or release older work and record a fresh view.

The slot count allows two queued frames and one writer. It imposes no
per-frame write limit. Each retained slot keeps its own byte charge after
the public owner expires. Device-authored copies follow the separate
transaction rules below. Dynamic textures retain the existing lazy spare
policy. Geometry owns its own validated index storage.

Every version has a device-local storage ID and a revision. Successful
nonempty writes advance the revision exactly once, even if the native
allocation is reused. An exhausted counter rejects the write before mutation.
Captured versions keep their exact bytes and charges. A slot's charge covers
its CPU data and native counterpart together. The table describes group
accounting, not total resident RAM and GPU memory.

Vulkan initializes its mapped allocations at creation. GLES, WebGL and wgpu
reserve storage immediately and upload all bytes before the first native
read. This leaves every reserved slot writable until it is actually used.
After initialization, each backend refreshes an idle slot in place. A Dynamic
linear slot accumulates one enclosing byte range until native preparation
succeeds, even if earlier recordings were abandoned. wgpu extends the range to
four-byte boundaries using adjacent bytes from the same snapshot and zeros
only past the logical end. Streamed replacements and validated index updates
refresh the complete slot. No upload or map commit scans the device's resource
tables to find space. Backend transfer scratch and temporary converted inputs
have separate lifetimes.

`encoder.upload_buffer(buffer, data)` copies linear bytes synchronously at
the slice argument's byte offset. `encoder.read_buffer(buffer, output)` fills
exactly the requested capacity at the output's byte offset. It reads the
current CPU-authored contents. Imported images expose no linear interface.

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
The group reserves the entire private image, and releasing one selection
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
        GpuBufferUpdate::Dynamic,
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
the group after callbacks, then copy only active pixels. A dynamic upload
preserves other pixels. A streamed upload zeroes them. Invalid pitches,
short data, revoked authority and occupied slots leave the texture intact.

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
its CPU bytes and charges the group for the selected levels of a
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
let sampler = encoder.create_sampler(resources.as_com_ref(), GpuSamplerDesc {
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

Rust byte-oriented calls use
`encoder.upload_buffer(buffer.as_com_mut(), NcCopyFromBufferOffset::new(byte_offset, &data))` and
`encoder.read_buffer(buffer.as_com_ref(), output.output(byte_offset, byte_count))` with a reusable
`NcOutputBuffer<u8>`. The offset selects resource bytes; it is independent of
indices in the supplied source/destination slice. The authoritative interface is
[gpu.ncidl](../../crates/platform-contracts/schemas/neocogi/renderer/gpu.ncidl).

All offset/length arithmetic is checked before mutation or output. Empty transfers
at capacity are valid; empty uploads are no-ops and do not need an idle slot.
Static buffers and groups without write permission reject uploads, including empty
ones. A nonempty streamed write or a new dynamic capture requires an
eligible slot without recorded, prepared or submitted owners. A write
to the dynamic shadow can proceed while all slots are in use.
Rust weak snapshot observers also exclude reuse
because they can upgrade to readers. Weak driver bindings alone allow slot
reuse. Busy returns immediately, leaves every published byte unchanged and keeps
recording/reads available. Host maintenance releases completed native owners before
a retry. These direct transfers complete synchronously.

GL/WebGL use SubData/TexSubImage; WGPU uses queue writes into the same native
storage. Vulkan refreshes persistent mapped buffers or copies reusable staging
into the same image. Native transfers remain fallible preparation work. CPU upload
success publishes the CPU contents; native preparation may subsequently fail.
No caller pointer, reference or output destination survives a transfer call.

## Transactional CPU mappings

A borrowed `IRenderEncoder` can map local buffers directly. Mapping never
requires access to a host queue or the device owner.
`GpuFeature::BufferMapping` reports `Emulated`.

```rust
let mut encoder = device.query_mut::<IRenderEncoderAbi>()?;
let info = GpuMapInfo {
    offset: 16,
    byte_len: 8,
    mode: GpuMapMode::Write,
    invalidate: GpuInvalidate::Preserve,
    explicit_flush: true,
    unsynchronized: true,
};
let mut map = encoder.begin_map(buffer.as_com_mut(), info).into_result()?;
encoder.write_map(map.as_com_mut(), NcCopyFromBufferOffset::new(2, &[4, 5, 6])).into_result()?;
encoder.flush_map(map.as_com_mut(), 2, 2).into_result()?;
encoder.end_map(map.as_com_mut()).into_result()?;
```

The example commits `4` and `5` at absolute offsets 18 and 19. Offset 20
keeps its old value for a dynamic buffer. Each flush snapshots its interval
at that instant. Later overlapping flushes win. All map calls use byte
offsets relative to the initial interval, whose length must be positive.

| Mode | Permitted access |
|---|---|
| `Read` | Read CPU-authored linear bytes, including static data |
| `Write` | Stage edits in isolated memory. May invalidate, explicitly flush or request unsynchronized staging |
| `ReadWrite` | Read the original bytes and observe staged edits. Requires synchronized preserving access and implicit commit |

Both writable modes require group write authority. Invalidation initializes
the selected range or the whole candidate to zero. A streamed write clears
omitted bytes on the first nonempty implicit edit or explicit flush. Scratch
is charged against live bytes for the interval, twice for explicit flush.
The device keeps up to 1,024 mapping registrations including expired handles
retained by the caller.

While mapped, direct access, new bindings and draws through existing bindings
or geometry return `RENDER_E_BUSY`. Previous captures remain immutable.
`end_map` publishes at most one revision and expires the map even if
admission fails. `cancel_map`, dropping either owner or closing the group
abandons pending edits. Maintenance and subsequent resource allocation
reclaim abandoned scratch. A second end or cancel returns `RENDER_E_EXPIRED`.
Foreign handles return `RENDER_E_OWNER`.

## Ordered buffer transfers

The host queries `IRenderTransfer` and `IRenderCompletion` on the same
exclusive device. Check `GpuFeature::BufferCopy` first. The provider
reports `Emulated` for linear transfers. Its exact
staging data covers every supported writer, including earlier copies.
Destination preparation uses a new native allocation and upload before
issuing an ordered queue fence. This path can copy unaligned bytes on
all three native drivers. It does a full destination upload even for
a small patch. It makes no claim of native GPU-to-GPU copy speed.

Set `allow_transfers` and a positive `transfer_bytes` limit when
creating the group. Use `write_resources` for destinations. All transfers
require an idle recorder. A dropped group, foreign device, active mapping
or cross-group copy rejects the operation. Copy sources need `COPY_SRC`.
Use `COPY_DST` and `GpuBufferUpdate::Device` for destinations. Device
buffers start at zero, take no initial source and deny all direct CPU
reads, uploads and mappings. They can also supply vertex and uniform
data when their usage includes those bits.

| Host method | Required byte ranges |
|---|---|
| `copy_buffer_result(src, dst, region)` | Distinct objects, positive length and both checked ends in bounds |
| `copy_within_buffer_result(buffer, region)` | One exclusive root and disjoint ranges, including adjacent ranges |
| `read_buffer_result(src, offset, byte_len)` | A positive bounded interval in the submitted revision |
| `IRenderCompletion::readback(work, output)` | A completed read, with output offset relative to the result |

For example, issue a copy from bytes 4 through 6 into bytes 1 through 3,
then keep the submission until its final status is known.

```rust
let region = GpuBufferCopy { src_offset: 4, dst_offset: 1, byte_len: 3 };
let work = device.query_mut::<IRenderTransferAbi>()?
    .copy_buffer_result(src.as_com_ref(), dst.as_com_mut(), region)
    .into_result()?;
check_outcome(&work, "copy buffer")?;
let state = device.query_mut::<IRenderCompletionAbi>()?
    .poll(work.as_com_ref()).into_result()?;
```

The group pays for every retained version and readback under `live_bytes`.
It also pays for the requested interval under `transfer_bytes` until copy
completion or release of a retired readback. A device buffer reserves
three slots. Two weak references to byte receipts track older allocations
without keeping them alive. The driver drains retired storage before
admission and rechecks the group after the last native callback. Each copy
retains the old revision and prepares a complete replacement with untouched
bytes preserved. Pinned slots return `RENDER_E_BUSY` when the ring is
full. A quota failure returns `NC_E_OUT_OF_RANGE`. A rejected issue
leaves the old version unchanged. The new revision becomes visible to
later ordered commands when the submission succeeds.

Readback snapshots the exact submitted range. Releasing the group or
changing the source after acceptance cannot change it. Reading a pending
result returns `RENDER_E_BUSY`. After completion the host can read the
same bytes repeatedly without issuing new work. A future writer that
modifies only native storage must either synchronize its exact bytes
through a native readback path or reject this transfer.

## Ordered texture transfers

The same host interfaces, group permissions and three-version limit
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
binding requires `SAMPLED`. A read or copy requires `COPY_SRC`, the
group's `allow_transfers` permission and a positive `transfer_bytes`
limit. A destination must belong to that same group and allow writes.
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
No destination handle or write permission survives the call. Dropping
the import or closing its group releases an abandoned read's charges
once the device observes completion.

### Generating mipmaps

Set `SAMPLED | COPY_DST` and `GpuBufferUpdate::Device`. Copy the desired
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
    Size {width:64,height:32}, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic,
);
let format = caps.format(desc.format, desc.dimension, 1).into_result()?;
let texture = caps.texture_support(desc, 1).into_result()?;
let buffer = caps.buffer_support(GpuBufferDesc {
    byte_len: 4096,
    usage: GpuBufferUsage::VERTEX | GpuBufferUsage::COPY_SRC,
    update: GpuBufferUpdate::Static,
}).into_result()?;
```

`format` reports individual operations for a dimension and positive
sample count. Unsupported tuples have all operations disabled. A zero
sample count is invalid. The per-descriptor checks combine size, shape,
usage and update policy for a group allocation with the required initial
data. They check neither current quota nor live permissions. The report
describes the least direct requested operation. For example, a vertex
buffer that can also be copied reports `Emulated` while copies use
staging. Check `GpuFeature::BufferCopy` separately
before submitting device copies. Texture copy flags require
`GpuFeature::TextureCopy` and the corresponding per-format operations.
A render-attachment flag on a group allocation is invalid.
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
`max_3d` for all three axes of a volume. Every image must also fit `max_texture_bytes`. Group quotas, the selected format and native allocation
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

Current layouts allow 16 attributes, up to 16 streams and a highest
element index of 0x00ff_ffff. The maximum logical stride is 2048 bytes.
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
(−1008). A group can deny even a supported operation. See
[renderer qualification](RENDERER_QUALIFICATION.md) for the tested scope.

## Explicit offscreen targets

Query `IRenderTargets` on the same exclusive device. A host attachment identifies renderable
storage. A target selects which slots and subresources a pass writes.
Two targets may share storage. Blocks still belong to the exact surface
selected when the host created their group.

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
entry without color outputs and a group with `color_slots` set to zero.
Enable depth writes on the pipeline and grant `write_depth` to the
group. A comparison other than `Always` also requires `read_depth`.
Clear values must be finite and within [0,1]. `DontCare` initializes
depth to one. A pass must specify depth operations exactly when a
depth attachment is selected.

To reuse the result, select the same depth storage alongside a color
attachment of equal size and use `GpuLoad::Load` on depth. The new
target requires its own groups and blocks. Alternatively, export the
stored depth with `completed_attachment` and import the immutable
snapshot into a group with `import_images` and `read_depth`. Both an
explicit color-only target and `RenderSurfaceDesc::Image` can sample this
snapshot as `texture_depth` or `texture_shadow`. These
[permissions](RENDER_SURFACES.md#choose-permissions-independently) do not
supply a local depth attachment. A subsequent discard prevents
another load or export and leaves existing snapshots readable.

### Stencil and packed depth

`GpuAttachmentPoint::Stencil` accepts `Stencil8`. This is a render-only
eight-bit plane with a private packed backing allocation. The device
reserves space for up to eight bytes per pixel. Use only
`GpuTextureUsage::RENDER_ATTACHMENT`. The hidden depth component is
inaccessible to groups, host loads and image exports.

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
layer. The selected extent determines the pass and group dimensions.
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
its index in the shader, target, group permissions and pass, regardless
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

Use `color_slots = 0b0101` with `write_color` on the group and
`blend.color_outputs = 0b0101` on the pipeline for this fragment entry.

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

Release the targets borrow before creating a group or recording views.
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

### Submit a window pass

The device accepts a single frame through `submit_window_result`.
Use finite linear RGBA values for `GpuLoad::Clear`. The renderer passes
these through to the attachment without an intermediate byte conversion.
The driver handles clamping and encoding according to the actual format.
The Vulkan and wgpu drivers choose a format the contract can
represent. An unknown GLES default framebuffer format prevents explicit
submission. The host chooses a finite normalized depth clear. All groups share the
resulting depth until another authorized clear or draw changes it.
The following example uses the full drawable extent and one recorded block.

```rust
let pass = GpuPassInfo::window(size, invocation, 1, [0.08, 0.1, 0.12, 1.]);
let receipt = device.submit_window_result(pass, stream.as_com_ref(), ComOption::None)
    .into_result()?;
let status = receipt.status().into_result()?;
```

Check the submission status before polling the receipt. The queue reserves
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
blit group. After preparing both passes, it rechecks the original groups,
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
format performs any sRGB conversion. A private host resource group
retains the pipeline and clamp samplers. Each submission snapshots
its source and rectangle transform. No group gains access to the
original image. The transfer can be polled through its completion
receipt.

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
attachment has no export rights. No texture handle or group permission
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

The host sets `allow_queries` and a nonzero `query_count` on the recording
group. Start and end queries on the same view. Either visibility test may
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
let index = GpuResultIndex { block_index: 1, operation };
let visible = completion.query_result(work.as_com_ref(), index).into_result()? != 0;
```

The operation is local to the block. The block index is its zero-based
position in this invocation. Submitting `[B, A, A]` where only `A` has
operation 0 creates results at `(1, 0)` and `(2, 0)`. Those results can
differ when the first execution writes depth. A subsequent `[A]` has only
`(0, 0)` on its own receipt. Invalid indices return `NC_E_OUT_OF_RANGE`.
Closing the group revokes reads with `NC_E_DROPPED`. The device retains
the accepted work and its charges through retirement.

Only user draws contribute. Each visible draw command inside an occlusion
scope gets a separate native slot. The boolean result combines those slots
with OR, so driver clears and internal fullscreen draws cannot change it.
An empty scope returns zero. Vulkan resets the pool before the pass.
wgpu resolves one set and maps a separate staging copy. GLES polls query
availability after its fence. Delayed results keep the whole submission
pending, including any pixel readback.

The group limit bounds both operations per recorded block and live
submitted results across receipts. Recording reserves command metadata.
Each submitted occurrence reserves its own result count and storage.
The device retires completed receipts abandoned by callbacks before
checking these limits. It charges the host result, command index map
and known native storage separately, including both wgpu buffers.
Prepared commands retain their charges through GPU retirement even
if no receipt survives. The device allows up to 65,536 operations and 4,096 queried draw segments
per pass. The latter fits one wgpu query set. Passes also sum
the source draw and element costs of each occurrence against the group's
`frame_draws` and `frame_indices`. The aggregate draw and regional clear
count cannot exceed `MAX_RENDER_BLOCKS`. All checks precede acquisition
and attachment writes.

## Transform feedback

Query `GpuFeature::TransformFeedback` and grant `allow_feedback` with a
positive `feedback_bytes` group budget. GLES checks all three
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
let pipeline = device.create_pipeline(group.as_com_ref(), source.as_com_ref(),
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
permissions and quotas.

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
After successful completion, the group can reuse each nonempty stream.

```rust
let index = GpuResultIndex { block_index: 0, operation };
let mut completion = device.query_mut::<IRenderCompletionAbi>()?;
let info = completion.feedback_info(work.as_com_ref(), index, 0).into_result()?;
if info.element_count != 0 {
    let vertices = completion.feedback_buffer(
        work.as_com_ref(), index, 0, group.as_com_ref(),
    ).into_result()?;
    let stream = GpuVertexStream {
        buffer: vertices.as_com_ref(), offset: 0,
        stride: info.stride, element_count: info.element_count,
    };
    // Supply the stream to create_geometry in this group.
}
```

The new registration contains just the written prefix. It has Device
updates and VERTEX usage. COPY_SRC is present only with `allow_transfers`.
Zero records still have a stride and return `NC_E_NOT_FOUND` for a buffer.
Before returning a buffer, the device reserves its full native capacity
and rechecks that the originating group is open. Three captured `vec4`
positions reserve a 48-byte vertex store. The first draw may upload those
bytes into that store. Native reservation failure returns `RENDER_E_BACKEND`
without a handle. A controller closed during a successful reservation
returns `NC_E_DROPPED`. A failed registration releases its provisional
owners. The completed stream remains available for retry while its group
and device remain usable.

Registration and store currently copy the completed bytes through charged
host memory. `store_feedback_result(work, index, slot, dst, dst_offset)`
requires `allow_transfers`, `write_resources` and a Device destination
in the originating group with TRANSFORM_FEEDBACK usage. The offset must
be four-byte aligned and the entire prefix must fit. It preserves other
bytes, returns a separate submission and orders even an empty store.
Ordinary copies still require COPY_DST. Closing the group revokes access.

## GPU completion

Query `IRenderCompletion` on the exclusive device when `GpuFeature::Fence`
is available. The device maintains frame completion and native resource retirement
through `IRenderHost::maintain_result`.

`IRenderCompletion::fence_result` inserts a point after all earlier graphics work
on the device. The immediate `status()` reports whether the device accepted
the fence. A rejected fence has no work to poll. An accepted fence can still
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
wait, Vulkan pairs a queue signal and wait at fence insertion, and wgpu
uses its single ordered queue. This covers rendering work, not scanout.

`completion_result` returns `RENDER_E_BUSY` until completion has been
observed, then returns the same immutable outcome. The immediate status
never changes. The device rejects a foreign or rejected handle with
`RENDER_E_OWNER`. Up to 64 pending or retained receipts may occupy the
table. A full table rejects new fences with `RENDER_E_BUSY` before issue.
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
with `None`. The helper expands up to sixteen entries into separate
authenticated buffer borrows in a single call. Use slots below `GpuLimits.streams`. Native wgpu requests up to sixteen
and reports the number granted by its device.
Omit `indices` for direct ranges or supply a `GpuIndexDesc` with
`GpuIndexData::U8`, `U16` or `U32` and an independent write policy.
The default primitive is independent triangles with restart disabled.
Other supported modes include
points, lines, line strips, line loops, triangle strips and triangle fans.
Set the same `GpuPrimitiveState` on the geometry and pipeline. Restart
requires indexed geometry. The helper borrows the buffers and input only
until that call returns. All resources must belong to the same device and
open group. Rebuild clients and native plugins together for this ABI.
The [Vulkan measurements](../benchmarks/geometry-2026-12-25.md) cover the
dynamic viewer deployment and the cost of recording both glTF examples.

Each stream starts at a **byte offset** in a vertex buffer. Geometry
shares the logical storage, so several meshes can use the same buffer.
Keep the public buffer handle for further uploads. Dropping it invalidates
weak bindings immediately while geometry still owns the storage. A mesh
holds no pipeline, attribute layout or captured vertex version. This lets
the next draw see a new upload and allows a different pipeline to interpret
the same complete records.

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
and a slot outside the sixteen-entry table returns `NC_E_OUT_OF_RANGE`.
The original and widened index data and the range table
each have a 64 MiB limit. Geometry creation reserves all native index slots.

A captured index binding owns the whole physical allocation and its element
format. The first element belongs to the draw range. For example, ordinal
zero can start at element three, byte six for U16 or byte twelve for U32.
A backend that expands a strip or reorders triangles may first remap the
range into its private list. Vulkan and wgpu bind from byte zero and draw
the physical element interval. GLES and WebGL convert the physical first
to a byte offset once at draw time. Vertex and instance stream offsets
remain independent.

### Vertex input

A pipeline assigns each reflected location one `GpuVertexSource`. For
example, a 16-byte record with a position and normalized color uses

```rust
let attributes = [
    GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 3, GpuVertexConversion::Float),
    GpuVertexAttribute::stream(1, 0, 12, GpuVertexFormat::Uint8, 4, GpuVertexConversion::Normalized),
];
```

`format.packed_stride(components)` gives the size of a tightly packed
field. Its byte offset plus this size must fit the record. Query
`capabilities.vertex_format(format, components, conversion)` for a matching,
aligned field. Direct formats are one through four `Float32` lanes with `Float` conversion,
`Sint32` or `Uint32` lanes with `Integer` conversion, and four normalized
`Uint8` lanes. Each field must match the shader width.

The provider also converts fields using these rules.

| Encoding | Conversion |
| --- | --- |
| `Float16`, `Float32`, signed `Fixed16x16` | `Float`. Fixed point divides by 65,536. |
| `Uint8`, `Uint16`, `Uint32` | `Integer` for a uint shader input, `Float` for the numeric value, `Normalized` for [0,1]. |
| `Sint8`, `Sint16`, `Sint32` | `Integer` for a signed shader input, `Float` for the numeric value, `Normalized` for [−1,1]. |
| `Uint2101010Rev`, `Sint2101010Rev` | `Float` or `Normalized`. Require exactly four components in one little-endian word. X occupies the low ten bits and W the high two bits. |

Signed normalization divides by the largest positive value of the field
and clamps the minimum to −1. Unsigned normalization divides by the largest
unsigned value. A shorter field takes missing lanes from (0,0,0,1). A
longer field drops excess lanes. `ConstantFloat`, `ConstantSint` and
`ConstantUint` take four lanes and require no public stream. The scalar
family, including signedness, must match the reflected shader input. GLES restores
the constant values after disabling attribute arrays on every replay.
Vulkan and wgpu use a private per-instance record in a free stream slot.
A pipeline requiring a private slot when none is available is unsupported.

`GpuStepMode::Vertex` advances per vertex. `Instance { divisor: d }` requires
a positive divisor. Binding checks the entire declared span. A nonempty
source range drawing N instances needs `N.div_ceil(d)` records. For N = 5
and d = 2, the records are 0, 0, 1, 1, 2 and shader instance IDs are
0 through 4. GL passes the divisor
to the driver. Vulkan and wgpu expand the necessary prefix, with
divisor one on the resulting physical stream.

Converted streams and unaligned bases use private aligned storage. The
device caches up to 64 entries by pipeline generation, slot, source storage
and revision, byte offset and declared record count. The immutable pipeline
fixes stride, fields and divisor. An expanded prefix can serve shorter
draws, and growth copies previous records before converting the suffix.
Each allocation is limited to 64 MiB and charged against live group bytes.
Only a draw that passes every conversion installs cache entries. An upload,
mapped write or device copy evicts the previous revision at commit, even
when the physical upload slot stays the same. Dropping the last registration
also removes cache entries. Recorded commands retain their own references
until execution and retirement release them.

### Depth state

`GpuPipelineInfo.depth` groups the viewport interval, depth comparison,
write enable and polygon offset. Its default maps clip depth to [0, 1],
uses `Always`, disables writes and applies no offset. Depth read and
write permissions remain independent. Changing the viewport interval
requires neither permission and works with a color-only target.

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
Editable expansions also charge the group for a 32-bit copy of each source
element and the physical range table, together capped at 64 MiB. Static
expansions retain no editable copy. Dynamic edits rebuild intersected
ranges. Streamed replacement resets the other indices and rebuilds all
ranges. Earlier commands keep the exact range count and immutable buffer
version selected before the edit.

Lowered direct draws use an implicit index sequence beginning
at the requested first vertex. Nonempty lowered draws must fit the device
element-index limit. A procedural draw caches its most recent sequence
by topology, first vertex and count for the current view. Geometry builds
it once at creation. Instance numbers remain unchanged.

### Recording and editing

| Operation | Units and effect |
|---|---|
| `bind_instance_buffer(view, slot, buffer, stream)` | Observe a vertex buffer weakly with an explicit offset, stride and count. The next consuming draw checks the public handle again. |
| `draw_geometry(view, geometry, range_index, instances)` | Select one range by zero-based ordinal and capture the current versions. |
| `update_indices_u8(geometry, data)`, `update_indices_u16(geometry, data)` or `update_indices_u32(geometry, data)` | Use the original width. The offset counts index elements. Validate only the supplied values. |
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
A valid range also consumes `count * max(instances, 1)` from `frame_indices`.
An invalid owner or ordinal supplies no trusted count. Cancellation never
refunds attempted work. Selection may close a group, abandon a frame or
expire a binding. After a successful callback, the device checks these
again before capture. Each command holds just the selected versions and
range. Replay never follows a public geometry handle or reads indices to
validate the draw.

One logical vertex buffer and each geometry count once toward `resources`.
Private indices require no extra resource. The sixteen stream entries, range
table and every private index slot count toward `live_bytes`. Captured
versions retain their charges through completion. The range table can be
released as soon as the device collects the geometry.

### Updating indices

Creation initializes the full slice even without `write_resources`.
Subsequent writes require that permission. A static mesh rejects all index
writes. `GpuBufferUpdate::Device` is invalid for geometry indices because
all index values must pass CPU validation. Dynamic and streamed indices
reserve three fixed physical slots at creation. Dynamic patches preserve
untouched values. Streamed writes zero all values outside the replacement. Empty
writes still check authority, width and offset and leave the version alone.
A nonempty write requires an idle slot. Busy or invalid writes preserve
the current slot, its bytes and its native upload state. Changing capacity,
width, ranges or stream membership requires a new geometry.

| Failure | Status |
|---|---|
| Foreign or unregistered object, wrong group | `RENDER_E_OWNER` |
| Closed group, expired required binding or dropped frame | `NC_E_DROPPED` |
| Missing stream or pipeline, procedural draw with streams, index update on direct geometry | `RENDER_E_STATE` |
| Extra stream, missing vertex usage, wrong stride or width, incompatible primitive state, restart on direct geometry, empty initial indices or range list, nonzero creation slice offset | `NC_E_INVALID_ARG` |
| Unknown update tag rejected by the generated decoder before dispatch | `NC_E_INVALID_TAG` |
| Invalid element, base, ordinal, extent, arithmetic or quota | `NC_E_OUT_OF_RANGE` |
| Static indices or missing write permission | `RENDER_E_PERMISSION` |
| All eligible versions still in use | `RENDER_E_BUSY` |

## Typed Rust buffers

The upper-layer `TypedGpuBufferFactory` takes `ComArc<IRenderResourcesAbi>`. It
borrows an encoder for each allocation and returns `TypedGpuBuffer<T>`
with checked element capacity. Application
vertex definitions and vertex factories belong above this layer. The unsafe
`GpuElement` proof requires initialized unrestricted exact shader bytes, without
padding or ownership. Typed Rust `upload(encoder, first, values)` and `read(encoder, first, output)`
interpret first in elements, with checked conversion to driver byte offsets.
An application exporting COM can specialize the NCIDL
`ITypedGpuBuffer<T>: IRenderDriverBound` template using `upload_elements` and `read_elements`;
COM layout alone does not prove shader packing. The `underlying_buffer()` method
returns the original registered resource borrowed from the wrapper. The wrapper
has its own identity and cannot be queried for the underlying buffer. Rust binding uses `as_gpu_buffer()`.
An upload through `as_gpu_buffer_mut()` requires earlier shared borrows to have ended.

Create a bounded buffer once, retain its owner across frames and upload into it
when the selected slots are available. This example defines a 16-byte vertex
with three `Float32` position lanes and four normalized `Uint8` color lanes. The application's pipeline must
declare those attributes at offsets 0 and 12 with stride 16.

```rust,no_run
use neocogi_com_sdk::{ComArc, ComBox, ComMut, NcCopyFromBufferOffset, NcStatus};
use neocogi_platform_contracts::render::{
    abi::{GpuBufferUpdate, GpuDrawRange, IGpuGeometryAbi, IRenderEncoderAbi, IRenderResourcesAbi, IRenderViewAbi},
    geometry::{create_geometry, GpuGeometryDesc, GpuVertexStream, GpuIndexDesc, GpuIndexData},
    buffer::{GpuElement, TypedGpuBuffer, TypedGpuBufferDesc, TypedGpuBufferFactory},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Vertex {
    /// Three native little-endian f32 position components.
    position: [f32; 3],
    /// Four initialized bytes matching the pipeline's normalized RGBA attribute.
    color: [u8; 4],
}
// SAFETY: The C field layout is exactly 16 initialized bytes with no padding,
// ownership or restricted bit patterns, matching the declared shader layout.
unsafe impl GpuElement for Vertex {}

/// Creates the persistent owner and initializes its first selected range.
fn create_vertices(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    resources: ComArc<IRenderResourcesAbi>,
    frame_vertices: &[Vertex],
) -> Result<TypedGpuBuffer<Vertex>, NcStatus> {
    let factory = TypedGpuBufferFactory::new(resources);
    let mut vertices = factory.create_streamed::<Vertex>(
        encoder.as_com_mut(),
        TypedGpuBufferDesc::Vertex { element_count: 1024 },
    )?;
    vertices.upload(encoder, 0, frame_vertices)?;
    Ok(vertices)
}

/// Build two submeshes over the first four complete records of a shared buffer.
fn create_quad(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    resources: &ComArc<IRenderResourcesAbi>,
    vertices: &TypedGpuBuffer<Vertex>,
) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
    let streams = [Some(GpuVertexStream {
        buffer: vertices.as_gpu_buffer(),
        offset: 0,
        stride: 16,
        element_count: 4,
    })];
    create_geometry(
        &mut encoder,
        resources.as_com_ref(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &streams,
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[0, 1, 2, 2, 3, 0]),
                update: GpuBufferUpdate::Dynamic,
            }),
            ranges: &[GpuDrawRange { first: 0, count: 3 }, GpuDrawRange { first: 3, count: 3 }],
        },
    )
}

/// Replace the second triangle when a dynamic slot is available.
fn change_triangle(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    mesh: &mut ComBox<IGpuGeometryAbi>,
) -> Result<(), NcStatus> {
    encoder.update_indices_u16(
        mesh.as_com_mut(),
        NcCopyFromBufferOffset::new(3, &[2, 3, 1]),
    ).into_result()
}

/// The caller has already bound a compatible pipeline on this view.
fn draw_quad(
    mut encoder: ComMut<'_, IRenderEncoderAbi>,
    mut view: ComMut<'_, IRenderViewAbi>,
    mesh: &ComBox<IGpuGeometryAbi>,
) -> Result<(), NcStatus> {
    for range in 0..2 {
        encoder.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), range, 1).into_result()?;
    }
    Ok(())
}
```

Later `vertices.upload(encoder.as_com_mut(), first_element, &values)` and
`vertices.read(encoder.as_com_mut(), first_element, &mut output)` count elements. Typed native authoring rejects big-endian hosts and zero-sized
elements. Use `as_gpu_buffer()` to attach a vertex stream or bind an instance
stream. A geometry keeps the shared vertex storage alive even if the typed
wrapper is dropped. The unpublished
`neocogi-typed-buffer-tests` fixture exercises an application-defined
`ITypedGpuBuffer<Point>` through actual generated COM calls, including inherited
methods, byte/element offsets and the original registered identity.

## Uniform ranges and native preparation

Uniforms use persistent buffers with `UNIFORM` usage. A draw binds a checked nonempty
range through `encoder.bind_uniform_buffer(view, stage, slot, buffer, offset, byte_len)`.
Portable offsets are multiples of 256 bytes; the reflected block size must
match the selected range, which is at most 16 KiB. Draws retain the selected slot,
including its charge and native allocation, without copying fresh uniform bytes.
Rust `UniformBinding.data` holds `UniformData` by value. Its read-only range
shares the captured buffer version across draws until a new version is written.
Pending command bytes cover the draw and one record per vertex stream, sampled
pair and uniform range. Each collection reserves only the slots it needs.
Native padding remains private to the backend.
GFX retains streamed geometry chunks and one frame-size uniform across frames;
callers retain one uniform buffer for each independently rewritten draw value.

Creation and update publish complete CPU logical resources/versions. Native
allocation, driver compilation and upload remain fallible preparation work.
Failure there rejects the frame and leaves the logical version retryable; it
cannot silently roll version B back to A or rewrite previously captured A draws.

Ordinary immutable `ITexture` images from `create_image` and completed
image surfaces support sampling and copies
from the image. The trusted graphics host can import one as an
`IGpuTexture` into a group with `import_images` enabled. A group without
`allow_transfers` loses `COPY_SRC`. If no usage remains the import
returns `RENDER_E_PERMISSION`. Inspect `texture_info` on the import
for its effective usage. The resources handle
alone does not expose imports. The imported resource exposes no conversion back to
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

Imports use the borrowed interface address to authenticate the image without
a foreign call. They capture the native image directly and retain no public
COM owner. An
ordinary image owns native pixels and physical device/context lifetime without
retaining the driver facade, event pump, UI runtime, or provenance registry. Each
import's logical reservation follows that import and its prepared/in-flight use;
an unrelated long-lived alias does not retain that import's charge.
`IRenderHost::prepare_texture` completes fallible native preparation before a
compositor publishes a candidate asset revision.

## Portable shader profile, revision 2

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
A group lacking write permission for any written slot returns
`RENDER_E_PERMISSION`.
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
limited to four MiB per shader and the domain's remaining live-byte quota.
Each writer directly consumes the typed program. During COM import the
provider and receiving copy each pay for their actual live code payload.
Shaders retain both
copies and the decoded program for specialization. Every dependent pipeline
shares those same reservations. The [shader import rules](SHADER_COMPILATION.md#typed-program-and-writer-bindings)
describe when each allocation is released. A successful compilation can still
exceed the group's remaining space during import. Reflection is independently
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

Every GL/WebGL CPU texture upload establishes the same complete unpack state,
including in-place refresh of dynamic and streamed native slots. The adapter
selects texture unit zero, unbinds pixel-unpack buffers, clears row/image strides
and skips, and disables WebGL flip, premultiplication and color conversion.
Application GL state therefore cannot reinterpret an admitted tightly packed
RGBA slice. Refresh retains native names and the existing version/completion
ownership; establishing upload inputs does not restore arbitrary application
state after the operation.
WebGL 2 caps stride at 255 bytes, while WebGPU requires four-byte stride
alignment. Providers repack wide and unaligned records into the
words consumed by the shader. A single WebGL stream that still requires
256 physical bytes after conversion is unsupported.
See the [WebGL 2 attribute rules](https://registry.khronos.org/webgl/specs/latest/2.0/#5.3)
and [WebGPU vertex layout validation](https://gpuweb.github.io/gpuweb/#validating-gpuvertexbufferlayout).

## Scoped graphics authority

The host selects attachments and the final visible local root. Nested viewport
mapping and effective clipping are independent. Every recorded draw and regional
clear remains within the immutable physical root after checked DPI conversion.
A pipeline cannot bind another target, sample UI attachments, change submission
order or acquire native frame state. The graphics profile exposes no storage
writes or compute that could bypass attachment scissoring.

A frame accumulates attempted work per group across widgets and sequential
views. Cancelling a view or resetting its stack leaves these charges in place.
Aborting releases pending command storage. Ending the frame preserves
transferred immutable blocks. Invocation-bound painter and view objects
cannot regain authority through a later widget's valid public token.

Application setup creates every resource group through the same
`IRenderHost::create_group(limits, surface, permissions)` call. The
surface selects an existing framebuffer view, an independently rendered image or an explicit attachment set.
Permissions separately control regional color/depth clears, color/depth writes,
depth comparisons, resource updates, image imports and initial depth clearing.
Several groups can share a target while retaining separate resources and quotas.
The convenience window path clears the whole depth attachment to one.
An explicit window pass can choose its initial depth. Subsequent
groups in that frame share the resulting depth until their own permitted depth
commands change it. Image frames have only a color attachment.
See [drawing targets and resource groups](RENDER_SURFACES.md) for the fields,
target authentication and errors. There is no UI role test or alternate UI constructor.

An overlay compositor normally enables color writes, resource updates and image imports,
and disables all depth operations, including initial depth clearing. Its pipeline
uses `Always` comparison and disables depth writes. A separate 3D group on the same
framebuffer can enable depth. This preserves depth when a UI overlay follows it.

## Frame and view lifetime

The [viewer](../../examples/viewer/implementation/src/presentation.rs) shows
the complete owner loop. An application can repeat the view steps for multiple
widgets in painter order.

1. Observe or synchronize the drawable size while idle. Call `maintain` and
   `begin_frame` on the device or a temporary host borrow. The returned
   `ComBox<IRenderRecordingFrameAbi>` owns this recording's lifetime.
2. Borrow the encoder. Call `begin_view(frame, root, resources)` and lend
   the encoder and the returned view to the drawing code. The application
   keeps the frame, group controller and device. Only one view may be active.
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

`FrameKey` and `ViewKey` are private, typed, non-owning bindings. They
identify one registration generation. The state machine replaces them on a
transition and releases them on reset. A dropped frame invalidates all its
pending work. The next device operation that checks recording state discards
it. Geometry creation and index updates perform this check on entry,
including when the encoder rejects a nonzero creation offset. Arguments
rejected by the generated decoder never enter the encoder. Resource
calls check again after storage selection and static buffer reads,
before propagating any failure. Dropping a view alone
frees a live-view slot. The frame still knows whether the view was unfinished,
committed, cancelled or rejected. An expired view that a caller retains still
counts against the group's live-view limit.

An unfinished or untaken committed view prevents `end_frame`. Use
`expire_view(frame)` to discard it explicitly. The first command error
rejects the view and releases its pending commands. Cancellation cannot erase
that error. A rejected frame requires abort or drop. Attempted work counts
across all views of that frame, including cancellations.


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
positions. Its chosen permissions disable depth tests, writes and clears, so the
following UI overlay cannot disturb a drawing group's depth state. Image surfaces accept
blocks bound to that exact image target, regardless of the group's purpose.
The device authenticates each block as the stream lends it. It checks every
group before validating physical owners and targets. A closed group takes
precedence over a mismatched target. Preparation then resolves
[linked shaders](SHADER_COMPILATION.md#linked-raster-stages) using only
immutable snapshots. A writer can close an earlier block's group. The device
therefore rechecks all groups after linking and after the final drawable
callback. Vulkan checks the actual swapchain size during native preparation.

The driver consumes the accepted snapshots only after these checks succeed.
Closure during native preparation affects future submissions. The accepted
frame can complete if the backend stays healthy. Scratch storage releases
every snapshot on return or unwind and retains only its vector capacity.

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

Vulkan command buffers belong to waited frame-slot fences. Presentation wait
semaphores belong to swapchain images; reacquisition orders their reuse, because
a graphics fence alone does not prove presentation consumed its semaphore.
See the [Khronos synchronization guidance](https://docs.vulkan.org/guide/latest/swapchain_semaphore_reuse.html).
This backend retains the conventional device-idle swapchain teardown used by
unextended Vulkan; it does not enable presentation-completion fences from
`VK_EXT_swapchain_maintenance1`.

Preparation uploads have their own completion lifetime, including after native
preparation failure or abandoned target acquisition. WGPU flushes initialization
on the existing queue and retains typed buffer/image/uniform owners and command
receipts until upload completion is observed. Explicit scoped buffer creation and
aligned queue writes return native allocation errors without mapped-helper panics.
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
frame. Uploads use the neutral array and unbind their targets. Before polling
fences and draining retirements, each executor deletes its array while its draws
still own all referenced buffers. A timeout retains the work and charges but
allows a new frame. Native tests can isolate separate executors on a shared test core.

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
never the parent version or a resource group. Uniform payloads use the same mechanism.
The device assigns storage IDs and revisions to distinguish content across
in-place writes. Only its resource manager resolves logical registrations. Small host-only regional-clear variants are
driver state, with no application resource identities.

Every source, imported image, prepared block and consumed output checks its actual
retained core against the selected driver. The device creates its own driver and
issues its own token once. A matching backend type or metadata token alone
cannot establish compatibility. Terminal
native loss invalidates previously Ready slots and rejects future native realization.

A last native backing owner transfers a sender-free owned packet through mpsc to
the existing driver. Packets contain native handles, narrow physical lifetime and
opaque reservations; they contain no driver, domain, source version or sender.
The physical core retains no device or submitted work. Completion retains the actual
backing before native use, so final-owner notification is not proof of completion.
Maintenance observes completion, releases its owners and drains retirement packets.
It runs before CPU admission, on frame exits, failures, abandonment and shutdown.
Idle releases wait for maintenance; a disconnected send returns the same owned
packet for safe late destruction. Image, sampler and pipeline storage is destroyed
before its final reservation refunds. Persistent buffer slots retain their native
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
Internally the Vulkan driver uses `drawable_size()` and `prepare_window(size)` before
`prepare_block`. Finish checks each prepared block's device and attachment
signature before acquiring. The open Rust frame also reobserves the surface at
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
when no user work has been issued. When rendering through an intermediate,
the user pass has already executed before acquisition. A late acquisition
failure therefore returns `RENDER_E_BACKEND` even if recovery succeeds.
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

The device releases its prepared references and services native retirement
before returning the submission outcome. An operation failure other than
`RENDER_E_WINDOW_RETRY` takes precedence over cleanup. A retirement failure takes
precedence over a success or retry outcome. Image submissions publish a new completed image only
after both steps succeed; failure preserves the previous completed image.
Destructor-only cleanup attempts retirement without emitting a new error.

Explicit Vulkan frame finish observes submitted fences after releasing frame-local
references and returns the first retirement failure using the same precedence.
Direct Rust finish and generated COM both report that observation. COM also
performs its own retirement after releasing prepared CPU snapshots. Dropping
or unwinding a frame still attempts cleanup without producing a new result.
