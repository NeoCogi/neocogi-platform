//! Direct public ownership and immutable native resource versions.
//! Each public object owns its state until final release or device shutdown.
//! Recorded draws keep only the exact immutable versions that they use.
mod buffer;
mod link;
pub(crate) mod metadata;

mod texture;
#[cfg(feature = "vulkan")]
pub(crate) use texture::depth::planes;
pub(crate) use texture::{TextureObject, TextureUpload, texture_bytes};
pub(crate) use texture::{sampled_format, sampled_support, sampled_type};
pub(crate) use texture::{depth, mip, partial_blocks, physical_format};
mod storage;
pub(crate) use storage::ContentKey;
mod geometry;
#[cfg(test)]
pub(crate) use geometry::VALIDATED;
pub(crate) use geometry::{Geometry, IndexData, VertexInputs, validate_primitive};
pub(crate) use geometry::{primitive_list, Ramp};

pub(crate) mod attachment;
pub(crate) mod batch;

pub(crate) use buffer::{BufferObject, BufferSource};

use crate::gpu::{abi::*};
use crate::render::shader::Shader;
#[cfg(test)]
use neocogi_com_sdk::com_object;
use neocogi_com_sdk::{
    ComResult, ComBox, ComInterface, ComArc, ComRef, NcOutputBuffer, NcStatus, NC_E_DROPPED, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE,
};
use crate::gpu::native::{NativeResources, NativeSlot, check_core};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

/// Bounded one-way output reads keep codec scratch separate from owned payload admission.
pub const SOURCE_CHUNK: usize = 64 * 1024;

use crate::gpu::{target::SurfaceTarget, record::Block};
use crate::render::source::DriverIdentity;

pub(crate) mod handle;
pub(crate) use handle::Payload;

/// Mutable storage for one target. Existing returned images outlive this entry.
pub(crate) struct SurfaceRecord<B: NativeResources> {
    /// Construction identity remains shared with sealed blocks after surface release.
    pub(crate) target: Rc<SurfaceTarget<B>>,
    /// A framebuffer observes the drawable instead of storing dimensions.
    pub(crate) image_size: Option<Size>,
    /// Updated only after rendering and retirement both succeed.
    pub(crate) completed: Option<ComArc<ITextureAbi>>,
}

/// Mint a storage identity independently of any handle or payload borrow.
fn next_content_key(last: &mut u64) -> Result<ContentKey, NcStatus> {
    *last = last.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
    Ok(ContentKey { storage: *last, revision: 0 })
}

/// Private storage identities, shutdown notifications and reusable blits.
pub(crate) struct ResourceManager<B: NativeResources> {
    /// Device-local monotonically allocated storage identities. Never reused on collection.
    last_storage: u64,
    /// Most recently used first. Slot zero owns the only append cursor.
    /// An older allocation displaced by growth lives with its remaining users.
    pub(crate) appends: [Rc<BufferVersion<B>>; APPEND_BUFFER_COUNT],
    /// One private blit program for the window and at most one per output format.
    /// A window has a distinct coordinate convention and uses a separate program.
    pub(crate) blits: Vec<Rc<BlitResources<B>>>,
    /// Revokes any surviving public owners during device teardown.
    lifetime: handle::Lifetime,
    /// The last accepted contents, shared by every use of the same storage.
    pub(crate) images: attachment::Images,
}

/// Public texture registration has a lifetime independent of native image captures.
pub(crate) enum TextureRecord<B: NativeResources> {
    /// A native, single-level image. Keep export usage on this registration
    /// independently of any internal use of the physical image.
    Native {
        /// Actual native allocation and physical lifetime.
        image: Rc<B::Image>,
        /// Only the usages explicitly authorized by the host.
        usage: GpuTextureUsage,
    },
    /// Canonical multi-plane payload, shared by imports of this revision.
    Packed(Rc<attachment::Snapshot>),
}

impl<B: NativeResources> TextureRecord<B> {
    /// Exports are immutable and never include a writer usage.
    pub(crate) fn desc(&self) -> GpuTextureDesc {
        match self {
            Self::Native { image, usage } => GpuTextureDesc {
                usage: *usage,
                ..GpuTextureDesc::sampled_2d(B::image_size(image), B::image_format(image), GpuTextureUpdate::Device)
            },
            Self::Packed(snapshot) => snapshot.desc,
        }
    }
    /// The device authenticated this registration before inspecting it.
    /// Packed snapshots own only bytes. Native images also bind a physical core.
    pub(crate) fn compatible(&self, core: &Rc<B::Core>) -> bool {
        match self {
            Self::Native { image, .. } => crate::gpu::native::physical::Image::belongs_to(&**image, core),
            Self::Packed(_) => true,
        }
    }

