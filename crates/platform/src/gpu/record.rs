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

mod storage;
use storage::Bindings;

/// Immutable captured commands, including a destination for empty work.
pub struct Block<B: crate::gpu::native::NativeResources> {
    /// Captured final visible root, independent of later caller envelopes.
    pub(crate) root: RenderViewRoot,
    /// Ordered generic commands, never callbacks or mutable public resources.
    pub(crate) commands: Vec<Command<B>>,
    /// Immutable binding arrays, indexed only by draws from this block.
    bindings: Bindings<B>,
    /// Logical bytes per occurrence, independent of the storage retained.
    replay_bytes: usize,
    /// Source work retained for checking each submitted occurrence.
    cost: Cost,
    /// Balanced ranges into the immutable command list, in begin order.
    pub(crate) operations: Vec<crate::gpu::query::Operation>,
    /// Exact destination survives even for empty or clear-only contributions.
    target: Rc<crate::gpu::target::SurfaceTarget<B>>,
    /// Capacity of the original bounded recorder, retained with its transferred data.
    capacity: PendingCharge,
}
impl<B: crate::gpu::native::NativeResources> Block<B> {
    /// Exact authenticated destination, independent of pipeline compatibility.
    pub(crate) fn target(&self) -> &Rc<crate::gpu::target::SurfaceTarget<B>> {
        &self.target
    }

    /// Account bound to the original authenticated recording.
    pub(crate) fn account(&self) -> &Rc<Account> {
        self.capacity.account()
    }

    /// Retain just the shared accounting guard through native completion.
    pub(crate) fn retain_capacity(&self) -> PendingCharge {
        self.capacity.clone()
    }

    /// Charge every replay even when multiple occurrences share physical data.
    pub(crate) fn replay_bytes(&self) -> usize {
        self.replay_bytes
    }

