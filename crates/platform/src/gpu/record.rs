//! CPU command recording owned directly by the device.
//! Dropping an opaque handle never calls back into a mutably borrowed device.
use crate::gpu::native::NativeResources;
use neocogi_com_sdk::NC_E_DROPPED;
#[cfg(test)]
use neocogi_com_sdk::com_object;
use crate::gpu::{abi::*, command::*, resource::*, scope::ViewStack};
use neocogi_com_sdk::{ComRef, NcStatus, NC_E_INVALID_ARG, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{
    rc::{Rc, Weak},
};

mod list;
pub(crate) use list::{CommandList, ListDraw};

/// Bindings in recorded command order. Each version is owned once per captured use.
struct Bindings<B: NativeResources> {
    /// Direct vertex and instance streams captured in pipeline declaration order.
    vertices: Vec<VertexBinding<B>>,
    /// Exact source and sampler, in shader binding order.
    textures: Vec<SampledBinding<B>>,
    /// Includes backend metadata after the public ranges.
    uniforms: Vec<UniformBinding<B>>,
}

impl<B: NativeResources> Bindings<B> {
    /// Independent recordings allocate only the binding kinds they actually use.
    fn new() -> Self {
        Self {
            vertices: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
        }
    }

    /// Elements consumed so far, in the same order as the range header.
    fn lengths(&self) -> [usize; 3] {
        [self.vertices.len(), self.textures.len(), self.uniforms.len()]
    }
}

/// Immutable captured commands, including a destination for empty work.
pub struct PassCommands<B: crate::gpu::native::NativeResources> {
    /// Positive requested extent. Widget root changes do not alter it.
    pub(crate) size: Size,
    /// Ordered generic commands, never callbacks or mutable public resources.
    pub(crate) commands: Vec<Command<B>>,
    /// Immutable binding arrays, indexed only by draws from this pass.
    bindings: Bindings<B>,
    /// Balanced ranges into the immutable command list, in begin order.
    pub(crate) operations: Vec<crate::gpu::query::Operation>,
    /// Exact destination survives even for empty or clear-only contributions.
    target: Rc<crate::gpu::target::SurfaceTarget<B>>,
}
impl<B: crate::gpu::native::NativeResources> PassCommands<B> {
    /// Seal only captured upload versions, once the pass reaches preparation.
    pub(crate) fn freeze_uploads(&self) {
        for vertex in &self.bindings.vertices {
            vertex.buffer.seal();
        }
        for uniform in &self.bindings.uniforms {
            uniform.data.buffer.seal();
        }
    }

    /// Exact authenticated destination, independent of pipeline compatibility.
    pub(crate) fn target(&self) -> &Rc<crate::gpu::target::SurfaceTarget<B>> {
        &self.target
    }

    /// Initialized column lengths for native lowering.
    #[cfg(any(feature = "wgpu", feature = "vulkan"))]
    pub(crate) fn binding_counts(&self) -> [usize; 3] {
        self.bindings.lengths()
    }

    /// Returns None for a clear or an out-of-range index. Binding ranges
    /// always come from the same pass as the slices.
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
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &PassInput<B>> {
        self.bindings.textures.iter().filter_map(|pair| match &pair.texture {
            SampleSource::Pass(input) => Some(input.as_ref()),
            SampleSource::Texture(_) => None,
        })
    }
    /// Direct replay and backend fixtures receive raw snapshots without the
    /// device handle boundary. Empty passes also require the issuing core.
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn admit_on(&self, core: &Rc<B::Core>) -> Result<(), NcStatus> {
        if !Rc::ptr_eq(&self.target.core, core) {
            return Err(RENDER_E_OWNER);
        }
        Ok(())
    }
}

/// One fresh identity per exclusive pass. The recorder observes abandonment
/// without calling a device or driver from the handle destructor.
pub(crate) struct PassToken;
/// Only the current token can change or consume the device's draft.
pub(crate) type PassKey = Weak<PassToken>;

/// Keep the draft inline to avoid allocating a second recording owner.
#[allow(clippy::large_enum_variant)]
enum Recording<B: NativeResources> {
    /// No draft, including after any authenticated terminal attempt.
    Idle,
    /// A live pass accepts commands until the first error.
    Active(PassKey, Draft<B>),
    /// Release captured inputs immediately while retaining the first error.
    Rejected(PassKey, NcStatus),
}

/// A single pass and reusable binding storage for each device.
pub(crate) struct RenderState<B: NativeResources> {
    /// Exclusive active draft or first failure.
    recording: Recording<B>,
    /// Weak input bindings and checked view stack, cleared between roots.
    scratch: RecorderScratch<B>,
}

impl<B: NativeResources> RenderState<B> {
    /// Start with no outstanding token.
    pub(crate) fn new() -> Self {
        Self {
            recording: Recording::Idle,
            scratch: RecorderScratch::new(),
        }
    }

    /// Is a healthy draft holding command storage?
    #[cfg(all(test, feature = "glow", target_os = "linux"))]
    pub(crate) fn is_recording(&self) -> bool {
        matches!(self.recording, Recording::Active(..))
    }

    /// Check for abandonment on entry and after each provider callback.
    pub(crate) fn discard_dropped_pass(&mut self) {
        if let Recording::Active(k, _) | Recording::Rejected(k, _) = &self.recording
            && k.strong_count() == 0
        {
            self.scratch.clear();
            self.recording = Recording::Idle;
        }
    }

    /// Submission, transfers and opening a new pass require an idle recorder.
    pub(crate) fn require_idle(&mut self) -> Result<(), NcStatus> {
        self.discard_dropped_pass();
        match self.recording {
            Recording::Idle => Ok(()),
            _ => Err(RENDER_E_BUSY),
        }
    }

    /// Start at a full, positive root. The caller checked device health and idleness.
    pub(crate) fn begin(&mut self, key: PassKey, target: Rc<crate::gpu::target::SurfaceTarget<B>>, size: Size) -> Result<(), NcStatus> {
        debug_assert!(matches!(self.recording, Recording::Idle));
        let bounds = Rect {
            x: 0,
            y: 0,
            width: size.width,
            height: size.height,
        };
        let draft = Draft::new(RenderViewRoot { local: bounds, target: bounds }, target, &mut self.scratch)?;
        self.recording = Recording::Active(key, draft);
        Ok(())
    }

    /// Authentication failures cannot reject, release or observe an unrelated draft.
    fn check(&mut self, key: &PassKey) -> Result<(), NcStatus> {
        self.discard_dropped_pass();
        match &self.recording {
            Recording::Active(k, _) | Recording::Rejected(k, _) if k.ptr_eq(key) => Ok(()),
            _ => Err(NC_E_DROPPED),
        }
    }

    /// Preserve the first failure, including a failed provider selection.
    pub(crate) fn reject_command(&mut self, key: &PassKey, error: NcStatus) {
        if matches!(&self.recording, Recording::Active(k, _) if k.ptr_eq(key)) {
            self.scratch.clear();
            self.recording = Recording::Rejected(key.clone(), error);
        }
    }

    /// Every recording operation shares the same rejection boundary.
    pub(crate) fn command<T>(&mut self, key: &PassKey, apply: impl FnOnce(&mut Recorder<'_, B>) -> Result<T, NcStatus>) -> Result<T, NcStatus> {
        self.check(key)?;
        match &mut self.recording {
            Recording::Active(_, data) => {
                let result = apply(&mut Recorder { data, scratch: &mut self.scratch });
                result.inspect_err(|&e| self.reject_command(key, e))
            }
            Recording::Rejected(_, e) => Err(*e),
            Recording::Idle => unreachable!(),
        }
    }

    /// Consume before any validation, allocation or callback at the destination.
    pub(crate) fn finish(&mut self, key: &PassKey) -> Result<PassCommands<B>, NcStatus> {
        self.check(key)?;
        let balanced = self.scratch.stack.depth() == 1;
        self.scratch.clear();
        match std::mem::replace(&mut self.recording, Recording::Idle) {
            Recording::Rejected(_, error) => Err(error),
            Recording::Active(_, draft) => {
                draft.scopes.balanced()?;
                if !balanced {
                    return Err(RENDER_E_STATE);
                }
                Ok(draft.finish())
            }
            Recording::Idle => unreachable!(),
        }
    }
}

/// Caller input for a single draw. A mesh range can only be selected by ordinal.
#[derive(Clone, Copy)]
pub(crate) enum DrawRequest<M> {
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
        /// A borrowed handle before selection or an authenticated mesh afterward.
        geometry: M,
        /// Ordinal in the immutable range list.
        range_index: u32,
        /// View bindings supply any per-instance inputs.
        instances: u32,
    },
}

impl<B: NativeResources> DrawRequest<&Geometry<B>> {
    /// Validate the immutable part of a draw selection. Stream replacements
    /// preserve the slot, stride and capacity. Index edits can still change
    /// the compiled interval, so capture that separately on each use.
    pub(crate) fn validate(self, pipeline: &PipelineVersion<B>) -> Result<(), NcStatus> {
        let primitive = pipeline.info().primitive;
        let instances = match self {
            Self::Procedural { first, count, instances } => {
                if !pipeline.vertex_buffers().is_empty() || primitive.restart {
                    return Err(RENDER_E_STATE);
                }
                if first.checked_add(count).is_none_or(|end| end > i32::MAX as u32) {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                instances
            }
            Self::Geometry { geometry, range_index, instances } => {
                if primitive.topology != geometry.primitive.topology || primitive.restart != geometry.primitive.restart {
                    return Err(NC_E_INVALID_ARG);
                }
                geometry.range(range_index)?;
                // Pipeline slots are unique, so matching all vertex layouts
                // and the stream count also rules out extra inputs.
                let mut matched = 0;
                for layout in pipeline.vertex_buffers().iter().filter(|v| v.step == GpuStepMode::Vertex) {
                    geometry.check_vertex(layout.slot, layout.stride)?;
                    matched += 1;
                }
                if matched != geometry.stream_count() {
                    return Err(NC_E_INVALID_ARG);
                }
                instances
            }
        };
        if instances > i32::MAX as u32 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(())
    }
}

/// Binding establishes readiness through the view because writes require
/// an idle recorder. The public owner can still expire before a draw.
struct BoundInstance<B: NativeResources> {
    /// Exact public registration at the time of binding.
    object: Weak<BufferObject<B>>,
    /// Byte offset, stride and count, independent of the shader's instance ID.
    stream: GpuVertexStreamInfo,
}

/// Ordinary textures are weak until draw. A pass binding retains the
/// registered attachment identity and defers resolution until submission.
enum Source<B: NativeResources> {
    /// Revalidate liveness at draw time.
    Texture(Weak<std::cell::RefCell<TextureObject<B>>>),
    /// Fixed producer, output and descriptor.
    Pass(Rc<PassInput<B>>),
}
/// One sampled source and weakly observed sampler.
struct BoundTexture<B: NativeResources> {
    /// Immutable topology and sampling family checked at bind, matched at draw.
    sampled: GpuSampledType,
    /// Consuming shader stage.
    stage: GpuShaderStage,
    /// Stage-local sampled pair slot.
    slot: u32,
    /// Checked weak sampled texture construction proof.
    texture: Source<B>,
    /// Base and length validated against immutable storage at bind.
    selection: GpuTextureView,
    /// Checked weak sampler construction proof.
    sampler: Weak<SamplerObject<B>>,
}

/// Uniform buffer observation does not retain its public owner before a draw.
struct BoundUniform<B: NativeResources> {
    /// Consuming programmable stage and stage-local slot.
    stage: GpuShaderStage,
    /// Validated stage-local uniform index.
    slot: u32,
    /// Ready for this recording, subject to public owner liveness.
    object: Weak<BufferObject<B>>,
    /// Aligned fixed-allocation byte base.
    offset: usize,
    /// Exact reflected shader byte extent.
    len: usize,
}

/// No captured binding or target survives here between views.
struct RecorderScratch<B: NativeResources> {
    /// Checked single viewport/clip stack.
    stack: ViewStack,
    /// Eight shared slots, indexed by physical pipeline slot.
    instances: Vec<Option<BoundInstance<B>>>,
    /// One weak sampled binding per available stage slot.
    textures: Vec<BoundTexture<B>>,
    /// One weak uniform binding per available stage slot.
    uniforms: Vec<BoundUniform<B>>,
}

impl<B: NativeResources> RecorderScratch<B> {
    /// Allocate lazily for the first view.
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
            self.instances.try_reserve_exact(MAX_VERTEX_STREAMS).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            self.instances.resize_with(MAX_VERTEX_STREAMS, || None);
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
    /// One destination and its in-progress command sequence.
    data: &'a mut Draft<B>,
    /// Temporary bindings borrowed only during command validation.
    scratch: &'a mut RecorderScratch<B>,
}

/// Mutable state needed only while recording a pass.
struct Draft<B: NativeResources> {
    /// Pipeline binding is observed weakly until each draw captures it.
    pipeline: Option<Weak<PipelineObject<B>>>,
    /// Most recent lowered procedural sequence, released with the pass.
    ramp: Option<Ramp<B>>,
    /// Last captured private block per stage, scoped to this recording.
    metadata: [Weak<BufferVersion<B>>; 2],

    /// Scope indices count operations across all roots of this pass.
    scopes: crate::gpu::query::Scopes<B>,
    /// Owned directly until the last scope closes. Native preparation borrows
    /// these same arrays, including their original draw-to-binding ranges.
    pass: PassCommands<B>,
    /// Detached layout is sufficient for checking pipeline bindings.
    layout: crate::gpu::target::PipelineTarget,
}
impl<B: NativeResources> PassCommands<B> {
    /// Grow each column before appending a command. A failed reservation leaves
    /// all initialized lengths unchanged. A clipped draw stores no bindings.
    fn reserve_command(&mut self, [vertices, textures, uniforms]: [usize; 3], empty: bool) -> Result<(), NcStatus> {
        if empty {
            return Ok(());
        }
        #[cfg(test)]
        if self.commands.len() == self.commands.capacity() {
            crate::gpu::testing::reservation()?;
        }
        self.commands.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.vertices.try_reserve(vertices).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.textures.try_reserve(textures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.uniforms.try_reserve(uniforms).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(())
    }
}
impl<B: NativeResources> Draft<B> {
    /// Reserve all binding and stack capacity before exposing the view.
    fn new(root: RenderViewRoot, target: Rc<crate::gpu::target::SurfaceTarget<B>>, scratch: &mut RecorderScratch<B>) -> Result<Self, NcStatus> {
        let limits = B::binding_limits(&target.core);
        let texture_slots = 2 * limits.textures as usize;
        let uniform_slots = 2 * limits.uniforms as usize;
        let layout = target.pipeline_target()?;
        scratch.stack.begin(root)?;
        scratch.reserve_bindings(texture_slots, uniform_slots).inspect_err(|_| scratch.clear())?;
        Ok(Self {
            pipeline: None,
            ramp: None,
            metadata: Default::default(),
            scopes: Default::default(),
            pass: PassCommands {
                size: Size {
                    width: root.target.width,
                    height: root.target.height,
                },
                commands: Vec::new(),
                bindings: Bindings::new(),
                operations: Vec::new(),
                target,
            },
            layout,
        })
    }

    /// Move completed ranges after the caller has verified stack and scope balance.
    fn finish(mut self) -> PassCommands<B> {
        self.pass.operations = self.scopes.operations;
        self.pass
    }
}
impl<B: NativeResources> Recorder<'_, B> {
    /// Recheck the weak view binding at draw time. A surviving geometry
    /// reference cannot substitute for the public instance registration.
    fn instance(&self, layout: &GpuVertexBufferLayout, needed: u32, empty: bool) -> Result<Option<VertexBinding<B>>, NcStatus> {
        let bound = self.scratch.instances[layout.slot as usize].as_ref().ok_or(RENDER_E_STATE)?;
        let input = bound.object.upgrade().ok_or(NC_E_DROPPED)?;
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
            buffer: input.current.clone(),
            offset: input.base + bound.stream.offset,
        }))
    }

    /// Post-selection admission resolves all registrations again. Geometry
    /// already proved the index and vertex bounds for every range at creation.
    pub(crate) fn draw(&mut self, resources: &mut ResourceManager<B>, request: DrawRequest<&Geometry<B>>) -> Result<(), NcStatus> {
        let bound = self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?.upgrade().ok_or(NC_E_DROPPED)?;
        let pipeline = &bound.current;
        request.validate(pipeline)?;
        if let Some((operation, plan)) = self.data.scopes.active() {
            let (count, instances) = match request {
                DrawRequest::Procedural { count, instances, .. } => (count, instances),
                DrawRequest::Geometry { geometry: mesh, range_index, instances } => {
                    if matches!(mesh.info().indices, neocogi_com_sdk::ComOption::Some(_)) {
                        return Err(NC_E_INVALID_ARG);
                    }
                    (mesh.count(range_index)?, instances)
                }
            };
            if let Some(segment) = plan.append(operation, count, instances)? {
                let discard = pipeline.info.rasterization.discard;
                let clip = self.scratch.stack.current().clip;
                let raster = !discard && clip.width != 0 && clip.height != 0;

                self.emit_draw(resources, pipeline.feedback.sibling()?, request, Some(segment))?;
                if !raster {
                    return Ok(());
                }
            }
        }
        self.emit_draw(resources, pipeline, request, None)
    }
    /// Capture live inputs using the explicitly selected, compatible pipeline.
    /// A feedback sibling shares its logical vertex layout with the raster draw.
    fn emit_draw(
        &mut self,
        resources: &mut ResourceManager<B>,
        pipeline: &Rc<PipelineVersion<B>>,
        request: DrawRequest<&Geometry<B>>,
        feedback: Option<crate::gpu::feedback::Segment>,
    ) -> Result<(), NcStatus> {
        let primitive = pipeline.info().primitive;
        let (geometry, range, index) = match request {
            DrawRequest::Procedural { first, count, instances } => {
                let direct = (None, DrawRange::Vertices { first, count, instances }, None);
                if count > 0 && instances > 0 && pipeline.procedural_indices {
                    let (range, index) = Ramp::capture(
                        &mut self.data.ramp,
                        resources,
                        &self.data.pass.target.core,
                        primitive,
                        GpuDrawRange { first, count },
                        instances,
                    )?;
                    (None, range, index)
                } else {
                    direct
                }
            }
            DrawRequest::Geometry { geometry: mesh, range_index, instances } => {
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
        // Each stage has its own sampled and uniform limits. Include private
        // metadata uniforms when reserving command storage.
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
        self.data.pass.reserve_command(counts, empty)?;
        let start = self.data.pass.bindings.lengths();
        // Any error below rejects this entire private recording. No partial
        // suffix can escape to a submitted pass.
        if let Some((mesh, source_count)) = geometry {
            for layout in pipeline.vertex_buffers() {
                if let Some(stream) = match layout.step {
                    GpuStepMode::Vertex => (!empty).then(|| mesh.vertex(layout.slot)),
                    GpuStepMode::Instance => self.instance(layout, if source_count == 0 { 0 } else { instances }, empty)?,
                    _ => return Err(NC_E_INVALID_ARG),
                } {
                    self.data.pass.bindings.vertices.push(stream);
                }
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
                    let input = bound.object.upgrade().ok_or(NC_E_DROPPED)?;
                    if empty {
                        continue;
                    }
                    self.data.pass.bindings.uniforms.push(UniformBinding {
                        stage: bound.stage,
                        slot: bound.slot,
                        data: UniformData {
                            buffer: input.current.clone(),
                            offset: input.base as usize + bound.offset,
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
                    let sampler = bound.sampler.upgrade().ok_or(NC_E_DROPPED)?;
                    if empty {
                        if let Source::Texture(binding) = &bound.texture {
                            binding.upgrade().ok_or(NC_E_DROPPED)?.borrow().texture()?;
                        }
                        continue;
                    }
                    let sampler = sampler.current.clone();
                    let texture = match &bound.texture {
                        Source::Pass(input) => SampleSource::Pass(input.clone()),
                        Source::Texture(binding) => SampleSource::Texture(resources.select_mips(binding, bound.selection)?),
                    };
                    self.data.pass.bindings.textures.push(SampledBinding {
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
        let bindings = &mut self.data.pass.bindings;
        for binding in pipeline.metadata_bindings() {
            let stage = binding.stage;
            let data = metadata::StageMetadata::capture(stage, &bindings.textures[start[1]..], pipeline);
            bindings
                .uniforms
                .push(data.bind(resources, &self.data.pass.target.core, stage, &mut self.data.metadata[stage.0 as usize])?);
        }
        #[cfg(any(test, feature = "test-support"))]
        for stream in &bindings.vertices[start[0]..] {
            if !stream.buffer.transient() {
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
        self.data.pass.commands.push(Command::Draw(Draw {
            feedback,
            pipeline: pipeline.clone(),
            bindings: BindingRanges::new(start, counts)?,
            index,
            range,
            viewport,
            clip,
        }));
        Ok(())
    }
    /// Expose only root-local viewport and clip state.
    pub(crate) fn view_info(&self) -> RenderViewInfo {
        self.scratch.stack.info()
    }

    /// Begin a sibling widget without losing prior commands or operation indices.
    pub(crate) fn set_view_root(&mut self, root: RenderViewRoot) -> Result<(), NcStatus> {
        self.data.scopes.balanced()?;
        if self.scratch.stack.depth() != 1 {
            return Err(RENDER_E_STATE);
        }
        let Size { width, height } = self.data.pass.size;
        if !crate::gpu::scope::contains(Rect { x: 0, y: 0, width, height }, root.target) {
            return Err(NC_E_INVALID_ARG);
        }
        self.data.pipeline = None;
        self.scratch.clear();
        self.scratch.stack.begin(root)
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

    /// A logical capture starts at the current pipeline and no native destination.
    pub(crate) fn begin_capture(&mut self, primitive: GpuFeedbackPrimitive, capacities: &[u64]) -> Result<PassOperationIndex, NcStatus> {
        let binding = self.data.pipeline.as_ref().ok_or(RENDER_E_STATE)?;
        let pipeline = binding.upgrade().ok_or(NC_E_DROPPED)?;
        let plan = crate::gpu::feedback::Plan::new(&pipeline.current, primitive, capacities)?;
        self.data.scopes.begin_capture(binding.clone(), plan, self.data.pass.commands.len())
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
    pub(crate) fn end_capture(&mut self, operation: PassOperationIndex) -> Result<(), NcStatus> {
        self.data.scopes.end_capture(operation, self.data.pass.commands.len())
    }
    /// Append an operation without allocating any native query.
    pub(crate) fn begin_query(&mut self, kind: GpuQuery) -> Result<PassOperationIndex, NcStatus> {
        self.data.scopes.begin(&self.data.pass.target.core, kind, self.data.pass.commands.len())
    }
    /// Finish the matching operation without changing other open classes.
    pub(crate) fn end_query(&mut self, operation: PassOperationIndex) -> Result<(), NcStatus> {
        self.data.scopes.end(operation, self.data.pass.commands.len())
    }
    /// Retains bindings, commands and attachment depth.
    pub(crate) fn reset(&mut self) -> Result<(), NcStatus> {
        self.data.scopes.balanced()?;
        self.scratch.stack.reset();
        Ok(())
    }
    /// Binding checks liveness and compatibility now and observes it again at each consuming draw.
    pub(crate) fn bind_pipeline(&mut self, resources: &ResourceManager<B>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> Result<(), NcStatus> {
        let pipeline = resources.get(pipeline)?;
        let observer = Rc::downgrade(pipeline);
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
        buffer: ComRef<'_, IGpuBufferAbi>,
        stream: GpuVertexStreamInfo,
    ) -> Result<(), NcStatus> {
        let dst = self.scratch.instances.get_mut(slot as usize).ok_or(NC_E_INVALID_ARG)?;
        let input = resources.input(buffer)?;
        let object = Rc::downgrade(input);
        let value = input.initialized()?;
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
        stage_slot(stage, slot, B::binding_limits(&self.data.pass.target.core).textures)?;
        let image = resources.get(texture)?;
        let texture = Rc::downgrade(image);
        let state = resources.get(sampler)?;
        let sampler = Rc::downgrade(state);
        let desc = image.borrow().texture()?.desc();
        selection.validate(desc)?;
        if !desc.usage.contains(GpuTextureUsage::SAMPLED) {
            return Err(RENDER_E_PERMISSION);
        }
        // A restricted interval needs independently uploadable levels.
        // Static images release their only input after the first upload.
        if desc.update == GpuTextureUpdate::Static && selection.mip_count != desc.mip_count {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.set_texture(state.current.desc(), stage, slot, Source::Texture(texture), desc, selection, sampler)
    }
    /// Describe an exact earlier single-sample producer. No image is imported
    /// or read while recording, including before the first frame.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind_pass_texture(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        producer: PassIndex,
        point: GpuAttachmentPoint,
        attachment: ComRef<'_, IRenderAttachmentAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.data.pass.target.core).textures)?;
        let storage = resources.get(attachment)?.clone();
        let allocation = storage.borrow().desc;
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
        let state = resources.get(sampler)?;
        let sampler = Rc::downgrade(state);

        let input = PassInput { producer, point, storage, desc };
        self.set_texture(state.current.desc(), stage, slot, Source::Pass(Rc::new(input)), desc, selection, sampler)
    }
    /// Both sources use exactly the same binding and sampler rules.
    #[allow(clippy::too_many_arguments)]
    fn set_texture(
        &mut self,
        sampler_desc: GpuSamplerDesc,
        stage: GpuShaderStage,
        slot: u32,
        texture: Source<B>,
        desc: GpuTextureDesc,
        selection: GpuTextureView,
        sampler: Weak<SamplerObject<B>>,
    ) -> Result<(), NcStatus> {
        let sampled = sampled_type(desc, selection, sampler_desc)?;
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
    /// Validate readiness and bounds once. Each draw still requires a live owner.
    pub(crate) fn bind_uniform_buffer(
        &mut self,
        resources: &ResourceManager<B>,
        stage: GpuShaderStage,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        offset: u64,
        byte_len: u64,
    ) -> Result<(), NcStatus> {
        stage_slot(stage, slot, B::binding_limits(&self.data.pass.target.core).uniforms)?;
        if byte_len == 0 || byte_len > MAX_UNIFORM_BYTES || !offset.is_multiple_of(u64::from(crate::gpu::UNIFORM_ALIGNMENT)) {
            return Err(NC_E_INVALID_ARG);
        }
        let input = resources.input(buffer)?;
        let object = Rc::downgrade(input);
        let buffer = input.initialized()?;
        if !buffer.usage.contains(GpuBufferUsage::UNIFORM) {
            return Err(RENDER_E_PERMISSION);
        }
        if offset.checked_add(byte_len).is_none_or(|end| end > buffer.byte_len) {
            return Err(NC_E_OUT_OF_RANGE);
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
    /// Check the target color class before appending a command. Failure rejects the recording.
    pub(crate) fn clear_color(&mut self, rgba: u32) -> Result<(), NcStatus> {
        self.data.scopes.check_binding(None)?;
        // This regional operation carries normalized RGBA bytes. Integer
        // targets use their own signed or unsigned pass initialization.
        if self.data.layout.color_format(0)?.info()?.class != GpuTextureClass::Float {
            return Err(RENDER_E_UNSUPPORTED);
        }
        self.data.pass.reserve_command([0; 3], false)?;
        self.data.pass.commands.push(Command::ClearColor {
            rgba,
            clip: self.scratch.stack.target(self.scratch.stack.current().clip)?,
        });
        Ok(())
    }
    /// Preserve the explicit normalized depth at the current clip.
    /// Requires a depth attachment and a finite value in the normalized range.
    /// This explicit command is independent of the pipeline depth test and write mask.
    pub(crate) fn clear_depth(&mut self, depth: f32) -> Result<(), NcStatus> {
        self.data.scopes.check_binding(None)?;
        if !self.data.layout.has_depth() {
            return Err(NC_E_INVALID_ARG);
        }
        if !depth.is_finite() || !(0.0..=1.0).contains(&depth) {
            return Err(NC_E_INVALID_ARG);
        }
        self.data.pass.reserve_command([0; 3], false)?;
        self.data.pass.commands.push(Command::ClearDepth {
            depth,
            clip: self.scratch.stack.target(self.scratch.stack.current().clip)?,
        });
        Ok(())
    }
    /// Require a stencil plane even if the effective write mask is empty.
    pub(crate) fn clear_stencil(&mut self, value: u32, mask: u32) -> Result<(), NcStatus> {
        self.data.scopes.check_binding(None)?;
        if !self.data.layout.has_stencil() {
            return Err(NC_E_INVALID_ARG);
        }
        if mask as u8 == 0 {
            return Ok(());
        }
        self.data.pass.reserve_command([0; 3], false)?;
        self.data.pass.commands.push(Command::ClearStencil {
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

impl<B: crate::gpu::native::NativeResources> PassCommands<B> {
    /// Borrows recorded operations without exposing replacement or mutable access.
    pub fn commands(&self) -> &[Command<B>] {
        &self.commands
    }
}