    /// A convenience image surface always holds one native D2 image.
    pub(crate) fn native(&self) -> Result<Rc<B::Image>, NcStatus> {
        match self {
            Self::Native { image, .. } => Ok(image.clone()),
            Self::Packed(_) => Err(RENDER_E_UNSUPPORTED),
        }
    }
}

/// Immutable handles own their current version. Draws can outlive them.
macro_rules! resource_object {
    ($name:ident,$version:ident) => {
        /// The handle owns this payload directly.
        pub(crate) struct $name<B: NativeResources> {
            /// Draws retain this version independently of the handle.
            pub(crate) current: Rc<$version<B>>,
        }
    };
}
resource_object!(SamplerObject, SamplerVersion);
resource_object!(ShaderObject, ShaderVersion);
resource_object!(PipelineObject, PipelineVersion);

/// Allocate an exclusive inert handle and install its private value atomically.
macro_rules! register {
    ($method:ident,$abi:ident,$value:ident) => {
        /// Move the value into the returned handle.
        pub(crate) fn $method(&mut self, identity: DriverIdentity, value: $value<B>) -> Result<ComBox<$abi>, NcStatus> {
            Ok(self.prepare::<$abi>(identity)?.commit(value))
        }
    };
}

impl<B: NativeResources> ResourceManager<B> {
    /// Reserve all three CPU buffers before the device reserves their native peers.
    pub(crate) fn new(core: &Rc<B::Core>) -> Result<Self, NcStatus> {
        let mut last_storage = 0;
        let initial = buffer::initial_capacity::<B>(core);
        let mut slot = || BufferVersion::scratch(core, next_content_key(&mut last_storage)?, initial);
        let appends = [slot()?, slot()?, slot()?];
        Ok(Self {
            last_storage,
            appends,
            blits: Vec::new(),
            lifetime: Default::default(),
            images: Default::default(),
        })
    }
    /// Consume an identity before constructing storage. A failed admission leaves a gap.
    pub(crate) fn content_key(&mut self) -> Result<ContentKey, NcStatus> {
        next_content_key(&mut self.last_storage)
    }
    /// Authenticate the shader registration and the selected physical device.
    pub(crate) fn shader(&self, core: &Rc<B::Core>, shader: ComRef<'_, IGpuShaderAbi>) -> Result<Rc<ShaderVersion<B>>, NcStatus> {
        let value = self.get(shader)?;
        if !Rc::ptr_eq(core, &value.read().current.core) {
            return Err(RENDER_E_OWNER);
        }
        Ok(value.read().current.clone())
    }

    /// Publish the visible descriptor, including any restricted import rights.
    pub(crate) fn register_gpu_texture(&mut self, identity: DriverIdentity, value: TextureObject<B>) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
        let desc = value.texture()?.desc();
        Ok(self.prepare::<IGpuTextureAbi>((identity, desc))?.commit(value))
    }
    register!(register_sampler, IGpuSamplerAbi, SamplerObject);
    register!(register_shader, IGpuShaderAbi, ShaderObject);
    register!(register_pipeline, IGpuPipelineAbi, PipelineObject);
    /// Register a native image after the device has checked physical ownership.
    pub(crate) fn import_texture(
        &mut self,
        identity: DriverIdentity,
        core: &Rc<B::Core>,

        record: &TextureRecord<B>,
    ) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
        let desc = record.desc();
        if !desc.usage.valid() {
            return Err(RENDER_E_PERMISSION);
        }
        desc.texture_bytes(MAX_IMAGE_BYTES as u64)?;
        let contents = match record {
            TextureRecord::Native { image, .. } => TextureContents::Imported { image: image.clone() },
            TextureRecord::Packed(snapshot) => TextureContents::Packed(snapshot.clone()),
        };

        let current = Rc::new(TextureVersion::<B> {
            key: self.content_key()?,
            core: core.clone(),
            native: NativeSlot::default(),
            desc,
            contents,
            dirty: Cell::new(false),
        });
        self.register_gpu_texture(identity, TextureObject::imported(current))
    }
}
/// Reserves initialized bytes without panicking on allocation failure.
pub(crate) fn zeroed(len: usize) -> Result<Vec<u8>, NcStatus> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

