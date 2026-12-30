//! Device-local registrations and immutable native resource versions.
//! A handle owns a lifetime marker. The manager owns the mutable storage.
//! Recorded draws keep only the exact immutable versions that they use.
mod buffer;
mod fetch;
mod link;
pub(crate) mod metadata;
mod page;
mod texture;
#[cfg(feature = "vulkan")]
pub(crate) use texture::depth::planes;
pub(crate) use texture::{TextureObject, TextureUpload, texture_bytes};
pub(crate) use texture::{sampled_format, sampled_support, sampled_type};
pub(crate) use texture::{depth, mip, partial_blocks, physical_format};
mod storage;
pub(crate) use storage::ContentKey;
use storage::VersionedStorage;
mod geometry;
#[cfg(test)]
pub(crate) use geometry::VALIDATED;
pub(crate) use geometry::{Geometry, IndexData, VertexBuffers, VertexInputs, validate_primitive};
pub(crate) use geometry::{primitive_list, Ramp};

pub(crate) mod attachment;
pub(crate) mod batch;
pub(crate) use page::Page;
pub(crate) use buffer::{BufferObject, BufferSource, Creation};

use crate::gpu::{
    abi::*,
    budget::{Account, ByteCharge, ResourceCharge},
};
use crate::render::shader::Shader;
use neocogi_com_sdk::{
    ComResult, com_object, ComBox, ComInterface, ComArc, ComRef, NcOutputBuffer, NcStatus, NC_E_DROPPED, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY,
    NC_E_OUT_OF_RANGE,
};
use crate::gpu::native::{NativeResources, NativeSlot, check_core};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::{Rc, Weak},
};

/// Shared maximum logical slot capacity for linear buffers and texture pixels.
pub const MAX_BUFFER_BYTES: usize = MAX_IMAGE_BYTES;
/// Bounded one-way output reads keep codec scratch separate from owned payload admission.
pub const SOURCE_CHUNK: usize = 64 * 1024;

use crate::gpu::{target::SurfaceTarget, record::Block};
use crate::render::source::DriverIdentity;

/// Inert handles contain neither device access nor the mutable resource.
/// The device supplies its own identity at registration.
macro_rules! handle {
    ($name:ident,$interface:ident,$ownership:ident) => {
        #[com_object(persist=false,interfaces($interface),ownership=$ownership)]
        /// Only this public object keeps its registration live.
        struct $name {
            /// Opaque compatibility metadata.
            identity: DriverIdentity,
            /// Distinguishes successive objects placed at the same address.
            _lifetime: Rc<Registration>,
        }
        impl $interface for $name {}
        impl IRenderDriverBound for $name {
            fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
                ComResult::Ok(self.identity.clone())
            }
        }
    };
}
handle!(BufferHandle, IGpuBuffer, exclusive);
handle!(GpuTextureHandle, IGpuTexture, exclusive);
handle!(PageHandle, IGpuBufferPage, exclusive);
handle!(GeometryHandle, IGpuGeometry, exclusive);
handle!(ShaderHandle, IGpuShader, exclusive);
handle!(SamplerHandle, IGpuSampler, exclusive);
handle!(PipelineHandle, IGpuPipeline, exclusive);

/// Each live handle owns one registration. The table shares only a counter
/// token with them, so its strong count detects drops without any callback,
/// mutable flag or reference to the device. Weak bindings do not affect it.
pub(crate) struct Registration {
    /// One additional strong reference per live entry in this specific table.
    _live: Rc<()>,
}

/// An address is only a table index. The weak marker disambiguates reuse.
pub(crate) struct Binding<I> {
    /// Canonical object address shared by its interface projections.
    object: usize,
    /// Never points into the version that may need Rc::get_mut for a write.
    lifetime: Weak<Registration>,
    /// The interface determines which table can resolve this binding.
    interface: std::marker::PhantomData<fn() -> I>,
}
impl<I> Clone for Binding<I> {
    fn clone(&self) -> Self {
        Self {
            object: self.object,
            lifetime: self.lifetime.clone(),
            interface: std::marker::PhantomData,
        }
    }
}
impl<I> Binding<I> {
    /// Old bindings cannot name a new object even when an allocator reuses an address.
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.object == other.object && Weak::ptr_eq(&self.lifetime, &other.lifetime)
    }
    /// Dropping the sole public owner immediately invalidates the binding.
    pub(crate) fn live(&self) -> bool {
        self.lifetime.strong_count() != 0
    }
}

