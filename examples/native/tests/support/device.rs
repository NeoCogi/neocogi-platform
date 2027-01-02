//! Instrument only the exclusive owner, forwarding every real handle unchanged.
use neocogi_com_sdk::{com_object, ComOption, ComArc, ComBox, ComRef, ComMut, ComResult, NcStatus, NcCopyFromBufferOffset};
use neocogi_platform_examples::sdk::render::{abi::*, platform::*};

/// Scripts may observe a call or reject it before forwarding. A successful
/// submission lends the same device for immediate test-only readback.
pub trait Observe: 'static {
    /// Forward the real input by default. Triangle tests can script a specific transition.
    fn poll(&self, window: &IPlatformWindowWrapper, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        window.poll(destination)
    }
    /// Log device entry even when the call fails.
    fn enter(&self, _name: &'static str) {}
    /// Reject a recording or submission call before it reaches the real device.
    fn before(&self, _name: &'static str) -> Result<(), NcStatus> {
        Ok(())
    }
    /// Substitute a suspended extent without changing any native allocation.
    fn size(&self, actual: Size) -> Result<Size, NcStatus> {
        Ok(actual)
    }
    /// Inspect the exact recording bounds supplied by the application.
    fn view(&self, _root: RenderViewRoot) {}
    /// Simulate a retry before submitting.
    fn retry(&self) -> bool {
        false
    }
    /// Inspect the accepted frame while the native device is still alive.
    fn submitted(&self, _device: ComMut<'_, IRenderDeviceAbi>) {}
}

use std::rc::Rc;
use std::cell::RefCell;

/// Instrument an already initialized application during a rendering test.
#[allow(dead_code)]
pub fn observe<T: Observe>(inner: ComBox<IApplicationHostAbi>, observer: T) -> ComBox<IApplicationHostAbi> {
    wrap(inner, Rc::new(observer), None)
}

/// Split input and rendering scripts at the same boundary as a real host.
/// The caller can compare the captured physical extent with later frames.
pub fn observe_session<T: Observe>(mut inner: ComBox<IApplicationHostAbi>, observer: T) -> (ComBox<IApplicationHostAbi>, Size) {
    let peer = inner.take_initial_window().into_result().unwrap();
    let size = peer.size().into_result().unwrap();
    let observer = Rc::new(observer);
    let window = ComBox::new(Window { inner: peer, observer: observer.clone() });
    (wrap(inner, observer, Some(window)), size)
}

/// This fixture lends its real host to either the scripted device or
/// the runner's quit poll. The exclusive outer ABI serializes both.
fn wrap<T: Observe>(mut inner: ComBox<IApplicationHostAbi>, observer: Rc<T>, initial: Option<ComBox<IPlatformWindowAbi>>) -> ComBox<IApplicationHostAbi> {
    let device = inner.device().into_result().unwrap();
    let caps = device.capabilities().into_result().unwrap();
    let inner = Rc::new(RefCell::new(inner));
    let device = ComBox::new(Observed { inner: inner.clone(), observer, caps });
    ComBox::new(Host { device, inner, initial })
}

#[com_object(persist=false,interfaces(IPlatformWindow),ownership=exclusive)]
/// A script can intercept input but never take the device from a window.
struct Window<T: Observe> {
    /// The real peer remains alive across all forwarded input.
    inner: ComBox<IPlatformWindowAbi>,
    /// Shared only to record independently triggered events.
    observer: Rc<T>,
}
impl<T: Observe> IPlatformWindow for Window<T> {
    fn surface(&self) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        self.inner.surface()
    }
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        self.observer.poll(&self.inner, destination)
    }
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        self.inner.clipboard()
    }
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.inner.size()
    }
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        self.inner.text_input(area)
    }
}