/// Copy exact bounded input and recheck the source length.
pub(crate) fn read_bytes(source: ComRef<'_, IGpuDataSourceAbi>, dest: &mut [u8]) -> Result<(), NcStatus> {
    let mut output = NcOutputBuffer::new();
    for (i, chunk) in dest.chunks_mut(SOURCE_CHUNK).enumerate() {
        let offset = i * SOURCE_CHUNK;
        let wanted = chunk.len();
        source.read(output.output(offset as u64, wanted)).into_result()?;
        if output.len() != wanted {
            return Err(NC_E_INVALID_ARG);
        }
        chunk.copy_from_slice(output.as_slice());
    }
    let actual = source.byte_count().into_result()?;
    if actual != dest.len() as u64 {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(())
}

/// Checks all open enum values before they can reach a backend state mapping.
pub(crate) fn sampler_desc(desc: GpuSamplerDesc) -> Result<(), NcStatus> {
    if [desc.min_filter, desc.mag_filter]
        .iter()
        .any(|filter| !matches!(*filter, GpuFilter::Nearest | GpuFilter::Linear))
        || [desc.address_u, desc.address_v, desc.address_w]
            .iter()
            .any(|address| !matches!(*address, GpuAddressMode::Clamp | GpuAddressMode::Repeat | GpuAddressMode::Mirror))
        || !matches!(desc.mipmap_filter, GpuMipmapFilter::None | GpuMipmapFilter::Nearest | GpuMipmapFilter::Linear)
        || !desc.min_lod.is_finite()
        || !desc.max_lod.is_finite()
        || desc.min_lod > desc.max_lod
        || matches!(desc.compare, neocogi_com_sdk::ComOption::Some(op) if op.0 > GpuCompare::Always.0)
    {
        return Err(NC_E_INVALID_ARG);
    }

    Ok(())
}

/// A pending upload can outlive the borrow used for its preparation.
/// A transaction shares only this owner and drops its handle on cancellation.
#[derive(Clone)]
pub(crate) struct InitialData(Rc<RefCell<PayloadState>>);

/// Only a pooled vector survives successful upload. A displaced slot
/// cannot return to the pool even if its last logical reader disappears.
enum PayloadState {
    /// An immutable input or a displaced append still awaiting upload.
    Pending(Rc<Vec<u8>>),
    /// Open or sealed prefix, or cleared scratch after native acceptance.
    Pooled(Rc<Vec<u8>>),
    /// An accepted one-shot upload no longer needs its host allocation.
    Resident,
}

impl InitialData {
    /// Move in the exact provider allocation without copying its contents.
    fn new(bytes: Vec<u8>) -> Self {
        Self(Rc::new(RefCell::new(PayloadState::Pending(Rc::new(bytes)))))
    }

    /// Reserve both owners once per capacity, independent of append count.
    fn pooled(bytes: Vec<u8>) -> Self {
        Self(Rc::new(RefCell::new(PayloadState::Pooled(Rc::new(bytes)))))
    }

    /// No other owner may borrow the bytes during append or restart.
    fn cursor(&self) -> std::cell::RefMut<'_, Vec<u8>> {
        std::cell::RefMut::map(self.0.borrow_mut(), |state| {
            let PayloadState::Pooled(bytes) = state else { unreachable!("displaced append cursor") };
            Rc::get_mut(bytes).expect("open append cannot be prepared")
        })
    }

    /// End the borrow before entering any driver or provider code.
    pub(crate) fn pin(&self) -> Option<Rc<Vec<u8>>> {
        match &*self.0.borrow() {
            PayloadState::Pending(data) | PayloadState::Pooled(data) => Some(data.clone()),
            PayloadState::Resident => None,
        }
    }

    /// Keep unsubmitted bytes for every earlier capture. Already consumed
    /// storage needs no future upload and can return its capacity immediately.
    fn displace(&self) {
        let mut state = self.0.borrow_mut();
        let PayloadState::Pooled(bytes) = &*state else { unreachable!("displaced twice") };
        *state = if bytes.is_empty() { PayloadState::Resident } else { PayloadState::Pending(bytes.clone()) };
    }

    /// Preparation releases every temporary byte pin before publication.
    /// Clear a pooled vector exactly once at commit and keep native lengths.
    pub(crate) fn commit(&self) {
        let mut state = self.0.borrow_mut();
        match &mut *state {
            PayloadState::Pooled(bytes) => Rc::get_mut(bytes).expect("upload no longer borrows the prefix").clear(),
            PayloadState::Pending(_) => *state = PayloadState::Resident,
            PayloadState::Resident => {}
        }
    }
}

