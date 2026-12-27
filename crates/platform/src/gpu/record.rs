//! CPU command recording owned directly by the device.
//! Dropping an opaque handle never calls back into a mutably borrowed device.
use crate::gpu::native::NativeResources;
use neocogi_com_sdk::NC_E_DROPPED;
use crate::gpu::{
    abi::*,
    budget::{Account, PendingCharge, ViewCharge},
    command::*,
    resource::*,
    scope::ViewStack,
};
use neocogi_com_sdk::{com_object, ComBox, ComRef, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{
    collections::HashMap,
    rc::{Rc, Weak},
};

/// Immutable host-owned block; domain provenance also exists for clear-only/empty work.
pub struct Block<B: crate::gpu::native::NativeResources> {
    /// Captured final visible root, independent of later caller envelopes.
    pub(crate) root: RenderViewRoot,
    /// Ordered generic commands, never callbacks or mutable public resources.
    pub(crate) commands: Vec<Command<B>>,
    /// Source work retained for checking each submitted occurrence.
    #[cfg(feature = "extended-rendering")]
    cost: Cost,
    /// Balanced ranges into the immutable command list, in begin order.
    #[cfg(feature = "extended-rendering")]
    pub(crate) operations: Vec<crate::gpu::query::Operation>,
    /// Keeps admission/native lifetime authority outside device-owned caches.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// Capacity of the original bounded recorder, retained with its transferred data.
    _base: PendingCharge,
}
impl<B: crate::gpu::native::NativeResources> Block<B> {
    /// Observes the immutable target captured from the resource group's trusted creation path.
    /// This metadata exposes no attachment handle or permission to submit to another target.
    pub fn target(&self) -> &Rc<crate::gpu::target::SurfaceTarget<B>> {
        &self.domain.target
    }

    /// Retains original command capacity in native/in-flight representations without device authority.
    /// The returned guards share only the reservations and cannot submit, observe or reopen a domain.
    pub fn retain_capacity(&self) -> Vec<CommandCharge> {
        std::iter::once(CommandCharge { _charge: self._base.clone() })
            .chain(self.commands.iter().map(Command::retain_capacity))
            .collect()
    }

    /// Native executors validate driver ownership even for clear-only blocks with no resources.
    pub fn admit_on(&self, core: &Rc<B::Core>) -> Result<(), NcStatus> {
        if !Rc::ptr_eq(&self.domain.target.core, core) {
            return Err(RENDER_E_OWNER);
        }
        Ok(())
    }

    /// Resolve shader variants on the CPU before any native driver borrows
    /// the block. This never consults a mutable registration table.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn prepare_links(&self) -> Result<(), RenderError> {
        for command in &self.commands {
            if let Command::Draw(draw) = command {
                draw.pipeline.prepare_link(&self.domain)?;
            }
        }
        Ok(())
    }

    /// Final local admission check after every foreign stream callback has completed.
    pub fn admit(&self) -> Result<(), NcStatus> {
        self.domain.ensure_open()
    }
}

#[com_object(persist = false, interfaces(IRenderViewBlock), ownership = exclusive)]
/// Sealed contribution owned by the stream. Its registration expires with the box.
struct BlockOwner<B: crate::gpu::native::NativeResources> {
    /// Keeps the registration alive independently of any prepared snapshot.
    _state: Rc<BlockObject<B>>,
}

/// A distinct registration prevents a retained snapshot from authenticating a recycled address.
pub(crate) struct BlockObject<B: crate::gpu::native::NativeResources> {
    /// Sealed data can outlive public ownership during detached preparation.
    block: Rc<Block<B>>,
}
impl<B: crate::gpu::native::NativeResources> IRenderViewBlock for BlockOwner<B> {}

/// Weak proof of a frame issued by this device.
pub(crate) type FrameKey = Binding<IRenderRecordingFrameAbi>;
/// The current view registration, including its original generation.
pub(crate) type ViewKey = Binding<IRenderViewAbi>;

#[com_object(persist=false,interfaces(IRenderRecordingFrame),ownership=exclusive)]
/// The only strong reference that keeps the active frame alive.
struct FrameHandle {
    /// A view cannot extend the lifetime of this marker.
    _lifetime: Rc<Registration>,
}
impl IRenderRecordingFrame for FrameHandle {}

#[com_object(persist=false,interfaces(IRenderView),ownership=exclusive)]
/// View ownership holds quota even after transfer, cancellation or expiry.
struct ViewHandle {
    /// Only this object keeps the view registration live.
    _lifetime: Rc<Registration>,
    /// Released on handle drop even if a pending payload remains.
    _charge: ViewCharge,
}
impl IRenderView for ViewHandle {}