/// Every table has the same address lookup and weak generation checks.
/// The index never owns or erases a payload. Positions are private and
/// only valid during the current borrow of the table.
#[derive(Default)]
struct Registrations {
    /// Private address to dense position. No foreign callbacks on lookup.
    positions: HashMap<usize, usize>,
    /// Reverse mapping and lifetime of the handle at each position.
    keys: Vec<(usize, Weak<Registration>)>,
    /// The index owns one reference, each live handle one more.
    live: Rc<()>,
}
impl Registrations {
    /// Reserve both directions before publishing a value.
    fn reserve(&mut self, n: usize) -> Result<(), NcStatus> {
        self.positions.try_reserve(n).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.keys.try_reserve(n).map_err(|_| NC_E_OUT_OF_MEMORY)
    }
    /// Replacement in place is possible if the allocator has already
    /// reused an expired address. Old bindings still hold the old marker.
    fn install(&mut self, address: usize, marker: Weak<Registration>) -> usize {
        let position = *self.positions.entry(address).or_insert(self.keys.len());
        if position == self.keys.len() {
            self.keys.push((address, marker));
        } else {
            debug_assert_eq!(self.keys[position].1.strong_count(), 0);
            self.keys[position].1 = marker;
        }
        position
    }
    /// Authenticating a direct handle requires a live local registration.
    fn lookup(&self, address: usize) -> Result<usize, NcStatus> {
        // Consecutive appends and draws often use the most recently registered
        // page or view. Check the dense tail before hashing its address. A
        // swap removal can change the tail, so both paths use the current
        // key table and the same liveness and generation checks.
        let i = match self.keys.last() {
            Some((last, _)) if *last == address => self.keys.len() - 1,
            _ => *self.positions.get(&address).ok_or(RENDER_E_OWNER)?,
        };
        if self.keys[i].1.strong_count() == 0 {
            return Err(RENDER_E_OWNER);
        }
        Ok(i)
    }
    /// A saved binding also requires the exact generation.
    fn resolve(&self, address: usize, lifetime: &Weak<Registration>) -> Result<usize, NcStatus> {
        let i = self.lookup(address).map_err(|_| NC_E_DROPPED)?;
        if !Weak::ptr_eq(&self.keys[i].1, lifetime) {
            return Err(NC_E_DROPPED);
        }
        Ok(i)
    }
    /// The counter skips all scans until the last owner of some entry drops.
    fn has_dropped(&self) -> bool {
        self.keys.len() + 1 > Rc::strong_count(&self.live)
    }
    /// Remove a dead key and return the exact index to swap-remove in
    /// the typed vector. New temporary objects are normally at the tail.
    /// A destructor can release a handle we already examined. Wrap around
    /// only if the count still indicates another dead registration.
    fn take_dead(&mut self, cursor: &mut usize) -> Option<usize> {
        if !self.has_dropped() {
            return None;
        }
        // Staged attachment tables borrow registrations minted by the
        // committed table. The counter is only a hint there, so even a
        // full all-live scan must terminate.
        for _ in 0..self.keys.len() {
            if *cursor == 0 {
                *cursor = self.keys.len();
            }
            *cursor -= 1;
            if self.keys[*cursor].1.strong_count() != 0 {
                continue;
            }
            let (address, _) = self.keys.swap_remove(*cursor);
            self.positions.remove(&address);
            if let Some((moved, _)) = self.keys.get(*cursor) {
                *self.positions.get_mut(moved).expect("registered tail") = *cursor;
            }
            return Some(*cursor);
        }
        None
    }
}