/// A short-lived upload borrow or pin, never exported to the application.
pub(crate) enum InputBytes<'a> {
    /// CPU-authored data or a sealed append.
    Borrowed(&'a [u8]),
    /// Pinned until native preparation has consumed the bytes.
    Pinned(Rc<Vec<u8>>),
}
impl std::ops::Deref for InputBytes<'_> {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        match self {
            Self::Borrowed(data) => data,
            Self::Pinned(data) => data,
        }
    }
}

/// Storage for authored inputs, private geometry and the CPU reference backend.
pub(crate) enum VersionBytes {
    /// Public physical version. No payload is needed for an initial zero
    /// allocation or a private destination written entirely by native commands.
    Device { len: usize, initial: Option<InitialData> },
    /// Static initial data; this allocation is never writable after publication.
    Owned(Vec<u8>),
    /// Fixed initialized authoring/upload capacity reused after all captures end.
    Upload(buffer::UploadBytes),
    /// The logical extent survives clearing or releasing the scratch vector.
    Transient {
        /// First-use data and reusable capacity while this is a pool member.
        data: InitialData,
        /// Valid native prefix, updated by a shared append before sealing.
        len: Cell<usize>,
        /// Logical reservation shared by CPU and GPU, excluding native padding.
        capacity: usize,
    },
}
impl VersionBytes {
    /// Admitted logical size, independent of upload retirement.
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Device { len, .. } => *len,
            Self::Transient { len, .. } => len.get(),
            _ => self.as_slice().len(),
        }
    }
    /// Only authored storage can be inspected without a scoped pin or native read.
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Device { .. } => unreachable!("only authored data has a permanent slice"),
            Self::Owned(bytes) => bytes,
            Self::Upload(bytes) => bytes.bytes(),
            Self::Transient { .. } => unreachable!("append bytes require a scoped pin"),
        }
    }
}

/// Native linear targets. Only geometry can construct the index variant.
#[derive(Clone, Copy, Debug)]
pub enum LinearRole {
    /// Any permitted combination of public operations.
    Buffer(GpuBufferUsage),
    /// Private topology, interpreted by the draw's index format.
    Index,
}

/// Initialization is immediately readable. An ordered write has a single
/// terminal outcome shared by the submitted proof and any recorded snapshots.
/// A later successful retirement cannot turn an inconclusive wait into data.
enum Contents {
    /// Initialized by the CPU before exposure.
    Ready,
    /// Exclusive access ends before the asynchronous queue signals, so
    /// publication of the outcome through a shared version is write-once.
    Submitted(std::cell::OnceCell<Result<(), NcStatus>>),
}

/// An open allocation cannot have a pending native upload. Reuse the
/// space for the byte interval once the backing publishes its prefix.
#[derive(Default)]
enum UploadState {
    /// No native update is pending.
    #[default]
    Clean,
    /// Prepared writes remain dirty until the backend accepts them.
    Dirty(usize, usize),
    /// The current append can accept disjoint writes until sealed.
    Open,
}

/// Immutable buffer version owns its native realization, with no native-to-version back-reference.
pub struct BufferVersion<B: NativeResources> {
    /// Unambiguous even when a completed allocation is rewritten in place.
    pub(crate) key: ContentKey,
    /// Fixes compatible native device/context before first realization.
    pub(crate) core: Rc<B::Core>,
    /// Authority to consume CPU staging bytes for this generation.
    contents: Contents,
    /// Fixed native target. Logical length is the initialized byte length.
    role: LinearRole,
    /// Scoped CPU access only. No borrow crosses a native operation.
    upload: RefCell<UploadState>,
    /// Initialized fixed contents, immutable while any draw or native owner retains this slot.
    pub(crate) bytes: VersionBytes,
    /// Native memoization is private and may only publish backend-validated candidates.
    #[cfg(not(any(feature = "glow", feature = "webgl")))]
    pub(crate) native: NativeSlot<B::Buffer>,
    /// GL retains private padded ranges on this same native slot.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) native: NativeSlot<B::Buffer, Vec<crate::gpu::native::UniformCopy<B::Buffer>>>,
}
/// Immutable sampled version owns either initialized pixels or a directly shared native image.
pub struct TextureVersion<B: NativeResources> {
    /// Unambiguous even when a completed allocation is rewritten in place.
    pub(crate) key: ContentKey,
    /// Driver compatibility/lifetime independent of registration lifetime.
    pub(crate) core: Rc<B::Core>,
    /// Complete admitted logical sampled-image shape.
    pub(crate) desc: GpuTextureDesc,
    /// Complete authored pixels changed after the previous concrete upload.
    dirty: Cell<bool>,
    /// Import keeps no public image COM capability, numeric key, or renderer facade.
    contents: TextureContents<B>,
    /// First use of an imported image can require backend initialization.
    pub(crate) native: NativeSlot<B::Image>,
}