#[com_object(persist=false,interfaces(IApplicationHost),ownership=exclusive)]
/// Single-peer host for the scripted examples.
struct Host {
    /// Scripted device, forwarding native work.
    device: ComBox<IRenderDeviceAbi>,
    /// Forward application-wide events independently of window input.
    inner: Rc<RefCell<ComBox<IApplicationHostAbi>>>,
    /// Transferred once during initialization.
    initial: Option<ComBox<IPlatformWindowAbi>>,
}
impl IApplicationHost for Host {
    fn take_initial_window(&mut self) -> ComResult<ComBox<IPlatformWindowAbi>, NcStatus> {
        self.initial.take().ok_or(RENDER_E_STATE).into()
    }
    fn poll_quit(&mut self) -> ComResult<bool, NcStatus> {
        self.inner.borrow_mut().poll_quit()
    }
    fn create_window_result(&mut self, _: NcCopyFromBufferOffset<'_, u8>, _: Size) -> ComResult<ComBox<IWindowCreationResultAbi>, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn device(&mut self) -> ComResult<ComMut<'_, IRenderDeviceAbi>, NcStatus> {
        ComResult::Ok(self.device.as_com_mut())
    }
    fn host(&mut self) -> ComResult<ComMut<'_, IRenderHostAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    fn encoder(&mut self) -> ComResult<ComMut<'_, IRenderEncoderAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    fn targets(&mut self) -> ComResult<ComMut<'_, IRenderTargetsAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    fn transfer(&mut self) -> ComResult<ComMut<'_, IRenderTransferAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    fn completion(&mut self) -> ComResult<ComMut<'_, IRenderCompletionAbi>, NcStatus> {
        self.device.query_mut().into()
    }
}

#[com_object(persist=false, interfaces(IRenderDevice), ownership=exclusive)]
/// Forward calls through the original host's short device borrows.
struct Observed<T: Observe> {
    /// The original host owns the native device throughout observation.
    inner: Rc<RefCell<ComBox<IApplicationHostAbi>>>,
    /// Device capabilities remain immutable.
    caps: ComArc<IGpuCapabilitiesAbi>,
    /// Test script independent of native state.
    observer: Rc<T>,
}