/// Private values remain in a contiguous, statically typed allocation.
/// Entries and keys always use the same order. All mutation requires the
/// device borrow and no client code runs between their paired mutations.
pub(crate) struct Table<I, T> {
    /// Shared lookup implementation for every resource kind.
    index: Registrations,
    /// Values released on collection or when the device dies.
    entries: Vec<T>,
    /// Test admission failure before any registration is visible.
    #[cfg(test)]
    pub(crate) fail_next_reservation: bool,
    /// Distinguish COM registrations from private storage keys.
    interface: std::marker::PhantomData<fn() -> I>,
}
impl<I, T> Default for Table<I, T> {
    fn default() -> Self {
        Self {
            index: Registrations::default(),
            entries: Vec::new(),
            #[cfg(test)]
            fail_next_reservation: false,
            interface: std::marker::PhantomData,
        }
    }
}
impl<I, T> Table<I, T> {
    /// Mint one distinct generation. No public handle exposes this marker.
    pub(crate) fn registration(&self) -> Rc<Registration> {
        Rc::new(Registration { _live: self.index.live.clone() })
    }
    /// Reserve before installing either half of a two-table registration.
    fn reserve(&mut self) -> Result<(), NcStatus> {
        #[cfg(test)]
        if std::mem::take(&mut self.fail_next_reservation) {
            return Err(NC_E_OUT_OF_MEMORY);
        }
        self.index.reserve(1)?;
        self.entries.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)
    }
    /// Install after reservation without a fallible step or client call.
    fn install(&mut self, object: usize, marker: Weak<Registration>, value: T) {
        let i = self.index.install(object, marker);
        if i == self.entries.len() {
            self.entries.push(value)
        } else {
            self.entries[i] = value
        }
    }
    /// A clean table skips both the index scan and any payload access.
    fn has_dropped(&self) -> bool {
        self.index.has_dropped()
    }
    /// Remove dead registrations before charging more resources.
    pub(crate) fn collect(&mut self) {
        self.collect_with(|_| ());
    }
    /// Notify dependent caches only after index and values agree.
    fn collect_with(&mut self, mut removed: impl FnMut(&T)) {
        let mut cursor = self.entries.len();
        while let Some(i) = self.index.take_dead(&mut cursor) {
            removed(&self.entries.swap_remove(i));
        }
    }
}
impl<I: ComInterface, T> Table<I, T> {
    /// Keep the table exclusively borrowed between reservation and installation.
    /// Dropping the private handle instead leaves both index and entries unchanged.
    pub(crate) fn reserve_handle(&mut self, handle: ComArc<I>, marker: Weak<Registration>) -> Result<impl FnOnce(T) -> ComArc<I> + '_, NcStatus> {
        self.reserve()?;
        Ok(move |record| {
            self.install(handle.as_com_ref().as_raw().object as usize, marker, record);
            handle
        })
    }
    /// Only locally constructed handles are registered.
    pub(crate) fn insert(&mut self, handle: ComRef<'_, I>, marker: Weak<Registration>, value: T) -> Result<Binding<I>, NcStatus> {
        let object = handle.as_raw().object as usize;
        self.reserve()?;
        self.install(object, marker.clone(), value);
        Ok(Binding {
            object,
            lifetime: marker,
            interface: std::marker::PhantomData,
        })
    }
    /// Direct arguments must be live local objects.
    pub(crate) fn get(&self, handle: ComRef<'_, I>) -> Result<&T, NcStatus> {
        Ok(&self.entries[self.index.lookup(handle.as_raw().object as usize)?])
    }
    /// Borrow storage only after the last provider or destructor callback.
    pub(crate) fn get_mut(&mut self, handle: ComRef<'_, I>) -> Result<&mut T, NcStatus> {
        Ok(&mut self.entries[self.index.lookup(handle.as_raw().object as usize)?])
    }
    /// Save a weak typed reference across calls.
    pub(crate) fn binding(&self, handle: ComRef<'_, I>) -> Result<Binding<I>, NcStatus> {
        let object = handle.as_raw().object as usize;
        let i = self.index.lookup(object)?;
        Ok(Binding {
            object,
            lifetime: self.index.keys[i].1.clone(),
            interface: std::marker::PhantomData,
        })
    }
    /// Recheck the generation at draw time.
    pub(crate) fn resolve(&self, key: &Binding<I>) -> Result<&T, NcStatus> {
        Ok(&self.entries[self.index.resolve(key.object, &key.lifetime)?])
    }
    /// Resolve the original binding after possible movement or address reuse.
    pub(crate) fn resolve_mut(&mut self, key: &Binding<I>) -> Result<&mut T, NcStatus> {
        Ok(&mut self.entries[self.index.resolve(key.object, &key.lifetime)?])
    }
    /// Check a live registration using the same rule as direct lookup.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn contains(&self, key: usize) -> bool {
        self.index.lookup(key).is_ok()
    }
}

/// Mutable storage for one target. Existing returned images outlive this entry.
pub(crate) struct SurfaceRecord<B: NativeResources> {
    /// Construction identity remains shared with sealed blocks after surface release.
    pub(crate) target: Rc<SurfaceTarget<B>>,
    /// A framebuffer observes the drawable instead of storing dimensions.
    pub(crate) image_size: Option<Size>,
    /// Updated only after rendering and retirement both succeed.
    pub(crate) completed: Option<ComArc<ITextureAbi>>,
}