    /// Exact initialized column lengths for precharged native lowering.
    #[cfg(any(feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn binding_counts(&self) -> [usize; 3] {
        self.bindings.lengths()
    }

    /// Returns None for a clear or an out-of-range index. Binding ranges
    /// always come from the same sealed block as the slices.
    pub fn draw_at(&self, index: usize) -> Option<DrawRef<'_, B>> {
        let Command::Draw(draw) = self.commands.get(index)? else { return None };
        let [vertices, textures, uniforms] = draw.bindings.ranges();
        Some(DrawRef {
            draw,
            vertex_buffers: self.bindings.vertices.get(vertices)?,
            textures: self.bindings.textures.get(textures)?,
            uniforms: self.bindings.uniforms.get(uniforms)?,
        })
    }

    /// All captured draws, in command order, excluding clears.
    pub fn draws(&self) -> impl Iterator<Item = DrawRef<'_, B>> {
        (0..self.commands.len()).filter_map(|i| self.draw_at(i))
    }

    /// Enumerate producer references without touching native images.
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &PassInput> {
        self.bindings.textures.iter().filter_map(|pair| match &pair.texture {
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
        for vertex in &block.bindings.vertices {
            self.writers.seal(&vertex.buffer);
            if let Some(source) = &vertex.source {
                self.writers.seal(source);
            }
        }
        for uniform in &block.bindings.uniforms {
            self.writers.seal(&uniform.data.buffer);
        }
        for command in &block.commands {
            if let Command::Draw(draw) = command
                && let Some(index) = &draw.index
            {
                self.writers.seal(&index.buffer);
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
    Recording(ViewKey, ViewData<B>),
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
    /// One bounded stack and binding table shared by sequential views, never by blocks.
    scratch: RecorderScratch,
    /// Reusable painter-ordered list, cleared at the end of submission.
    pub(crate) prepared: Vec<Rc<Block<B>>>,
}
impl<B: NativeResources> RenderState<B> {
    /// Start without a device reference or identity.
    pub(crate) fn new() -> Self {
        Self {
            recording: Recording::Idle,
            scratch: RecorderScratch::new(),
            prepared: Vec::new(),
        }
    }
    /// Observe abandonment on entry and again after external callbacks.
    pub(crate) fn discard_dropped_frame(&mut self) {
        if let Recording::Recording { frame, .. } = &self.recording
            && !frame.live()
        {
            self.scratch.clear();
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
        self.scratch.clear();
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
        let data = ViewData::new(root, target, account, &mut self.scratch)?;
        let Recording::Recording { current, .. } = &mut self.recording else {
            unreachable!()
        };
        *current = CurrentView::Recording(view, data);
        Ok(())
    }
    /// A widget borrows just a view. The frame owner may have dropped it in a callback.
    fn view(&mut self, key: &ViewKey) -> Result<ActiveView<'_, B>, NcStatus> {
        self.discard_dropped_frame();
        let Recording::Recording { work, current, .. } = &mut self.recording else {
            return Err(NC_E_DROPPED);
        };
        current.check(key)?;
        Ok(ActiveView {
            work,
            current,
            scratch: &mut self.scratch,
        })
    }
    /// Save the original selection failure unless the caller abandoned this frame.
    pub(crate) fn reject_draw(&mut self, key: &ViewKey, error: NcStatus) {
        self.discard_dropped_frame();
        if let Recording::Recording { current, .. } = &mut self.recording
            && matches!(current, CurrentView::Recording(k, _) if k.matches(key))
        {
            self.scratch.clear();
            *current = CurrentView::Rejected(key.clone(), error);
        }
    }
    /// Access a live recording only, and remember the first command error.
    pub(crate) fn command<T>(
        &mut self,
        key: &ViewKey,
        apply: impl FnOnce(&mut FrameCounters, &mut Recorder<'_, B>) -> Result<T, NcStatus>,
    ) -> Result<T, NcStatus> {
        let ActiveView { work, current, scratch } = self.view(key)?;
        let CurrentView::Recording(_, recorder) = current else {
            return Err(RENDER_E_STATE);
        };
        let result = apply(work, &mut Recorder { data: recorder, scratch });
        if let Err(error) = result {
            scratch.clear();
            *current = CurrentView::Rejected(key.clone(), error);
        }
        result
    }
    /// Metadata on a sealed view describes the original balanced root.
    pub(crate) fn view_info(&mut self, key: &ViewKey) -> Result<RenderViewInfo, NcStatus> {
        let ActiveView { current, scratch, .. } = self.view(key)?;
        match current {
            CurrentView::Recording(..) => Ok(scratch.stack.info()),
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
        let replay_bytes = self.command(key, |_, r| {
            r.data.scopes.balanced()?;
            if r.scratch.stack.depth() != 1 {
                return Err(RENDER_E_STATE);
            }
            r.data.compact()?;
            r.data.replay_bytes()
        })?;
        let ActiveView { current, scratch, .. } = self.view(key)?;
        let CurrentView::Recording(k, r) = std::mem::replace(current, CurrentView::Empty) else {
            unreachable!()
        };
        let block = r.into_block(scratch.stack.root(), replay_bytes);
        scratch.clear();
        *current = CurrentView::Committed(k, Rc::new(block));
        Ok(())
    }
    /// A cancellation cannot clear a rejection or discard an already sealed block.
    pub(crate) fn cancel_view(&mut self, key: &ViewKey) -> Result<(), NcStatus> {
        let ActiveView { current, scratch, .. } = self.view(key)?;
        match current {
            CurrentView::Recording(..) => {
                scratch.clear();
                *current = CurrentView::Cancelled(key.clone());
            }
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
        self.scratch.clear();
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

/// Disjoint exclusive borrows after authenticating a view key.
struct ActiveView<'a, B: NativeResources> {
    /// Attempts survive cancellation of a sibling view.
    work: &'a mut FrameCounters,
    /// Only the current view can transition on success or rejection.
    current: &'a mut CurrentView<B>,
    /// Capacity owned by the device even after a frame ends.
    scratch: &'a mut RecorderScratch,
}

/// No captured binding or target survives here between views.
struct RecorderScratch {
    /// Checked single viewport/clip stack.
    stack: ViewStack,
    /// Fixed sixteen slots, indexed by physical pipeline slot.
    instances: Vec<Option<BoundInstance>>,
    /// One weak sampled binding per available stage slot.
    textures: Vec<BoundTexture>,
    /// One weak uniform binding per available stage slot.
    uniforms: Vec<BoundUniform>,
}

impl RecorderScratch {
    /// Allocate lazily once the first view has passed budget admission.
    fn new() -> Self {
        Self {
            stack: ViewStack::idle(),
            instances: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
        }
    }

    /// Reserve on empty tables. The instance vector remains indexable across views.
    fn reserve_bindings(&mut self, textures: usize, uniforms: usize) -> Result<(), NcStatus> {
        if self.instances.is_empty() {
            #[cfg(test)]
            crate::gpu::testing::reservation()?;
            self.instances.try_reserve_exact(16).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            self.instances.resize_with(16, || None);
        }
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        self.textures.try_reserve_exact(textures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        self.uniforms.try_reserve_exact(uniforms).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(())
    }

    /// Release weak registrations and strong pass inputs without changing capacity.
    fn clear(&mut self) {
        self.instances.fill_with(|| None);
        self.textures.clear();
        self.uniforms.clear();
        self.stack.clear();
    }
}

/// One command's exclusive access to captured data and reusable bindings.
pub(crate) struct Recorder<'a, B: NativeResources> {
    /// Per-view state consumed by commit or rejection.
    data: &'a mut ViewData<B>,
    /// Temporary bindings borrowed only during command validation.
    scratch: &'a mut RecorderScratch,
}

/// Captures and metadata belonging to exactly one view.
struct ViewData<B: NativeResources> {
    /// Pipeline binding is observed weakly until each draw captures it.
    pipeline: Option<Binding<IGpuPipelineAbi>>,
    /// Most recent lowered procedural sequence, released with the view.
    ramp: Option<Ramp<B>>,
    /// Last captured private block per stage, scoped to this recording.
    metadata: [Weak<BufferVersion<B>>; 2],
    /// Source cost of this view, excluding sibling views on the same frame.
    cost: Cost,
    /// Open scopes and balanced ranges belong to this view alone.
    scopes: crate::gpu::query::Scopes,
    /// Commands already contain immutable resource versions and flattened bounds.
    commands: Vec<Command<B>>,
    /// Captured versions are appended directly to these contiguous arrays.
    bindings: Bindings<B>,
    /// Exact destination is transferred to the block when the view is sealed.
    target: Rc<crate::gpu::target::SurfaceTarget<B>>,
    /// Detached layout is sufficient for checking pipeline bindings.
    layout: crate::gpu::target::PipelineTarget,
    /// Supplies command and transient storage reservations for this recording.
    account: Rc<Account>,
    /// Unique reservation for the base plus all four array capacities.
    base: PendingCharge,
}
impl<B: NativeResources> ViewData<B> {
    /// Reserve all binding and stack capacity before exposing the view.
    fn new(
        root: RenderViewRoot,
        target: Rc<crate::gpu::target::SurfaceTarget<B>>,
        account: &Rc<Account>,
        scratch: &mut RecorderScratch,
    ) -> Result<Self, NcStatus> {
        let limits = B::binding_limits(&target.core);
        let texture_slots = 2 * limits.textures as usize;
        let uniform_slots = 2 * limits.uniforms as usize;
        let bytes = std::mem::size_of::<Self>()
            + std::mem::size_of::<RecorderScratch>()
            + account.limits.stack_depth as usize * std::mem::size_of::<crate::gpu::scope::ViewState>()
            + 16 * std::mem::size_of::<Option<BoundInstance>>()
            + texture_slots * std::mem::size_of::<BoundTexture>()
            + uniform_slots * std::mem::size_of::<BoundUniform>();
        let base = account.pending(bytes)?;
        let layout = target.pipeline_target()?;
        scratch.stack.begin(root, account.limits.stack_depth)?;
        scratch.reserve_bindings(texture_slots, uniform_slots).inspect_err(|_| scratch.clear())?;
        Ok(Self {
            pipeline: None,
            ramp: None,
            metadata: Default::default(),
            commands: Vec::new(),
            bindings: Bindings::new(),
            scopes: Default::default(),
            cost: Cost::default(),
            layout,
            target,
            account: account.clone(),
            base,
        })
    }

    /// Move the immutable payload, dropping all uncaptured state.
    fn into_block(self, root: RenderViewRoot, replay_bytes: usize) -> Block<B> {
        Block {
            root,
            commands: self.commands,
            operations: self.scopes.operations,
            cost: self.cost,
            target: self.target,
            capacity: self.base,
            bindings: self.bindings,
            replay_bytes,
        }
    }
}
impl<B: NativeResources> Recorder<'_, B> {
    /// Recheck the weak view binding at draw time. A surviving geometry
    /// reference cannot substitute for the public instance registration.
    fn instance(
        &self,
        pages: &Table<IGpuBufferPageAbi, Page<B>>,
        layout: &GpuVertexBufferLayout,
        needed: u32,
        empty: bool,
    ) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let bound = self.scratch.instances[layout.slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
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
        if let Some((operation, plan)) = self.data.scopes.active() {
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
                let original = resources.pipelines.resolve(self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
                let discard = original.current.info.rasterization.discard;
                let clip = self.scratch.stack.current().clip;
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
        let pipeline = resources.pipelines.resolve(self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?)?;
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
                        &mut self.data.ramp,
                        resources,
                        &self.data.target.core,
                        &self.data.account,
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
        // Each stage has its own sampled and uniform limits. Include private
        // metadata uniforms and the physical layout's optional constant stream.
        let (mut uniform_count, mut texture_count) = (0, 0);
        for binding in pipeline.native_bindings() {
            match binding.kind {
                GpuBindingKind::Uniform(_) => uniform_count += 1,
                GpuBindingKind::SampledTexture(_) => texture_count += 1,
            }
        }
        let state = self.scratch.stack.current();
        let bounds = if feedback.is_some() {
            // Capture uses a discard-only pipeline and never touches an
            // attachment. Keep a valid native viewport even when the view
            // root itself is empty at the far edge of the target.
            let unit = Rect { x: 0, y: 0, width: 1, height: 1 };
            (unit, unit)
        } else {
            (self.scratch.stack.target(state.viewport)?, self.scratch.stack.target(state.clip)?)
        };
        let (viewport, clip) = bounds;
        let empty = count == 0 || instances == 0 || clip.width == 0 || clip.height == 0;
        let counts = [pipeline.vertex_buffers().len(), texture_count, uniform_count];
        self.data.reserve_command(counts, empty)?;
        let start = self.data.bindings.lengths();
        // Any error below rejects this entire private recording. No partial
        // suffix can escape to a block or a later view.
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
                    self.data.bindings.vertices.push(stream);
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
                        .scratch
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
                    self.data.bindings.uniforms.push(UniformBinding {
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
                        .scratch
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
                    if empty {
                        continue;
                    }
                    self.data.bindings.textures.push(SampledBinding {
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
        let bindings = &mut self.data.bindings;
        for binding in pipeline.metadata_bindings() {
            let stage = binding.stage;
            let data = metadata::StageMetadata::capture(stage, &bindings.textures[start[1]..], &pipeline);
            bindings.uniforms.push(data.bind(
                resources,
                &self.data.target.core,
                &self.data.account,
                stage,
                &mut self.data.metadata[stage.0 as usize],
            )?);
        }
        resources.prepare_vertices(
            &self.data.target.core,
            &self.data.account,
            self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?,
            &pipeline.input,
            &mut bindings.vertices,
            start[0],
            instances,
        )?;
        #[cfg(any(test, feature = "test-support"))]
        for stream in &bindings.vertices[start[0]..] {
            if !stream.buffer.reusable() {
                crate::gpu::testing::vertex_event(crate::gpu::testing::VertexEvent::Draw {
                    storage: stream.buffer.key.storage,
                    revision: stream.buffer.key.revision,
                    window: self.data.layout == crate::gpu::target::PipelineTarget::Window,
                });
            }
        }
        if bindings.lengths() != std::array::from_fn(|i| start[i] + counts[i]) {
            return Err(RENDER_E_STATE);
        }
        self.data.commands.push(Command::Draw(Draw {
            feedback,
            pipeline,
            bindings: BindingRanges::new(start, counts)?,
            index,
            range,
            viewport,
            clip,
        }));
        Ok(())
    }
    /// View mapping is constrained independently from clipped visibility.
    pub(crate) fn push_view(&mut self, local: Rect) -> Result<RenderViewInfo, NcStatus> {
        self.scratch.stack.push_view(local)
    }
    /// Broad/negative-origin clips intersect host authority using checked wide edges.
    pub(crate) fn push_clip(&mut self, local: Rect) -> Result<(), NcStatus> {
        self.scratch.stack.push_clip(local)
    }
    /// Root underflow rejects the view before any native operation.
    pub(crate) fn pop(&mut self) -> Result<(), NcStatus> {
        self.scratch.stack.pop()
    }
    /// A successful checked frame charge also bounds this view's partial sum.
    pub(crate) fn charge(&mut self, work: &mut FrameCounters, elements: u64) -> Result<(), NcStatus> {
        work.add(&self.data.account.limits, 1, elements)?;
        {
            self.data.cost.draws += 1;
            self.data.cost.elements += elements;
        }
        Ok(())
    }
    /// A logical capture starts at the current pipeline and no native destination.
    pub(crate) fn begin_capture(&mut self, resources: &ResourceManager<B>, primitive: GpuFeedbackPrimitive, capacities: &[u64]) -> Result<u32, NcStatus> {
        self.data.reserve_scope()?;
        let binding = self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?;
        let pipeline = resources.pipelines.resolve(binding)?;
        let plan = crate::gpu::feedback::Plan::new(&pipeline.current, primitive, capacities, &self.data.account)?;
        self.data
            .scopes
            .begin_capture(&self.data.account, binding.clone(), plan, self.data.commands.len())
    }
    /// Permit ordinary draws and program changes.
    pub(crate) fn pause_capture(&mut self) -> Result<(), NcStatus> {
        self.data.scopes.pause()
    }
    /// Continue with the original live pipeline.
    pub(crate) fn resume_capture(&mut self) -> Result<(), NcStatus> {
        self.data.scopes.resume(self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?)
    }
    /// Close the matching capture.
    pub(crate) fn end_capture(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.data.scopes.end_capture(operation, self.data.commands.len())
    }
    /// Append an operation without allocating any native query.
    pub(crate) fn begin_query(&mut self, kind: GpuQuery) -> Result<u32, NcStatus> {
        self.data.reserve_scope()?;
        self.data
            .scopes
            .begin::<B>(&self.data.target.core, &self.data.account, kind, self.data.commands.len())
    }
    /// Finish the matching operation without changing other open classes.
    pub(crate) fn end_query(&mut self, operation: u32) -> Result<(), NcStatus> {
        self.data.scopes.end(operation, self.data.commands.len())
    }
    /// Retains bindings, commands, attachment depth and all attempted-work charges.
    pub(crate) fn reset(&mut self) -> Result<(), NcStatus> {
        self.data.scopes.balanced()?;
        self.scratch.stack.reset();
        Ok(())
    }
    /// Binding checks liveness and compatibility now and observes it again at each consuming draw.
    pub(crate) fn bind_pipeline(&mut self, resources: &ResourceManager<B>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> Result<(), NcStatus> {
        let observer = resources.pipelines.binding(pipeline)?;
        let pipeline = resources.pipelines.resolve(&observer)?;
        if pipeline.current.target_layout != self.data.layout {
            return Err(NC_E_INVALID_ARG);
        }
        self.data.scopes.check_binding(Some(&observer))?;
        self.data.pipeline = Some(observer);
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
        let dst = self.scratch.instances.get_mut(slot as usize).ok_or(NC_E_INVALID_ARG)?;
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
        stage_slot(stage, slot, B::binding_limits(&self.data.target.core).textures)?;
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
        stage_slot(stage, slot, B::binding_limits(&self.data.target.core).textures)?;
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
        let charge = BackingCharge::bytes(Rc::new(self.data.account.bytes(std::mem::size_of::<PassInput>())?));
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
        if let Some(bound) = self.scratch.textures.iter_mut().find(|bound| bound.stage == stage && bound.slot == slot) {
            *bound = next;
        } else {
            self.scratch.textures.push(next);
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
        stage_slot(stage, slot, B::binding_limits(&self.data.target.core).uniforms)?;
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
        if let Some(bound) = self.scratch.uniforms.iter_mut().find(|bound| bound.stage == stage && bound.slot == slot) {
            *bound = next;
        } else {
            self.scratch.uniforms.push(next);
        }
        Ok(())
    }
    /// Checks the target color class independently of the pipeline's blend/write masks.
    /// Attempted work remains charged on denial, which rejects the session without appending a command.
    pub(crate) fn clear_color(&mut self, work: &mut FrameCounters, rgba: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.data.scopes.check_binding(None)?;
        // This regional operation carries normalized RGBA bytes. Integer
        // targets use their own signed or unsigned pass initialization.
        if self.data.layout.color_format(0)?.info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.data.reserve_command([0; 3], false)?;
        self.data.commands.push(Command::ClearColor {
            rgba,
            clip: self.scratch.stack.target(self.scratch.stack.current().clip)?,
        });
        Ok(())
    }
    /// Preserve the explicit normalized depth at the current clip.
    /// Requires a depth attachment and a finite value in the normalized range.
    /// This explicit command is independent of the pipeline depth test and write mask.
    pub(crate) fn clear_depth(&mut self, work: &mut FrameCounters, depth: f32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.data.scopes.check_binding(None)?;
        if !self.data.layout.has_depth() {
            return Err(NC_E_INVALID_ARG);
        }
        if !depth.is_finite() || !(0.0..=1.0).contains(&depth) {
            return Err(NC_E_INVALID_ARG);
        }
        self.data.reserve_command([0; 3], false)?;
        self.data.commands.push(Command::ClearDepth {
            depth,
            clip: self.scratch.stack.target(self.scratch.stack.current().clip)?,
        });
        Ok(())
    }
    /// Require a stencil plane even if the effective write mask is empty.
    pub(crate) fn clear_stencil(&mut self, work: &mut FrameCounters, value: u32, mask: u32) -> Result<(), NcStatus> {
        self.charge(work, 3)?;
        self.data.scopes.check_binding(None)?;
        if !self.data.layout.has_stencil() {
            return Err(NC_E_INVALID_ARG);
        }
        if mask as u8 == 0 {
            return Ok(());
        }
        self.data.reserve_command([0; 3], false)?;
        self.data.commands.push(Command::ClearStencil {
            value: value as u8,
            mask: mask as u8,
            clip: self.scratch.stack.target(self.scratch.stack.current().clip)?,
        });
        Ok(())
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
