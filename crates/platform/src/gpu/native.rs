//! Concrete backend families and resource-owned native memoization, entirely inside Rust.
use crate::gpu::{
    abi::Size,
    resource::{BufferVersion, TextureVersion, SamplerVersion, PipelineVersion},
};
use std::{cell::RefCell, rc::Rc};

/// One operation can cross multiple native boundaries. Once a queue or
/// immediate operation was attempted, no later error can undo that fact.
#[derive(Default)]
pub(crate) struct IssueState(bool);
impl IssueState {
    /// Call immediately before a potentially observable native operation.
    pub(crate) fn begin(&mut self) {
        self.0 = true;
    }
    /// A rejection is possible only while this is false.
    pub(crate) fn attempted(&self) -> bool {
        self.0
    }
}

/// Physical limits for one renderable image. These values are
/// detached from the device so callers can retain capability snapshots.
#[derive(Clone, Copy)]
pub struct AttachmentLimits {
    /// Maximum width and height for all output allocation usages together.
    pub extent: [u32; 2],
    /// Maximum extent for four-sample attachments, zero when unavailable.
    pub multisample_extent: [u32; 2],
    /// Aggregate framebuffer cost. Zero means no additional byte budget.
    pub bytes: u32,
    /// Component alignment before this color is added to the framebuffer.
    pub alignment: u32,
    /// The attachment accepts fixed-function blending.
    pub blend: bool,
    /// Allow nearest subrectangles and flips on non-color storage.
    /// Same-size whole-image copies need only the usual load operations.
    pub depth_blit_regions: bool,
}
impl AttachmentLimits {
    /// The ES core color formats are either blendable normalized values
    /// or integer values which bypass blending.
    pub fn new(format: crate::gpu::abi::GpuTextureFormat, extent: [u32; 2]) -> Option<Self> {
        use crate::gpu::abi::GpuTextureClass;
        let info = format.info().ok()?;
        // Canonical multi-byte components require a matching native byte
        // layout. Retain the same restriction as texture authoring.
        if info.class != GpuTextureClass::Stencil && !crate::gpu::resource::sampled_format(format, crate::gpu::abi::GpuTextureDimension::D2, 1) {
            return None;
        }
        ((info.color_renderable || matches!(info.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil | GpuTextureClass::Stencil))
            && !extent.contains(&0))
        .then_some(Self {
            extent,
            bytes: 0,
            alignment: 1,
            blend: info.class == GpuTextureClass::Float,
            multisample_extent: [0; 2],
            depth_blit_regions: !cfg!(feature = "wgpu"),
        })
    }
}

/// A retained image can be compared with a driver without handing out a
/// physical context or allowing the holder to make it current.
pub(crate) mod physical {
    /// Reject terminal device loss before CPU transfers.
    pub trait Device {
        /// On GL this also selects the exact backing context.
        fn storage_available(&self) -> Result<(), String>;
        /// Observe a failed finalizer without selecting a context or polling work.
        fn health(&self) -> Result<(), String> {
            Ok(())
        }
    }
    /// Check the physical owner independently from public metadata.
    pub trait Image<C> {
        /// Compare lifetime owners without exposing the image's core.
        fn belongs_to(&self, core: &std::rc::Rc<C>) -> bool;
    }
}