/// No device reference or execution facilities. Each table is local to its owner.
pub(crate) struct ResourceManager<B: NativeResources> {
    /// Device-local monotonically allocated storage identities. Never reused on collection.
    last_storage: u64,
    /// One private blit program for the window and at most one per output format.
    /// A window has a distinct coordinate convention and uses a separate program.
    pub(crate) blits: Vec<Rc<BlitResources<B>>>,
    /// Bounded converted streams identified by immutable pipeline and source revision.
    converted: Vec<fetch::Converted<B>>,
    /// Public registrations may expire while captures still hold a page.
    pub(crate) buffers: Table<IGpuBufferAbi, BufferObject<B>>,
    /// Registered generation snapshots, including independent upload writers.
    pub(crate) pages: Table<IGpuBufferPageAbi, Page<B>>,
    /// Builders retain sealed blocks independently of their original owners.
    pub(crate) batches: Table<IRenderBatchAbi, batch::Builder<B>>,
    /// Mutable bytes live only here until first consumption.
    pub(crate) writers: page::Writers<B>,
    /// Meshes pin the precise vertex versions selected at creation or retarget.
    pub(crate) geometries: Table<IGpuGeometryAbi, Geometry<B>>,
    /// Formatted image storage is never a linear buffer registration.
    pub(crate) gpu_textures: Table<IGpuTextureAbi, TextureObject<B>>,
    /// Public registrations name completed images owned by this device.
    pub(crate) textures: Table<ITextureAbi, Rc<TextureRecord<B>>>,
    /// Simulate a recoverable failure of the next export's COM allocation.
    #[cfg(test)]
    pub(crate) fail_export_handle: bool,
    /// Immutable sampler registrations.
    pub(crate) samplers: Table<IGpuSamplerAbi, SamplerObject<B>>,
    /// Validated artifacts used to construct pipelines.
    pub(crate) shaders: Table<IGpuShaderAbi, ShaderObject<B>>,
    /// Pipelines with strong references to both shader versions.
    pub(crate) pipelines: Table<IGpuPipelineAbi, PipelineObject<B>>,
    /// Public attachment registrations are distinct from target-held storage.
    pub(crate) attachments: Table<IRenderAttachmentAbi, attachment::Attachment>,
    /// The last accepted contents, shared by every use of the same storage.
    pub(crate) images: Table<attachment::Attachment, attachment::Contents<B>>,
    /// Target metadata and last completed images.
    pub(crate) surfaces: Table<IRenderSurfaceAbi, SurfaceRecord<B>>,
    /// Only this table and admitted work own immutable command payloads.
    pub(crate) blocks: Table<IRenderViewBlockAbi, Rc<Block<B>>>,
    /// Weak evidence distinguishes expired local handles from foreign ones.
    pub(crate) frames: Table<IRenderRecordingFrameAbi, ()>,
    /// A handle can survive its recording or even the frame.
    pub(crate) views: Table<IRenderViewAbi, ()>,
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

/// Immutable objects have independently charged public ownership and data.
macro_rules! resource_object {
    ($name:ident,$version:ident) => {
        /// A table entry never owns a public handle.
        pub(crate) struct $name<B: NativeResources> {
            /// Draws retain this version independently of the handle.
            pub(crate) current: Rc<$version<B>>,
            /// Refunded when the expired registration is collected.
            pub(crate) _owner: ResourceCharge,
        }
    };
}
resource_object!(SamplerObject, SamplerVersion);
resource_object!(ShaderObject, ShaderVersion);
resource_object!(PipelineObject, PipelineVersion);

/// An unpublished handle. Its table is already reserved and the exclusive
/// device cannot add another entry before this candidate is installed.
pub(crate) struct PendingRegistration<I: ComInterface> {
    /// Inert COM handle, still private until installation.
    handle: ComBox<I>,
    /// Weak identity to use for the table entry.
    marker: Weak<Registration>,
}
impl<I: ComInterface> PendingRegistration<I> {
    /// Commit without allocating after a successful native initialization.
    pub(crate) fn install<T>(self, table: &mut Table<I, T>, value: T) -> ComBox<I> {
        table.install(self.handle.as_com_ref().as_raw().object as usize, self.marker, value);
        self.handle
    }
}

/// Allocate an exclusive inert handle and install its private value atomically.
macro_rules! register {
    ($method:ident,$name:ident,$abi:ident,$field:ident,$value:ident) => {
        /// Moves the value and all of its existing reservations into this table.
        pub(crate) fn $method(&mut self, identity: DriverIdentity, value: $value<B>) -> Result<ComBox<$abi>, NcStatus> {
            // A provider may have released an old handle at an address the
            // allocator can immediately reuse. Run its native destructor
            // before allocating its successor.
            self.$field.collect();
            let lifetime = self.$field.registration();
            let marker = Rc::downgrade(&lifetime);
            let handle: ComBox<$abi> = ComBox::try_new($name { identity, _lifetime: lifetime })?;
            self.$field.insert(handle.as_com_ref(), marker, value)?;
            Ok(handle)
        }
    };
}

impl<B: NativeResources> ResourceManager<B> {
    /// A block destructor can select a native context and release another
    /// builder through the provider. Drain both tables before charging the
    /// next command. Each repeat removes at least one dead registration.
    pub(crate) fn collect_recording_inputs(&mut self) {
        loop {
            self.batches.collect();
            self.blocks.collect();
            if !self.batches.has_dropped() {
                break;
            }
        }
    }

