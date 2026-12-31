//! A resource lives in its COM owner. The only device-wide collection is
//! a weak shutdown notification list. No operation resolves an object by ID.
use super::*;
use crate::gpu::{
    record::{FrameToken, ViewToken},
};
use neocogi_com_sdk::{ComObject, IUnknownVTable, NcObjectUnknownVTable, __ComBoxedInner, __ComSharedInner};
use std::{
    cell::{Ref, RefMut},
    ffi::c_void,
    ptr::NonNull,
};

/// A public object owns the only long-lived strong reference. Commands
/// snapshot versions, never this cell. Device teardown takes the value from
/// any surviving shells, which is why access requires interior mutability.
pub(crate) struct Payload<T> {
    /// Empty before publication or after revocation.
    value: RefCell<Option<T>>,
    /// Only tests count live owners of an individual interface.
    #[cfg(test)]
    interface: neocogi_com_sdk::NcInterfaceId,
}

impl<T> Payload<T> {
    /// The caller has a live handle or has just upgraded a binding.
    pub(crate) fn read(&self) -> Ref<'_, T> {
        Ref::map(self.value.borrow(), |v| v.as_ref().unwrap())
    }

    /// The exclusive device serializes mutations. Never lend this to a provider.
    pub(crate) fn edit(&self) -> RefMut<'_, T> {
        RefMut::map(self.value.borrow_mut(), |v| v.as_mut().unwrap())
    }

    /// Limit a geometry edit to one local operation.
    pub(crate) fn with<R>(&self, apply: impl FnOnce(&mut T) -> Result<R, NcStatus>) -> Result<R, NcStatus> {
        apply(&mut self.edit())
    }
}

/// Implemented only by typed payloads. The device can release a value at
/// shutdown without knowing its type or extending the public owner's life.
trait Revoke {
    /// Leave metadata readable, but release every device dependency.
    fn revoke(&self);
    #[cfg(test)]
    fn interface(&self) -> neocogi_com_sdk::NcInterfaceId;
}
impl<T> Revoke for Payload<T> {
    fn revoke(&self) {
        drop(self.value.take());
    }
    #[cfg(test)]
    fn interface(&self) -> neocogi_com_sdk::NcInterfaceId {
        self.interface
    }
}

/// One per device, including when two devices use the same driver.
#[derive(Default)]
pub(super) struct Lifetime {
    /// Local ownership identity. A surviving shell cannot retain the device.
    issuer: Rc<()>,
    /// Never searched. Prune dead observers only when appending at capacity.
    shutdown: Vec<Weak<dyn Revoke>>,
    /// Inject a failure before issuing work or transferring ownership.
    #[cfg(test)]
    fail: Option<neocogi_com_sdk::NcInterfaceId>,
}
impl Drop for Lifetime {
    fn drop(&mut self) {
        for owner in self.shutdown.drain(..).filter_map(|w| w.upgrade()) {
            owner.revoke();
        }
    }
}

/// Construction can precede an external read or GPU issue. On cancellation
/// the unpublished shell disappears and only a dead weak observer remains.
pub(crate) struct Pending<T, O> {
    /// Completed COM allocation, never handed out until commit.
    object: O,
    /// Shared with that allocation for the duration of construction.
    payload: Rc<Payload<T>>,
}
impl<T, O> Pending<T, O> {
    /// Frame and view state may observe the generation before delivery.
    pub(crate) fn observer(&self) -> Weak<Payload<T>> {
        Rc::downgrade(&self.payload)
    }
    /// No allocation, lookup or callback after native acceptance.
    pub(crate) fn commit(self, value: T) -> O {
        self.payload.value.replace(Some(value));
        self.object
    }
}

/// All concrete shells have fixed metadata and one directly owned payload.
struct Handle<B: NativeResources, I: Class<B>> {
    /// Does not confer access to the device.
    issuer: Rc<()>,
    /// Usable after shutdown, e.g. image size.
    meta: I::Metadata,
    /// Weak bindings expire on the final release of this object.
    payload: Rc<Payload<I::Data>>,
}