impl<B: NativeResources> ResourceManager<B> {
    /// A new marker is allocated for every frame, including reuse of a COM address.
    pub(crate) fn create_frame_handle(&mut self) -> Result<(ComBox<IRenderRecordingFrameAbi>, FrameKey), NcStatus> {
        self.frames.collect();
        let lifetime = self.frames.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IRenderRecordingFrameAbi> = ComBox::try_new(FrameHandle { _lifetime: lifetime })?;
        let key = self.frames.insert(handle.as_com_ref(), marker, ())?;
        Ok((handle, key))
    }
    /// Reserve the live-view count before returning the handle. Failures refund it.
    pub(crate) fn create_view_handle(&mut self, group: &ResourceGroup<B>) -> Result<(ComBox<IRenderViewAbi>, ViewKey), NcStatus> {
        self.views.collect();
        let lifetime = self.views.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IRenderViewAbi> = ComBox::try_new(ViewHandle {
            _lifetime: lifetime,
            _charge: group.account.view()?,
        })?;
        let key = self.views.insert(handle.as_com_ref(), marker, ())?;
        Ok((handle, key))
    }
    /// Prepare a separate registration before removing the frame's copy.
    pub(crate) fn register_block(&mut self, block: Rc<Block<B>>) -> Result<ComBox<IRenderViewBlockAbi>, NcStatus> {
        // Dead weak entries must not grow indefinitely on recording-only clients.
        if self.blocks.len() == self.blocks.capacity() {
            self.blocks.retain(|_, v| v.strong_count() != 0);
        }
        self.blocks.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let state = Rc::new(BlockObject { block });
        let marker = Rc::downgrade(&state);
        let handle: ComBox<IRenderViewBlockAbi> = ComBox::try_new(BlockOwner { _state: state })?;
        self.blocks.insert(handle.as_raw().object as usize, marker);
        Ok(handle)
    }
    /// The snapshot outlives its wrapper without keeping that wrapper registered.
    pub(crate) fn block_snapshot(&self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<B>>, NcStatus> {
        self.blocks
            .get(&(block.as_raw().object as usize))
            .and_then(Weak::upgrade)
            .map(|v| v.block.clone())
            .ok_or(RENDER_E_OWNER)
    }
}

/// Source work includes implicit clears and attempts skipped during lowering.
#[cfg(feature = "extended-rendering")]
#[derive(Default)]
struct Cost {
    /// Number of user draw and regional clear commands.
    draws: u32,
    /// Source elements, including instance multiplication.
    elements: u64,
}

/// One account's cumulative attempts; retaining the account makes its map key generation-safe.
struct Work {
    /// Counters only, never native device or UI ownership.
    account: Rc<Account>,
    /// Draws and regional clear attempts, including automatic view initialization.
    draws: u32,
    /// Vertex/index work including instance multiplication.
    elements: u64,
}

/// Per-group attempted work survives cancellation and transfer until frame end.
#[derive(Default)]
pub(crate) struct FrameCounters {
    /// The retained account protects against address reuse.
    work: HashMap<usize, Work>,
}
impl FrameCounters {
    /// Count before storage selection and validation, including cancelled work.
    pub(crate) fn charge(&mut self, account: &Rc<Account>, elements: u64) -> Result<(), NcStatus> {
        self.add(account, 1, elements)
    }

    /// Add a block's complete source work in constant time. The same immutable
    /// block may occur more than once, including on a later submission.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn validate_stream<B: NativeResources>(blocks: &[Rc<Block<B>>]) -> Result<(), NcStatus> {
        // An individual block already passed the group's recording limits.
        if let [block] = blocks {
            return if block.cost.draws <= MAX_RENDER_BLOCKS {
                Ok(())
            } else {
                Err(NC_E_OUT_OF_RANGE)
            };
        }
        let mut counters = Self::default();
        let mut draws = 0u32;
        let mut elements = 0u64;
        for block in blocks {
            let cost = &block.cost;
            draws = draws.checked_add(cost.draws).filter(|n| *n <= MAX_RENDER_BLOCKS).ok_or(NC_E_OUT_OF_RANGE)?;
            elements = elements.checked_add(cost.elements).ok_or(NC_E_OUT_OF_RANGE)?;
            counters.add(&block.domain.account, cost.draws, cost.elements)?;
        }
        Ok(())
    }