/// Statically selected native resource family. Only the driver executes work.
///
/// Sealed to the built-in implementations. Each family supplies unique
/// COM vtables for the handle types that borrow its native state directly.
/// Adding a backend requires defining these projections and following the
/// completion and deletion rules in RENDERER_RESOURCE_LIFETIME.md.
///
/// A retained image must not reopen execution through a generic bound.
///
/// ```compile_fail,E0599
/// use neocogi_platform::gpu::native::NativeResources;
/// fn select<B: NativeResources>(image: &B::Image) -> Result<(), String> {
///     B::storage_available(B::image_core(image))
/// }
/// ```
pub trait NativeResources: crate::gpu::resource::handle::LocalBackend + Sized + 'static {
    /// True when the first vertex supplies flat list attributes. The public
    /// contract uses the last vertex of each ES primitive.
    fn first_provoking(_core: &Self::Core) -> bool {
        false
    }
    /// Maximum byte size of one native capture slot, or None if capture is unavailable.
    fn max_feedback_buffer_bytes(_core: &Self::Core) -> Option<u64> {
        None
    }
    /// Some adapters expose only conservative occlusion tests.
    fn exact_occlusion(_core: &Self::Core) -> bool {
        true
    }
    /// The selected backend applies a user-specified fixed sample mask.
    fn sample_coverage(_core: &Self::Core) -> bool {
        true
    }
    /// Inclusive aliased line-width interval on the selected device.
    fn line_widths(_core: &Self::Core) -> [f32; 2] {
        [1.; 2]
    }
    /// Rasterizer size range in pixels. A fixed-size backend accepts
    /// point lists but cannot consume a shader-controlled diameter.
    fn point_sizes(_core: &Self::Core) -> [f32; 2] {
        [1.0, 1.0]
    }
    /// Whether a compressed allocation's base extent must consist of
    /// whole blocks. Other mips may still end in a partial block.
    const BLOCK_ALIGNED_TEXTURES: bool = false;
    /// Maximum number of slots with independent preservation for
    /// unbound fragment outputs. GLES 3 guarantees four draw buffers.
    fn color_targets(_core: &Self::Core) -> u32 {
        4
    }
    /// Aggregate color limits are additional to the number of locations.
    fn color_byte_limit(_core: &Self::Core) -> u32 {
        0
    }
    /// Require native render, preservation, readback and sampling support.
    fn attachment_limits(core: &Self::Core, format: crate::gpu::abi::GpuTextureFormat) -> Option<AttachmentLimits> {
        AttachmentLimits::new(format, Self::render_extent(core))
    }

    /// Bounds of the single-sample RGBA8 framebuffer and its viewport
    /// before the global texture side limit is applied.
    fn render_extent(_core: &Self::Core) -> [u32; 2] {
        [u32::MAX; 2]
    }
    /// Largest individual linear allocation accepted by this backend.
    fn max_buffer_bytes(_core: &Self::Core) -> u64 {
        crate::gpu::abi::MAX_BUFFER_BYTES as u64
    }
    /// Maximum cube side, volume side and array layer count in that order.
    /// CPU fixtures have no native constraint beyond the byte limits.
    fn texture_limits(_core: &Self::Core) -> [u32; 3] {
        [16384, 2048, 2048]
    }
    /// Some wgpu GL devices infer the target from layer count and
    /// dimensions. Reject shapes that would be bound to another target.
    fn inferred_array_target(_core: &Self::Core) -> bool {
        false
    }
    /// Maximum width, height, slice count and level count for one image
    /// encoding and target. Global device ceilings also apply.
    fn sampled_limits(_core: &Self::Core, _format: crate::gpu::abi::GpuTextureFormat, _dimension: crate::gpu::abi::GpuTextureDimension) -> Option<[u32; 4]> {
        Some([u32::MAX; 4])
    }
    /// Physical vertex-output and fragment-input component limits. wgpu
    /// counts interface variables, represented here as four lanes each.
    fn interstage_components(_core: &Self::Core) -> (u32, u32) {
        (64, 64)
    }
    /// Binding ceilings after reserving private resources. The CPU
    /// fixture uses the full contract limits.
    fn binding_limits(_core: &Self::Core) -> crate::render::shader::BindingLimits {
        crate::render::shader::BindingLimits::MAX
    }

    /// Hardware/context lifetime only; no renderer, resource map, channel endpoint or submitted work.
    type Core: physical::Device + 'static;
    /// Initialized native vertex/index allocation, independent of its source version.
    type Buffer: 'static;
    /// Shared initialized native image, with no public COM owner or source-version back-reference.
    type Image: physical::Image<Self::Core> + 'static;
    /// Immutable native sampling state.
    type Sampler: 'static;
    /// Linked target-compatible native pipeline; never owns its parent version.
    type Pipeline: 'static;
    /// Renderer-owned attachment signature, not a shader compiler input or public selector.
    type PipelineKey: Clone + Eq;
    /// Exclusive concrete driver access; only this backend can construct its preparation capability.
    type Preparation<'a>
    where
        Self: 'a;

    /// Immutable device format selected before foreign compilation; no callback may change it.
    fn shader_target(core: &Self::Core) -> crate::render::shader::ShaderTarget;

    /// Actual native core selected by this exclusive preparation transaction.
    fn core<'a>(preparation: &'a Self::Preparation<'_>) -> &'a Rc<Self::Core>;
    /// Checks authoritative native health before either creation or Ready reuse.
    fn check(preparation: &mut Self::Preparation<'_>) -> Result<(), String>;
    /// Immutable dimensions of that same admitted native allocation.
    fn image_size(image: &Self::Image) -> Size;
    /// The host must preserve the physical image's canonical byte layout
    /// and sample type across exports and imports.
    fn image_format(_image: &Self::Image) -> crate::gpu::abi::GpuTextureFormat {
        crate::gpu::abi::GpuTextureFormat::Rgba8Unorm
    }

    /// A dropped tentative upload can require a complete retry even without a new CPU edit.
    #[cfg(feature = "wgpu")]
    fn buffer_needs_upload(_native: &Rc<Self::Buffer>, _preparation: &mut Self::Preparation<'_>) -> bool {
        false
    }
    /// Includes compressed selections whose native allocation contains a prefix.
    #[cfg(feature = "wgpu")]
    fn image_needs_upload(_native: &Self::Image) -> bool {
        false
    }

    /// Creates/initializes a candidate, retaining actual unpublished owners for any issued uploads.
    fn buffer(source: &BufferVersion<Self>, preparation: &mut Self::Preparation<'_>) -> Result<Rc<Self::Buffer>, String>;
    /// Refreshes the same idle allocation after a published upload. No older
    /// logical capture or native prepared/completion owner may still access it.
    fn update_buffer(source: &BufferVersion<Self>, native: &Rc<Self::Buffer>, preparation: &mut Self::Preparation<'_>) -> Result<(), String>;
    /// Create an image or capture an authenticated import for this draw.
    fn image(source: &TextureVersion<Self>, preparation: &mut Self::Preparation<'_>) -> Result<Rc<Self::Image>, String>;
    /// Refreshes existing idle image storage; imports and immutable data never call this.
    fn update_image(source: &TextureVersion<Self>, native: &Rc<Self::Image>, preparation: &mut Self::Preparation<'_>) -> Result<(), String>;
    /// Creates immutable sampling state on the matching native core.
    fn sampler(source: &SamplerVersion<Self>, preparation: &mut Self::Preparation<'_>) -> Result<Rc<Self::Sampler>, String>;
    /// Builds one native target variant. Validation scopes must finish before returning success.
    fn pipeline(source: &PipelineVersion<Self>, key: &Self::PipelineKey, preparation: &mut Self::Preparation<'_>) -> Result<Rc<Self::Pipeline>, String>;
}

/// Resource-local native state. Only immutable payload versions may contain this memoization.
enum State<T, C> {
    /// No successful realization exists; a failed candidate leaves this state retryable.
    Unprepared,
    /// Published only after native creation, initialization admission and scoped validation succeed.
    Ready(Rc<T>, C),
}

/// The one shared-mutation boundary in an otherwise immutable version.
/// Fields and publication are private; external Rust readers cannot replace captured backings.
pub(crate) struct NativeSlot<T, C = ()> {
    /// Short borrows inspect/publish a successful candidate, never span native construction.
    state: RefCell<State<T, C>>,
    /// Last position in a Vulkan upload list. Immutable versions can be
    /// shared across draws, so only this hint changes through a shared
    /// borrow. A hit always requires the exact live source in this list.
    #[cfg(feature = "vulkan")]
    pub(crate) upload_index: std::cell::Cell<usize>,
}
impl<T, C> Default for NativeSlot<T, C> {
    fn default() -> Self {
        Self {
            state: RefCell::new(State::Unprepared),
            #[cfg(feature = "vulkan")]
            upload_index: Default::default(),
        }
    }
}
impl<T, C: Default> NativeSlot<T, C> {
    /// Rotate only final append stores of one capacity. Prepared and submitted work
    /// owns native references independently of the CPU bytes. A still-busy store
    /// may be useful after retirement, but never delay an append to wait for it.
    pub(crate) fn reset_append(&mut self, in_flight: &mut Vec<Rc<T>>) {
        if !self.idle() {
            let State::Ready(previous, _) = std::mem::replace(self.state.get_mut(), State::Unprepared) else {
                unreachable!("exclusive unprepared slot is idle")
            };
            // Retention is optional. On allocation failure the actual users still own it.
            if in_flight.try_reserve(1).is_ok() {
                in_flight.push(previous);
            }
        }
        let state = self.state.get_mut();
        in_flight.retain(|buffer| {
            if Rc::strong_count(buffer) > 1 {
                return true;
            }
            if matches!(state, State::Unprepared) && Rc::weak_count(buffer) == 0 {
                *state = State::Ready(buffer.clone(), C::default());
            }
            false
        });
    }

    /// An unprepared slot permits a write but has no store to retain at maintenance.
    pub(crate) fn has_idle_store(&self) -> bool {
        matches!(&*self.state.borrow(), State::Ready(value, _) if Rc::strong_count(value) == 1 && Rc::weak_count(value) == 0)
    }

    /// Last-owner physical proof is separate from the logical slot's Rc ownership.
    pub(crate) fn idle(&self) -> bool {
        match self.state.try_borrow() {
            Ok(state) => match &*state {
                State::Unprepared => true,
                State::Ready(value, _) => Rc::strong_count(value) == 1 && Rc::weak_count(value) == 0,
            },
            Err(_) => false,
        }
    }

    /// Check exclusivity before installing any planning or refresh owner.
    /// Release the cell borrow before any GL callback can select a context.
    pub(crate) fn inspect(&self, writing: bool) -> Result<Option<Rc<T>>, String> {
        let state = self.state.try_borrow().map_err(|_| "native resource is busy")?;
        match &*state {
            State::Unprepared => Ok(None),
            State::Ready(value, _) if !writing || (Rc::strong_count(value) == 1 && Rc::weak_count(value) == 0) => Ok(Some(value.clone())),
            State::Ready(..) => Err("native resource still has prepared or submitted owners".into()),
        }
    }

    /// Inspect the native upload state without creating a second owner.
    #[cfg(feature = "wgpu")]
    pub(crate) fn needs_upload(&self, stale: impl FnOnce(&Rc<T>) -> bool) -> Result<bool, String> {
        Ok(match &*self.state.try_borrow().map_err(|_| "native resource is busy")? {
            State::Unprepared => false,
            State::Ready(native, _) => stale(native),
        })
    }

    /// A completed authoring write refreshes capacity without replacing its handle.
    /// New slots need no refresh because their first realization reads current bytes.
    pub(crate) fn refresh(&self, update: impl FnOnce(&Rc<T>) -> Result<(), String>) -> Result<(), String> {
        if let Some(value) = self.inspect(true)? {
            update(&value)?;
        }
        Ok(())
    }

    /// Vulkan owns every planned source exclusively between the last
    /// callback and this known submission. Commit without allocating or
    /// displacing an owner of the preceding generation.
    #[cfg(feature = "vulkan")]
    pub(crate) fn commit_planned(&self, native: &Rc<T>) {
        let mut state = self.state.borrow_mut();
        match &*state {
            State::Unprepared => *state = State::Ready(native.clone(), C::default()),
            State::Ready(current, _) => debug_assert!(Rc::ptr_eq(current, native)),
        }
    }

    /// Publication follows a successful upload and revalidates the exact backing.
    #[cfg(any(feature = "glow", feature = "webgl"))]
    pub(crate) fn publish(&self, native: &Rc<T>) -> Result<(), String> {
        let mut slot = self.state.try_borrow_mut().map_err(|_| "native resource is busy")?;
        match &*slot {
            State::Unprepared => *slot = State::Ready(native.clone(), C::default()),
            State::Ready(value, _) if Rc::ptr_eq(value, native) => {}
            State::Ready(..) => return Err("different native resource published during initialization".into()),
        }
        Ok(())
    }

    /// Backend-owned constructors run outside the cell borrow under exclusive preparation.
    pub(crate) fn realize(&self, create: impl FnOnce() -> Result<Rc<T>, String>) -> Result<Rc<T>, String> {
        match &*self.state.try_borrow().map_err(|_| "native resource is busy")? {
            State::Ready(value, _) => return Ok(value.clone()),
            State::Unprepared => {}
        }
        let value = create()?;
        let mut state = self.state.try_borrow_mut().map_err(|_| "native resource is busy")?;
        if !matches!(*state, State::Unprepared) {
            return Err("native resource changed during creation".into());
        }
        *state = State::Ready(value.clone(), C::default());
        Ok(value)
    }
}

/// A GL block that needs extra padding within a larger logical allocation.
/// Only the independent native buffer and its own receipt can outlive this slot.
#[cfg(any(feature = "glow", feature = "webgl"))]
pub(crate) struct UniformCopy<T> {
    /// Storage and revision from which the range was initialized.
    key: crate::gpu::resource::ContentKey,
    /// Exact logical bytes excluding native padding.
    range: std::ops::Range<usize>,
    /// Prepared draws and outstanding writes keep storage alive. A cache hit requires an existing strong
    /// owner.
    native: std::rc::Weak<T>,
}

#[cfg(any(feature = "glow", feature = "webgl"))]
impl<T> NativeSlot<T, Vec<UniformCopy<T>>> {
    /// Lookup never extends an idle allocation past the last active use.
    pub(crate) fn uniform_copy(&self, key: crate::gpu::resource::ContentKey, range: std::ops::Range<usize>) -> Result<Option<Rc<T>>, String> {
        let slot = self.state.try_borrow().map_err(|_| "native resource is busy")?;
        let State::Ready(_, copies) = &*slot else { return Ok(None) };
        Ok(copies
            .iter()
            .find(|entry| entry.key == key && entry.range == range)
            .and_then(|hit| hit.native.upgrade()))
    }

    /// Install at most sixteen weak entries. The caller reserved spare slots
    /// during preparation, before a newly created backing could be published.
    pub(crate) fn cache_uniform(
        &self,
        key: crate::gpu::resource::ContentKey,
        range: std::ops::Range<usize>,
        native: &Rc<T>,
        spare: &mut Vec<UniformCopy<T>>,
    ) -> Result<(), String> {
        let mut slot = self.state.try_borrow_mut().map_err(|_| "native resource is busy")?;
        let State::Ready(_, copies) = &mut *slot else {
            return Err("missing uniform backing".into());
        };
        if copies.capacity() == 0 {
            std::mem::swap(copies, spare);
        }
        // Weak references can never invoke a GL destructor during eviction.
        copies.retain(|entry| entry.native.strong_count() != 0);
        if copies.len() == 16 {
            copies.remove(0);
        }
        debug_assert!(copies.len() < copies.capacity());
        copies.push(UniformCopy {
            key,
            range,
            native: Rc::downgrade(native),
        });
        Ok(())
    }


}

/// Same backend does not imply the same device/context. Check held owners before any slot read.
pub(crate) fn check_core<B: NativeResources>(core: &Rc<B::Core>, preparation: &mut B::Preparation<'_>) -> Result<(), String> {
    if !Rc::ptr_eq(core, B::core(preparation)) {
        return Err("resource belongs to an incompatible driver instance".into());
    }
    B::check(preparation)
}

/// The driver retains the native proof until signalled or safely torn down.
pub(crate) trait Fence {
    /// Resolve a submitted pixel copy exactly once, only after a successful wait.
    fn resolve_pixels(&mut self, _bytes: &mut [u8]) -> Result<(), String> {
        Err("submission has no pixel transfer".into())
    }
    /// Return true only for proven completion. Zero is a nonblocking observation.
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String>;
    /// Order later device commands after the fence without blocking the caller.
    fn wait_gpu(&self) -> Result<(), String>;
}