/// Forward calls whose only observation is the method name.
macro_rules! forward {
    ($($method:ident ( $($arg:ident : $ty:ty),* $(,)? ) -> $ret:ty;)*) => {
        $(fn $method(&mut self, $($arg:$ty),*) -> ComResult<$ret, NcStatus> {
            self.observer.enter(stringify!($method));
            if let Err(error) = self.observer.before(stringify!($method)) {
                return ComResult::Err(error);
            }
            ComResult::from_fn(||self.inner.borrow_mut().device().into_result()?.$method($($arg),*).into_result())
        })*
    }
}
impl<T: Observe> IRenderDevice for Observed<T> {
    fn extent(&self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        self.observer.enter("extent");
        ComResult::from_fn(|| self.inner.borrow_mut().device().into_result()?.extent(surface).into_result())
    }
    fn synchronize_size(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<Size, NcStatus> {
        self.observer.enter("synchronize_size");
        ComResult::from_fn(|| {
            self.observer
                .size(self.inner.borrow_mut().device().into_result()?.synchronize_size(surface).into_result()?)
        })
    }
    fn render_window_result(&mut self, pass: ComMut<'_, IRenderPassAbi>, clear: u32) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.observer.enter("render_window_result");
        if let Err(error) = self.observer.before("render_window_result") {
            return ComResult::Err(error);
        }
        ComResult::from_fn(|| {
            if self.observer.retry() {
                return Ok(operation_result(Err(RENDER_E_WINDOW_RETRY.into())));
            }
            let report = self
                .inner
                .borrow_mut()
                .device()
                .into_result()?
                .render_window_result(pass, clear)
                .into_result()?;
            if NcStatus::from_code(report.status().into_result()?).is_ok() {
                self.observer.submitted(self.inner.borrow_mut().device().into_result()?);
            }
            Ok(report)
        })
    }
    forward! {
            blit_window_result(surface:ComRef<'_,IRenderSurfaceAbi>, src:ComRef<'_,IRenderSurfaceAbi>,blit:GpuBlit)->ComBox<IGpuSubmissionAbi>;
    create_batch()->ComBox<IRenderBatchAbi>;
    add_pass(batch:ComMut<'_,IRenderBatchAbi>, pass:ComMut<'_,IRenderPassAbi>, ops:GpuPassInfo)->PassIndex;
    add_blit(batch:ComMut<'_,IRenderBatchAbi>, src:ComRef<'_,IRenderSurfaceAbi>, dst:ComRef<'_,IRenderSurfaceAbi>, blit:GpuBlit)->PassIndex;
    add_window_pass(batch:ComMut<'_,IRenderBatchAbi>, pass:ComMut<'_,IRenderPassAbi>, ops:GpuPassInfo, capture:ComOption<Rect>)->PassIndex;
    submit_batch_result(batch:ComMut<'_,IRenderBatchAbi>)->ComBox<IGpuSubmissionAbi>;
            submit_window_result(pass:ComMut<'_,IRenderPassAbi>, ops:GpuPassInfo,capture:ComOption<Rect>)->ComBox<IGpuSubmissionAbi>;
            create_image_result(size: Size, pixels: InitialGpuData<'_>) -> ComBox<ITextureCreationResultAbi>;
        }
}
impl<T: Observe> IRenderHost for Observed<T> {
    fn begin_pass(&mut self, surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ComResult<ComBox<IRenderPassAbi>, NcStatus> {
        self.observer.enter("begin_pass");
        ComResult::from_fn(|| {
            self.observer.before("begin_pass")?;
            let bounds = Rect {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            };
            self.observer.view(RenderViewRoot { local: bounds, target: bounds });
            self.inner.borrow_mut().device().into_result()?.begin_pass(surface, size).into_result()
        })
    }
    forward! {
        maintain_result() -> ComArc<IRenderOutcomeAbi>;
        create_surface(desc: RenderSurfaceDesc) -> ComArc<IRenderSurfaceAbi>;
        surface_size(surface: ComRef<'_, IRenderSurfaceAbi>) -> Size;
        resize(surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ();
        completed_image(surface: ComRef<'_, IRenderSurfaceAbi>) -> ComArc<ITextureAbi>;
        render_image_result(surface: ComRef<'_, IRenderSurfaceAbi>, pass: ComMut<'_, IRenderPassAbi>, clear: u32) -> ComArc<IRenderOutcomeAbi>;

        import_texture_result(image: ComRef<'_, ITextureAbi>) -> ComBox<ITextureImportResultAbi>;
        prepare_texture_result(texture: ComRef<'_, IGpuTextureAbi>) -> ComArc<IRenderOutcomeAbi>;
        set_view_root(pass: ComMut<'_, IRenderPassAbi>, root: RenderViewRoot) -> ();
    }
}
#[com_object(persist = false, interfaces(IGpuCapabilities))]
/// This recording probe exposes only the baseline device projections.
struct ObservedCapabilities {
    /// Preserve the actual device limits and results for delegated operations.
    inner: ComArc<IGpuCapabilitiesAbi>,
}
impl IGpuCapabilities for ObservedCapabilities {
    fn limits(&self) -> ComResult<GpuLimits, NcStatus> {
        self.inner.limits()
    }
    fn feature(&self, feature: GpuFeature) -> ComResult<GpuSupport, NcStatus> {
        if matches!(feature, GpuFeature::BufferCopy | GpuFeature::Fence) {
            return ComResult::Ok(GpuSupport::Unsupported);
        }
        self.inner.feature(feature)
    }
    fn topology(&self, topology: GpuPrimitiveTopology) -> ComResult<GpuSupport, NcStatus> {
        self.inner.topology(topology)
    }
    fn buffer_support(&self, desc: GpuBufferDesc) -> ComResult<GpuSupport, NcStatus> {
        self.inner.buffer_support(desc)
    }
    fn texture_support(&self, desc: GpuTextureDesc, samples: u32) -> ComResult<GpuSupport, NcStatus> {
        self.inner.texture_support(desc, samples)
    }
    fn format(&self, format: GpuTextureFormat, dimension: GpuTextureDimension, samples: u32) -> ComResult<GpuFormatSupport, NcStatus> {
        self.inner.format(format, dimension, samples)
    }
}
impl<T: Observe> IRenderEncoder for Observed<T> {
    fn capabilities(&self) -> ComResult<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
        ComResult::from_fn(|| ComArc::try_new(ObservedCapabilities { inner: self.caps.clone() }))
    }
    forward! {
            create_command_list_builder()->ComBox<IGpuCommandListBuilderAbi>;
            list_draw(builder: ComMut<'_, IGpuCommandListBuilderAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>, vertices: u32, instances: u32, first_vertex: u32)->();
            list_draw_geometry(builder: ComMut<'_, IGpuCommandListBuilderAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>, geometry: ComRef<'_, IGpuGeometryAbi>, range_index: u32, instances: u32)->();
            finish_command_list(builder: ComMut<'_, IGpuCommandListBuilderAbi>)->ComBox<IGpuCommandListAbi>;
            execute_list(pass: ComMut<'_, IRenderPassAbi>, list: ComRef<'_, IGpuCommandListAbi>)->();
            append_buffer(usage:GpuBufferUsage,data:NcCopyFromBufferOffset<'_,u8>)->ComBox<ITransientGpuBufferAbi>;
            set_geometry_stream(geometry:ComMut<'_,IGpuGeometryAbi>,slot:u32,buffer:ComRef<'_,IGpuBufferAbi>,stream:GpuVertexStreamInfo)->();
            create_immutable_buffer(desc: GpuBufferDesc, initial_data:ComRef<'_,IGpuDataSourceAbi>)->ComBox<IImmutableGpuBufferAbi>;
            create_writable_buffer(desc: GpuBufferDesc)->ComBox<IWritableGpuBufferAbi>;
            create_texture(desc:GpuTextureDesc, initial_data:ComOption<ComRef<'_,IGpuDataSourceAbi>>)->ComBox<IGpuTextureAbi>;
            upload_texture(texture: ComMut<'_,IGpuTextureAbi>,region:GpuTextureRegion,layout:GpuImageLayout,data:ComRef<'_,IGpuDataSourceAbi>)->();
            create_sampler(desc: GpuSamplerDesc) -> ComBox<IGpuSamplerAbi>;
            create_shader_result(stage: GpuShaderStage, code: ComRef<'_, IGpuDataSourceAbi>, entry: NcCopyFromBufferOffset<'_, u8>) -> ComBox<IShaderCreationResultAbi>;
            create_pipeline(surface: ComRef<'_, IRenderSurfaceAbi>, desc: ComRef<'_, IGpuPipelineSourceAbi>, vertex: ComRef<'_, IGpuShaderAbi>, fragment: ComRef<'_, IGpuShaderAbi>) -> ComBox<IGpuPipelineAbi>;





            view_info(view: ComMut<'_, IRenderPassAbi>) -> RenderViewInfo;
            push_view(view: ComMut<'_, IRenderPassAbi>, local: Rect) -> RenderViewInfo;
            push_clip(view: ComMut<'_, IRenderPassAbi>, local: Rect) -> ();
            pop(view: ComMut<'_, IRenderPassAbi>) -> ();
            reset(view: ComMut<'_, IRenderPassAbi>) -> ();
            begin_query(view: ComMut<'_, IRenderPassAbi>, kind: GpuQuery) -> PassOperationIndex;
            begin_transform_feedback(view: ComMut<'_, IRenderPassAbi>, primitive: GpuFeedbackPrimitive, capacities: NcCopyFromBufferOffset<'_, u64>) -> PassOperationIndex;
            pause_transform_feedback(view: ComMut<'_, IRenderPassAbi>) -> ();
            resume_transform_feedback(view: ComMut<'_, IRenderPassAbi>) -> ();
            end_transform_feedback(view: ComMut<'_, IRenderPassAbi>, operation: PassOperationIndex) -> ();
            end_query(view: ComMut<'_, IRenderPassAbi>, operation: PassOperationIndex) -> ();
            bind_pipeline(view: ComMut<'_, IRenderPassAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> ();
            create_geometry(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
                streams: [GpuVertexStreamInfo; 8],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u8(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
                streams: [GpuVertexStreamInfo; 8],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                editable:bool,
                indices: NcCopyFromBufferOffset<'_, u8>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u16(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
                streams: [GpuVertexStreamInfo; 8],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                editable:bool,
                indices: NcCopyFromBufferOffset<'_, u16>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u32(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
                streams: [GpuVertexStreamInfo; 8],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                editable:bool,
                indices: NcCopyFromBufferOffset<'_, u32>,
            ) -> ComBox<IGpuGeometryAbi>;
            geometry_info( geometry: ComRef<'_, IGpuGeometryAbi>) -> GpuGeometryInfo;
            geometry_stream( geometry: ComRef<'_, IGpuGeometryAbi>, slot: u32) -> GpuVertexStreamInfo;
            geometry_range( geometry: ComRef<'_, IGpuGeometryAbi>, ordinal: u32) -> GpuDrawRange;
            append_indices_u8(
                geometry: ComMut<'_, IGpuGeometryAbi>,
                indices: NcCopyFromBufferOffset<'_, u8>,
            ) -> ();
            append_indices_u16(
                geometry: ComMut<'_, IGpuGeometryAbi>,
                indices: NcCopyFromBufferOffset<'_, u16>,
            ) -> ();
            append_indices_u32(
                geometry: ComMut<'_, IGpuGeometryAbi>,
                indices: NcCopyFromBufferOffset<'_, u32>,
            ) -> ();
            bind_instance_buffer(
                view: ComMut<'_, IRenderPassAbi>,
                slot: u32,
                buffer: ComRef<'_, IGpuBufferAbi>,
                stream:GpuVertexStreamInfo,
            ) -> ();
            draw_geometry(
                view: ComMut<'_, IRenderPassAbi>,
                geometry: ComRef<'_, IGpuGeometryAbi>,
                range_index: u32,
                instances: u32,
            ) -> ();
    bind_pass_texture(view:ComMut<'_,IRenderPassAbi>, stage:GpuShaderStage, slot:u32, producer:PassIndex, point:GpuAttachmentPoint, attachment:ComRef<'_,IRenderAttachmentAbi>, selection:GpuTextureView, sampler:ComRef<'_,IGpuSamplerAbi>)->();
            bind_texture(view: ComMut<'_, IRenderPassAbi>, stage: GpuShaderStage, slot: u32, texture: ComRef<'_, IGpuTextureAbi>, selection:GpuTextureView, sampler: ComRef<'_, IGpuSamplerAbi>) -> ();
            bind_uniform_buffer(view: ComMut<'_, IRenderPassAbi>, stage: GpuShaderStage, slot: u32, buffer: ComRef<'_, IGpuBufferAbi>, range:GpuBufferRange) -> ();
            draw(view: ComMut<'_, IRenderPassAbi>, vertices: u32, instances: u32, first_vertex: u32) -> ();
            clear_color(view: ComMut<'_, IRenderPassAbi>, rgba: u32) -> ();
            clear_depth(view: ComMut<'_, IRenderPassAbi>, depth: f32) -> ();
            clear_stencil(view: ComMut<'_, IRenderPassAbi>, value: u32, mask: u32) -> ();


        }
}
