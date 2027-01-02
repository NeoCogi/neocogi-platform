//! A resource lives in its COM owner. Only a binding that must expire
//! with that owner needs a weak reference. Final release drops the typed
//! state, while recorded versions retain their own physical dependencies.
use super::*;
use crate::gpu::record::{CommandList, ListDraw, PassToken};
use neocogi_com_sdk::{ComExclusiveObject, ComMut, ComObject, IUnknownVTable, NcObjectUnknownVTable, __ComBoxedInner, __ComSharedInner};
use std::{ffi::c_void, ptr::NonNull};

/// Local state is reachable only through its authenticated COM projection.
pub(crate) struct Handle<B: NativeResources, I: Class<B>> {
    /// Immutable metadata for classes that need it outside the payload.
    meta: I::Metadata,
    /// Interior mutability is restricted to state edited via shared projections.
    data: I::Data,
    /// Test-only observation of final release, independent of the resource data.
    #[cfg(test)]
    _class: Rc<neocogi_com_sdk::NcInterfaceId>,
}

/// Associates an ABI projection with its one local implementation for B.
pub(crate) trait Class<B: NativeResources>: ComInterface + Sized + 'static {
    /// Owned until the last public reference is released.
    type Data: 'static;
    /// Immutable descriptors or a weak physical owner for otherwise empty objects.
    type Metadata;
    /// Exclusive or shared owner according to the ABI.
    type Object;
    /// Construct the exact SDK allocation used by this class.
    fn allocate(handle: Handle<B, Self>) -> Result<Self::Object, NcStatus>;
    /// Project a live, matching local COM borrow onto its typed state.
    fn borrow<'a>(object: ComRef<'a, Self>, core: &Rc<B::Core>) -> Result<&'a Self::Data, NcStatus>;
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
        unsafe impl<B: NativeResources> ComExclusiveObject for Handle<B, $abi> {
            unsafe fn borrow_abi_mut<'a>(object: NonNull<c_void>) -> Result<&'a mut Self, NcStatus> {
                // SAFETY: the caller grants exclusive access to this live box.
                Ok(unsafe { __ComBoxedInner::<Self>::borrow_mut(object) })
            }
        }
    };
}

macro_rules! classes {
    ($($name:ident $abi:ident $dispatch:ident $storage:ident $allocate:ident $owner:ident
       ($data:ty, $metadata:ty) $(=> $input:ident)? |$h:ident, $core:ident| $valid:expr;)*) => {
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
            fn allocate(handle: Handle<B, Self>) -> Result<Self::Object, NcStatus> {
                // The SDK selects the initial projection at compile time. Only
                // the IUnknown entry is const-readable. Select the private
                // root from the same catalog at runtime, before publication.
                // SAFETY: the catalog above selects this storage and projection.
                let object = unsafe { $storage::$allocate::<neocogi_com_sdk::IUnknown>(handle) }?;
                project!($owner, object)
            }
            fn borrow<'a>(object: ComRef<'a, Self>, $core: &Rc<B::Core>) -> Result<&'a Self::Data, NcStatus> {
                let raw = object.as_raw();
                if raw.vtable != B::$name {
                    return Err(RENDER_E_OWNER);
                }
                // SAFETY: trusted ABI producers must preserve the original pair,
                // including for empty markers. Only this concrete class issues
                // this private table. ComRef grants live access for 'a.
                let $h: &'a Handle<B, Self> = unsafe {
                    Handle::borrow_abi_ref(NonNull::new(raw.object).ok_or(RENDER_E_OWNER)?)?
                };
                if !($valid) {
                    return Err(RENDER_E_OWNER);
                }
                Ok(&$h.data)
            }
        }
        )*
    }
}