/// Associates an ABI projection with its one local implementation for B.
pub(crate) trait Class<B: NativeResources>: ComInterface + Sized + 'static {
    /// Revoked when the issuing device is destroyed.
    type Data: 'static;
    /// Read-only shell state.
    type Metadata;
    /// Exclusive or shared owner according to the ABI.
    type Object;
    /// Construct the exact SDK allocation used by this class.
    fn allocate(issuer: Rc<()>, meta: Self::Metadata, payload: Rc<Payload<Self::Data>>) -> Result<Self::Object, NcStatus>;
    /// Project a live, matching local COM borrow onto its typed state.
    fn borrow<'a>(object: ComRef<'a, Self>, issuer: &Rc<()>) -> Result<&'a Rc<Payload<Self::Data>>, NcStatus>;
}

// Keep the generated thunks and ownership policy. A generated const vtable
// may be merged with another implementation's (especially an empty marker).
// Use a private named static per concrete implementation instead. The mutable
// static guarantees disjoint storage even from promoted constants. We only
// take its address, never modify it, and install it in the SDK class catalog
// so all queries and reborrows preserve this exact projection.
macro_rules! local_backend {
    ($backend:ty; $($name:ident $abi:ident $dispatch:ident $($input:ident)?),*) => {
        // SAFETY: each ROOT is a separate static for exactly one concrete
        // Handle. Only the generated dispatch is installed, with no writes.
        unsafe impl LocalBackend for $backend {
            $(const $name: *const <$abi as ComInterface>::VTable = {
                static mut ROOT: <$abi as ComInterface>::VTable = $dispatch::<Handle<$backend, $abi>>::VTABLE;
                &raw const ROOT
            };
            $(const $input: *const <IGpuBufferAbi as ComInterface>::VTable = {
                static mut BASE: <IGpuBufferAbi as ComInterface>::VTable = IGpuBufferVtblFor::<Handle<$backend, $abi>>::VTABLE;
                &raw const BASE
            };)?)*
        }
    }
}

// Move the initial owner into the exact projection without adding a credit.
macro_rules! project {
    (ComBox, $object:ident) => {
        $object.query::<Self>().map_err(|(error, _)| error)
    };
    (ComArc, $object:ident) => {
        $object.into_interface::<Self>()
    };
}

macro_rules! exclusive {
    (ComArc, $abi:ident) => {};
    (ComBox, $abi:ident) => {
        // SAFETY: only the boxed constructor can issue this class. Mutable
        // borrows are exclusive reborrows of its unique COM owner.
        unsafe impl<B: NativeResources> neocogi_com_sdk::ComExclusiveObject for Handle<B, $abi> {
            unsafe fn borrow_abi_mut<'a>(object: NonNull<c_void>) -> Result<&'a mut Self, NcStatus> {
                // SAFETY: the caller grants exclusive access to this live box.
                Ok(unsafe { __ComBoxedInner::<Self>::borrow_mut(object) })
            }
        }
    };
}