    /// Recording and submission use independent totals with identical limits.
    fn add(&mut self, account: &Rc<Account>, count: u32, elements: u64) -> Result<(), NcStatus> {
        let key = Rc::as_ptr(account) as usize;
        let work = &mut self.work;
        work.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let entry = work.entry(key).or_insert_with(|| Work {
            account: account.clone(),
            draws: 0,
            elements: 0,
        });
        let draws = entry.draws.checked_add(count).ok_or(NC_E_OUT_OF_RANGE)?;
        let total = entry.elements.checked_add(elements).ok_or(NC_E_OUT_OF_RANGE)?;
        // Record exhaustion too; another session cannot retry with a reset counter.
        entry.draws = draws;
        entry.elements = total;
        if draws > entry.account.limits.frame_draws || total > entry.account.limits.frame_indices {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }
}

/// The sole CPU recording. Entering Idle releases the view, commands and counters together.
/// The device owns one such value. Keep its storage across frames to avoid
/// allocating the active variant on every begin_frame.
#[allow(clippy::large_enum_variant)]
enum Recording<B: NativeResources> {
    /// No active frame. Native submission is permitted.
    Idle,
    /// One live frame, with at most one view being recorded.
    Recording {
        /// Weak proof of the application's exclusive frame.
        frame: FrameKey,
        /// Counts attempted work across successive views.
        work: FrameCounters,
        /// Most recent recording or terminal state.
        current: CurrentView<B>,
    },
}

/// Each transition moves or releases its sole payload.
/// Keeping the recorder inline avoids an allocation on every view.
#[allow(clippy::large_enum_variant)]
enum CurrentView<B: NativeResources> {
    /// No view has started.
    Empty,
    /// Checked mutable commands.
    Recording(ViewKey, Recorder<B>),
    /// Sealed work remains accessible through the frame after view drop.
    Committed(ViewKey, Rc<Block<B>>),
    /// Idempotent cancellation of a healthy view.
    Cancelled(ViewKey),
    /// The first failure survives all calls until frame abort.
    Rejected(ViewKey, NcStatus),
    /// The payload was transferred or explicitly discarded.
    Expired(ViewKey),
}
impl<B: NativeResources> CurrentView<B> {
    /// Check identity before exposing even a previously recorded error.
    fn check(&self, key: &ViewKey) -> Result<(), NcStatus> {
        let active = match self {
            Self::Empty | Self::Expired(_) => return Err(NC_E_DROPPED),
            Self::Recording(k, _) | Self::Committed(k, _) | Self::Cancelled(k) | Self::Rejected(k, _) => k,
        };
        if !active.matches(key) || !key.live() {
            return Err(NC_E_DROPPED);
        }
        if let Self::Rejected(_, err) = self {
            return Err(*err);
        }
        Ok(())
    }
    /// Invalidate pending work when the independent controller closes.
    fn observe_group(&mut self) {
        let key = match self {
            Self::Recording(k, r) if r.domain.ensure_open().is_err() => k,
            Self::Committed(k, b) if b.domain.ensure_open().is_err() => k,
            _ => return,
        };
        *self = Self::Rejected(key.clone(), NC_E_DROPPED);
    }
}

/// Ordinary CPU state only. No driver, execution interface or resource table.
pub(crate) struct RenderState<B: NativeResources> {
    /// Recording phase owned by the device.
    recording: Recording<B>,
    /// Reusable painter-ordered list, cleared at the end of submission.
    pub(crate) prepared: Vec<Rc<Block<B>>>,
}
impl<B: NativeResources> RenderState<B> {
    /// Start without a device reference or identity.
    pub(crate) fn new() -> Self {
        Self {
            recording: Recording::Idle,
            prepared: Vec::new(),
        }
    }
    /// Observe abandonment on entry and again after external callbacks.
    pub(crate) fn discard_dropped_frame(&mut self) {
        if let Recording::Recording { frame, current, .. } = &mut self.recording {
            if !frame.live() {
                self.recording = Recording::Idle;
            } else {
                current.observe_group();
            }
        }
    }
    /// Phase check before any provider callback.
    pub(crate) fn require_idle(&mut self) -> Result<(), NcStatus> {
        self.discard_dropped_frame();
        match self.recording {
            Recording::Idle => Ok(()),
            _ => Err(RENDER_E_BUSY),
        }
    }
    /// No frame can overlap another, including one from a different host borrow.
    pub(crate) fn begin_frame(&mut self, frame: FrameKey) -> Result<(), NcStatus> {
        self.require_idle()?;
        self.recording = Recording::Recording {
            frame,
            work: FrameCounters::default(),
            current: CurrentView::Empty,
        };
        Ok(())
    }
    /// Only the supplied frame may end, transfer or replace its view.
    fn frame(&mut self, key: &FrameKey) -> Result<(&mut FrameCounters, &mut CurrentView<B>), NcStatus> {
        self.discard_dropped_frame();
        match &mut self.recording {
            Recording::Recording { frame, work, current } if frame.matches(key) => Ok((work, current)),
            _ => Err(NC_E_DROPPED),
        }
    }
    /// Ending never submits. A failed end still permits explicit abort.
    pub(crate) fn end_frame(&mut self, key: &FrameKey) -> Result<(), NcStatus> {
        match self.frame(key)?.1 {
            CurrentView::Rejected(_, error) => return Err(*error),
            CurrentView::Committed(..) | CurrentView::Recording(..) => return Err(RENDER_E_STATE),
            _ => {}
        }
        self.recording = Recording::Idle;
        Ok(())
    }
    /// Release pending work immediately without affecting transferred blocks.
    pub(crate) fn abort_frame(&mut self, key: &FrameKey) -> Result<(), NcStatus> {
        self.frame(key)?;
        self.recording = Recording::Idle;
        Ok(())
    }
    /// Restrict replacement to an empty or already resolved view.
    pub(crate) fn can_begin_view(&mut self, key: &FrameKey) -> Result<(), NcStatus> {
        match self.frame(key)?.1 {
            CurrentView::Empty | CurrentView::Cancelled(_) | CurrentView::Expired(_) => Ok(()),
            CurrentView::Rejected(_, e) => Err(*e),
            _ => Err(RENDER_E_BUSY),
        }
    }
    /// Attempted automatic clears count even if the caller later cancels.
    pub(crate) fn begin_view(&mut self, key: &FrameKey, view: ViewKey, root: RenderViewRoot, group: Rc<ResourceGroup<B>>) -> Result<(), NcStatus> {
        self.can_begin_view(key)?;
        let (work, current) = self.frame(key)?;
        if group.permissions.initialize_depth {
            work.charge(&group.account, 3)?;
        }
        let recorder = Recorder::new(root, &group)?;
        *current = CurrentView::Recording(view, recorder);
        Ok(())
    }
    /// A widget borrows just a view. The frame owner may have dropped it in a callback.
    fn view(&mut self, key: &ViewKey) -> Result<(&mut FrameCounters, &mut CurrentView<B>), NcStatus> {
        self.discard_dropped_frame();
        let Recording::Recording { work, current, .. } = &mut self.recording else {
            return Err(NC_E_DROPPED);
        };
        current.check(key)?;
        Ok((work, current))
    }
    /// A failed selection takes precedence over closure in the same callback.
    /// Save the original failure before observing group revocation. A dropped
    /// frame has no surviving state in which to report another error.
    pub(crate) fn reject_draw(&mut self, key: &ViewKey, error: NcStatus) {
        if let Recording::Recording { frame, current, .. } = &mut self.recording {
            if !frame.live() {
                self.recording = Recording::Idle;
            } else if matches!(current,CurrentView::Recording(k,_) if k.matches(key)) {
                *current = CurrentView::Rejected(key.clone(), error);
            }
        }
    }
    /// Access a live recording only, and remember the first command error.
    pub(crate) fn command<T>(&mut self, key: &ViewKey, apply: impl FnOnce(&mut FrameCounters, &mut Recorder<B>) -> Result<T, NcStatus>) -> Result<T, NcStatus> {
        let (work, current) = self.view(key)?;
        let CurrentView::Recording(_, recorder) = current else {
            return Err(RENDER_E_STATE);
        };
        let result = apply(work, recorder);
        if let Err(error) = result {
            *current = CurrentView::Rejected(key.clone(), error);
        }
        result
    }
    /// Metadata on a sealed view describes the original balanced root.
    pub(crate) fn view_info(&mut self, key: &ViewKey) -> Result<RenderViewInfo, NcStatus> {
        match self.view(key)?.1 {
            CurrentView::Recording(_, r) => Ok(r.info()),
            CurrentView::Committed(_, b) => {
                let local = b.root.local;
                let bounds = Rect {
                    x: 0,
                    y: 0,
                    width: local.width,
                    height: local.height,
                };
                Ok(RenderViewInfo {
                    root: local,
                    viewport: bounds,
                    clip: bounds,
                    bounds,
                })
            }
            _ => Err(RENDER_E_STATE),
        }
    }
    /// Seal exactly once. A failed balance check rejects the view.
    pub(crate) fn end_view(&mut self, key: &ViewKey) -> Result<(), NcStatus> {
        self.command(key, |_, r| {
            #[cfg(feature = "extended-rendering")]
            r.scopes.balanced()?;
            if r.stack.depth() == 1 { Ok(()) } else { Err(RENDER_E_STATE) }
        })?;
        let (_, current) = self.view(key)?;
        let CurrentView::Recording(k, r) = std::mem::replace(current, CurrentView::Empty) else {
            unreachable!()
        };
        *current = CurrentView::Committed(k, Rc::new(r.into_block()));
        Ok(())
    }
    /// A cancellation cannot clear a rejection or discard an already sealed block.
    pub(crate) fn cancel_view(&mut self, key: &ViewKey) -> Result<(), NcStatus> {
        let (_, current) = self.view(key)?;
        match current {
            CurrentView::Recording(..) => *current = CurrentView::Cancelled(key.clone()),
            CurrentView::Cancelled(_) => {}
            _ => return Err(RENDER_E_STATE),
        }
        Ok(())
    }
    /// Inspect the current session through the frame, independently of the view handle.
    pub(crate) fn view_state(&mut self, key: &FrameKey) -> Result<RenderViewState, NcStatus> {
        Ok(match self.frame(key)?.1 {
            CurrentView::Empty => return Err(RENDER_E_STATE),
            CurrentView::Recording(..) => RenderViewState::Recording,
            CurrentView::Committed(..) => RenderViewState::Committed,
            CurrentView::Cancelled(_) => RenderViewState::Cancelled,
            CurrentView::Rejected(..) => RenderViewState::Rejected,
            CurrentView::Expired(_) => RenderViewState::Expired,
        })
    }
    /// Register first. If registration fails the same block can be taken again.
    pub(crate) fn take_block(&mut self, key: &FrameKey, resources: &mut ResourceManager<B>) -> Result<ComBox<IRenderViewBlockAbi>, NcStatus> {
        let current = self.frame(key)?.1;
        match current {
            CurrentView::Committed(k, b) => {
                let handle = resources.register_block(b.clone())?;
                *current = CurrentView::Expired(k.clone());
                Ok(handle)
            }
            CurrentView::Rejected(_, e) => Err(*e),
            _ => Err(RENDER_E_STATE),
        }
    }
    /// Explicit abandonment discards pending data but never resets attempted work.
    pub(crate) fn expire_view(&mut self, key: &FrameKey) -> Result<(), NcStatus> {
        let current = self.frame(key)?.1;
        let k = match current {
            CurrentView::Empty => return Err(RENDER_E_STATE),
            CurrentView::Rejected(_, e) => return Err(*e),
            CurrentView::Recording(k, _) | CurrentView::Committed(k, _) | CurrentView::Cancelled(k) | CurrentView::Expired(k) => k,
        };
        *current = CurrentView::Expired(k.clone());
        Ok(())
    }
}
/// Caller input for a single draw. A mesh range can only be selected by ordinal.
#[derive(Clone, Copy)]
pub(crate) enum DrawRequest<'a> {
    /// Procedural vertex IDs with no declared streams.
    Procedural {
        /// First shader vertex ID.
        first: u32,
        /// Number of vertices.
        count: u32,
        /// Number of repetitions.
        instances: u32,
    },
    /// Per-vertex streams and the optional index binding come from one geometry.
    Geometry {
        /// Borrow the handle through admission and storage selection.
        geometry: ComRef<'a, IGpuGeometryAbi>,
        /// Ordinal in the immutable range list.
        range_index: u32,
        /// View bindings supply any per-instance inputs.
        instances: u32,
    },
}