    /// Empty CPU tables require no renderer or driver identity.
    pub(crate) fn new() -> Self {
        Self {
            last_storage: 0,
            blits: Vec::new(),
            converted: Vec::new(),
            buffers: Table::default(),
            gpu_textures: Table::default(),
            pages: Table::default(),
            batches: Table::default(),
            writers: page::Writers::new(),
            geometries: Table::default(),
            textures: Table::default(),
            #[cfg(test)]
            fail_export_handle: false,
            samplers: Table::default(),
            shaders: Table::default(),
            pipelines: Table::default(),
            attachments: Table::default(),
            images: Table::default(),
            surfaces: Table::default(),
            blocks: Table::default(),
            frames: Table::default(),
            views: Table::default(),
        }
    }
    /// Consume an identity before constructing storage. A failed admission leaves a gap.
    pub(crate) fn content_key(&mut self) -> Result<ContentKey, NcStatus> {
        self.last_storage = self.last_storage.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        Ok(ContentKey { storage: self.last_storage, revision: 0 })
    }
    /// Draws can allocate selected mip images and converted
    /// streams. Check the tables that can release live byte charges
    /// before walking mappings or converted streams on the draw path.
    pub(crate) fn has_dropped_resources(&self) -> bool {
        self.blocks.has_dropped()
            || self.textures.has_dropped()
            || self.buffers.has_dropped()
            || self.geometries.has_dropped()
            || self.gpu_textures.has_dropped()
            || self.pages.has_dropped()
            || self.batches.has_dropped()
            || self.samplers.has_dropped()
            || self.pipelines.has_dropped()
            || self.shaders.has_dropped()
            || self.attachments.has_dropped()
            || self.images.has_dropped()
            || self.surfaces.has_dropped()
    }

    /// Reclaim dead entries before quota-sensitive operations and during maintenance.
    /// Submitted versions carry their own receipts through native completion.
    pub(crate) fn remove_dropped_handles(&mut self) {
        self.batches.collect();
        // Sealed work may be the final owner of a target or version.
        self.blocks.collect();
        self.collect_buffers();
        self.gpu_textures.collect();
        self.samplers.collect();
        self.shaders.collect();
        self.pipelines.collect();
        self.converted.retain(fetch::Converted::live);
        self.surfaces.collect();
        {
            self.attachments.collect();
            self.images.collect();
        }

        // A surface can release the last completed-image handle.
        self.textures.collect();
        self.frames.collect();
        self.views.collect();
    }
    /// Release both kinds of logical owner before looking for orphaned storage.
    fn collect_buffers(&mut self) {
        // Either a surviving geometry or a page can recreate a conversion after
        // its parent was replaced. Invalidate conservatively on each release.
        // Captured draws retain their own exact source and converted versions.
        self.geometries.collect_with(|mesh| {
            for key in mesh.source_keys() {
                fetch::discard(&mut self.converted, key);
            }
            if let Some(version) = mesh.index_version() {
                self.writers.seal(version);
            }
        });
        self.pages.collect_with(|page| {
            self.writers.seal(&page.version);
            fetch::discard(&mut self.converted, page.version.key);
        });
        self.buffers.collect_with(|buffer| {
            for slot in buffer.slots() {
                fetch::discard(&mut self.converted, slot.key);
            }
        });
    }

    /// Authenticate the shader registration and the selected physical device.
    pub(crate) fn shader(&self, core: &Rc<B::Core>, shader: ComRef<'_, IGpuShaderAbi>) -> Result<Rc<ShaderVersion<B>>, NcStatus> {
        let value = self.shaders.get(shader)?;
        if !Rc::ptr_eq(core, &value.current.core) {
            return Err(RENDER_E_OWNER);
        }
        Ok(value.current.clone())
    }