/// How to initialize a fixed image before its first native use.
enum FixedImage {
    /// No allocation until a draw, preservation or a read needs it.
    Zero,
    /// Discardable input. Cancelled preparation leaves it retryable.
    Initial(InitialData),
    /// Only a copy encoder may initialize the private destination.
    /// Its native slot must be present before the head is published.
    Copy,
}

/// Authoritative slot contents; captures freeze pixel storage and imports are always read-only.
enum TextureContents<B: NativeResources> {
    /// A single-level exact physical image. All consumer roles share one
    /// immutable native slot, including the revision produced by a copy.
    Fixed(FixedImage),
    /// Immutable pixels assembled from separate attachment images.
    Packed(Rc<attachment::Snapshot>),
    /// Complete initialized pixels; writes require exclusive idle-slot ownership.
    Pixels(VersionBytes),
    /// A selected interval of a single authored revision. A view never
    /// points to another view. Only direct registrations can be selected.
    Levels {
        /// Keeps canonical CPU bytes immutable across later updates.
        source: Rc<TextureVersion<B>>,
        /// Validated contiguous mip interval relative to the root payload.
        bytes: std::ops::Range<usize>,
        /// Native level where the requested interval begins. wgpu can
        /// require complete blocks at physical level zero.
        #[cfg(feature = "wgpu")]
        base_mip: u32,
    },
    /// Import checks that the image belongs to this core. Only the native image is retained.
    Imported {
        /// Actual independently owned native pixels.
        image: Rc<B::Image>,
    },
}
impl<B: NativeResources> TextureVersion<B> {
    /// Imported images have no CPU contents and reject uploads and CPU reads.
    pub(crate) fn pixels(&self) -> Option<&[u8]> {
        match &self.contents {
            TextureContents::Pixels(bytes) => Some(bytes.as_slice()),
            TextureContents::Packed(snapshot) => Some(&snapshot.bytes),
            TextureContents::Levels { source, bytes, .. } => source.pixels()?.get(bytes.clone()),
            TextureContents::Imported { .. } | TextureContents::Fixed(_) => None,
        }
    }
    /// Backend-only realization input after trusted ordinary-image authentication.
    pub fn imported_image(&self) -> Option<&Rc<B::Image>> {
        match &self.contents {
            TextureContents::Imported { image } => Some(image),
            TextureContents::Pixels(_) | TextureContents::Fixed(_) => None,
            TextureContents::Levels { .. } | TextureContents::Packed(_) => None,
        }
    }
}
/// Immutable sampler version owns its one device-local realization.
pub struct SamplerVersion<B: NativeResources> {
    /// Native instance identity/lifetime, not a backend-name test.
    pub(crate) core: Rc<B::Core>,
    /// Complete immutable filter/address state.
    pub(crate) desc: GpuSamplerDesc,
    /// Shared native state is populated only after successful backend construction.
    pub(crate) native: NativeSlot<B::Sampler>,
}
/// Retain the provider report and decoded program for shader specialization.
pub(crate) struct ShaderCompilation {
    /// Retains the immutable program and writer for linked variants.
    pub(crate) report: ComArc<IShaderCompilationAbi>,
    /// Exact admission identity to check across later writer calls.
    pub(crate) header: ShaderHeader,
    /// Code limit of the original compilation, after entry deduction.
    pub(crate) max_code_bytes: usize,
}

/// Driver-bound validated shader artifacts; pipelines retain these exact immutable dependencies.
pub struct ShaderVersion<B: NativeResources> {
    /// Fixes the resource's creating native instance even before pipeline realization.
    pub(crate) core: Rc<B::Core>,
    /// The shader and every dependent pipeline share the same compilation.
    /// The native receipt alone never retains a COM provider.
    pub(crate) compilation: ShaderCompilation,
    /// Validated code and reflection copied from the renderer-owned compiler.
    pub(crate) artifact: Shader,
}
/// A single logical pipeline can see a different filtering class at each
/// slot. Bound the retained combinations independently of draw count.
/// Prepared commands own their executables until native completion.
const MAX_PIPELINE_VARIANTS: usize = 64;