/// A weak view binding. Geometry can retain the same storage independently.
struct BoundInstance {
    /// Exact public registration at the time of binding.
    object: Binding<IGpuBufferAbi>,
    /// Byte offset, stride and count, independent of the shader's instance ID.
    stream: GpuVertexStreamInfo,
}

/// One weakly observed texture/sampler pair.
struct BoundTexture {
    /// Immutable topology and sampling family checked at bind, matched at draw.
    sampled: GpuSampledType,
    /// Consuming shader stage.
    stage: GpuShaderStage,
    /// Stage-local sampled pair slot.
    slot: u32,
    /// Checked weak sampled texture construction proof.
    texture: Binding<IGpuTextureAbi>,
    /// Base and length validated against immutable storage at bind.
    #[cfg(feature = "extended-rendering")]
    selection: GpuTextureView,
    /// Checked weak sampler construction proof.
    sampler: Binding<IGpuSamplerAbi>,
}

/// Uniform buffer observation does not retain its public owner before a draw.
struct BoundUniform {
    /// Consuming programmable stage and stage-local slot.
    stage: GpuShaderStage,
    /// Validated stage-local uniform index.
    slot: u32,
    /// Actual registered buffer; wrappers pass their underlying driver resource.
    object: Binding<IGpuBufferAbi>,
    /// Aligned fixed-allocation byte base.
    offset: usize,
    /// Exact reflected shader byte extent.
    len: usize,
}