    register!(register_gpu_texture, GpuTextureHandle, IGpuTextureAbi, gpu_textures, TextureObject);
    /// Reserve the public handle and both table directions before source access.
    pub(crate) fn reserve_buffer_handle(&mut self, identity: DriverIdentity) -> Result<PendingRegistration<IGpuBufferAbi>, NcStatus> {
        self.collect_buffers();
        self.buffers.reserve()?;
        let lifetime = self.buffers.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle = ComBox::try_new(BufferHandle { identity, _lifetime: lifetime })?;
        Ok(PendingRegistration { handle, marker })
    }
    register!(register_sampler, SamplerHandle, IGpuSamplerAbi, samplers, SamplerObject);
    register!(register_shader, ShaderHandle, IGpuShaderAbi, shaders, ShaderObject);
    register!(register_pipeline, PipelineHandle, IGpuPipelineAbi, pipelines, PipelineObject);
    /// Allocate a single receipt for the imported native image. Check physical ownership on Device.
    pub(crate) fn import_texture(
        &mut self,
        identity: DriverIdentity,
        core: &Rc<B::Core>,
        account: &Rc<Account>,
        record: &TextureRecord<B>,
    ) -> Result<ComBox<IGpuTextureAbi>, NcStatus> {
        let desc = record.desc();
        let (desc, len) = {
            if !desc.usage.valid() {
                return Err(RENDER_E_PERMISSION);
            }
            let len = desc.texture_bytes(MAX_IMAGE_BYTES as u64)? as usize;
            let bytes = match record {
                TextureRecord::Native { .. } => len,
                TextureRecord::Packed(_) => texture::slot_bytes(desc, len)?,
            };
            (desc, bytes)
        };
        let contents = match record {
            TextureRecord::Native { image, .. } => TextureContents::Imported { image: image.clone() },
            TextureRecord::Packed(snapshot) => TextureContents::Packed(snapshot.clone()),
        };
        let owner = account.resource()?;
        let current = Rc::new(TextureVersion::<B> {
            key: self.content_key()?,
            core: core.clone(),
            native: NativeSlot::default(),
            desc,
            contents,
            charge: Rc::new(account.bytes(len)?),
            dirty: Cell::new(false),
        });

        self.register_gpu_texture(identity, TextureObject::imported(current, owner))
    }
}
/// Reserves initialized bytes without panicking on allocation failure.
pub(crate) fn zeroed(len: usize) -> Result<Vec<u8>, NcStatus> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| NC_E_OUT_OF_MEMORY)?;
    bytes.resize(len, 0);
    Ok(bytes)
}

/// Copy exact bounded input into charged storage and recheck the source length.
/// No resource table borrow survives a callback.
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

/// Initialized CPU contents, immutable for the lifetime of every captured slot.
pub enum VersionBytes {
    /// Static initial data; this allocation is never writable after publication.
    Owned(Vec<u8>),
    /// Fixed initialized authoring/upload capacity reused after all captures end.
    Upload(buffer::UploadBytes),
    /// The manager exclusively owns a page's writer until sealing moves
    /// the allocation here. One publication per generation, no bytes copied.
    Page {
        /// A private index valid only while sealed is empty. Never exposed through a handle.
        writer: usize,
        /// First preparation transfers the allocation here exactly once.
        sealed: std::cell::OnceCell<buffer::UploadBytes>,
    },
}
impl VersionBytes {
    /// Admitted logical size, excluding allocation padding.
    pub fn len(&self) -> usize {
        self.as_slice().len()
    }
    /// Whether the logical extent is empty.
    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }
    /// All buffer slots have initialized bytes; native imports have separate contents.
    pub fn as_slice(&self) -> &[u8] {
        match self {
            Self::Owned(bytes) => bytes,
            Self::Upload(bytes) => bytes.bytes(),
            Self::Page { sealed, .. } => sealed.get().expect("page must be sealed before native use").bytes(),
        }
    }
    /// Copies the complete defined contents into an already admitted output allocation.
    pub fn copy_into(&self, output: &mut [u8]) -> Result<(), NcStatus> {
        if output.len() != self.len() {
            return Err(NC_E_INVALID_ARG);
        }
        output.copy_from_slice(self.as_slice());
        Ok(())
    }
    /// Reads a bounded byte interval without allocating another payload.
    pub fn read(&self, offset: usize, output: &mut [u8]) -> Result<(), NcStatus> {
        let end = offset.checked_add(output.len()).filter(|end| *end <= self.len()).ok_or(NC_E_OUT_OF_RANGE)?;
        output.copy_from_slice(&self.as_slice()[offset..end]);
        Ok(())
    }
}