/// Successful native variants are owned by one immutable pipeline definition.
type PipelineVariants<B> = Vec<(<B as NativeResources>::PipelineKey, Rc<<B as NativeResources>::Pipeline>)>;

/// Complete immutable pipeline definition with resource-local target variants.
pub struct PipelineVersion<B: NativeResources> {
    /// Copied pass compatibility without any surface, storage or extent ownership.
    pub(crate) target_layout: crate::gpu::target::PipelineTarget,
    /// All shader/resources and target variants belong to this compatible native core.
    pub(crate) core: Rc<B::Core>,
    /// Admitted primitive, blend, depth and raster state.
    pub(crate) info: GpuPipelineInfo,
    /// Nonindexed procedural commands need a list for strip/loop/fan order
    /// or to preserve the last provoking vertex of a flat triangle.
    pub(crate) procedural_indices: bool,
    /// A raster pipeline may own a discard-only sibling with its own link and native cache.
    pub(crate) feedback: crate::gpu::feedback::Pipeline<B>,
    /// Logical bindings and the validated physical vertex layout.
    pub(crate) input: crate::gpu::vertex::Input,
    /// Exact reflected stage-local resource declarations.
    pub(crate) bindings: Vec<GpuShaderBinding>,
    /// Immutable validated vertex dependency.
    pub(crate) vertex: Rc<ShaderVersion<B>>,
    /// Immutable validated fragment dependency.
    pub(crate) fragment: Rc<ShaderVersion<B>>,
    /// Blocks share this immutable pipeline. Only its first successful raster
    /// link initializes the pair. No borrow guard spans a writer callback.
    pub(crate) raster: std::cell::OnceCell<link::Raster>,
    /// Required shared memoization; no borrow spans native pipeline construction.
    pub(crate) variants: RefCell<PipelineVariants<B>>,
}