macro_rules! classes {
    ($($name:ident $abi:ident $dispatch:ident $storage:ident $allocate:ident $owner:ident
       ($data:ty, $metadata:ty) $(=> $input:ident)? $(+ $parent:ident)?;)*) => {
        /// Sealed to the built-in backend families. Each implementation has
        /// distinct static COM dispatch even when its method bodies coincide.
        ///
        /// # Safety
        /// Each pointer must name a permanently immutable, uniquely allocated
        /// vtable for Handle<Self, I> of this exact backend and interface.
        pub unsafe trait LocalBackend {
            $(#[doc = stringify!($abi)]
              const $name: *const <$abi as ComInterface>::VTable;
              $(#[doc = "Private common buffer projection for this concrete class."]
                const $input: *const <IGpuBufferAbi as ComInterface>::VTable;)?)*
        }
        #[cfg(any(test, feature = "test-support"))]
        local_backend!(crate::gpu::testing::Backend; $($name $abi $dispatch $($input)?),*);
        #[cfg(any(feature = "glow", feature = "webgl"))]
        local_backend!(crate::gpu::backends::glow::Backend; $($name $abi $dispatch $($input)?),*);
        #[cfg(all(feature = "vulkan", not(target_arch = "wasm32")))]
        local_backend!(crate::gpu::backends::vulkan::Backend; $($name $abi $dispatch $($input)?),*);
        #[cfg(all(feature = "wgpu", not(target_arch = "wasm32")))]
        local_backend!(crate::gpu::backends::wgpu::Backend; $($name $abi $dispatch $($input)?),*);

        $(
        // SAFETY: the generated thunks and all inherited projections borrow
        // exactly this Handle from the same SDK allocation used below.
        unsafe impl<B: NativeResources> ComObject for Handle<B, $abi> {
            const UNKNOWN_VTABLE: &'static NcObjectUnknownVTable =
                &NcObjectUnknownVTable::ordinary(concat!(module_path!(), "::", stringify!($abi)));
            const VTABLES: &'static [*const IUnknownVTable] = &[
                Self::UNKNOWN_VTABLE.as_unknown_ptr(), B::$name.cast(), $(B::$input.cast(),)?
                $((&$parent::<Self>::VTABLE as *const _ as *const IUnknownVTable),)?
            ];
            unsafe fn borrow_abi_ref<'a>(object: NonNull<c_void>) -> Result<&'a Self, NcStatus> {
                // SAFETY: the caller grants shared access to this live class.
                Ok(unsafe { $storage::<Self>::borrow_ref(object) })
            }
        }
        exclusive!($owner, $abi);
        impl<B: NativeResources> Class<B> for $abi {
            type Data = $data;
            type Metadata = $metadata;
            type Object = $owner<Self>;
            fn allocate(issuer: Rc<()>, meta: Self::Metadata, payload: Rc<Payload<Self::Data>>) -> Result<Self::Object, NcStatus> {
                // The SDK selects the initial projection at compile time. Only
                // the IUnknown entry is const-readable. Select the private
                // root from the same catalog at runtime, before publication.
                // SAFETY: the catalog above selects this storage and projection.
                let object = unsafe { $storage::$allocate::<neocogi_com_sdk::IUnknown>(Handle::<B, Self> { issuer, meta, payload }) }?;
                project!($owner, object)
            }
            fn borrow<'a>(object: ComRef<'a, Self>, issuer: &Rc<()>) -> Result<&'a Rc<Payload<Self::Data>>, NcStatus> {
                let raw = object.as_raw();
                if raw.vtable != B::$name {
                    return Err(RENDER_E_OWNER);
                }
                // SAFETY: trusted ABI producers must preserve the original pair,
                // including for empty markers. Only this concrete class issues
                // this private table. ComRef grants live access for 'a.
                let handle: &'a Handle<B, Self> = unsafe {
                    Handle::borrow_abi_ref(NonNull::new(raw.object).ok_or(RENDER_E_OWNER)?)?
                };
                if !Rc::ptr_eq(&handle.issuer, issuer) {
                    return Err(RENDER_E_OWNER);
                }
                Ok(&handle.payload)
            }
        }
        )*
    }
}

