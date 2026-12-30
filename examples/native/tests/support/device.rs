//! Instrument only the exclusive owner, forwarding every real handle unchanged.
use neocogi_com_sdk::{com_object, ComOption, ComArc, ComBox, ComRef, ComMut, ComResult, NcStatus, NcCopyFromBufferOffset, NcOutputWriter};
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
    fn before(&mut self, _name: &'static str) -> Result<(), NcStatus> {
        Ok(())
    }
    /// Substitute a suspended extent without changing any native allocation.
    fn size(&mut self, actual: Size) -> Result<Size, NcStatus> {
        Ok(actual)
    }
    /// Inspect the exact recording bounds supplied by the application.
    fn view(&mut self, _root: RenderViewRoot) {}
    /// Simulate a retry before submitting.
    fn retry(&mut self) -> bool {
        false
    }
    /// Inspect the accepted frame while the native device is still alive.
    fn submitted(&mut self, _device: ComMut<'_, IRenderDeviceAbi>) {}
    /// Reject a particular buffer write to exercise failure propagation.
    fn upload(&mut self, _address: usize) -> Result<(), NcStatus> {
        Ok(())
    }
}

/// Keep a complete real window behind a test device that observes the
/// application's host and encoder calls. No window is split into two owners.
pub fn observe<T: Observe>(mut inner: ComBox<IPlatformWindowAbi>, observer: T) -> ComBox<IPlatformWindowAbi> {
    let device = inner.device().into_result().unwrap();
    let extent = device.extent().into_result().unwrap();
    let caps = device.capabilities().into_result().unwrap();
    let identity = device.driver_identity().into_result().unwrap();
    let budget = device.render_budget().into_result().unwrap();
    let device = ComBox::new(Observed {
        budget,
        inner,
        observer,
        extent,
        caps,
        identity,
    });
    ComBox::new(Window::<T> { device, script: std::marker::PhantomData })
}

#[com_object(persist=false,interfaces(IPlatformWindow),ownership=exclusive)]
/// Test-only projection of the instrumented device. Unused siblings report
/// the actual unsupported-interface error of this limited fixture.
struct Window<T: Observe> {
    /// Always constructed from Observed<T> by observe above.
    device: ComBox<IRenderDeviceAbi>,
    /// Fix the exact type for shared input dispatch.
    script: std::marker::PhantomData<T>,
}
impl<T: Observe> Window<T> {
    /// A shared window call cannot overlap a mutable device projection.
    fn state(&self) -> &Observed<T> {
        use neocogi_com_sdk::ComObject;
        let ptr = std::ptr::NonNull::new(self.device.as_raw().object).unwrap();
        // SAFETY: observe is the sole constructor. The private box contains
        // exactly Observed<T> and remains shared for the lifetime of this borrow.
        unsafe { Observed::<T>::borrow_abi_ref(ptr) }.unwrap()
    }
}
impl<T: Observe> IPlatformWindow for Window<T> {
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        let state = self.state();
        state.observer.poll(&state.inner, destination)
    }
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        self.state().inner.clipboard()
    }
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.state().inner.size()
    }
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        self.state().inner.text_input(area)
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
/// Forward calls through the original window's short device borrows.
struct Observed<T: Observe> {
    /// The original window owns the native device throughout observation.
    inner: ComBox<IPlatformWindowAbi>,
    /// Read-only metadata projected at construction for shared methods.
    extent: ComArc<IRenderExtentAbi>,
    /// The device budget is immutable for the lifetime of this window.
    budget: RenderBudget,
    /// Device capabilities remain immutable.
    caps: ComArc<IGpuCapabilitiesAbi>,
    /// Stable identity returned by the original device.
    identity: ComArc<IRenderDriverIdentityAbi>,
    /// Test script independent of native state.
    observer: T,
}