/// One realization rule for each non-variant native resource family.
macro_rules! native_resource {
    ($version:ident,$native:ident,$create:ident) => {
        impl<B: NativeResources> $version<B> {
            /// Reuses or creates this exact version on the checked live preparation core.
            /// Only backend-owned constructors can populate the private native slot.
            pub fn native(&self, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::$native>, String> {
                check_core::<B>(&self.core, preparation)?;
                self.native.realize(|| B::$create(self, preparation))
            }
        }
    };
}
/// Existing backing, if any, and whether it needs a write before use.
/// Checking the dirty bit and taking a reference must happen together.
#[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
type PlannedBacking<T> = (Option<Rc<T>>, bool);

impl<B: NativeResources> BufferVersion<B> {
    /// Return a copy so no borrow follows the range into the driver.
    fn pending_upload(&self) -> Option<(usize, usize)> {
        match *self.upload.borrow() {
            UploadState::Clean => None,
            UploadState::Dirty(start, end) => Some((start, end)),
            UploadState::Open => unreachable!("seal before native preparation"),
        }
    }

    /// Merge edits to the same slot until native preparation succeeds.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu"))]
    pub(super) fn mark_dirty(&self, range: std::ops::Range<usize>) {
        // An empty scratch reservation has no initial payload. Sealing a
        // subsequent append will publish the first nonempty dirty interval.
        if range.is_empty() {
            return;
        }
        let span = match self.pending_upload() {
            Some((start, end)) => UploadState::Dirty(start.min(range.start), end.max(range.end)),
            None => UploadState::Dirty(range.start, range.end),
        };
        self.upload.replace(span);
    }

    /// Called only by a refresh after native and logical ownership checks.
    pub(crate) fn dirty_range(&self) -> std::ops::Range<usize> {
        let (start, end) = self.pending_upload().expect("refresh requires pending bytes");
        start..end
    }

    /// A plan may retain a dirty backing only after checking exclusivity.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
    pub(crate) fn plan_native(&self) -> Result<PlannedBacking<B::Buffer>, String> {
        let dirty = self.pending_upload().is_some();
        Ok((self.native.inspect(dirty)?, dirty))
    }

    /// Publish the exact initialization only at known queue acceptance.
    #[cfg(feature = "vulkan")]
    pub(crate) fn commit_planned(&self, native: &Rc<B::Buffer>) {
        self.native.commit_planned(native);
        self.upload.replace(UploadState::Clean);
        self.commit_input();
    }

    /// Keep a failed upload dirty. Only the exact successful write can publish.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn publish_native(&self, native: &Rc<B::Buffer>) -> Result<(), String> {
        self.native.publish(native)?;
        self.upload.replace(UploadState::Clean);
        self.commit_input();
        Ok(())
    }

    /// Refreshes idle fixed storage before cloning a prepared native owner.
    pub fn native(&self, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::Buffer>, String> {
        check_core::<B>(&self.core, preparation)?;
        #[cfg(feature = "wgpu")]
        if self.native.needs_upload(|native| B::buffer_needs_upload(native, preparation))? {
            self.mark_dirty(0..self.byte_len());
        }
        if self.pending_upload().is_some() {
            self.native.refresh(|native| B::update_buffer(self, native, preparation))?;
        }
        let native = self.native.realize(|| B::buffer(self, preparation))?;
        self.upload.replace(UploadState::Clean);
        Ok(native)
    }
}
impl<B: NativeResources> TextureVersion<B> {
    /// A plan may retain a dirty backing only after checking exclusivity.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
    pub(crate) fn plan_native(&self) -> Result<PlannedBacking<B::Image>, String> {
        let dirty = self.dirty.get();
        Ok((self.native.inspect(dirty)?, dirty))
    }

    /// Publish the exact initialization only at known queue acceptance.
    #[cfg(feature = "vulkan")]
    pub(crate) fn commit_planned(&self, native: &Rc<B::Image>) {
        self.native.commit_planned(native);
        self.dirty.set(false);
        #[cfg(not(feature = "wgpu"))]
        if let Some(input) = self.initial() {
            input.commit();
        }
    }

    /// Keep a failed upload dirty. Only the exact successful write can publish.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn publish_native(&self, native: &Rc<B::Image>) -> Result<(), String> {
        self.native.publish(native)?;
        self.dirty.set(false);
        #[cfg(not(feature = "wgpu"))]
        if let Some(input) = self.initial() {
            input.commit();
        }
        Ok(())
    }

    /// Image handles are stable; only an exclusively reused slot can refresh pixels.
    pub fn native(&self, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::Image>, String> {
        check_core::<B>(&self.core, preparation)?;
        #[cfg(feature = "wgpu")]
        if self.native.needs_upload(|native| B::image_needs_upload(native))? {
            self.dirty.set(true);
        }
        if self.dirty.get() {
            self.native.refresh(|native| B::update_image(self, native, preparation))?;
        }
        let native = self.native.realize(|| B::image(self, preparation))?;
        self.dirty.set(false);
        #[cfg(not(feature = "wgpu"))]
        if let Some(input) = self.initial() {
            input.commit();
        }
        Ok(native)
    }
}
native_resource!(SamplerVersion, Sampler, sampler);
impl<B: NativeResources> SamplerVersion<B> {
    /// Vulkan and wgpu always select a mip. For a non-mipmapped
    /// sampler, retain the sign test for minification but keep the
    /// nearest level at zero. Negative bounds on a view clamp to
    /// magnification at its base. wgpu requires nonnegative bounds.
    #[cfg(any(feature = "vulkan", feature = "wgpu"))]
    pub(crate) fn lod_bounds(&self) -> [f32; 2] {
        let ceiling = if self.desc.mipmap_filter == GpuMipmapFilter::None { 0.25 } else { 32. };
        [self.desc.min_lod, self.desc.max_lod].map(|n| n.clamp(0., ceiling))
    }
}
impl<B: NativeResources> PipelineVersion<B> {
    /// Code for the selected vertex entry after CPU preparation.
    pub fn vertex_code(&self) -> &crate::render::shader::ShaderCode {
        if let Some(code) = self.raster.get().and_then(link::Raster::vertex) {
            return code;
        }
        &self.vertex.artifact.code
    }
    /// Code for the selected fragment entry after CPU preparation.
    pub fn fragment_code(&self) -> &crate::render::shader::ShaderCode {
        if let Some(code) = self.raster.get().and_then(link::Raster::fragment) {
            return code;
        }
        &self.fragment.artifact.code
    }
    /// Target-dependent variants belong to this source, never a global resource-id map.
    pub fn native(&self, key: B::PipelineKey, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::Pipeline>, String> {
        check_core::<B>(&self.core, preparation)?;
        if self.needs_link() {
            return Err("raster shaders were not prepared".into());
        }
        if let Some((_, value)) = self
            .variants
            .try_borrow()
            .map_err(|_| "pipeline variants are busy")?
            .iter()
            .find(|(existing, _)| *existing == key)
        {
            return Ok(value.clone());
        }
        {
            let mut cache = self.variants.try_borrow_mut().map_err(|_| "pipeline variants are busy")?;
            let reserve = cache.len() < MAX_PIPELINE_VARIANTS;
            if reserve {
                cache.try_reserve(1).map_err(|error| error.to_string())?;
            }
        }
        let value = B::pipeline(self, &key, preparation)?;
        let mut cache = self.variants.try_borrow_mut().map_err(|_| "pipeline variants are busy")?;
        // Evict the oldest insertion only after a replacement succeeds.
        // A failed native validation leaves every working variant in place.
        if cache.len() == MAX_PIPELINE_VARIANTS {
            cache.remove(0);
        }
        cache.push((key, value.clone()));
        Ok(value)
    }
}

#[cfg(test)]
mod tests;
#[cfg(all(test, feature = "glow", target_os = "linux"))]
pub(crate) use tests::release_on_header;

#[cfg(all(test, any(feature = "vulkan", all(feature = "glow", target_os = "linux"))))]
pub(crate) mod compiler_tests;

#[cfg(test)]
mod target_tests;

impl<B: crate::gpu::native::NativeResources> BufferVersion<B> {
    /// Identify shared appends independently of the binding mask.
    pub fn transient(&self) -> bool {
        matches!(self.bytes, VersionBytes::Transient { .. })
    }
    /// Selects a native upload target independently of the public descriptor.
    pub fn role(&self) -> LinearRole {
        self.role
    }

}

impl<B: crate::gpu::native::NativeResources> TextureVersion<B> {
    /// Fixed image upload policy determines retained reusable staging capacity.
    pub fn update(&self) -> GpuTextureUpdate {
        self.desc.update
    }
    /// Reads the admitted desc without granting mutation authority.
    pub fn desc(&self) -> GpuTextureDesc {
        self.desc
    }
}

impl<B: crate::gpu::native::NativeResources> SamplerVersion<B> {
    /// Reads the admitted desc without granting mutation authority.
    pub fn desc(&self) -> GpuSamplerDesc {
        self.desc
    }
}

impl<B: crate::gpu::native::NativeResources> ShaderVersion<B> {
    /// Reads the admitted artifact without granting mutation authority.
    pub fn artifact(&self) -> &Shader {
        &self.artifact
    }
}

impl<B: crate::gpu::native::NativeResources> PipelineVersion<B> {
    /// Reads the admitted info without granting mutation authority.
    pub fn info(&self) -> GpuPipelineInfo {
        self.info
    }
    /// Reads the admitted vertex buffers without granting mutation authority.
    pub fn vertex_buffers(&self) -> &[GpuVertexBufferLayout] {
        &self.input.layouts
    }
    /// Reads the admitted attributes without granting mutation authority.
    pub fn attributes(&self) -> &[GpuVertexAttribute] {
        &self.input.attributes
    }
    /// Reads the admitted bindings without granting mutation authority.
    pub fn bindings(&self) -> &[GpuShaderBinding] {
        &self.bindings
    }
    /// Public slots followed by any private, stage-local uniform blocks.
    pub(crate) fn native_bindings(&self) -> impl Iterator<Item = GpuShaderBinding> {
        let public = self.bindings().iter().copied();

        public.chain(self.metadata_bindings())
    }
    /// Reads the admitted vertex without granting mutation authority.
    pub fn vertex(&self) -> &Rc<ShaderVersion<B>> {
        &self.vertex
    }
    /// Reads the admitted fragment without granting mutation authority.
    pub fn fragment(&self) -> &Rc<ShaderVersion<B>> {
        &self.fragment
    }
}

/// Cached drawing resources for one device's transfers into a specific target format.
/// Cached per-format state. Transient inputs are owned only by their commands.
pub(crate) struct BlitResources<B: NativeResources> {
    /// None selects presentation. Other entries are keyed by the destination format.
    pub(crate) output: Option<GpuTextureFormat>,
    /// Synthetic destination shared by recording and validation, never a public surface.
    pub(crate) target: Rc<SurfaceTarget<B>>,
    /// The one program reads a sampler and the source/destination transform.
    pub(crate) pipeline: ComBox<IGpuPipelineAbi>,
    /// Clamp-to-edge nearest and linear filtering, respectively.
    pub(crate) samplers: [ComBox<IGpuSamplerAbi>; 2],
}
