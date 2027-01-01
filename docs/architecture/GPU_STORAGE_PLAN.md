# GPU storage and ordered transfers

Design baseline at `0c08603e` on `gpu/three-append-buffers`. The comparisons
and Rust sketches below describe that baseline and the proposed migration.

**Implementation status.** The first delivery covers ordered native buffer
reads, persistent linear storage and single-level 2D RGBA8 device transfers.
It also implements the append lifetime change from step 6. The backend
transaction shares an upload owner. Its temporary byte pins end before
commit. The pool retains cleared capacity and displaced owners release it.
Other texture formats, mip chains, arrays, cubes and volumes still use the
compatibility representation. Removing that path depends on step 5.
Direct mapped appends remain a separate experiment. See the
[rendering contract](../contracts/GPU_RENDERING.md#shared-upload-storage)
for current behavior.

## Decision

Make a captured native allocation the source of truth for a GPU resource once its initialization is accepted. Plan copies from checked descriptors and ranges. Pay for CPU bytes when authoring data, converting an unsupported representation, or returning a requested result. Stop rebuilding a complete host image of every destination as a prerequisite for issuing a GPU copy.

**First delivery** covers public buffers and ordinary single-level 2D `Rgba8Unorm` transfers on Vulkan, wgpu, GLES and WebGL 2. A complete delivery also covers exact transfers for the other advertised formats and shapes, selected mip views, exceptional conversions and displaced append storage. Ship in reviewable steps. Migrate a source only after every legal consumer works with its native representation. Keep an exact compatibility path for combinations still awaiting migration.

Keep the three append slots, the two unfinished graphics submissions, the freeze point, automatic destruction and existing receipts. Changing queue depth, offscreen attachment allocation and viewer matrix packing are independent projects.

## Why change it

[Today's transfer implementation](../../crates/platform/src/gpu/endpoint/transfer.rs#L493) runs a CPU edit before it tries the native copy. A [buffer candidate](../../crates/platform/src/gpu/resource/buffer.rs#L142) allocates the full length and copies the old contents for a partial write. A [texture candidate](../../crates/platform/src/gpu/resource/texture.rs#L239) allocates and copies the old pixels even on complete replacement. [Eligibility](../../crates/platform/src/gpu/endpoint/transfer/layout.rs#L95) then checks the CPU arrays for length. The duplicate work comes from the renderer's representation.

| Operation | Current implementation | Proposed implementation |
|---|---|---|
| Immutable vertex buffer | Initialized host vector plus reserved native buffer | Consume provider once, release upload bytes at successful initialization |
| Writable buffer or Device texture | CPU zero array, new CPU array per write, separate native resource | Implicit zeros until needed, fresh native revision per accepted write |
| Complete buffer → texture → buffer | Reconstruct both CPU destinations even when the driver copies | Queue native transfers with exact source offsets, zero full-size CPU candidates |
| Partial or disjoint self-copy | Preserve untouched bytes in a CPU candidate | Copy preserved ranges from the old revision and changed ranges from the captured source into a new allocation |
| Explicit host read | Sometimes serves the CPU copy, sometimes stages a native read | Ordered snapshot taken from the actual version, with an owned result after completion |
| Transient append | Three CPU vectors and native buffers, an accepted pinned slice can keep a displaced vector live | Initially keep reusable scratch, discard its logical bytes after upload and release displaced scratch. Evaluate direct mapped writing separately |
| Sampling a mip interval | Recreate from the CPU chain | Retain a native view of the exact root or populate a separate interval from exact storage |

For example, copying an entire 64 MiB buffer to a new 64 MiB writable revision eliminates a 64 MiB host destination and the CPU pass filling it. A partial update may still move almost 64 MiB on the GPU. A 4096×4096 RGBA8 level is also 64 MiB. Old versions stay live when captured. These are logical byte counts. Host-visible GPU memory, driver staging and shared physical memory on integrated GPUs complicate RSS and VRAM comparisons.

The local AC benchmark at `0c08603e` provides a baseline. Its report lives in the ignored directory `docs/measurements/ac-0c08603e/`. The 100-draw workload has no public GPU copy loop. In two instrumented launches per backend the final 25,408-byte transfer averaged 1.9 µs for the Vulkan mapped patch and 2.3 µs for the wgpu staging fill, excluding application packing and initial appends. Print uploads the poster and generates mips [during construction](../../examples/gallery/src/scenes/print.rs#L113). Its recurring [blits](../../examples/gallery/src/scenes/print.rs#L214) are a different path. Measure transfer CPU cost, retained bytes and stalls directly. No FPS gain is assumed.

## Public contract

Keep [gpu.ncidl](../../crates/platform-contracts/schemas/neocogi/renderer/gpu.ncidl#L875), IIDs, layouts, generated bindings and SDK call sites ABI-compatible. No new memory flag, map interface, public storage selector or universal read method. Add comments documenting borrowed input lifetime, device ownership and the distinction between copy and read permissions. Regenerate only as the repository requires and verify ABI identity.

| Call on the existing interface | Owner or result | Allowed uses |
|---|---|---|
| `IRenderEncoder::create_immutable_buffer(desc, source)` | `IImmutableGpuBuffer` | Initialize once, bind according to usage, copy from, ordered read |
| `IRenderEncoder::create_writable_buffer(desc)` | `IWritableGpuBuffer` | Zero initially, bind, copy from, receive copies, ordered read |
| `IRenderEncoder::append_buffer(usage, data)` | `ITransientGpuBuffer` | Immutable slice, bind, copy from, no public host read |
| `IRenderEncoder::create_texture(desc, data)` | `IGpuTexture` | Keep format, update mode, usage and per-device capability checks |
| `IRenderTransfer::*_result` | `IGpuSubmission` | Existing distinct and within-resource calls, four transfer directions, generation and explicit reads |
| `IRenderCompletion::readback` | Caller-selected bytes | Only after successful completion of an authorized read |

`IGpuBuffer` keeps `desc()` and inherited driver identity. A vertex binding is a use of a linear buffer. A texture still has a format and subresources. Internal preservation or mip generation can require physical copy-source access without granting application export rights. Keep `GpuBufferUsage::NONE`, zero logical slice offsets, exclusive writable borrows and current texture `COPY_SRC` / `COPY_DST` checks.

**Rust source compatibility.** The low-level Rust modules are [public](../../crates/platform/src/gpu/mod.rs#L28). Remove the always-readable `BufferVersion::bytes() -> &VersionBytes` and `UniformData::bytes() -> &[u8]` promises. Make transient upload storage private. Expose `BufferVersion::byte_len() -> usize` for the initialized backing prefix, keep `UniformData::{offset, byte_len}` for a binding and `desc()` for logical resource sizes. Restrict `TextureVersion::pixels` and `SampleSource::pixels` to private scoped access for actual authored inputs. Remove or privatize the exported `VersionBytes` representation. Update the [inspection doctests](../../crates/platform/src/gpu/mod.rs#L106), test-support probes and release notes together. This is a Rust source break for inspection users. Applications needing bytes retain inputs or use a permitted ordered read. No hidden read, panic or fabricated empty slice.

## Representation and interfaces

The Rust sketches show changed fields and private interfaces. Unshown ownership, error and lifetime fields stay in place. Use the existing [version and native slot](../../crates/platform/src/gpu/resource.rs#L337) and [completion](../../crates/platform/src/gpu/endpoint/completion.rs#L112) machinery.

```rust
// gpu/resource.rs, replacing BufferVersion.bytes and the old upload state
struct BufferVersion<B: NativeResources> {
    core: Rc<B::Core>,
    // key, role, native, contents (first write outcome) ...
    len: Cell<usize>,                 // initialized prefix, never capacity
    capacity: usize,                 // checked logical allocation extent
    kind: Cell<LinearKind>,          // pool membership follows displacement
    upload: RefCell<UploadState>,
}

enum LinearKind { Persistent, AppendSlot, DisplacedAppend }

enum UploadState {
    Zero,                             // initialized logically, native clear pending
    Open(Rc<Vec<u8>>),                // unique mutable append prefix
    Pending(Rc<Vec<u8>>),             // immutable first upload or sealed prefix
    Unpublished,                      // private copy destination, inaccessible
    Resident,                         // initialized native owner
    Scratch(Rc<Vec<u8>>),                 // resident with cleared reusable capacity
}
```

`Contents::Ready | Submitted(OnceCell<Result<(), NcStatus>>)` remains independent. An allocated native slot alone proves neither completion nor upload success. Keep partial dirty spans only where a path actually refreshes a subset.

Reserve the vector owner once per allocation. Append through `Rc::get_mut` while open. Sealing moves that owner unchanged into `Pending`. Clone a pending owner only for preparation, end the state borrow before any provider or native call, and release all tentative byte references before commit. A canceled plan leaves `Pending` intact. Keep ownership of the revision itself in the upload transaction. Commit once per exact revision, drop the immutable payload or uniquely clear and retain the pooled vector. Never lend an upload allocation to a public caller. `Scratch` has length zero even though the version's `len` continues to describe valid native bytes. No per-append payload allocation.

- Initialize persistent buffers at their declared length. Keep creation-time native reservation and exact source byte-count checks. A zero version needs no full host vector. Clear lazy native storage before exposing any unwritten region to a draw, transfer or read. A complete first replacement may skip this clear. Initialize physical tail padding independently. Materialize logical zero bits in every layer and mip using the physical upload encoding. Expanded RGB needs a one in its synthetic alpha lane. A color clear is insufficient for a zero compressed block. Use checked chunks where a hardware clear cannot produce the representation.
- Replace `copy_candidate(written, write)` with a metadata-only `replacement(coverage)`. Allocate native storage privately and publish only when the proof is installed. Only a destination encoder may access `Unpublished`. It cannot be read, bound or lazily initialized. On successful issue install the native owner and change to `Resident`, `Image` or `Linear` before publishing the head. Otherwise discard it under the failure rules below. An existing resident version can never silently fall back to zero initialization.
- Keep private index translation, restart and topology validation on authored inputs. Use stored length for [index replacements](../../crates/platform/src/gpu/resource/geometry.rs#L421). For [shader metadata](../../crates/platform/src/gpu/resource/metadata.rs#L107) compare the small serialized key alongside the existing weak reference. Eliminate implicit dependence on a readable GPU buffer.
- Preserve the existing CPU fixture as a byte-exact reference backend. Give it its own simulated native bytes. Migrate tests checking host pointers to logical identity, actual native bytes and replayed pixels.

```rust
// gpu/resource.rs, TextureVersion retains desc, key, core and native image slot
enum TextureContents<B: NativeResources> {
    Fixed(RefCell<FixedTexture<B>>), // Static or Device, policy from desc.update
    Authored(UploadBytes),            // Dynamic and Streamed edits
    Levels { source: Rc<TextureVersion<B>>, base_mip: u32, count: u32 },
    Imported { image: Rc<B::Image> },
    Packed(Rc<attachment::Snapshot>),  // explicit multi-plane export
}

enum FixedTexture<B: NativeResources> {
    Zero,                            // logical zero at every level
    Pending(Rc<Vec<u8>>),            // one-shot static input
    Unpublished,                     // private destination under construction
    Image,                           // exact resource in the existing native slot
    Linear(Vec<Rc<B::Buffer>>),      // exact GPU block stream, chunked if needed
}
```

For `Fixed`, first preparation chooses the destination class from the root descriptor and device capabilities. `Zero` and `Pending` remain valid through cancellation. Switch to `Image` or `Linear` only on commit. The descriptor distinguishes a static texture from a writable device texture throughout. Each linear chunk has a private physical byte extent and all required internal copy roles. Use a checked deterministic chunk layout so a retained handle suffices to find its covered bytes.

Choose **one authoritative representation** per texture revision. Use `Image` where the backend can legally preserve, copy and recover all required bits across every supported use of this descriptor. A static sampled-only image with no later raw consumers still needs a valid path for selected mip views. A device copy-only texture needs no sampled allocation. Zero materialization follows the same storage choice. CPU-authored Dynamic and Streamed updates, explicit completed results and [multi-plane export assembly](../../crates/platform/src/gpu/endpoint/targets/snapshot.rs) are separate, deliberate host uses.

Preserve [standalone texture preparation](../../crates/platform/src/gpu/endpoint/mod.rs#L637). Resolve pending uploads and initialize the requested physical representation on the issuing device. An already prepared alias requires no new submission. Copy-only linear storage must never create a sampled image.

Where the native sampled format cannot reproduce the contractual bytes, keep the exact **GPU** block stream in a private buffer, using the descriptor's level offsets, row pitches and slices. Derive a sampled image only if required. Pin it to the immutable revision through its existing image slot. Never synchronize two writable authorities. A sampled derivative can cost extra GPU memory. Split at checked block boundaries if an image exceeds one native buffer, with checked alignment and row fragments even across a chunk boundary. Use existing buffer limits and fallible allocation. Never impose a new texture limit. Validate this approach against memory and complexity before broadening it. Keep the old implementation for unqualified combinations during migration.

## Transfer algorithm

Retain [Operation, Handle, Capture, issue and finish](../../crates/platform/src/gpu/endpoint/transfer.rs). Extend [layout validation](../../crates/platform/src/gpu/endpoint/transfer/layout.rs) to return the physical source base, logical spans, mip and box, format, aspects, row and slice addresses and coverage. Remove the `pixels().len()` / `bytes().len()` tests from `Capture::len` and `Edit::direct`. Use checked descriptor footprints. Keep the exact CPU row algorithm as a fixture oracle and for real conversions.

```rust
// endpoint/transfer/layout.rs, private, after all ordinary authorization
enum Coverage { Replace, Preserve }
enum CopyOp {
    Buffer(GpuBufferCopy),
    Texture(GpuTextureCopy),
    Pack(GpuTextureRegion, GpuImageLayout),
    Unpack(GpuImageLayout, GpuTextureRegion),
}
struct CopyPlan {
    op: CopyOp,
    rows: Rows,                       // validated logical active ranges
    coverage: Coverage,
}
enum Route { Native, Staged }          // choose before issue
enum CopyInput<'a> {
    Native,                            // exact source already in request
    Rows { bytes: &'a [u8], pitch: usize, slice: usize },
    Patches(&'a [Patch<'a>]),          // disjoint adjusted writes, e.g. merged words
}
struct Patch<'a> {
    dst_offset: usize,
    bytes: &'a [u8],
}

struct CopyRequest<'a, B: NativeResources> {
    plan: &'a CopyPlan,
    source: &'a Capture<B>,            // selected logical span including private base
    previous: Option<&'a Capture<B>>,  // only for preservation
    destination: &'a Capture<B>,       // new private version
}

// endpoint/mod.rs, on Driver<B>. Replace direct_copy returning Option<Fence>.
fn copy_route(&self, request: &CopyRequest<'_, B>) -> Result<Route, RenderError>;
fn issue_copy(&mut self, state: &mut IssueState, request: CopyRequest<'_, B>,
    input: CopyInput<'_>) -> Result<Self::Fence, RenderError>;
fn read_linear(&mut self, state: &mut IssueState, source: &BufferVersion<B>,
    offset: usize, len: usize) -> Result<Self::Fence, RenderError>;
fn read_texels(&mut self, state: &mut IssueState, source: &TextureVersion<B>,
    region: GpuTextureRegion, layout: GpuImageLayout) -> Result<Self::Fence, RenderError>;
```

`CopyRequest` borrows the validated plan, exact source, optional previous destination for preservation and private destination. Carry the physical source base exactly once. Use the existing typed resource references. A backend's prepared command owns every handle it will need. `Native` includes device-local scratch copies. `Staged` prepares the exceptional host data described below. For `CopyInput::Rows` the first active byte is at zero. Supply only the converted range. Use `Patches` for a merged word or a set of scattered byte writes. Derive offsets from the checked layout and admit any tail against private physical bounds. Exclude those words from the GPU preservation regions. The backend must consume the borrow or move the data to owned staging before return. Keep `Operation::Generate` separate, returning a set of level writes under one proof. `CopyPlan` uses validated data from `Operation::edit`, including both mip indices. The original handles never reach a driver. Both routes return a single covering public proof. No backend may try another route after an issue attempt.

1. Require an idle recorder. Authorize the original, same-device operands and reject aliases on distinct calls. Select storage and retire completed work. Reacquire and capture exact versions after provider callbacks. End public payload borrows before further callbacks.
2. Check buffer source readiness first, then validate logical bounds, overlap on within-resource calls, boxes, formats, pitches and overflow in wide arithmetic before narrowing. Classify complete coverage by the union of active bytes. Gaps, an untouched level, face or slice, or a nonzero destination prefix require preservation. Ignore private padding.
3. Require a ready prior writable buffer only for preservation. Pending buffer dependencies return `RENDER_E_BUSY`. First terminal failure invalidates that generation even if later retirement succeeds. A distinct complete overwrite can recover it. Textures preserve queue ordering. An accepted texture can immediately feed a copy, sampling, generation or a read.
4. Create the metadata-only private candidate and select a route without issuing commands. Prepare any necessary private source reads, perform value checks such as active depth validation and reserve the public work, proof, destination and staging fallibly. Recheck identity and authorization after callbacks before sealing an open append at the existing preparation boundary. Validation failure leaves the open prefix intact. No failure replaces the old head or its cached views.
5. Encode into the distinct destination. For a full replacement, copy only active data. For a buffer patch, emit old prefix, source interval and old suffix into disjoint new ranges. A pitched pack also preserves row and slice gaps. For images, copy untouched subresources and preserve the changed level outside the patch. A full old-level copy followed by a patch requires explicit write ordering. Self-copies read from the prior allocation. Never overwrite an allocation visible to a recorded block.
6. Attach both versions, all borrowed backings, conversion scratch and the new candidate to the existing submission/driver owners before the first irreversible command. Mark `IssueState` at that boundary, including eager uploads. Install the new head and invalidate only its old weak view selections after successful issue, without fallible work. Keep `Inputs::Copy`, `Inputs::Feedback`, `SubmissionFence` and the existing first-error rule. A pre-issue rejection is unaccepted. A possible issue followed by failure produces a failed accepted receipt and retains owners through a covering marker or quarantine. Never retry a possibly executed write.
7. Retire only on completion evidence, including outstanding maps. Dropping handles or receipts early cannot release active storage. Final idle destruction remains direct on the owning device. No global registry, release channel, background collection or byte quota.

For example, with an eight-byte destination, source offset 4, destination offset 1 and count 3, write `old[0..1]`, `source[4..7]`, `old[4..8]`. For an append whose physical base is 256, read backing bytes `260..263`. The old destination remains independently replayable.

## Backends and readback

Use the existing [Vulkan](../../crates/platform/src/gpu/backends/vulkan/generic/copy.rs), [wgpu](../../crates/platform/src/gpu/backends/wgpu/generic.rs#L1823) and [GL](../../crates/platform/src/gpu/backends/glow/generic/copy.rs) encoders. Keep route selection local to each. A supported usage bit alone is insufficient evidence of an exact operation. Test the backend, adapter, shape, encoding, permitted transfer directions, representation and view requirements together. No new public capability flag. Mixed paths remain `GpuSupport::Emulated` until the [qualification criteria](../contracts/RENDERER_QUALIFICATION.md#ordered-device-copies) are met.

| Backend | Copy and preservation | Ordered read and synchronization |
|---|---|---|
| Vulkan | Use buffer regions including arbitrary legal byte intervals. Check image block, aspect, extent and buffer offset restrictions separately. Expand [combined usage probing](../../crates/platform/src/gpu/backends/vulkan/generic.rs#L970) before choosing an image. Record cold uploads and copies in order. | Copy the requested range to host-visible staging. Order GPU writes → transfer reads → host reads, wait for its fence, invalidate noncoherent mapped ranges with atom alignment, extract requested bytes. Track prior layouts, subresources and aspect transitions and restore the expected sampled layout. Keep command pools and scratch through proof. |
| wgpu | Encode uploads before consumers on the same queue. Whole 64-pixel RGBA8 rows have 256-byte pitch. For 63 pixels use device scratch with padded pitch and 252 active bytes per row or legal single-row commands. Never write over destination gaps. | Extend [linear staging](../../crates/platform/src/gpu/backends/wgpu/completion.rs#L267) to raw subresources. Read enclosing aligned words only, trim both ends. Start each map after submit. Preserve separate mappings per request, unmap once and retire independently even on failure. |
| GLES 3 | Use byte-range buffer copies, PBO pack/unpack, private read FBOs and exact image copies when representable. Copy padded uniforms into a private zero-tailed range if their rounded end could expose adjacent bytes. | Copy to private storage, insert sync, map after signal. Reject null maps and failed unmaps. Verify owning context and preserve all caller state. |
| WebGL 2 | Use the same checked GL transfers where legal, respect element-buffer restrictions and restore actual foreign bindings, pixel store state, browser conversion state and framebuffer selections on every exit. | Poll only. After signal, extract exact bytes with `getBufferSubData`. No client wait loop or positive browser timeout. No native pointer assumptions. |

[GL uniform preparation](../../crates/platform/src/gpu/backends/glow/generic/plan.rs#L130) currently examines adjacent host bytes. For a 12-byte binding in a 16-byte span, bind directly only when the padding is known zero. Otherwise copy exactly 12 GPU bytes into the private 16-byte store, clear four, and reuse the existing version/range cache. Issue the source upload first. The cache must expire with content identity.

For public reads, keep zeroed result allocation before issue and the existing `IGpuSubmission` ownership. Extend [completion resolution](../../crates/platform/src/gpu/endpoint/completion.rs#L112) to resolve exact linear and raw block layouts alongside `PixelRead`. The latter is a color rectangle for screenshots and imports. Preserve picking, channel order and origin. Return active rows with zero prefix and gap bytes through the last active byte. Never export native padding. After success the receipt alone retains the result and permits repeated offset reads. After a failed map or wait, never deliver bytes. Production reads of resident resources cannot fall back to a host candidate. Keep the CPU fixture separate.

### Exact cases that need more than a native copy

- **Unaligned wgpu bytes.** Split aligned interiors when the source and destination align together. For boundary words or differing alignment, use checked temporary exact bytes for the affected range. Group all changed bytes by destination word across rows and slices. For example offsets 1 and 3 share the first word, and 5 and 7 share the second. Read untouched neighbors from the old word once, merge all active lanes, and write the result once. Never let a padded operation access an adjacent logical slice as user data. A whole replacement needs no old bytes, including a short tail. Measure worst-case misalignment separately before considering a compute kernel or additional binding roles.
- **Exact images.** Expand beyond RGBA8 by proven combinations. For a linear-backed texture, address the logical mip, layer, face or shrinking Z slice in bytes. Copy block rows directly between buffers when possible. For image ↔ linear transfers use a checked pack/unpack or temporary exact conversion. RGB expansion must discard only the synthetic alpha on return. Preserve packed, float, integer, sRGB, ETC2/EAC and combined depth/stencil bits. Never reconstruct compressed blocks from sampled colors. The locked wgpu-hal 30.0.1 GLES queue lacks compressed texture-to-buffer support. Preserve tight compressed writes there and test cube and volume routes separately.
- **Mip selection.** [select_mips](../../crates/platform/src/gpu/resource/texture.rs#L425) validates dimensions from the descriptor. Keep the root and selected range alive after replacement. Use Vulkan/wgpu views where possible. For GL use independent interval storage when concurrent selections would conflict. Populate from exact root levels or linear blocks, preserving wgpu's hidden prefix for partial compressed blocks. No mutation of a shared base-level parameter. If sampling requires CPU conversion, prepare the derivative at creation or write while the input is available, including preserved data. Retain the exact fallback for a combination until all later view selections have a legal path. First use may encode a GPU-only derivation in the consuming batch. For wgpu GL compressed data, issue tight writes only after validation, inside the counted issue boundary. No hidden readback, blocking map or standalone submission during draw preparation.
- **Mipmap generation.** Keep [the exact filter](../../crates/platform/src/gpu/resource/texture/mip.rs) until an implementation matches its area weights, sRGB linearization, alpha, rounding and packed output. Stage only the required base, generate the requested levels, preserve all others on device. Allow immediate upload → generation → later read without a caller wait. Preserve internal access for `SAMPLED | COPY_DST` without `COPY_SRC`. Do not substitute a generic filtered blit.
- **Depth.** Raw unpack validates finite values, ranges and unused bits [before any destination change](../../crates/platform/src/gpu/resource/texture/depth.rs). Inspect active texels only. A failed check leaves the old revision and any open append untouched. A prior draw can already have consumed the input, so validation must also work on a resident immutable, transient or writable source.
- **Imports and feedback.** Route exact native imports directly when legal. Otherwise preserve the existing [single pending imported rectangle](../../crates/platform/src/gpu/endpoint/transfer/import.rs), retry identity, reauthorization and browser yield. Multi-plane exported snapshots, existing completed transform-feedback data and query results keep their explicit CPU payloads. Change [store_feedback](../../crates/platform/src/gpu/endpoint/transfer.rs#L382) to upload just the completed prefix, preserve the rest from the previous GPU version and keep the empty fence case. Cover immutable creation from feedback too. Removing automatic feedback capture is outside this proposal.

### Temporary conversion, without a second permanent copy

A conversion may need CPU input. Use an open or still pending upload under a scoped borrow, synthesize checked zeros for an untouched logical zero, or extract from the exact resident version. Never reread an application provider. A ready writable outcome alone does not make device bytes CPU-accessible. For a partial native destination keep preservation on the GPU even when the patch has to be staged.

A native conversion can force a synchronous round trip. Extend the existing private staging slot used by imports. It can own one in-flight prerequisite at a time, including an exact version, range or box, conversion layout, temporary storage and its own proof. Capture only data being read, which may include a prior revision for preserving edge words. Never retain a destination handle or permission to write. Process multiple prerequisites sequentially. Keep completed bytes for this invocation only, except for the existing import retry.

- Reserve storage, owners and a covering proof before starting a private read. Use its own `IssueState`. Private staging never marks the public write as attempted. Resolve after proven completion. If validation fails, reject with the original status, including malformed depth. No public destination changed.
- Native staging uses the existing bounded `COPY_WAIT_NS`. If it expires, reject the write with `RENDER_E_BUSY`, keep the pending proof and mark an ordinary conversion for discard on proven completion. A failed wait or map returns `RENDER_E_BACKEND`. A failed wait retains storage until proven safe. A failed map after proven completion releases it. A possibly issued read with no proof requires a covering marker or terminal quarantine. No missing proof can signal success. A rejected call has no pollable public write. A timeout here is a new possible delay on an emulated native path. Measure and document it.
- On retry reauthorize both endpoints, recapture their current revisions and recompute the layout. Reuse only an existing imported read matching its live weak owner, exact revision, rectangle and compatible packing. Supersede any mismatch permanently. Drain or retire the previous read before using its slot, preserving normal import retry and abandonment behavior. Skip this staging slot entirely on normal native copies and explicit host reads. The latter own independent results and proofs.
- After any private read or other external work, ensure the captured revisions, ranges and target authorization still match before taking the final edit borrow. Discard stale data. Then pass the prepared bytes or native source once to `issue_copy`. Only the public issue boundary can produce a failed accepted write.

For WebGL ordinary operations must work consecutively in one turn. Prefer PBO and buffer copies. For a genuinely CPU-dependent operation, an ordered synchronous extraction from an already issued exact buffer can stall JavaScript even if the original writer finished. Treat that stall as a measured cost. No new mandatory `RENDER_E_BUSY` retry for ordinary copies. Do not spin awaiting a future browser event. Ordinary browser conversion must bypass the pending-import slot so it cannot displace or wait on unrelated private work. If a combination needs one, keep its existing implementation until the synchronous contract can be met. This includes crossing from a newly written single-level image to an array or mip and back. Explicit public reads stay asynchronous. Each migration must test both directions across old and new storage, including a resident source after all authoring bytes are gone.

## Append and upload lifetime

The [append cursor](../../crates/platform/src/gpu/resource/buffer.rs#L251) initially keeps reusable CPU capacity. This eliminates retained duplicate **contents** after successful consumption but does not save the capacity of the three reserved vectors. Initial capacity remains 4 KiB each, clamped to the smaller device limit. The borrowed slice must be consumed before returning. Writing directly to mapped storage would still copy the application bytes once.

1. Keep the [three slot reservations](../contracts/GPU_RENDERING.md#shared-upload-storage) at device creation. Align vertex starts to four and uniform starts to 256, zero gaps and initialize the native tail. Keep logical lengths separate. Freeze only at first validated consumption, including a successful copy path. Multiple passes can append before this point.
2. Grow repeatedly in one recording. Reserve the replacement before swapping, normally double the largest capacity and satisfy the request within the physical limit. Let smaller slots catch up on selection. Entries already returned still name the allocation that contains them. A fourth allocation can be live when all slots are pinned. Never overwrite it by counting frames.
3. Mark the old version as `DisplacedAppend` only after replacement reservation succeeds. Keep `transient()` true for both append kinds. When a slot is displaced, drop any cleared scratch immediately. Keep unsubmitted bytes for a recorded block or later copy until its first upload commits. At commit, clear the vector if still in the pool and drop it otherwise. A retained slice remains a legal transfer source from native storage. Restart with a new identity only when both logical and native owners permit it. No submission callback into a device, no new lookup table.
4. Commit input consumption at the actual backend boundary below. Keep immutable upload data retryable on cancellation. Replaying a successful block must reuse its native revision after authoring data disappears. Failed maps, loss and uncertain issue never return unusable storage to the pool.

| Backend | First safe release of input data |
|---|---|
| Vulkan | Successful synchronous mapped initialization and flush at reservation, or [upload publication](../../crates/platform/src/gpu/backends/vulkan/generic/uploads.rs#L208) after accepted submission. Keep the native allocation through final use. |
| GLES / WebGL | The checked, restored upload has committed to the retained native object. Change clean-slot planning and uniform padding so no later step dereferences a discarded input. |
| wgpu | Preserve lazy creation with zero queue submits. Pin the source once in the tentative upload transaction until [submit](../../crates/platform/src/gpu/backends/wgpu/generic.rs#L832) succeeds. On [cancel](../../crates/platform/src/gpu/backends/wgpu/generic/upload.rs#L356) leave it retryable. Release the authoring payload on acceptance, keep command resources through completion, and recycle mapped staging only after successful remap and retirement. |

For wgpu, put the upload commit owner in the temporary upload list, separate from the long-lived native object. Key by the captured revision and deduplicate repeated bindings in the batch. Move it out immediately on successful scoped submission. On cancellation undo only the tentative marker. Keep the original bytes available. If a copy may have been issued and the scope fails, follow the existing device failure path. The executor holds the real native owners through queue completion. A native buffer never needs a reference back to its version.

**Separate experiment after the transfer migration.** Write borrowed input directly to a persistently mapped Vulkan slot, flushing noncoherent ranges before consumption. For wgpu use its mapped staging buffer as the cursor. Batch writes within a mapping generation, unmap only for the consuming copy, keep an unissued staging owner for retry, and remap only after submit. Handle a depth check or byte copy before unmap without assuming a write-only mapping is readable. Prove that path first or keep the scratch vector. Keep the existing GL/WebGL bulk upload unless a measured alternative preserves behavior. No wait or poll on each append and no change to the [two-submission check](../../crates/platform/src/gpu/backends/wgpu/generic.rs#L755). Compare CPU time, peak bytes, remap delays and staging churn. A direct path can move stalls earlier.

## Delivery and evidence

Each row is independently reviewable. Review and agree on the actual changeset before committing. Keep buildable intermediate states. Remove obsolete branches as their last user migrates.

| Step | Change | Required evidence before enabling |
|---|---|---|
| 1 | Add fixture oracle, scoped byte access, logical extents, copy planning and test-only measurements. Retain current behavior. | Differential byte tests and a recorded baseline. No ABI or provider-call change. |
| 2 | Implement native linear readback on Vulkan and GL, generalize wgpu staging, add exact image readback and temporary preflight. | Read back physical data after deliberately omitting the fixture shadow. Check retained, dropped and failed receipts. |
| 3 | Implement native buffer copies, preservation, feedback stores, GL padded bindings, retryable first uploads and native-source fallbacks to every still-legacy texture operation. | Enable removal of persistent buffer vectors only when all source uses pass. Include `NONE`, vertex, uniform and combined usage. No ABI change. Document Rust inspection migration. |
| 4 | Migrate single-level 2D `Rgba8Unorm` images, all four copy directions, mixed legacy operations and cold sources. | No destination-sized host payload or private read for qualified native copies. Run the full native chain through a real draw. |
| 5 | Extend to other formats, mips, arrays, cubes and volumes. Use GPU-linear storage only where needed. Qualify device/adapter combinations individually. | Exact byte and sampled-output comparisons, memory peaks, mip and conversion costs. Explicitly list any remaining legacy combinations. Do not claim complete shadow removal while they remain. |
| 6 | Release consumed append contents, including displaced slots. Delete obsolete candidate builders, CPU length dependencies and production direct-copy fallback. | Old blocks replay and copied transients survive growth, cancellation and early owner drop. No extra work in steady-state drawing. |
| 7 | Optional mapped-append comparison, separately reviewed. | Keep only a measured improvement with identical output, reuse, failure and lifetime behavior. |

### Correctness gates

- Compare randomized small operations with the CPU fixture. Cover three-byte writes, adjacent self-copies, overlap rejection, one-byte ends, full recovery after a failed write, hostile offsets, pitch gaps, zero reads of unwritten storage, and attempted reads of transient handles. Verify readback before overwrite, reverse completion observation, aliasing and owner release.
- Keep [existing transfer tests](../../crates/platform/src/gpu/endpoint/transfer/tests.rs), [three queued pitched revisions](../../crates/platform/src/gpu/testing/transfers.rs), 63/64-pixel rows, nonzero append bases, physical texture-to-vertex pixels, and [browser foreign-state checks](../contracts/RENDERER_QUALIFICATION.md#ordered-device-copies). Exercise odd packed rows, compressed edge blocks, expanding RGB, depth/stencil, sRGB midtones, odd mip extents, selected old views, chain operations without polling and imports after surface replacement.
- Run [creation and append qualification](../contracts/RENDERER_QUALIFICATION.md#same-frame-buffer-updates) including 128 untouched wgpu buffers with zero submissions, one provider pass each, 128 uniforms over four backings with replay, two shared passes, all slots pinned, independent growth, two unfinished graphics submissions and delayed maps.
- Inject allocation failure, provider reentry, cancellation after staging, failure before and after first native issue, missing proof, failed wait then success, map failure, loss and shutdown with live captures. Check first outcome, previous head, cache identity, exact last-owner release and no retry after issue.
- Verify the [lifetime contract](RENDERER_RESOURCE_LIFETIME.md), update [GPU rendering](../contracts/GPU_RENDERING.md) and [qualification](../contracts/RENDERER_QUALIFICATION.md). Record observed adapter and native/emulated path. No passing build stands in for a runtime result.

```sh
for backend in glow vulkan wgpu
do
    NEOCOGI_REPORT_GPU=1 cargo test --locked -p neocogi-platform \
        --no-default-features --features "$backend,test-support" \
        --lib -- --include-ignored --test-threads=1
    cargo test --locked -p neocogi-platform --no-default-features \
        --features "$backend,test-support" --doc
done
cargo test --locked -p neocogi-platform-contracts --lib --tests
cargo test --locked -p neocogi-platform-contracts --doc
cargo test --locked -p neocogi-typed-buffer-tests
cargo test --locked -p neocogi-platform --no-default-features \
    --features glow,test-support --test gpu_allocations -- --test-threads=1
cargo xtask test-browser
```

Update [the old 63/64-pixel counter assertion](../../crates/platform/src/platform/window/tests.rs#L202) to count direct native, GPU scratch and CPU conversions separately. The old expectation of two direct calls for a 63-pixel wgpu row must no longer mask a host fallback. Keep compile-fail authority checks in the contract doctests.

Also run Vulkan validation, wgpu on Vulkan and GL, native GLES, real Chromium WebGL 2 and the native gallery. Record unavailable coverage as pending. Compare dynamic `min-size` builds on AC with identical assets, settings and alternating order. Keep performance profiling separate from FPS measurements. Track the 768 KiB target as advisory.

### Measurements that decide whether to keep the design

1. Compare cold and warmed 4 KiB and 16 MiB buffer copies, full replacements and a three-byte edit near the middle. Include a pinned previous version and repeated reads. Measure issue time and end-to-end completion separately.
2. Run repeated buffer → RGBA8 texture → texture → writable buffer → draw, with tight and pitched rows. Compare actual output bytes. Separate a native path, an exact conversion and a deliberately difficult misaligned route. Measure bytes staged both ways, number of queue submissions, forced waits, callback latency and peak simultaneous CPU and GPU allocations.
3. Count temporary host bytes, retained initialized bytes and cleared capacity separately in test builds only. Verify zero full-size CPU destination construction and zero private host reads in the qualified native chain. Include native memory for derived images. No production accounting system.
4. Repeat the AC workload set, capture fixed frames, report FPS, p95 frame times, perf task-clock, library sizes and production/test/example line deltas. Investigate a recurring slow path or new draw-time readback before enabling it. Stop at the simpler representation wherever a more elaborate one fails to improve measured cost.
