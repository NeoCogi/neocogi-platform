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
    rc::{Rc, Weak},
};

/// Immutable captured commands, including a destination for empty work.
pub struct Block<B: crate::gpu::native::NativeResources> {
    /// Captured final visible root, independent of later caller envelopes.
    pub(crate) root: RenderViewRoot,
    /// Ordered generic commands, never callbacks or mutable public resources.
    pub(crate) commands: Vec<Command<B>>,
    /// Source work retained for checking each submitted occurrence.
    cost: Cost,
    /// Balanced ranges into the immutable command list, in begin order.
    pub(crate) operations: Vec<crate::gpu::query::Operation>,
    /// Exact destination survives even for empty or clear-only contributions.
    target: Rc<crate::gpu::target::SurfaceTarget<B>>,
    /// Capacity of the original bounded recorder, retained with its transferred data.
    _base: PendingCharge,
}
impl<B: crate::gpu::native::NativeResources> Block<B> {
    /// Exact authenticated destination, independent of pipeline compatibility.
    pub fn target(&self) -> &Rc<crate::gpu::target::SurfaceTarget<B>> {
        &self.target
    }

    /// Retains original command capacity in native/in-flight representations without device authority.
    /// These guards share only the underlying reservations.
    pub fn retain_capacity(&self) -> Vec<CommandCharge> {
        std::iter::once(CommandCharge { _charge: self._base.clone() })
            .chain(self.commands.iter().map(Command::retain_capacity))
            .collect()
    }

    /// Sum pending work for each occurrence, even for duplicate blocks.
    pub(crate) fn replay_bytes(&self) -> Result<usize, NcStatus> {
        let base = self
            ._base
            .bytes()
            .checked_add(size_of_val(self.operations.as_slice()))
            .ok_or(NC_E_OUT_OF_RANGE)?;
        self.commands
            .iter()
            .try_fold(base, |sum, c| sum.checked_add(c.retain_capacity()._charge.bytes()).ok_or(NC_E_OUT_OF_RANGE))
    }
    /// Enumerate producer references without touching native images.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &PassInput> {
        self.commands
            .iter()
            .filter_map(|command| match command {
                Command::Draw(d) => Some(&d.textures),
                _ => None,
            })
            .flatten()
            .filter_map(|pair| match &pair.texture {
                SampleSource::Pass(input) => Some(input.as_ref()),
                SampleSource::Texture(_) => None,
            })
    }
    /// Native executors validate driver ownership even for clear-only blocks with no resources.
    pub fn admit_on(&self, core: &Rc<B::Core>) -> Result<(), NcStatus> {
        if !Rc::ptr_eq(&self.target.core, core) {
            return Err(RENDER_E_OWNER);
        }
        Ok(())
    }

    /// Resolve shader variants on the CPU before any native driver borrows
    /// the block. This never consults a mutable registration table.
    pub(crate) fn prepare_links(&self, account: &Rc<Account>) -> Result<(), RenderError> {
        for command in &self.commands {
            if let Command::Draw(draw) = command {
                draw.pipeline.prepare_link(account)?;
            }
        }
        Ok(())
    }
}

#[com_object(persist = false, interfaces(IRenderViewBlock), ownership = exclusive)]
/// The exclusive marker authenticates the stream's block without owning commands.
struct BlockOwner {
    /// Only the public box extends this registration.
    _lifetime: Rc<Registration>,
}
impl IRenderViewBlock for BlockOwner {}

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
    pub(crate) fn create_view_handle(&mut self, account: &Rc<Account>) -> Result<(ComBox<IRenderViewAbi>, ViewKey), NcStatus> {
        self.views.collect();
        let lifetime = self.views.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IRenderViewAbi> = ComBox::try_new(ViewHandle {
            _lifetime: lifetime,
            _charge: account.view()?,
        })?;
        let key = self.views.insert(handle.as_com_ref(), marker, ())?;
        Ok((handle, key))
    }
    /// Prepare a separate registration before removing the frame's copy.
    pub(crate) fn register_block(&mut self, block: Rc<Block<B>>) -> Result<ComBox<IRenderViewBlockAbi>, NcStatus> {
        self.blocks.collect();
        let lifetime = self.blocks.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComBox<IRenderViewBlockAbi> = ComBox::try_new(BlockOwner { _lifetime: lifetime })?;
        self.blocks.insert(handle.as_com_ref(), marker, block)?;
        Ok(handle)
    }
    /// Freeze only pages consumed by this block. Other recorded draws can
    /// continue to append to independent pages through the same encoder.
    pub(crate) fn seal_block(&mut self, block: &Block<B>) {
        if self.writers.is_empty() {
            return;
        }
        for command in &block.commands {
            if let Command::Draw(draw) = command {
                for v in &draw.vertex_buffers {
                    self.writers.seal(v.buffer.key);
                    if let Some(src) = &v.source {
                        self.writers.seal(src.key);
                    }
                }
                for u in &draw.uniforms {
                    self.writers.seal(u.data.buffer.key);
                }
                if let Some(index) = &draw.index {
                    self.writers.seal(index.buffer.key);
                }
            }
        }
    }
    /// The snapshot outlives its wrapper without keeping that wrapper registered.
    pub(crate) fn block_snapshot(&self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<B>>, NcStatus> {
        self.blocks.get(block).cloned()
    }
}