classes! {
    IMMUTABLE IImmutableGpuBufferAbi IImmutableGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (BufferObject<B>, (DriverIdentity, GpuBufferDesc)) => IMMUTABLE_INPUT + IRenderDriverBoundVtblFor;
    WRITABLE IWritableGpuBufferAbi IWritableGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (BufferObject<B>, (DriverIdentity, GpuBufferDesc)) => WRITABLE_INPUT + IRenderDriverBoundVtblFor;
    TRANSIENT ITransientGpuBufferAbi ITransientGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (BufferObject<B>, (DriverIdentity, GpuBufferDesc)) => TRANSIENT_INPUT + IRenderDriverBoundVtblFor;
    MESH IGpuGeometryAbi IGpuGeometryVtblFor __ComBoxedInner try_into_exclusive ComBox (Geometry<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    TEXTURE IGpuTextureAbi IGpuTextureVtblFor __ComBoxedInner try_into_exclusive ComBox (TextureObject<B>, (DriverIdentity, GpuTextureDesc)) + IRenderDriverBoundVtblFor;
    SAMPLER IGpuSamplerAbi IGpuSamplerVtblFor __ComBoxedInner try_into_exclusive ComBox (SamplerObject<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    SHADER IGpuShaderAbi IGpuShaderVtblFor __ComBoxedInner try_into_exclusive ComBox (ShaderObject<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    PIPELINE IGpuPipelineAbi IGpuPipelineVtblFor __ComBoxedInner try_into_exclusive ComBox (PipelineObject<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    BATCH IRenderBatchAbi IRenderBatchVtblFor __ComBoxedInner try_into_exclusive ComBox (batch::Builder<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    ATTACHMENT IRenderAttachmentAbi IRenderAttachmentVtblFor __ComSharedInner try_into_shared ComArc (attachment::Attachment<B>, DriverIdentity) + IRenderDriverBoundVtblFor;
    SURFACE IRenderSurfaceAbi IRenderSurfaceVtblFor __ComSharedInner try_into_shared ComArc (SurfaceRecord<B>, (DriverIdentity, RenderSurfaceKind)) + IRenderDriverBoundVtblFor;
    IMAGE ITextureAbi ITextureVtblFor __ComSharedInner try_into_shared ComArc (Rc<TextureRecord<B>>, (DriverIdentity, Size)) + IRenderDriverBoundVtblFor;
    FRAME IRenderRecordingFrameAbi IRenderRecordingFrameVtblFor __ComBoxedInner try_into_exclusive ComBox (FrameToken, ());
    VIEW IRenderViewAbi IRenderViewVtblFor __ComBoxedInner try_into_exclusive ComBox (ViewToken, ());
    BLOCK IRenderViewBlockAbi IRenderViewBlockVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<Block<B>>, ());
}

/// Keep descriptors in the shell so queries survive payload revocation.
macro_rules! described {
    ($abi:ident, $interface:ident, $desc:ident $(, $leaf:ident)?) => {
        $(impl<B: NativeResources> $leaf for Handle<B, $abi> {})?
        impl<B: NativeResources> $interface for Handle<B, $abi> {
            fn desc(&self) -> ComResult<$desc, NcStatus> {
                ComResult::Ok(self.meta.1)
            }
        }
        impl<B: NativeResources> IRenderDriverBound for Handle<B, $abi> {
            fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
                ComResult::Ok(self.meta.0.clone())
            }
        }
    };
}
described!(IGpuTextureAbi, IGpuTexture, GpuTextureDesc);
described!(IImmutableGpuBufferAbi, IGpuBuffer, GpuBufferDesc, IImmutableGpuBuffer);
described!(IWritableGpuBufferAbi, IGpuBuffer, GpuBufferDesc, IWritableGpuBuffer);
described!(ITransientGpuBufferAbi, IGpuBuffer, GpuBufferDesc, ITransientGpuBuffer);

impl<B: NativeResources> ResourceManager<B> {
    /// Authenticate the concrete allocation before accessing its shared input.
    /// No client-supplied getter participates in identity or bounds checks.
    pub(crate) fn input<'a>(&self, object: ComRef<'a, IGpuBufferAbi>) -> Result<&'a Rc<Payload<BufferObject<B>>>, NcStatus> {
        let raw = object.as_raw();
        macro_rules! accept {
            ($table:ident, $leaf:ident) => {
                if raw.vtable == B::$table {
                    // SAFETY: Only the indicated leaf installs this private base
                    // table. ComRef guarantees a live matching object for 'a.
                    let handle: &'a Handle<B, $leaf> = unsafe {
                        Handle::borrow_abi_ref(NonNull::new(raw.object).ok_or(RENDER_E_OWNER)?)?
                    };
                    if !Rc::ptr_eq(&handle.issuer, &self.lifetime.issuer) {
                        return Err(RENDER_E_OWNER);
                    }
                    return Ok(&handle.payload);
                }
            };
        }
        accept!(IMMUTABLE_INPUT, IImmutableGpuBufferAbi);
        accept!(WRITABLE_INPUT, IWritableGpuBufferAbi);
        accept!(TRANSIENT_INPUT, ITransientGpuBufferAbi);
        Err(RENDER_E_OWNER)
    }
}