/// Ordinary owned mutable recording state, borrowed only while validating local commands.
pub(crate) struct Recorder<B: crate::gpu::native::NativeResources> {
    /// Checked single viewport/clip stack.
    stack: ViewStack,
    /// Pipeline binding is observed weakly until each draw captures it.
    pipeline: Option<Binding<IGpuPipelineAbi>>,
    /// Most recent lowered procedural sequence, released with the view.
    #[cfg(feature = "extended-rendering")]
    ramp: Option<Ramp<B>>,
    /// Last captured private block per stage, scoped to this recording.
    #[cfg(feature = "extended-rendering")]
    metadata: [Weak<BufferVersion<B>>; 2],
    /// Fixed sixteen slots, indexed by physical pipeline slot.
    instances: Vec<Option<BoundInstance>>,
    /// One weak sampled binding per available stage slot.
    textures: Vec<BoundTexture>,
    /// One weak uniform binding per available stage slot.
    uniforms: Vec<BoundUniform>,
    /// Source cost of this view, excluding sibling views on the same frame.
    #[cfg(feature = "extended-rendering")]
    cost: Cost,
    /// Open scopes and balanced ranges belong to this view alone.
    #[cfg(feature = "extended-rendering")]
    scopes: crate::gpu::query::Scopes,
    /// Commands already contain immutable resource versions and flattened bounds.
    commands: Vec<Command<B>>,
    /// Group checked at each command and again before frame acceptance.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// Bounded stack/binding metadata allocation.
    base: PendingCharge,
}
impl<B: crate::gpu::native::NativeResources> Recorder<B> {
    /// Allocates bounded state and inserts a regional depth-one clear only when explicitly requested.
    /// The frame counts the clear as attempted work before construction. The recorder reserves
    /// its command storage here. Color-only groups start with no commands.
    fn new(root: RenderViewRoot, domain: &Rc<ResourceGroup<B>>) -> Result<Self, NcStatus> {
        let limits = B::binding_limits(&domain.target.core);
        let texture_slots = 2 * limits.textures as usize;
        let uniform_slots = 2 * limits.uniforms as usize;
        let bytes = std::mem::size_of::<Self>()
            + domain.account.limits.stack_depth as usize * std::mem::size_of::<crate::gpu::scope::ViewState>()
            + 16 * std::mem::size_of::<Option<BoundInstance>>()
            + texture_slots * std::mem::size_of::<BoundTexture>()
            + uniform_slots * std::mem::size_of::<BoundUniform>();
        let base = domain.account.pending(bytes)?;
        let stack = ViewStack::new(root, domain.account.limits.stack_depth)?;
        let mut result = Self {
            stack,
            pipeline: None,
            #[cfg(feature = "extended-rendering")]
            ramp: None,
            #[cfg(feature = "extended-rendering")]
            metadata: Default::default(),
            instances: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
            commands: Vec::new(),
            #[cfg(feature = "extended-rendering")]
            scopes: Default::default(),
            #[cfg(feature = "extended-rendering")]
            cost: if domain.permissions.initialize_depth {
                Cost { draws: 1, elements: 3 }
            } else {
                Cost::default()
            },
            domain: domain.clone(),
            base,
        };
        result.instances.try_reserve_exact(16).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.instances.resize_with(16, || None);
        result.textures.try_reserve_exact(texture_slots).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.uniforms.try_reserve_exact(uniform_slots).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        if domain.permissions.initialize_depth {
            let charge = CommandCharge {
                _charge: domain.account.pending(std::mem::size_of::<Command<B>>())?,
            };
            result.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            result.commands.push(Command::ClearDepth { depth: 1.0, clip: root.target, charge });
        }
        Ok(result)
    }

    /// Discards transient weak bindings/stack while moving exactly one immutable payload.
    fn into_block(self) -> Block<B> {
        Block {
            root: self.stack.root(),
            commands: self.commands,
            #[cfg(feature = "extended-rendering")]
            operations: self.scopes.operations,
            #[cfg(feature = "extended-rendering")]
            cost: self.cost,
            domain: self.domain,
            _base: self.base,
        }
    }