/// Shared device-free reservation retained by actual native use and retirement.
#[derive(Clone)]
pub struct BackingCharge {
    /// Cloning this token shares one original byte admission.
    _receipt: Rc<ByteCharge>,
}
impl BackingCharge {
    /// Dedicated copy staging adds physical capacity without duplicating logical pixels.
    #[cfg(feature = "wgpu")]
    pub(crate) fn staging(&self, physical: usize) -> Result<ByteCharge, NcStatus> {
        self._receipt.staging(physical)
    }
    /// Waiting on a native initialization can only refund a unique receipt.
    #[cfg(feature = "wgpu")]
    pub(crate) fn releasable(&self, account: &Rc<Account>) -> Option<(u64, u64)> {
        if Rc::strong_count(&self._receipt) != 1 {
            return None;
        }
        self._receipt.bytes_for(account)
    }
    /// Only admitted resource storage can create a native receipt.
    pub(crate) fn bytes(receipt: Rc<ByteCharge>) -> Self {
        Self { _receipt: receipt }
    }
}

/// Native linear targets. Only geometry can construct the index variant.
#[derive(Clone, Copy, Debug)]
pub enum LinearRole {
    /// Any permitted combination of public operations.
    Buffer(GpuBufferUsage),
    /// COPY_DST with an internal native map-read path where required.
    Readback,
    /// Private topology, interpreted by the draw's index format.
    Index,
}

/// Initialization is immediately readable. An ordered write has a single
/// terminal outcome shared by the submitted proof and any page snapshots.
/// A later successful retirement cannot turn an inconclusive wait into data.
enum Contents {
    /// Initialized by the CPU before exposure.
    Ready,
    /// Exclusive access ends before the asynchronous queue signals, so
    /// publication of the outcome through a shared version is write-once.
    Submitted(std::cell::OnceCell<Result<(), NcStatus>>),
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
    /// Native allocation policy is fixed independently of the role.
    pub(crate) reusable: bool,
    /// Pending native byte interval. Only preparation clears it through
    /// a shared immutable draw snapshot, after the backend accepted the write.
    dirty: Cell<Option<(usize, usize)>>,
    /// Initialized fixed contents, immutable while any draw or native owner retains this slot.
    pub(crate) bytes: VersionBytes,
    /// Native memoization is private and may only publish backend-validated candidates.
    #[cfg(not(any(feature = "glow", feature = "webgl")))]
    pub(crate) native: NativeSlot<B::Buffer>,
    /// GL retains private padded ranges on this same native slot.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) native: NativeSlot<B::Buffer, Vec<crate::gpu::native::UniformCopy<B::Buffer>>>,
    /// Shared opaque bytes remain charged through native use and queued disposal.
    pub(crate) _charge: Rc<ByteCharge>,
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
    /// First imported use also crosses backend initialization/accounting admission.
    pub(crate) native: NativeSlot<B::Image>,
    /// Per-import reservation stays with that import/use, never globally on a shared image.
    charge: Rc<ByteCharge>,
}
/// Authoritative slot contents; captures freeze pixel storage and imports are always read-only.
enum TextureContents<B: NativeResources> {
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
    pub fn pixels(&self) -> Option<&[u8]> {
        match &self.contents {
            TextureContents::Pixels(bytes) => Some(bytes.as_slice()),
            TextureContents::Packed(snapshot) => Some(&snapshot.bytes),
            TextureContents::Levels { source, bytes, .. } => source.pixels()?.get(bytes.clone()),
            TextureContents::Imported { .. } => None,
        }
    }
    /// Backend-only realization input after trusted ordinary-image authentication.
    pub fn imported_image(&self) -> Option<&Rc<B::Image>> {
        match &self.contents {
            TextureContents::Imported { image } => Some(image),
            TextureContents::Pixels(_) => None,
            TextureContents::Levels { .. } | TextureContents::Packed(_) => None,
        }
    }
    /// No passive source expiry or COM owner is retained in native work.
    pub fn receipt(&self) -> BackingCharge {
        BackingCharge::bytes(self.charge.clone())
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
    /// Descriptor reservation follows actual logical/native ownership.
    pub(crate) _charge: Rc<ByteCharge>,
}
/// One provider report per shader. Drop order keeps the provider's
/// entry, code and decoded program charged through its final COM release.
pub(crate) struct ShaderCompilation {
    /// Retains the immutable program and writer for linked variants.
    pub(crate) report: ComArc<IShaderCompilationAbi>,
    /// Exact admission identity to check across later writer calls.
    pub(crate) header: ShaderHeader,
    /// Code limit of the original compilation, after entry deduction.
    pub(crate) max_code_bytes: usize,
    /// Provider-side standalone code plus entry.
    pub(crate) _payload: ByteCharge,
    /// Decoded program rows. Reflection has independent structural limits.
    pub(crate) _program: ByteCharge,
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
    /// Native pipelines retain only the opaque receipt, not this source version.
    pub(crate) _charge: Rc<ByteCharge>,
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
    /// Native variant receipts share this and both shader reservations exactly once.
    pub(crate) _charge: Rc<ByteCharge>,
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
    /// Merge edits to the same slot until native preparation succeeds.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "wgpu"))]
    pub(super) fn mark_dirty(&self, range: std::ops::Range<usize>) {
        let span = match self.dirty.get() {
            Some((start, end)) => (start.min(range.start), end.max(range.end)),
            None => (range.start, range.end),
        };
        self.dirty.set(Some(span));
    }