macro_rules! bound {
    ($($interface:ident $abi:ident),*) => {$(
        impl<B: NativeResources> $interface for Handle<B, $abi> {}
        impl<B: NativeResources> IRenderDriverBound for Handle<B, $abi> {
            fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
                ComResult::Ok(self.meta.clone())
            }
        }
    )*};
}
bound!(IGpuGeometry IGpuGeometryAbi,
    IGpuSampler IGpuSamplerAbi, IGpuShader IGpuShaderAbi,
    IGpuPipeline IGpuPipelineAbi, IRenderBatch IRenderBatchAbi, IRenderAttachment IRenderAttachmentAbi);
impl<B: NativeResources> IRenderRecordingFrame for Handle<B, IRenderRecordingFrameAbi> {}
impl<B: NativeResources> IRenderView for Handle<B, IRenderViewAbi> {}
impl<B: NativeResources> IRenderViewBlock for Handle<B, IRenderViewBlockAbi> {}
impl<B: NativeResources> IRenderDriverBound for Handle<B, ITextureAbi> {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.meta.0.clone())
    }
}
impl<B: NativeResources> ITexture for Handle<B, ITextureAbi> {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(self.meta.1)
    }
}
impl<B: NativeResources> IRenderDriverBound for Handle<B, IRenderSurfaceAbi> {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.meta.0.clone())
    }
}
impl<B: NativeResources> IRenderSurface for Handle<B, IRenderSurfaceAbi> {
    fn kind(&self) -> ComResult<RenderSurfaceKind, NcStatus> {
        ComResult::Ok(self.meta.1)
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Allocate and subscribe before issue. Leave room for transient churn
    /// when most objects survive a sweep. This keeps append amortized O(1).
    pub(crate) fn prepare<I: Class<B>>(&mut self, meta: I::Metadata) -> Result<Pending<I::Data, I::Object>, NcStatus> {
        let lifetime = &mut self.lifetime;
        #[cfg(test)]
        if lifetime.fail == Some(I::INTERFACE_ID) {
            lifetime.fail = None;
            return Err(NC_E_OUT_OF_MEMORY);
        }
        let list = &mut lifetime.shutdown;
        if list.len() == list.capacity() {
            list.retain(|weak| weak.strong_count() > 0);
            list.try_reserve(list.len().max(1)).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        }
        let payload = Rc::new(Payload {
            value: RefCell::new(None),
            #[cfg(test)]
            interface: I::INTERFACE_ID,
        });
        let object = I::allocate(lifetime.issuer.clone(), meta, payload.clone())?;
        let weak = Rc::downgrade(&payload);
        list.push(weak);
        Ok(Pending { object, payload })
    }

    /// Borrow directly for the lifetime of the input. No address lookup,
    /// callback, or strong increment is needed.
    pub(crate) fn get<'a, I: Class<B>>(&self, object: ComRef<'a, I>) -> Result<&'a Rc<Payload<I::Data>>, NcStatus> {
        I::borrow(object, &self.lifetime.issuer)
    }

    /// Bind without extending the owner's lifetime.
    pub(crate) fn observe<I: Class<B>>(&self, object: ComRef<'_, I>) -> Result<Weak<Payload<I::Data>>, NcStatus> {
        self.get(object).map(Rc::downgrade)
    }

    #[cfg(test)]
    pub(crate) fn occupied<I: Class<B>>(&self) -> usize {
        self.lifetime
            .shutdown
            .iter()
            .filter_map(Weak::upgrade)
            .filter(|p| p.interface() == I::INTERFACE_ID)
            .count()
    }

    #[cfg(test)]
    pub(crate) fn fail_next_reservation<I: Class<B>>(&mut self) {
        self.lifetime.fail = Some(I::INTERFACE_ID);
    }
}