// Check native ownership through the data we are about to use. Geometry,
// builders, batches and attachment storage may start empty. Only those classes need
// a weak core reference to prevent cross-device mutation and address reuse.
// The recorder checks pass tokens against the exact live scope.
classes! {
    IMMUTABLE IImmutableGpuBufferAbi IImmutableGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<BufferObject<B>>, ()) => IMMUTABLE_INPUT
        |h, core| Rc::ptr_eq(&h.data.current.core, core);
    WRITABLE IWritableGpuBufferAbi IWritableGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<BufferObject<B>>, ()) => WRITABLE_INPUT
        |h, core| Rc::ptr_eq(&h.data.current.core, core);
    TRANSIENT ITransientGpuBufferAbi ITransientGpuBufferVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<BufferObject<B>>, ()) => TRANSIENT_INPUT
        |h, core| Rc::ptr_eq(&h.data.current.core, core);
    MESH IGpuGeometryAbi IGpuGeometryVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<RefCell<Geometry<B>>>, Weak<B::Core>)
        |h, core| h.meta.as_ptr() == Rc::as_ptr(core);
    TEXTURE IGpuTextureAbi IGpuTextureVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<RefCell<TextureObject<B>>>, GpuTextureDesc)
        |h, core| Rc::ptr_eq(&h.data.try_borrow().map_err(|_| RENDER_E_BUSY)?.texture()?.core, core);
    SAMPLER IGpuSamplerAbi IGpuSamplerVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<SamplerObject<B>>, ())
        |h, core| Rc::ptr_eq(&h.data.current.core, core);
    SHADER IGpuShaderAbi IGpuShaderVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<ShaderVersion<B>>, ())
        |h, core| Rc::ptr_eq(&h.data.core, core);
    PIPELINE IGpuPipelineAbi IGpuPipelineVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<PipelineObject<B>>, ())
        |h, core| Rc::ptr_eq(&h.data.current.core, core);
    BUILDER IGpuCommandListBuilderAbi IGpuCommandListBuilderVtblFor __ComBoxedInner try_into_exclusive ComBox (RefCell<Option<Vec<ListDraw<B>>>>, Weak<B::Core>)
        |h, core| h.meta.as_ptr() == Rc::as_ptr(core);
    LIST IGpuCommandListAbi IGpuCommandListVtblFor __ComBoxedInner try_into_exclusive ComBox (CommandList<B>, ())
        |h, core| Rc::ptr_eq(&h.data.pipeline().core, core);
    BATCH IRenderBatchAbi IRenderBatchVtblFor __ComBoxedInner try_into_exclusive ComBox (RefCell<batch::Builder<B>>, Weak<B::Core>)
        |h, core| h.meta.as_ptr() == Rc::as_ptr(core);
    ATTACHMENT IRenderAttachmentAbi IRenderAttachmentVtblFor __ComSharedInner try_into_shared ComArc (attachment::Attachment<B>, Weak<B::Core>)
        |h, core| h.meta.as_ptr() == Rc::as_ptr(core);
    SURFACE IRenderSurfaceAbi IRenderSurfaceVtblFor __ComSharedInner try_into_shared ComArc (RefCell<SurfaceRecord<B>>, RenderSurfaceKind)
        |h, core| Rc::ptr_eq(&h.data.try_borrow().map_err(|_| RENDER_E_BUSY)?.target.core, core);
    IMAGE ITextureAbi ITextureVtblFor __ComSharedInner try_into_shared ComArc (Rc<TextureRecord<B>>, Size)
        |h, core| h.data.compatible(core);
    PASS IRenderPassAbi IRenderPassVtblFor __ComBoxedInner try_into_exclusive ComBox (Rc<PassToken>, ())
        |_h, _core| true;
}

impl<B: NativeResources> IGpuTexture for Handle<B, IGpuTextureAbi> {
    fn desc(&self) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::Ok(self.meta)
    }
}

/// All projections read the same descriptor, including after device shutdown.
macro_rules! buffer {
    ($abi:ident, $leaf:ident) => {
        impl<B: NativeResources> $leaf for Handle<B, $abi> {}
        impl<B: NativeResources> IGpuBuffer for Handle<B, $abi> {
            fn desc(&self) -> ComResult<GpuBufferDesc, NcStatus> {
                ComResult::Ok(self.data.desc)
            }
        }
    };
}
buffer!(IImmutableGpuBufferAbi, IImmutableGpuBuffer);
buffer!(IWritableGpuBufferAbi, IWritableGpuBuffer);
buffer!(ITransientGpuBufferAbi, ITransientGpuBuffer);

