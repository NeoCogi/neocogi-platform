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
    /// Keeps admission/native lifetime authority outside device-owned caches.
    domain: Rc<ResourceGroup<B>>,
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
    /// Count before validation and scanning, including cancelled work.
    pub(crate) fn charge(&mut self, account: &Rc<Account>, elements: u64) -> Result<(), NcStatus> {
        let key = Rc::as_ptr(account) as usize;
        let work = &mut self.work;
        work.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let entry = work.entry(key).or_insert_with(|| Work {
            account: account.clone(),
            draws: 0,
            elements: 0,
        });
        let draws = entry.draws.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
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
        self.command(key, |_, r| if r.stack.depth() == 1 { Ok(()) } else { Err(RENDER_E_STATE) })?;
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
/// One weakly observed vertex binding; no public owner is promoted by binding.
struct BoundVertex {
    /// Stage-independent vertex stream slot.
    slot: u32,
    /// Checked weak construction proof.
    object: Binding<IGpuBufferAbi>,
    /// Byte base for subsequent draw-time versions.
    offset: u64,
}
/// One weakly observed index binding with an explicit element interpretation.
struct BoundIndex {
    /// Checked weak construction proof.
    object: Binding<IGpuBufferAbi>,
    /// Unsigned element width.
    format: GpuIndexFormat,
    /// Byte base for subsequent draw-time versions.
    offset: u64,
}
/// One weakly observed texture/sampler pair.
struct BoundTexture {
    /// Consuming shader stage.
    stage: GpuShaderStage,
    /// Stage-local sampled pair slot.
    slot: u32,
    /// Checked weak sampled texture construction proof.
    texture: Binding<IGpuBufferAbi>,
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
    /// At most eight explicitly bound streams.
    vertices: Vec<BoundVertex>,
    /// Optional index stream; non-indexed draws ignore it.
    index: Option<BoundIndex>,
    /// At most four sampled slots per stage.
    textures: Vec<BoundTexture>,
    /// At most four weak uniform-buffer bindings per stage.
    uniforms: Vec<BoundUniform>,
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
        let bytes = std::mem::size_of::<Self>()
            + domain.account.limits.stack_depth as usize * std::mem::size_of::<crate::gpu::scope::ViewState>()
            + 8 * (std::mem::size_of::<BoundVertex>() + std::mem::size_of::<BoundTexture>() + std::mem::size_of::<BoundUniform>());
        let base = domain.account.pending(bytes)?;
        let stack = ViewStack::new(root, domain.account.limits.stack_depth)?;
        let mut result = Self {
            stack,
            pipeline: None,
            vertices: Vec::new(),
            index: None,
            textures: Vec::new(),
            uniforms: Vec::new(),
            commands: Vec::new(),
            domain: domain.clone(),
            base,
        };
        result.vertices.try_reserve_exact(8).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.textures.try_reserve_exact(8).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.uniforms.try_reserve_exact(8).map_err(|_| NC_E_OUT_OF_MEMORY)?;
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
            domain: self.domain,
            _base: self.base,
        }
    }

    /// Captures all active required bindings and validates ranges together at draw time.
    pub(crate) fn draw(&mut self, resources: &ResourceManager<B>, range: DrawRange) -> Result<(), NcStatus> {
        let (count, instances) = match range {
            DrawRange::Vertices { count, instances, .. } | DrawRange::Indices { count, instances, .. } => (count, instances),
        };
        if count > i32::MAX as u32 || instances > i32::MAX as u32 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let pipeline = resources.pipelines.resolve(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
        same_domain(&self.domain, &pipeline.domain)?;
        let pipeline = pipeline.current.clone();
        let mut index = None;
        let elements = match range {
            DrawRange::Vertices { first, count, .. } => u64::from(first.checked_add(count).filter(|end| *end <= i32::MAX as u32).ok_or(NC_E_OUT_OF_RANGE)?),
            DrawRange::Indices { first, count, .. } => {
                let bound = self.index.as_ref().ok_or(RENDER_E_STATE)?;
                let buffer = {
                    let buffer = resources.resolve_buffer(&bound.object)?;
                    same_domain(&self.domain, &buffer.domain)?;
                    buffer.linear().cloned()
                }?;
                if buffer.desc.role() != GpuBufferRole::Index {
                    return Err(NC_E_INVALID_ARG);
                }
                let size = index_size(bound.format)?;
                let start = bound.offset.checked_add(u64::from(first) * size).ok_or(NC_E_OUT_OF_RANGE)?;
                let end = start
                    .checked_add(u64::from(count) * size)
                    .filter(|end| *end <= buffer.bytes.len() as u64)
                    .ok_or(NC_E_OUT_OF_RANGE)?;
                let mut max = 0u64;
                for offset in (start as usize..end as usize).step_by(size as usize) {
                    let mut bytes = [0; 4];
                    buffer.bytes.read(offset, &mut bytes[..size as usize])?;
                    let value = if size == 2 {
                        u32::from(u16::from_le_bytes([bytes[0], bytes[1]]))
                    } else {
                        u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
                    };
                    // WebGL 2 always treats the all-ones element as restart.
                    // The baseline excludes restart, so never silently drop it.
                    if (size == 2 && value == u32::from(u16::MAX)) || value == u32::MAX {
                        return Err(NC_E_INVALID_ARG);
                    }
                    max = max.max(u64::from(value) + 1);
                }
                index = Some(IndexBinding {
                    buffer,
                    format: bound.format,
                    offset: bound.offset,
                });
                max
            }
        };
        // Admission bounds streams at eight and bindings at sixteen. All terms
        // below are small fixed-size records holding handles or scalar fields.
        let (mut uniform_count, mut texture_count) = (0, 0);
        for binding in &pipeline.bindings {
            match binding.kind {
                GpuBindingKind::Uniform(_) => uniform_count += 1,
                GpuBindingKind::SampledTexture => texture_count += 1,
            }
        }
        let charge = self.domain.account.pending(
            std::mem::size_of::<Draw<B>>()
                + pipeline.vertex_buffers.len() * std::mem::size_of::<VertexBinding<B>>()
                + texture_count * std::mem::size_of::<SampledBinding<B>>()
                + uniform_count * std::mem::size_of::<UniformBinding<B>>(),
        )?;
        let mut streams = Vec::new();
        let mut textures = Vec::new();
        let mut uniforms = Vec::new();
        streams.try_reserve_exact(pipeline.vertex_buffers.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        textures.try_reserve_exact(texture_count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        uniforms.try_reserve_exact(uniform_count).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        for layout in &pipeline.vertex_buffers {
            let bound = self.vertices.iter().find(|bound| bound.slot == layout.slot).ok_or(RENDER_E_STATE)?;
            let buffer = {
                let buffer = resources.resolve_buffer(&bound.object)?;
                same_domain(&self.domain, &buffer.domain)?;
                buffer.linear().cloned()
            }?;
            if !matches!(buffer.desc, GpuBufferDesc::Vertex { stride, .. } if stride == layout.stride && bound.offset.is_multiple_of(u64::from(stride))) {
                return Err(NC_E_INVALID_ARG);
            }
            let element_count = if count == 0 || instances == 0 {
                0
            } else if layout.step == GpuStepMode::Instance {
                u64::from(instances)
            } else {
                elements
            };
            let footprint = pipeline
                .attributes
                .iter()
                .filter(|attribute| attribute.slot == layout.slot)
                .try_fold(0, |largest, attribute| {
                    crate::gpu::pipeline::vertex_format(attribute.format).map(|(size, _, _)| largest.max(u64::from(attribute.offset) + u64::from(size)))
                })?;
            let need = if element_count == 0 {
                0
            } else {
                (element_count - 1)
                    .checked_mul(u64::from(layout.stride))
                    .and_then(|offset| offset.checked_add(footprint))
                    .ok_or(NC_E_OUT_OF_RANGE)?
            };
            if bound.offset.checked_add(need).filter(|end| *end <= buffer.bytes.len() as u64).is_none() {
                return Err(NC_E_OUT_OF_RANGE);
            }
            streams.push(VertexBinding {
                slot: layout.slot,
                buffer,
                offset: bound.offset,
            });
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
                        let buffer = resources.resolve_buffer(&bound.object)?;
                        same_domain(&self.domain, &buffer.domain)?;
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
                GpuBindingKind::SampledTexture => {
                    let bound = self
                        .textures
                        .iter()
                        .find(|bound| bound.stage == binding.stage && bound.slot == binding.slot)
                        .ok_or(RENDER_E_STATE)?;
                    let texture = {
                        let texture = resources.resolve_buffer(&bound.texture)?;
                        same_domain(&self.domain, &texture.domain)?;
                        texture.texture().cloned()
                    }?;
                    let sampler = {
                        let sampler = resources.samplers.resolve(&bound.sampler)?;
                        same_domain(&self.domain, &sampler.domain)?;
                        Ok::<_, NcStatus>(sampler.current.clone())
                    }?;
                    textures.push(SampledBinding {
                        stage: bound.stage,
                        slot: bound.slot,
                        texture,
                        sampler,
                    });
                }
            }
        }
        let state = self.stack.current();
        if count == 0 || instances == 0 || state.clip.width == 0 || state.clip.height == 0 {
            return Ok(());
        }
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::Draw(Draw {
            pipeline,
            vertex_buffers: streams,
            index,
            textures,
            uniforms,
            range,
            viewport: self.stack.target(state.viewport)?,
            clip: self.stack.target(state.clip)?,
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
    /// Retains bindings, commands, attachment depth and all attempted-work charges.
    pub(crate) fn reset(&mut self) -> Result<(), NcStatus> {
        self.stack.reset();
        Ok(())
    }
    /// Binding checks liveness/domain now and observes it again at each consuming draw.
    pub(crate) fn bind_pipeline(&mut self, resources: &ResourceManager<B>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> Result<(), NcStatus> {
        let observer = resources.pipelines.binding(pipeline)?;
        same_domain(&self.domain, &resources.pipelines.resolve(&observer)?.domain)?;
        self.pipeline = Some(observer);
        Ok(())
    }
    /// Unused bindings do not become retained owners or implicit shader inputs.
    pub(crate) fn bind_vertex_buffer(
        &mut self,
        resources: &ResourceManager<B>,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        offset: u64,
    ) -> Result<(), NcStatus> {
        if slot >= 8 || !offset.is_multiple_of(4) {
            return Err(NC_E_INVALID_ARG);
        }
        let object = resources.buffers.binding(buffer)?;
        {
            let buffer = resources.resolve_buffer(&object)?;
            same_domain(&self.domain, &buffer.domain)?;
            let current = buffer.linear()?;
            if current.desc.role() != GpuBufferRole::Vertex || offset > current.bytes.len() as u64 {
                return Err(NC_E_INVALID_ARG);
            }
        }
        let next = BoundVertex { slot, object, offset };
        if let Some(bound) = self.vertices.iter_mut().find(|bound| bound.slot == slot) {
            *bound = next;
        } else {
            self.vertices.push(next);
        }
        Ok(())
    }
    /// Native index role and element alignment are fixed before any draw can inspect data.
    pub(crate) fn bind_index_buffer(
        &mut self,
        resources: &ResourceManager<B>,
        buffer: ComRef<'_, IGpuBufferAbi>,
        format: GpuIndexFormat,
        offset: u64,
    ) -> Result<(), NcStatus> {
        if !offset.is_multiple_of(index_size(format)?) {
            return Err(NC_E_INVALID_ARG);
        }
        let object = resources.buffers.binding(buffer)?;
        {
            let buffer = resources.resolve_buffer(&object)?;
            same_domain(&self.domain, &buffer.domain)?;
            let current = buffer.linear()?;
            if current.desc.role() != GpuBufferRole::Index || offset > current.bytes.len() as u64 {
                return Err(NC_E_INVALID_ARG);
            }
        }
        self.index = Some(BoundIndex { object, format, offset });
        Ok(())
    }
    /// Sampling observes two distinct same-domain resources without retaining their public owners.
    pub(crate) fn bind_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        texture: ComRef<'_, IGpuBufferAbi>,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot)?;
        let texture = resources.buffers.binding(texture)?;
        let sampler = resources.samplers.binding(sampler)?;
        {
            let texture = resources.resolve_buffer(&texture)?;
            same_domain(&self.domain, &texture.domain)?;
            texture.texture()?;
        }
        same_domain(&self.domain, &resources.samplers.resolve(&sampler)?.domain)?;
        let next = BoundTexture { stage, slot, texture, sampler };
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
        stage_slot(stage, slot)?;
        if byte_len == 0 || byte_len > 16 * 1024 || !offset.is_multiple_of(256) {
            return Err(NC_E_INVALID_ARG);
        }
        let object = resources.buffers.binding(buffer)?;
        {
            let buffer = resources.resolve_buffer(&object)?;
            same_domain(&self.domain, &buffer.domain)?;
            let current = buffer.linear()?;
            if current.desc.role() != GpuBufferRole::Uniform || offset.checked_add(byte_len).filter(|end| *end <= current.bytes.len() as u64).is_none() {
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
        work.charge(&self.domain.account, 3)?;
        if !self.domain.permissions.clear_color {
            return Err(RENDER_E_PERMISSION);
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
        work.charge(&self.domain.account, 3)?;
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
    /// The visible portion is independent of the current projection.
    pub(crate) fn info(&self) -> RenderViewInfo {
        self.stack.info()
    }
}
/// Exact admitted unsigned element width; unknown open enum values never reach a driver.
fn index_size(format: GpuIndexFormat) -> Result<u64, NcStatus> {
    match format {
        GpuIndexFormat::U16 => Ok(2),
        GpuIndexFormat::U32 => Ok(4),
        _ => Err(NC_E_INVALID_ARG),
    }
}

/// Uniform and sampled slots share finite stage-local namespaces.
fn stage_slot(stage: GpuShaderStage, slot: u32) -> Result<(), NcStatus> {
    if !matches!(stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment) || slot >= 4 {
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