/// Forward calls whose only observation is the method name.
macro_rules! forward {
    ($($method:ident ( $($arg:ident : $ty:ty),* $(,)? ) -> $ret:ty;)*) => {
        $(fn $method(&mut self, $($arg:$ty),*) -> ComResult<$ret, NcStatus> {
            self.observer.enter(stringify!($method));
            if let Err(error) = self.observer.before(stringify!($method)) {
                return ComResult::Err(error);
            }
            ComResult::from_fn(||self.inner.device().into_result()?.$method($($arg),*).into_result())
        })*
    }
}
impl<T: Observe> IRenderDevice for Observed<T> {
    fn extent(&self) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        self.observer.enter("extent");
        ComResult::Ok(self.extent.clone())
    }
    fn synchronize_size(&mut self) -> ComResult<Size, NcStatus> {
        self.observer.enter("synchronize_size");
        ComResult::from_fn(|| self.observer.size(self.inner.device().into_result()?.synchronize_size().into_result()?))
    }
    fn render_window_result(&mut self, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        self.observer.enter("render_window_result");
        if let Err(error) = self.observer.before("render_window_result") {
            return ComResult::Err(error);
        }
        ComResult::from_fn(|| {
            if self.observer.retry() {
                return Ok(operation_result(Err(RENDER_E_WINDOW_RETRY.into())));
            }
            let report = self.inner.device().into_result()?.render_window_result(info, stream).into_result()?;
            if NcStatus::from_code(report.status().into_result()?).is_ok() {
                self.observer.submitted(self.inner.device().into_result()?);
            }
            Ok(report)
        })
    }
    forward! {
            blit_window_result(src:ComRef<'_,IRenderSurfaceAbi>,blit:GpuBlit)->ComBox<IGpuSubmissionAbi>;
    create_batch()->ComBox<IRenderBatchAbi>;
    add_pass(batch:ComMut<'_,IRenderBatchAbi>, target:ComRef<'_,IRenderSurfaceAbi>, pass:GpuPassInfo, stream:ComRef<'_,IRenderStreamAbi>)->u32;
    add_blit(batch:ComMut<'_,IRenderBatchAbi>, src:ComRef<'_,IRenderSurfaceAbi>, dst:ComRef<'_,IRenderSurfaceAbi>, blit:GpuBlit)->u32;
    add_window_pass(batch:ComMut<'_,IRenderBatchAbi>, pass:GpuPassInfo, stream:ComRef<'_,IRenderStreamAbi>, capture:ComOption<Rect>)->u32;
    submit_batch_result(batch:ComMut<'_,IRenderBatchAbi>)->ComBox<IGpuSubmissionAbi>;
            submit_window_result(pass:GpuPassInfo,stream:ComRef<'_,IRenderStreamAbi>,capture:ComOption<Rect>)->ComBox<IGpuSubmissionAbi>;
            create_image_result(size: Size, pixels: InitialGpuData<'_>) -> ComBox<ITextureCreationResultAbi>;
        }
}
impl<T: Observe> IRenderDriverBound for Observed<T> {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        self.observer.enter("driver_identity");
        ComResult::Ok(self.identity.clone())
    }
}
impl<T: Observe> IRenderHost for Observed<T> {
    fn render_budget(&self) -> ComResult<RenderBudget, NcStatus> {
        ComResult::Ok(self.budget)
    }
    forward! {
        maintain_result() -> ComArc<IRenderOutcomeAbi>;
        create_surface(desc: RenderSurfaceDesc) -> ComArc<IRenderSurfaceAbi>;
        surface_size(surface: ComRef<'_, IRenderSurfaceAbi>) -> Size;
        resize(surface: ComRef<'_, IRenderSurfaceAbi>, size: Size) -> ();
        completed_image(surface: ComRef<'_, IRenderSurfaceAbi>) -> ComArc<ITextureAbi>;
        render_image_result(surface: ComRef<'_, IRenderSurfaceAbi>, info: RenderInfo, stream: ComRef<'_, IRenderStreamAbi>) -> ComArc<IRenderOutcomeAbi>;

        import_texture_result(image: ComRef<'_, ITextureAbi>) -> ComBox<ITextureImportResultAbi>;
        prepare_texture_result(texture: ComRef<'_, IGpuTextureAbi>) -> ComArc<IRenderOutcomeAbi>;
        begin_frame() -> ComBox<IRenderRecordingFrameAbi>;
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
    fn upload_path(&self) -> ComResult<GpuUploadPath, NcStatus> {
        self.inner.upload_path()
    }
    fn feature(&self, feature: GpuFeature) -> ComResult<GpuSupport, NcStatus> {
        if matches!(feature, GpuFeature::BufferCopy | GpuFeature::Fence) {
            return ComResult::Ok(GpuSupport::Unsupported);
        }
        self.inner.feature(feature)
    }
    fn vertex_format(&self, format: GpuVertexFormat, components: u8, conversion: GpuVertexConversion) -> ComResult<GpuSupport, NcStatus> {
        self.inner.vertex_format(format, components, conversion)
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
    fn read_page(&mut self, page: ComRef<'_, IGpuBufferPageAbi>, range: GpuBufferRange, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        self.observer.enter("read_page");
        ComResult::from_fn(|| self.inner.device().into_result()?.read_page(page, range, output.forward()?).into_result())
    }
    fn acquire_upload_page(&mut self, buffer: ComMut<'_, IGpuBufferAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
        self.observer.enter("acquire_upload_page");
        if let Err(error) = self.observer.before("acquire_upload_page") {
            return ComResult::Err(error);
        }
        if let Err(error) = self.observer.upload(buffer.as_raw().object as usize) {
            return ComResult::Err(error);
        }
        ComResult::from_fn(|| self.inner.device().into_result()?.acquire_upload_page(buffer).into_result())
    }
    fn begin_view(
        &mut self,
        frame: ComMut<'_, IRenderRecordingFrameAbi>,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        root: RenderViewRoot,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        self.observer.enter("begin_view");
        if let Err(error) = self.observer.before("begin_view") {
            return ComResult::Err(error);
        }
        self.observer.view(root);
        ComResult::from_fn(|| self.inner.device().into_result()?.begin_view(frame, surface, root).into_result())
    }
    forward! {
            current_buffer_page(buffer:ComRef<'_,IGpuBufferAbi>)->ComBox<IGpuBufferPageAbi>;
            check_buffer_page(buffer:ComRef<'_,IGpuBufferAbi>,page:ComRef<'_,IGpuBufferPageAbi>)->();
            page_info(page:ComRef<'_,IGpuBufferPageAbi>)->GpuPageInfo;
            append_buffer(page:ComMut<'_,IGpuBufferPageAbi>,data:NcCopyFromBufferOffset<'_,u8>)->GpuBufferRange;
            seal_upload_page(page:ComMut<'_,IGpuBufferPageAbi>)->();
            set_geometry_stream(geometry:ComMut<'_,IGpuGeometryAbi>,slot:u32,page:ComRef<'_,IGpuBufferPageAbi>,stream:GpuVertexStreamInfo)->();
            create_buffer(desc: GpuBufferDesc, initial_data:ComOption<ComRef<'_,IGpuDataSourceAbi>>)->ComBox<IGpuBufferAbi>;
            create_texture(desc:GpuTextureDesc, initial_data:ComOption<ComRef<'_,IGpuDataSourceAbi>>)->ComBox<IGpuTextureAbi>;
            texture_info(texture: ComRef<'_,IGpuTextureAbi>)->GpuTextureDesc;
            upload_texture(texture: ComMut<'_,IGpuTextureAbi>,region:GpuTextureRegion,layout:GpuImageLayout,data:ComRef<'_,IGpuDataSourceAbi>)->();
            create_sampler(desc: GpuSamplerDesc) -> ComBox<IGpuSamplerAbi>;
            create_shader_result(stage: GpuShaderStage, code: ComRef<'_, IGpuDataSourceAbi>, entry: NcCopyFromBufferOffset<'_, u8>) -> ComBox<IShaderCreationResultAbi>;
            create_pipeline(surface: ComRef<'_, IRenderSurfaceAbi>, desc: ComRef<'_, IGpuPipelineSourceAbi>, vertex: ComRef<'_, IGpuShaderAbi>, fragment: ComRef<'_, IGpuShaderAbi>) -> ComBox<IGpuPipelineAbi>;
            buffer_info(buffer: ComRef<'_, IGpuBufferAbi>) -> GpuBufferDesc;
            view_state(frame: ComMut<'_, IRenderRecordingFrameAbi>) -> RenderViewState;
            take_block(frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComBox<IRenderViewBlockAbi>;
            expire_view(frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ();
            end_frame(frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ();
            abort_frame(frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ();
            view_info(view: ComMut<'_, IRenderViewAbi>) -> RenderViewInfo;
            push_view(view: ComMut<'_, IRenderViewAbi>, local: Rect) -> RenderViewInfo;
            push_clip(view: ComMut<'_, IRenderViewAbi>, local: Rect) -> ();
            pop(view: ComMut<'_, IRenderViewAbi>) -> ();
            reset(view: ComMut<'_, IRenderViewAbi>) -> ();
            begin_query(view: ComMut<'_, IRenderViewAbi>, kind: GpuQuery) -> u32;
            begin_transform_feedback(view: ComMut<'_, IRenderViewAbi>, primitive: GpuFeedbackPrimitive, capacities: NcCopyFromBufferOffset<'_, u64>) -> u32;
            pause_transform_feedback(view: ComMut<'_, IRenderViewAbi>) -> ();
            resume_transform_feedback(view: ComMut<'_, IRenderViewAbi>) -> ();
            end_transform_feedback(view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ();
            end_query(view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ();
            bind_pipeline(view: ComMut<'_, IRenderViewAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> ();
            create_geometry(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                streams: [GpuVertexStreamInfo; 16],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u8(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                streams: [GpuVertexStreamInfo; 16],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                sets_per_page:u32,
                indices: NcCopyFromBufferOffset<'_, u8>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u16(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                streams: [GpuVertexStreamInfo; 16],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                sets_per_page:u32,
                indices: NcCopyFromBufferOffset<'_, u16>,
            ) -> ComBox<IGpuGeometryAbi>;
            create_indexed_geometry_u32(
                primitive: GpuPrimitiveState,
                slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
                streams: [GpuVertexStreamInfo; 16],
                ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
                sets_per_page:u32,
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
                view: ComMut<'_, IRenderViewAbi>,
                slot: u32,
                buffer: ComRef<'_, IGpuBufferPageAbi>,
                stream:GpuVertexStreamInfo,
            ) -> ();
            draw_geometry(
                view: ComMut<'_, IRenderViewAbi>,
                geometry: ComRef<'_, IGpuGeometryAbi>,
                range_index: u32,
                instances: u32,
            ) -> ();
    bind_pass_texture(view:ComMut<'_,IRenderViewAbi>, stage:GpuShaderStage, slot:u32, producer:u32, point:GpuAttachmentPoint, attachment:ComRef<'_,IRenderAttachmentAbi>, selection:GpuTextureView, sampler:ComRef<'_,IGpuSamplerAbi>)->();
            bind_texture(view: ComMut<'_, IRenderViewAbi>, stage: GpuShaderStage, slot: u32, texture: ComRef<'_, IGpuTextureAbi>, selection:GpuTextureView, sampler: ComRef<'_, IGpuSamplerAbi>) -> ();
            bind_uniform_buffer(view: ComMut<'_, IRenderViewAbi>, stage: GpuShaderStage, slot: u32, buffer: ComRef<'_, IGpuBufferPageAbi>, range:GpuBufferRange) -> ();
            draw(view: ComMut<'_, IRenderViewAbi>, vertices: u32, instances: u32, first_vertex: u32) -> ();
            clear_color(view: ComMut<'_, IRenderViewAbi>, rgba: u32) -> ();
            clear_depth(view: ComMut<'_, IRenderViewAbi>, depth: f32) -> ();
            clear_stencil(view: ComMut<'_, IRenderViewAbi>, value: u32, mask: u32) -> ();
            end_view(view: ComMut<'_, IRenderViewAbi>) -> ();
            cancel_view(view: ComMut<'_, IRenderViewAbi>) -> ();
        }
}