/// Source work includes regional clears and attempts skipped during lowering.
#[derive(Default)]
struct Cost {
    /// Number of user draw and regional clear commands.
    draws: u32,
    /// Source elements, including instance multiplication.
    elements: u64,
}

/// Attempted work survives cancellation until a new recording frame starts.
#[derive(Default)]
pub(crate) struct FrameCounters {
    /// Draws and regional clear attempts across every view.
    draws: u32,
    /// Vertex or index count including instancing.
    elements: u64,
    /// Remember even arithmetic overflow until the next frame.
    exhausted: bool,
}
impl FrameCounters {
    /// Every occurrence is charged, even a duplicate from an earlier recording.
    pub(crate) fn validate_stream<B: NativeResources>(blocks: &[Rc<Block<B>>], limits: &RenderBudget) -> Result<(), NcStatus> {
        if blocks.len() > MAX_RENDER_BLOCKS as usize {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Self::default().include(blocks, limits)
    }
    /// Accumulate source costs across the entire list.
    pub(crate) fn include<B: NativeResources>(&mut self, blocks: &[Rc<Block<B>>], limits: &RenderBudget) -> Result<(), NcStatus> {
        for block in blocks {
            self.add(limits, block.cost.draws, block.cost.elements)?;
            if self.draws > MAX_RENDER_BLOCKS {
                return Err(NC_E_OUT_OF_RANGE);
            }
        }
        Ok(())
    }

    /// Recording and submission have independent totals with identical limits.
    fn add(&mut self, limits: &RenderBudget, draws: u32, elements: u64) -> Result<(), NcStatus> {
        let next = self.draws.checked_add(draws).zip(self.elements.checked_add(elements));
        match next {
            Some((d, n)) if !self.exhausted && d <= limits.frame_draws && n <= limits.frame_elements => {
                self.draws = d;
                self.elements = n;
                Ok(())
            }
            _ => {
                self.exhausted = true;
                Err(NC_E_OUT_OF_RANGE)
            }
        }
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
        if let Recording::Recording { frame, .. } = &self.recording
            && !frame.live()
        {
            self.recording = Recording::Idle;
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
    /// A fresh view has no commands. Pass initialization and clipped clears are explicit.
    pub(crate) fn begin_view(
        &mut self,
        key: &FrameKey,
        view: ViewKey,
        root: RenderViewRoot,
        target: Rc<crate::gpu::target::SurfaceTarget<B>>,
        account: &Rc<Account>,
    ) -> Result<(), NcStatus> {
        self.can_begin_view(key)?;
        let (_, current) = self.frame(key)?;
        let recorder = Recorder::new(root, target, account)?;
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
    /// Save the original selection failure unless the caller abandoned this frame.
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
    object: Binding<IGpuBufferPageAbi>,
    /// Byte offset, stride and count, independent of the shader's instance ID.
    stream: GpuVertexStreamInfo,
}

/// Ordinary textures are weak until draw. A pass binding retains the
/// registered attachment identity and defers resolution until submission.
enum Source {
    /// Revalidate liveness at draw time.
    Texture(Binding<IGpuTextureAbi>),
    /// Fixed producer, output and descriptor.
    Pass(Rc<PassInput>),
}
/// One sampled source and weakly observed sampler.
struct BoundTexture {
    /// Immutable topology and sampling family checked at bind, matched at draw.
    sampled: GpuSampledType,
    /// Consuming shader stage.
    stage: GpuShaderStage,
    /// Stage-local sampled pair slot.
    slot: u32,
    /// Checked weak sampled texture construction proof.
    texture: Source,
    /// Base and length validated against immutable storage at bind.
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
    object: Binding<IGpuBufferPageAbi>,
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
    ramp: Option<Ramp<B>>,
    /// Last captured private block per stage, scoped to this recording.
    metadata: [Weak<BufferVersion<B>>; 2],
    /// Fixed sixteen slots, indexed by physical pipeline slot.
    instances: Vec<Option<BoundInstance>>,
    /// One weak sampled binding per available stage slot.
    textures: Vec<BoundTexture>,
    /// One weak uniform binding per available stage slot.
    uniforms: Vec<BoundUniform>,
    /// Source cost of this view, excluding sibling views on the same frame.
    cost: Cost,
    /// Open scopes and balanced ranges belong to this view alone.
    scopes: crate::gpu::query::Scopes,
    /// Commands already contain immutable resource versions and flattened bounds.
    commands: Vec<Command<B>>,
    /// Exact destination is transferred to the block when the view is sealed.
    target: Rc<crate::gpu::target::SurfaceTarget<B>>,
    /// Detached layout is sufficient for checking pipeline bindings.
    layout: crate::gpu::target::PipelineTarget,
    /// Supplies command and transient storage reservations for this recording.
    account: Rc<Account>,
    /// Bounded stack/binding metadata allocation.
    base: PendingCharge,
}
impl<B: crate::gpu::native::NativeResources> Recorder<B> {
    /// Reserve all binding and stack capacity before exposing the view.
    fn new(root: RenderViewRoot, target: Rc<crate::gpu::target::SurfaceTarget<B>>, account: &Rc<Account>) -> Result<Self, NcStatus> {
        let limits = B::binding_limits(&target.core);
        let texture_slots = 2 * limits.textures as usize;
        let uniform_slots = 2 * limits.uniforms as usize;
        let bytes = std::mem::size_of::<Self>()
            + account.limits.stack_depth as usize * std::mem::size_of::<crate::gpu::scope::ViewState>()
            + 16 * std::mem::size_of::<Option<BoundInstance>>()
            + texture_slots * std::mem::size_of::<BoundTexture>()
            + uniform_slots * std::mem::size_of::<BoundUniform>();
        let base = account.pending(bytes)?;
        let stack = ViewStack::new(root, account.limits.stack_depth)?;
        let mut result = Self {
            stack,
            pipeline: None,
            ramp: None,
            metadata: Default::default(),
            instances: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
            commands: Vec::new(),
            scopes: Default::default(),
            cost: Cost::default(),
            layout: target.pipeline_target()?,
            target,
            account: account.clone(),
            base,
        };
        result.instances.try_reserve_exact(16).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.instances.resize_with(16, || None);
        result.textures.try_reserve_exact(texture_slots).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        result.uniforms.try_reserve_exact(uniform_slots).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(result)
    }

    /// Discards transient weak bindings/stack while moving exactly one immutable payload.
    fn into_block(self) -> Block<B> {
        Block {
            root: self.stack.root(),
            commands: self.commands,
            operations: self.scopes.operations,
            cost: self.cost,
            target: self.target,
            _base: self.base,
        }
    }

    /// Recheck the weak view binding at draw time. A surviving geometry
    /// reference cannot substitute for the public instance registration.
    fn instance(
        &self,
        pages: &Table<IGpuBufferPageAbi, Page<B>>,
        layout: &GpuVertexBufferLayout,
        needed: u32,
        empty: bool,
    ) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let bound = self.instances[layout.slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
        let object = pages.resolve(&bound.object)?;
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
            source: None,
            slot: layout.slot,
            buffer: object.version.clone(),
            offset: bound.stream.offset,
            records: bound.stream.element_count,
        }))
    }

    /// Post-selection admission resolves all registrations again. Geometry
    /// already proved the index and vertex bounds for every range at creation.
    pub(crate) fn draw(&mut self, resources: &mut ResourceManager<B>, request: DrawRequest<'_>, work: &mut FrameCounters) -> Result<(), NcStatus> {
        if let Some((operation, plan)) = self.scopes.active() {
            let (count, instances) = match request {
                DrawRequest::Procedural { count, instances, .. } => (count, instances),
                DrawRequest::Geometry { geometry, range_index, instances } => {
                    let mesh = resources.geometries.get(geometry)?;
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
                    self.charge(work, u64::from(count) * u64::from(instances))?;
                }
                self.emit_draw(resources, request, Some(segment))?;
                if !raster {
                    return Ok(());
                }
            }
        }
        self.emit_draw(resources, request, None)
    }
    /// Validate the same immutable input set for both native invocations.
    /// There are no application callbacks between them.
    fn emit_draw(
        &mut self,
        resources: &mut ResourceManager<B>,
        request: DrawRequest<'_>,
        feedback: Option<crate::gpu::feedback::Segment>,
    ) -> Result<(), NcStatus> {
        let pipeline = resources.pipelines.resolve(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
        let pipeline = pipeline.current.clone();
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
                if count > 0 && instances > 0 && pipeline.procedural_indices {
                    let (range, index) = Ramp::capture(
                        &mut self.ramp,
                        resources,
                        &self.target.core,
                        &self.account,
                        primitive,
                        GpuDrawRange { first, count },
                        instances,
                    )?;
                    (None, range, index)
                } else {
                    direct
                }
            }
            DrawRequest::Geometry { geometry, range_index, instances } => {
                let mesh = resources.geometries.get(geometry)?;
                if primitive.topology != mesh.primitive.topology || primitive.restart != mesh.primitive.restart {
                    return Err(NC_E_INVALID_ARG);
                }
                let (range, index) = if feedback.is_some() {
                    let GpuDrawRange { first, count } = mesh.range(range_index)?;
                    (DrawRange::Vertices { first, count, instances }, None)
                } else {
                    mesh.capture(range_index, instances)?
                };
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
        let charge = self.account.pending(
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
        let bounds = if feedback.is_some() {
            // Capture uses a discard-only pipeline and never touches an
            // attachment. Keep a valid native viewport even when the view
            // root itself is empty at the far edge of the target.
            let unit = Rect { x: 0, y: 0, width: 1, height: 1 };
            (unit, unit)
        } else {
            (self.stack.target(state.viewport)?, self.stack.target(state.clip)?)
        };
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
                        mesh.vertex(layout.slot, layout.stride, empty)?
                    }
                    GpuStepMode::Instance { divisor } => {
                        self.instance(&resources.pages, layout, if source_count == 0 { 0 } else { instances.div_ceil(divisor) }, empty)?
                    }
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
                        let buffer = resources.pages.resolve(&bound.object)?;
                        if empty {
                            continue;
                        }
                        buffer.version.clone()
                    };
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
                    let sampler = resources.samplers.resolve(&bound.sampler)?.current.clone();
                    let texture = match &bound.texture {
                        Source::Pass(input) => SampleSource::Pass(input.clone()),
                        Source::Texture(binding) => {
                            let texture = resources.gpu_textures.resolve(binding)?.texture()?.clone();
                            SampleSource::Texture(
                                if !empty && (bound.selection.base_mip != 0 || bound.selection.mip_count != texture.desc().mip_count) {
                                    resources.select_mips(binding, bound.selection)?
                                } else {
                                    texture
                                },
                            )
                        }
                    };
                    textures.push(SampledBinding {
                        stage: bound.stage,
                        slot: bound.slot,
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
        for binding in pipeline.metadata_bindings() {
            let stage = binding.stage;
            let data = metadata::StageMetadata::capture(stage, &textures, &pipeline);
            uniforms.push(data.bind(resources, &self.target.core, &self.account, stage, &mut self.metadata[stage.0 as usize])?);
        }
        resources.prepare_vertices(
            &self.target.core,
            &self.account,
            self.pipeline.as_ref().ok_or(RENDER_E_STATE)?,
            &pipeline.input,
            &mut streams,
            instances,
        )?;
        #[cfg(any(test, feature = "test-support"))]
        for stream in &streams {
            if !stream.buffer.reusable() {
                crate::gpu::testing::vertex_event(crate::gpu::testing::VertexEvent::Draw {
                    storage: stream.buffer.key.storage,
                    revision: stream.buffer.key.revision,
                    window: self.layout == crate::gpu::target::PipelineTarget::Window,
                });
            }
        }
        self.commands.push(Command::Draw(Draw {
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
        work.add(&self.account.limits, 1, elements)?;
        {
            self.cost.draws += 1;
            self.cost.elements += elements;
        }
        Ok(())
    }
    /// A logical capture starts at the current pipeline and no native destination.
    pub(crate) fn begin_capture(&mut self, resources: &ResourceManager<B>, primitive: GpuFeedbackPrimitive, capacities: &[u64]) -> Result<u32, NcStatus> {
        let binding = self.pipeline.as_ref().ok_or(RENDER_E_STATE)?;
        let pipeline = resources.pipelines.resolve(binding)?;
        let plan = crate::gpu::feedback::Plan::new(&pipeline.current, primitive, capacities, &self.account)?;
        self.scopes.begin_capture(&self.account, binding.clone(), plan, self.commands.len())
    }
    /// Permit ordinary draws and program changes.
    pub(crate) fn pause_capture(&mut self) -> Result<(), NcStatus> {
        self.scopes.pause()
    }
    /// Continue with the original live pipeline.
    pub(crate) fn resume_capture(&mut self) -> Result<(), NcStatus> {
        self.scopes.resume(self.pipeline.as_ref().ok_or(RENDER_E_STATE)?)
    }
    /// Close the matching capture.
    pub(crate) fn end_capture(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.scopes.end_capture(operation, self.commands.len())
    }
    /// Append an operation without allocating any native query.
    pub(crate) fn begin_query(&mut self, kind: GpuQuery) -> Result<u32, NcStatus> {
        self.scopes.begin::<B>(&self.target.core, &self.account, kind, self.commands.len())
    }
    /// Finish the matching operation without changing other open classes.
    pub(crate) fn end_query(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.scopes.end(operation, self.commands.len())
    }
    /// Retains bindings, commands, attachment depth and all attempted-work charges.
    pub(crate) fn reset(&mut self) -> Result<(), NcStatus> {
        self.scopes.balanced()?;
        self.stack.reset();
        Ok(())
    }
    /// Binding checks liveness and compatibility now and observes it again at each consuming draw.
    pub(crate) fn bind_pipeline(&mut self, resources: &ResourceManager<B>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> Result<(), NcStatus> {
        let observer = resources.pipelines.binding(pipeline)?;
        let pipeline = resources.pipelines.resolve(&observer)?;
        if pipeline.current.target_layout != self.layout {
            return Err(NC_E_INVALID_ARG);
        }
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
        buffer: ComRef<'_, IGpuBufferPageAbi>,
        stream: GpuVertexStreamInfo,
    ) -> Result<(), NcStatus> {
        let dst = self.instances.get_mut(slot as usize).ok_or(NC_E_INVALID_ARG)?;
        let object = resources.pages.binding(buffer)?;
        let value = resources.pages.resolve(&object)?.initialized(&resources.writers)?;
        crate::gpu::vertex::validate_span(stream, value)?;
        *dst = Some(BoundInstance { object, stream });
        Ok(())
    }
    /// Sampling observes two distinct device registrations without retaining their public owners.
    pub(crate) fn bind_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        texture: ComRef<'_, IGpuTextureAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.target.core).textures)?;
        let texture = resources.gpu_textures.binding(texture)?;
        let sampler = resources.samplers.binding(sampler)?;
        let desc = {
            let texture = resources.gpu_textures.resolve(&texture)?;
            let desc = texture.texture()?.desc();
            selection.validate(desc)?;
            if !desc.usage.contains(GpuTextureUsage::SAMPLED) {
                return Err(RENDER_E_PERMISSION);
            }
            desc
        };
        self.set_texture(resources, stage, slot, Source::Texture(texture), desc, selection, sampler)
    }
    /// Describe an exact earlier single-sample producer. No image is imported
    /// or read while recording, including before the first frame.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind_pass_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        producer: u32,
        point: GpuAttachmentPoint,
        attachment: ComRef<'_, IRenderAttachmentAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.target.core).textures)?;
        if producer as usize >= batch::MAX_OPS {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let storage = resources.attachments.get(attachment)?.clone();
        let allocation = resources.images.contents(&storage)?.desc;
        let desc = allocation.texture;
        if allocation.samples != 1 || desc.dimension != GpuTextureDimension::D2 || desc.mip_count != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        if !desc.usage.contains(GpuTextureUsage::SAMPLED) {
            return Err(RENDER_E_PERMISSION);
        }
        let format = desc.format.info()?;
        match point {
            GpuAttachmentPoint::Color(n) if n < 4 && format.color_renderable => {}
            GpuAttachmentPoint::Depth if matches!(format.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil) => {}
            _ => return Err(NC_E_INVALID_ARG),
        }
        selection.validate(desc)?;
        let sampler = resources.samplers.binding(sampler)?;
        let charge = BackingCharge::bytes(Rc::new(self.account.bytes(std::mem::size_of::<PassInput>())?));
        let input = PassInput { producer, point, storage, desc, charge };
        self.set_texture(resources, stage, slot, Source::Pass(Rc::new(input)), desc, selection, sampler)
    }
    /// Both sources use exactly the same binding and sampler rules.
    #[allow(clippy::too_many_arguments)]
    fn set_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        texture: Source,
        desc: GpuTextureDesc,
        selection: GpuTextureView,
        sampler: Binding<IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        let state = resources.samplers.resolve(&sampler)?;
        let sampled = sampled_type(desc, selection, state.current.desc())?;
        let next = BoundTexture {
            sampled,
            stage,
            slot,
            texture,
            sampler,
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
        buffer: ComRef<'_, IGpuBufferPageAbi>,
        offset: u64,
        byte_len: u64,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.target.core).uniforms)?;
        if byte_len == 0 || byte_len > 16 * 1024 || !offset.is_multiple_of(u64::from(crate::gpu::UNIFORM_ALIGNMENT)) {
            return Err(NC_E_INVALID_ARG);
        }
        let object = resources.pages.binding(buffer)?;
        {
            let buffer = resources.pages.resolve(&object)?.initialized(&resources.writers)?;
            if !buffer.usage.contains(GpuBufferUsage::UNIFORM) {
                return Err(RENDER_E_PERMISSION);
            }
            if offset.checked_add(byte_len).is_none_or(|end| end > buffer.byte_len) {
                return Err(NC_E_OUT_OF_RANGE);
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
    /// Checks the target color class independently of the pipeline's blend/write masks.
    /// Attempted work remains charged on denial, which rejects the session without appending a command.
    pub(crate) fn clear_color(&mut self, work: &mut FrameCounters, rgba: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.scopes.check_binding(None)?;
        // This regional operation carries normalized RGBA bytes. Integer
        // targets use their own signed or unsigned pass initialization.
        if self.layout.color_format(0)?.info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let charge = CommandCharge {
            _charge: self.account.pending(std::mem::size_of::<Command<B>>())?,
        };
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::ClearColor {
            rgba,
            clip: self.stack.target(self.stack.current().clip)?,
            charge,
        });
        Ok(())
    }
    /// Preserve the explicit normalized depth at the current clip.
    /// Requires a depth attachment and a finite value in the normalized range.
    /// This explicit command is independent of the pipeline depth test and write mask.
    pub(crate) fn clear_depth(&mut self, work: &mut FrameCounters, depth: f32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.scopes.check_binding(None)?;
        if !self.layout.has_depth() {
            return Err(NC_E_INVALID_ARG);
        }
        if !depth.is_finite() || !(0.0..=1.0).contains(&depth) {
            return Err(NC_E_INVALID_ARG);
        }
        let charge = CommandCharge {
            _charge: self.account.pending(std::mem::size_of::<Command<B>>())?,
        };
        self.commands.try_reserve_exact(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.commands.push(Command::ClearDepth {
            depth,
            clip: self.stack.target(self.stack.current().clip)?,
            charge,
        });
        Ok(())
    }
    /// Require a stencil plane even if the effective write mask is empty.
    pub(crate) fn clear_stencil(&mut self, work: &mut FrameCounters, value: u32, mask: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.scopes.check_binding(None)?;
        if !self.layout.has_stencil() {
            return Err(NC_E_INVALID_ARG);
        }
        if mask as u8 == 0 {
            return Ok(());
        }
        let charge = CommandCharge {
            _charge: self.account.pending(std::mem::size_of::<Command<B>>())?,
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