    /// Recheck the weak view binding at draw time. A surviving geometry
    /// reference cannot substitute for the public instance registration.
    fn instance(
        &self,
        buffers: &mut Table<IGpuBufferAbi, BufferEntry<B>>,
        vertices: &mut Table<VertexBuffer, BufferObject<B>>,
        layout: &GpuVertexBufferLayout,
        needed: u32,
        empty: bool,
    ) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let bound = self.instances[layout.slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
        let object = buffers.resolve_storage_mut(vertices, &bound.object)?;
        same_domain(&self.domain, &object.domain)?;
        if bound.stream.stride != layout.stride {
            return Err(NC_E_INVALID_ARG);
        }
        if needed > bound.stream.element_count {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if empty {
            return Ok(None);
        }
        Ok(Some(VertexBinding {
            slot: layout.slot,
            buffer: object.linear()?.clone(),
            offset: bound.stream.offset,
            #[cfg(feature = "extended-rendering")]
            records: bound.stream.element_count,
        }))
    }

    /// Post-selection admission resolves all registrations again. Geometry
    /// already proved the index and vertex bounds for every range at creation.
    pub(crate) fn draw(&mut self, resources: &mut ResourceManager<B>, request: DrawRequest<'_>, _work: &mut FrameCounters) -> Result<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        if let Some((operation, plan)) = self.scopes.active() {
            let (count, instances) = match request {
                DrawRequest::Procedural { count, instances, .. } => (count, instances),
                DrawRequest::Geometry { geometry, range_index, instances } => {
                    let mesh = resources.geometries.get(geometry)?;
                    same_domain(&self.domain, &mesh.domain)?;
                    if matches!(mesh.info().indices, neocogi_com_sdk::ComOption::Some(_)) {
                        return Err(NC_E_INVALID_ARG);
                    }
                    (mesh.count(range_index)?, instances)
                }
            };
            if let Some(segment) = plan.append(operation, count, instances)? {
                let original = resources.pipelines.resolve(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
                let discard = original.current.info.rasterization.discard;
                let clip = self.stack.current().clip;
                let raster = !discard && clip.width != 0 && clip.height != 0;
                if raster {
                    self.charge(_work, u64::from(count) * u64::from(instances))?;
                }
                self.emit_draw(resources, request, Some(segment))?;
                if !raster {
                    return Ok(());
                }
            }
        }
        self.emit_draw(
            resources,
            request,
            #[cfg(feature = "extended-rendering")]
            None,
        )
    }
    /// Validate the same immutable input set for both native invocations.
    /// There are no application callbacks between them.
    fn emit_draw(
        &mut self,
        resources: &mut ResourceManager<B>,
        request: DrawRequest<'_>,
        #[cfg(feature = "extended-rendering")] feedback: Option<crate::gpu::feedback::Segment>,
    ) -> Result<(), NcStatus> {
        let pipeline = resources.pipelines.resolve(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
        same_domain(&self.domain, &pipeline.domain)?;
        let pipeline = pipeline.current.clone();
        #[cfg(feature = "extended-rendering")]
        let pipeline = if feedback.is_some() { pipeline.feedback.sibling()?.clone() } else { pipeline };
        let primitive = pipeline.info().primitive;
        let (geometry, range, index) = match request {
            DrawRequest::Procedural { first, count, instances } => {
                if !pipeline.input.bindings().is_empty() || primitive.restart {
                    return Err(RENDER_E_STATE);
                }
                if first.checked_add(count).is_none_or(|end| end > i32::MAX as u32) {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                let direct = (None, DrawRange::Vertices { first, count, instances }, None);
                #[cfg(feature = "extended-rendering")]
                if count > 0 && instances > 0 && pipeline.procedural_indices {
                    let (range, index) = Ramp::capture(&mut self.ramp, resources, &self.domain, primitive, GpuDrawRange { first, count }, instances)?;
                    (None, range, index)
                } else {
                    direct
                }
                #[cfg(not(feature = "extended-rendering"))]
                direct
            }
            DrawRequest::Geometry { geometry, range_index, instances } => {
                let mesh = resources.geometries.get(geometry)?;
                same_domain(&self.domain, &mesh.domain)?;
                if primitive.topology != mesh.primitive.topology || primitive.restart != mesh.primitive.restart {
                    return Err(NC_E_INVALID_ARG);
                }
                #[cfg(feature = "extended-rendering")]
                let (range, index) = if feedback.is_some() {
                    let GpuDrawRange { first, count } = mesh.range(range_index)?;
                    (DrawRange::Vertices { first, count, instances }, None)
                } else {
                    mesh.capture(range_index, instances)?
                };
                #[cfg(not(feature = "extended-rendering"))]
                let (range, index) = mesh.capture(range_index, instances)?;
                // Admission depends on source work, even if a marker or an
                // incomplete tail leaves the compiled list empty.
                (Some((mesh, mesh.count(range_index)?)), range, index)
            }
        };
        let (count, instances) = match range {
            DrawRange::Vertices { count, instances, .. } | DrawRange::Indices { count, instances, .. } => (count, instances),
        };
        if instances > i32::MAX as u32 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // Admission bounds both stream and binding counts at sixteen. All terms
        // below are small fixed-size records holding handles or scalar fields.
        let (mut uniform_count, mut texture_count) = (0, 0);
        for binding in pipeline.native_bindings() {
            match binding.kind {
                GpuBindingKind::Uniform(_) => uniform_count += 1,
                GpuBindingKind::SampledTexture(_) => texture_count += 1,
            }
        }
        let charge = self.domain.account.pending(
            std::mem::size_of::<Draw<B>>()
                + pipeline.vertex_buffers().len() * std::mem::size_of::<VertexBinding<B>>()
                + texture_count * std::mem::size_of::<SampledBinding<B>>()
                + uniform_count * std::mem::size_of::<UniformBinding<B>>(),
        )?;
        let mut streams = Vec::new();
        let mut textures = Vec::new();
        let mut uniforms = Vec::new();
        streams.try_reserve_exact(pipeline.vertex_buffers().len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        textures.try_reserve_exact(texture_count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        uniforms.try_reserve_exact(uniform_count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let state = self.stack.current();
        #[cfg(feature = "extended-rendering")]
        let bounds = if feedback.is_some() {
            // Capture uses a discard-only pipeline and never touches an
            // attachment. Keep a valid native viewport even when the view
            // root itself is empty at the far edge of the target.
            let unit = Rect { x: 0, y: 0, width: 1, height: 1 };
            (unit, unit)
        } else {
            (self.stack.target(state.viewport)?, self.stack.target(state.clip)?)
        };
        #[cfg(not(feature = "extended-rendering"))]
        let bounds = (self.stack.target(state.viewport)?, self.stack.target(state.clip)?);
        let (viewport, clip) = bounds;
        let empty = count == 0 || instances == 0 || clip.width == 0 || clip.height == 0;
        if let Some((mesh, source_count)) = geometry {
            // Validated pipeline layouts use unique slots. Equal counts after
            // finding all required slots rule out additional vertex inputs.
            let mut matched = 0;
            for layout in pipeline.input.bindings() {
                if let Some(stream) = match layout.step {
                    GpuStepMode::Vertex => {
                        matched += 1;
                        mesh.vertex(&mut resources.vertices, layout.slot, layout.stride, empty)?
                    }
                    GpuStepMode::Instance { divisor } => self.instance(
                        &mut resources.buffers,
                        &mut resources.vertices,
                        layout,
                        if source_count == 0 { 0 } else { instances.div_ceil(divisor) },
                        empty,
                    )?,
                } {
                    streams.push(stream);
                }
            }
            if matched != mesh.stream_count() {
                return Err(NC_E_INVALID_ARG);
            }
        }
        for binding in &pipeline.bindings {
            match binding.kind {
                GpuBindingKind::Uniform(byte_len) => {
                    let bound = self
                        .uniforms
                        .iter()
                        .find(|bound| bound.stage == binding.stage && bound.slot == binding.slot)
                        .ok_or(RENDER_E_STATE)?;
                    if bound.len != byte_len as usize {
                        return Err(NC_E_INVALID_ARG);
                    }
                    let buffer = {
                        let buffer = resources.buffers.resolve_storage_mut(&mut resources.vertices, &bound.object)?;
                        same_domain(&self.domain, &buffer.domain)?;
                        if empty {
                            continue;
                        }
                        buffer.linear().cloned()
                    }?;
                    uniforms.push(UniformBinding {
                        stage: bound.stage,
                        slot: bound.slot,
                        data: UniformData {
                            buffer,
                            offset: bound.offset,
                            len: bound.len,
                        },
                    });
                }
                GpuBindingKind::SampledTexture(expected) => {
                    let bound = self
                        .textures
                        .iter()
                        .find(|bound| bound.stage == binding.stage && bound.slot == binding.slot)
                        .ok_or(RENDER_E_STATE)?;
                    if bound.sampled != expected {
                        return Err(NC_E_INVALID_ARG);
                    }
                    let texture = {
                        let texture = resources.gpu_textures.resolve(&bound.texture)?;
                        same_domain(&self.domain, &texture.domain)?;
                        texture.texture().cloned()
                    }?;
                    let sampler = {
                        let sampler = resources.samplers.resolve(&bound.sampler)?;
                        same_domain(&self.domain, &sampler.domain)?;
                        Ok::<_, NcStatus>(sampler.current.clone())
                    }?;
                    // Recheck every recording input even on an empty draw.
                    // Only materialized draws need a selected backing.
                    #[cfg(feature = "extended-rendering")]
                    let texture = if !empty && (bound.selection.base_mip != 0 || bound.selection.mip_count != texture.desc().mip_count) {
                        resources.select_mips(&bound.texture, bound.selection)?
                    } else {
                        texture
                    };
                    textures.push(SampledBinding {
                        stage: bound.stage,
                        slot: bound.slot,
                        #[cfg(feature = "extended-rendering")]
                        swizzle: bound.selection.swizzle,
                        texture,
                        sampler,
                    });
                }
            }
        }
        if empty {
            return Ok(());
        }
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        #[cfg(feature = "extended-rendering")]
        for binding in pipeline.metadata_bindings() {
            let stage = binding.stage;
            let data = metadata::StageMetadata::capture(stage, &textures, &pipeline);
            uniforms.push(data.bind(resources, &self.domain, stage, &mut self.metadata[stage.0 as usize])?);
        }
        #[cfg(feature = "extended-rendering")]
        resources.prepare_vertices(
            &self.domain,
            self.pipeline.as_ref().ok_or(RENDER_E_STATE)?,
            &pipeline.input,
            &mut streams,
            instances,
        )?;
        self.commands.push(Command::Draw(Draw {
            #[cfg(feature = "extended-rendering")]
            feedback,
            pipeline,
            vertex_buffers: streams,
            index,
            textures,
            uniforms,
            range,
            viewport,
            clip,
            _charge: charge,
        }));
        Ok(())
    }
    /// View mapping is constrained independently from clipped visibility.
    pub(crate) fn push_view(&mut self, local: Rect) -> Result<RenderViewInfo, NcStatus> {
        self.stack.push_view(local)
    }
    /// Broad/negative-origin clips intersect host authority using checked wide edges.
    pub(crate) fn push_clip(&mut self, local: Rect) -> Result<(), NcStatus> {
        self.stack.push_clip(local)
    }
    /// Root underflow rejects the view before any native operation.
    pub(crate) fn pop(&mut self) -> Result<(), NcStatus> {
        self.stack.pop()
    }
    /// A successful checked frame charge also bounds this view's partial sum.
    pub(crate) fn charge(&mut self, work: &mut FrameCounters, elements: u64) -> Result<(), NcStatus> {
        work.charge(&self.domain.account, elements)?;
        #[cfg(feature = "extended-rendering")]
        {
            self.cost.draws += 1;
            self.cost.elements += elements;
        }
        Ok(())
    }
    /// A logical capture starts at the current pipeline and no native destination.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn begin_capture(&mut self, resources: &ResourceManager<B>, primitive: GpuFeedbackPrimitive, capacities: &[u64]) -> Result<u32, NcStatus> {
        let binding = self.pipeline.as_ref().ok_or(RENDER_E_STATE)?;
        let pipeline = resources.pipelines.resolve(binding)?;
        same_domain(&self.domain, &pipeline.domain)?;
        let plan = crate::gpu::feedback::Plan::new(&pipeline.current, primitive, capacities, &self.domain)?;
        self.scopes.begin_capture(&self.domain.account, binding.clone(), plan, self.commands.len())
    }
    /// Permit ordinary draws and program changes.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn pause_capture(&mut self) -> Result<(), NcStatus> {
        self.scopes.pause()
    }
    /// Continue with the original live pipeline.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn resume_capture(&mut self) -> Result<(), NcStatus> {
        self.scopes.resume(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)
    }
    /// Close the matching capture.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn end_capture(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.scopes.end_capture(operation, self.commands.len())
    }
    /// Append an operation without allocating any native query.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn begin_query(&mut self, kind: GpuQuery) -> Result<u32, NcStatus> {
        self.scopes.begin(&self.domain, kind, self.commands.len())
    }
    /// Finish the matching operation without changing other open classes.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn end_query(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.scopes.end(operation, self.commands.len())
    }
    /// Retains bindings, commands, attachment depth and all attempted-work charges.
    pub(crate) fn reset(&mut self) -> Result<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        self.scopes.balanced()?;
        self.stack.reset();
        Ok(())
    }
    /// Binding checks liveness/domain now and observes it again at each consuming draw.
    pub(crate) fn bind_pipeline(&mut self, resources: &ResourceManager<B>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> Result<(), NcStatus> {
        let observer = resources.pipelines.binding(pipeline)?;
        same_domain(&self.domain, &resources.pipelines.resolve(&observer)?.domain)?;
        #[cfg(feature = "extended-rendering")]
        self.scopes.check_binding(Some(&observer))?;
        self.pipeline = Some(observer);
        Ok(())
    }
    /// Bind only an instance stream. The pipeline selects its interpretation
    /// when a subsequent draw consumes this slot.
    pub(crate) fn bind_instance_buffer(
        &mut self,
        resources: &ResourceManager<B>,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        stream: GpuVertexStreamInfo,
    ) -> Result<(), NcStatus> {
        let dst = self.instances.get_mut(slot as usize).ok_or(NC_E_INVALID_ARG)?;
        let object = resources.buffers.binding(buffer)?;
        let value = resources.resolve_buffer(&object)?;
        same_domain(&self.domain, &value.domain)?;
        crate::gpu::vertex::validate_span(stream, value.info())?;
        *dst = Some(BoundInstance { object, stream });
        Ok(())
    }
    /// Sampling observes two distinct same-domain resources without retaining their public owners.
    pub(crate) fn bind_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        texture: ComRef<'_, IGpuTextureAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.domain.target.core).textures)?;
        let texture = resources.gpu_textures.binding(texture)?;
        let sampler = resources.samplers.binding(sampler)?;
        let desc = {
            let texture = resources.gpu_textures.resolve(&texture)?;
            same_domain(&self.domain, &texture.domain)?;
            let desc = texture.texture()?.desc();
            selection.validate(desc)?;
            #[cfg(not(feature = "extended-rendering"))]
            if selection.swizzle != GpuTextureView::IDENTITY {
                return Err(RENDER_E_UNSUPPORTED);
            }
            if !desc.usage.contains(GpuTextureUsage::SAMPLED) {
                return Err(RENDER_E_PERMISSION);
            }
            desc
        };
        let state = resources.samplers.resolve(&sampler)?;
        same_domain(&self.domain, &state.domain)?;
        let sampled = sampled_type(desc, selection, state.current.desc())?;
        let next = BoundTexture {
            sampled,
            stage,
            slot,
            texture,
            sampler,
            #[cfg(feature = "extended-rendering")]
            selection,
        };
        if let Some(bound) = self.textures.iter_mut().find(|bound| bound.stage == stage && bound.slot == slot) {
            *bound = next;
        } else {
            self.textures.push(next);
        }
        Ok(())
    }
    /// Weak uniform binding is resolved at each draw; mapped resources cannot be captured.
    pub(crate) fn bind_uniform_buffer(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        offset: u64,
        byte_len: u64,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.domain.target.core).uniforms)?;
        if byte_len == 0 || byte_len > 16 * 1024 || !offset.is_multiple_of(256) {
            return Err(NC_E_INVALID_ARG);
        }
        let object = resources.buffers.binding(buffer)?;
        {
            let buffer = resources.resolve_buffer(&object)?;
            same_domain(&self.domain, &buffer.domain)?;
            if !buffer.info().usage.contains(GpuBufferUsage::UNIFORM) || offset.checked_add(byte_len).filter(|end| *end <= buffer.info().byte_len).is_none() {
                return Err(NC_E_INVALID_ARG);
            }
        }
        let next = BoundUniform {
            stage,
            slot,
            object,
            offset: offset as usize,
            len: byte_len as usize,
        };
        if let Some(bound) = self.uniforms.iter_mut().find(|bound| bound.stage == stage && bound.slot == slot) {
            *bound = next;
        } else {
            self.uniforms.push(next);
        }
        Ok(())
    }
    /// Checks explicit color-clear permission independently of the pipeline's blend/write masks.
    /// Attempted work remains charged on denial, which rejects the session without appending a command.
    pub(crate) fn clear_color(&mut self, work: &mut FrameCounters, rgba: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        #[cfg(feature = "extended-rendering")]
        self.scopes.check_binding(None)?;
        if !self.domain.permissions.clear_color || self.domain.permissions.color_slots & 1 == 0 {
            return Err(RENDER_E_PERMISSION);
        }
        // This regional operation carries normalized RGBA bytes. Integer
        // targets use their own signed or unsigned pass initialization.
        #[cfg(feature = "extended-rendering")]
        if self.domain.target.color_format(GpuAttachmentPoint::Color(0))?.info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let charge = CommandCharge {
            _charge: self.domain.account.pending(std::mem::size_of::<Command<B>>())?,
        };
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::ClearColor {
            rgba,
            clip: self.stack.target(self.stack.current().clip)?,
            charge,
        });
        Ok(())
    }
    /// Explicit normalized values are preserved; only automatic initialization is constant one.
    /// Clear permission is separate from depth testing/writing. Denial rejects the session, while
    /// allowed calls still validate finite `[0, 1]` values and remain within the effective view clip.
    pub(crate) fn clear_depth(&mut self, work: &mut FrameCounters, depth: f32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        #[cfg(feature = "extended-rendering")]
        self.scopes.check_binding(None)?;
        if !self.domain.permissions.clear_depth {
            return Err(RENDER_E_PERMISSION);
        }
        if !depth.is_finite() || !(0.0..=1.0).contains(&depth) {
            return Err(NC_E_INVALID_ARG);
        }
        let charge = CommandCharge {
            _charge: self.domain.account.pending(std::mem::size_of::<Command<B>>())?,
        };
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::ClearDepth {
            depth,
            clip: self.stack.target(self.stack.current().clip)?,
            charge,
        });
        Ok(())
    }
    /// Clear authority does not confer pipeline test or update permissions.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn clear_stencil(&mut self, work: &mut FrameCounters, value: u32, mask: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        #[cfg(feature = "extended-rendering")]
        self.scopes.check_binding(None)?;
        if !self.domain.permissions.clear_stencil {
            return Err(RENDER_E_PERMISSION);
        }
        if mask as u8 == 0 {
            return Ok(());
        }
        let charge = CommandCharge {
            _charge: self.domain.account.pending(std::mem::size_of::<Command<B>>())?,
        };
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::ClearStencil {
            value: value as u8,
            mask: mask as u8,
            clip: self.stack.target(self.stack.current().clip)?,
            charge,
        });
        Ok(())
    }
    /// The visible portion is independent of the current projection.
    pub(crate) fn info(&self) -> RenderViewInfo {
        self.stack.info()
    }
}
/// Uniform and sampled slots have separate finite stage-local namespaces.
fn stage_slot(stage: GpuShaderStage, slot: u32, limit: u32) -> Result<(), NcStatus> {
    if !matches!(stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment) || slot >= limit {
        Err(NC_E_INVALID_ARG)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests;

impl<B: crate::gpu::native::NativeResources> Block<B> {
    /// Copies the admitted root; later caller envelopes cannot change its bounds.
    pub fn root(&self) -> RenderViewRoot {
        self.root
    }
    /// Borrows recorded operations without exposing replacement or mutable access.
    pub fn commands(&self) -> &[Command<B>] {
        &self.commands
    }
}