impl<B: NativeResources> ResourceManager<B> {
    /// Transfers require an idle recorder, so it has released all weak
    /// bindings. Geometry and commands retain versions independently.
    /// Acquire exclusive access before issue so publication cannot fail.
    pub(crate) fn writable<'a>(&self, object: ComMut<'a, IWritableGpuBufferAbi>) -> Result<&'a mut BufferObject<B>, NcStatus> {
        self.get(object.as_com_ref())?;
        let ptr = NonNull::new(object.as_raw().object).ok_or(RENDER_E_OWNER)?;
        // SAFETY: get authenticated this exact boxed projection and core.
        // Its shared reborrow ended above. Consuming ComMut grants exclusive
        // access for 'a, and the SDK box stays live for the entire borrow.
        let handle = unsafe { Handle::<B, IWritableGpuBufferAbi>::borrow_abi_mut(ptr)? };
        Rc::get_mut(&mut handle.data).ok_or(RENDER_E_BUSY)
    }

    /// Authenticate the concrete allocation before accessing its shared input.
    /// No client-supplied getter participates in ownership or bounds checks.
    pub(crate) fn input<'a>(&self, object: ComRef<'a, IGpuBufferAbi>) -> Result<&'a Rc<BufferObject<B>>, NcStatus> {
        let raw = object.as_raw();
        macro_rules! accept {
            ($table:ident, $leaf:ident) => {
                if raw.vtable == B::$table {
                    // SAFETY: Only the indicated leaf installs this private base
                    // table. ComRef guarantees a live matching object for 'a.
                    let handle: &'a Handle<B, $leaf> = unsafe { Handle::borrow_abi_ref(NonNull::new(raw.object).ok_or(RENDER_E_OWNER)?)? };
                    if !Rc::ptr_eq(&handle.data.current.core, &self.framebuffer.core) {
                        return Err(RENDER_E_OWNER);
                    }
                    return Ok(&handle.data);
                }
            };
        }
        accept!(IMMUTABLE_INPUT, IImmutableGpuBufferAbi);
        accept!(WRITABLE_INPUT, IWritableGpuBufferAbi);
        accept!(TRANSIENT_INPUT, ITransientGpuBufferAbi);
        Err(RENDER_E_OWNER)
    }
}

impl<B: NativeResources> IGpuGeometry for Handle<B, IGpuGeometryAbi> {}
impl<B: NativeResources> IGpuSampler for Handle<B, IGpuSamplerAbi> {}
impl<B: NativeResources> IGpuShader for Handle<B, IGpuShaderAbi> {}
impl<B: NativeResources> IGpuPipeline for Handle<B, IGpuPipelineAbi> {}
impl<B: NativeResources> IRenderBatch for Handle<B, IRenderBatchAbi> {}
impl<B: NativeResources> IRenderAttachment for Handle<B, IRenderAttachmentAbi> {}
impl<B: NativeResources> IGpuCommandListBuilder for Handle<B, IGpuCommandListBuilderAbi> {}
impl<B: NativeResources> IGpuCommandList for Handle<B, IGpuCommandListAbi> {}
impl<B: NativeResources> IRenderPass for Handle<B, IRenderPassAbi> {}
impl<B: NativeResources> ITexture for Handle<B, ITextureAbi> {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(self.meta)
    }
}
impl<B: NativeResources> IRenderSurface for Handle<B, IRenderSurfaceAbi> {
    fn kind(&self) -> ComResult<RenderSurfaceKind, NcStatus> {
        ComResult::Ok(self.meta)
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Return a complete owner or drop the supplied state on allocation failure.
    pub(crate) fn issue<I: Class<B>>(&mut self, meta: I::Metadata, data: I::Data) -> Result<I::Object, NcStatus> {
        #[cfg(test)]
        let class = {
            if self.fail == Some(I::INTERFACE_ID) {
                self.fail = None;
                return Err(NC_E_OUT_OF_MEMORY);
            }
            if let Some(id) = self.classes.iter().find(|id| id.as_ref() == &I::INTERFACE_ID) {
                id.clone()
            } else {
                let id = Rc::new(I::INTERFACE_ID);
                self.classes.push(id.clone());
                id
            }
        };
        I::allocate(Handle {
            meta,
            data,
            #[cfg(test)]
            _class: class,
        })
    }

    /// Borrow for exactly the input lifetime without invoking a client getter.
    pub(crate) fn get<'a, I: Class<B>>(&self, object: ComRef<'a, I>) -> Result<&'a I::Data, NcStatus> {
        I::borrow(object, &self.framebuffer.core)
    }

    /// A later command must reject a binding whose public owner was released.
    pub(crate) fn observe<T: 'static, I: Class<B, Data = Rc<T>>>(&self, object: ComRef<'_, I>) -> Result<Weak<T>, NcStatus> {
        self.get(object).map(Rc::downgrade)
    }

    /// Each live test object holds one class reference besides our own.
    #[cfg(test)]
    pub(crate) fn occupied<I: Class<B>>(&self) -> usize {
        self.classes
            .iter()
            .find(|id| id.as_ref() == &I::INTERFACE_ID)
            .map_or(0, |id| Rc::strong_count(id) - 1)
    }

    /// Exercise a failure before publication without changing production allocation.
    #[cfg(test)]
    pub(crate) fn fail_next_reservation<I: Class<B>>(&mut self) {
        self.fail = Some(I::INTERFACE_ID);
    }
}