    /// Called only by a refresh after native and logical ownership checks.
    pub(crate) fn dirty_range(&self) -> std::ops::Range<usize> {
        let (start, end) = self.dirty.get().expect("refresh requires pending bytes");
        start..end
    }

    /// A plan may retain a dirty backing only after checking exclusivity.
    #[cfg(any(feature = "glow", feature = "webgl", feature = "vulkan"))]
    pub(crate) fn plan_native(&self) -> Result<PlannedBacking<B::Buffer>, String> {
        let dirty = self.dirty.get().is_some();
        Ok((self.native.inspect(dirty)?, dirty))
    }

    /// Publish the exact initialization only at known queue acceptance.
    #[cfg(feature = "vulkan")]
    pub(crate) fn commit_planned(&self, native: &Rc<B::Buffer>) {
        self.native.commit_planned(native);
        self.dirty.set(None);
    }

    /// Keep a failed upload dirty. Only the exact successful write can publish.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn publish_native(&self, native: &Rc<B::Buffer>) -> Result<(), String> {
        self.native.publish(native)?;
        self.dirty.set(None);
        Ok(())
    }

    /// Refreshes idle fixed storage before cloning a prepared native owner.
    pub fn native(&self, preparation: &mut B::Preparation<'_>) -> Result<Rc<B::Buffer>, String> {
        check_core::<B>(&self.core, preparation)?;
        #[cfg(feature = "wgpu")]
        if self.native.needs_upload(|native| B::buffer_needs_upload(native, preparation))? {
            self.mark_dirty(0..self.bytes.len());
        }
        if self.dirty.get().is_some() {
            self.native.refresh(|native| B::update_buffer(self, native, preparation))?;
        }
        let native = self.native.realize(|| B::buffer(self, preparation))?;
        self.dirty.set(None);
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
    }

    /// Keep a failed upload dirty. Only the exact successful write can publish.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn publish_native(&self, native: &Rc<B::Image>) -> Result<(), String> {
        self.native.publish(native)?;
        self.dirty.set(false);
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
        Ok(native)
    }
}
native_resource!(SamplerVersion, Sampler, sampler);
impl<B: NativeResources> BufferVersion<B> {
    /// Device-free shared reservation for actual native buffer use and disposal.
    pub fn receipt(&self) -> BackingCharge {
        BackingCharge::bytes(self._charge.clone())
    }
}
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
    /// Native sampling state keeps no resource-version back-reference.
    pub fn receipt(&self) -> BackingCharge {
        BackingCharge::bytes(self._charge.clone())
    }
}
impl<B: NativeResources> ShaderVersion<B> {
    /// Receipt only; native modules/programs must not retain a source version.
    pub fn receipt(&self) -> BackingCharge {
        BackingCharge::bytes(self._charge.clone())
    }
}
impl<B: NativeResources> PipelineVersion<B> {
    /// Keeps the admitted definition and both exact shader dependencies charged during native use.
    pub fn receipts(&self) -> [BackingCharge; 3] {
        let receipts = [BackingCharge::bytes(self._charge.clone()), self.vertex.receipt(), self.fragment.receipt()];
        if let Some(link) = self.raster.get() {
            return link.receipts(receipts);
        }
        receipts
    }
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

#[cfg(all(test, feature = "vulkan"))]
mod compiler_tests;

#[cfg(test)]
mod target_tests;

impl<B: crate::gpu::native::NativeResources> BufferVersion<B> {
    /// Fixed creation/update policy used by native allocation hints.
    pub fn reusable(&self) -> bool {
        self.reusable
    }
    /// Selects a native upload target independently of the public descriptor.
    pub fn role(&self) -> LinearRole {
        self.role
    }
    /// A padded range owns its quota independently of this version.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn uniform_charge(&self, size: usize) -> Result<BackingCharge, NcStatus> {
        Ok(BackingCharge::bytes(Rc::new(self._charge.additional(size)?)))
    }
    /// Reads the admitted bytes without granting mutation authority.
    pub fn bytes(&self) -> &VersionBytes {
        &self.bytes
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
    pub fn attributes(&self) -> &[crate::gpu::vertex::Attribute] {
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
