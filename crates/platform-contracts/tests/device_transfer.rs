//! Exercise real generated transfers and inheritance without a display or driver.
use neocogi_com_sdk::*;
use neocogi_platform_contracts::render::{abi::*, platform::*};
use std::rc::Rc;

#[com_object(persist = false, interfaces(IRenderDriverIdentity))]
/// Local identity for this mock only. The production device issues its own.
struct TestIdentity;
impl IRenderDriverIdentity for TestIdentity {}

#[com_object(persist = false, interfaces(IRenderDevice), ownership = exclusive)]
/// Only identity and size synchronization are needed to exercise the owner.
struct Device {
    /// The sentinel for the lifetime of the exclusive device.
    _alive: Rc<()>,
    /// Identical for all three borrowed interfaces.
    identity: ComArc<IRenderDriverIdentityAbi>,
}
#[com_object(persist = false, interfaces(IPlatformWindow),ownership=exclusive)]
/// Separate COM identity for the only execution owner.
struct Window {
    /// The only private execution object.
    device: ComBox<IRenderDeviceAbi>,
    /// The sentinel for the lifetime of the input endpoint.
    _alive: Rc<()>,
}
impl IRenderDevice for Device {
    fn create_batch(&mut self) -> ComResult<ComBox<IRenderBatchAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn add_pass(
        &mut self,
        _batch: ComMut<'_, IRenderBatchAbi>,
        _target: ComRef<'_, IRenderSurfaceAbi>,
        _pass: GpuPassInfo,
        _stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<u32, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn add_blit(
        &mut self,
        _batch: ComMut<'_, IRenderBatchAbi>,
        _src: ComRef<'_, IRenderSurfaceAbi>,
        _dst: ComRef<'_, IRenderSurfaceAbi>,
        _blit: GpuBlit,
    ) -> ComResult<u32, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn add_window_pass(
        &mut self,
        _batch: ComMut<'_, IRenderBatchAbi>,
        _pass: GpuPassInfo,
        _stream: ComRef<'_, IRenderStreamAbi>,
        _capture: ComOption<Rect>,
    ) -> ComResult<u32, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn submit_batch_result(&mut self, _batch: ComMut<'_, IRenderBatchAbi>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn extent(&self) -> ComResult<ComArc<IRenderExtentAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn synchronize_size(&mut self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(Size { width: 12, height: 8 })
    }
    fn blit_window_result(&mut self, _src: ComRef<'_, IRenderSurfaceAbi>, _blit: GpuBlit) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn submit_window_result(
        &mut self,
        _pass: GpuPassInfo,
        _stream: ComRef<'_, IRenderStreamAbi>,
        _capture: ComOption<Rect>,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn render_window_result(&mut self, _info: RenderInfo, _stream: ComRef<'_, IRenderStreamAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_image_result(&mut self, _size: Size, _pixels: InitialGpuData<'_>) -> ComResult<ComBox<ITextureCreationResultAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}
impl IRenderHost for Device {
    fn maintain_result(&mut self) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_surface(&mut self, _desc: RenderSurfaceDesc) -> ComResult<ComArc<IRenderSurfaceAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn surface_size(&mut self, _surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<Size, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn resize(&mut self, _surface: ComRef<'_, IRenderSurfaceAbi>, _size: Size) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn completed_image(&mut self, _surface: ComRef<'_, IRenderSurfaceAbi>) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn render_image_result(
        &mut self,
        _surface: ComRef<'_, IRenderSurfaceAbi>,
        _info: RenderInfo,
        _stream: ComRef<'_, IRenderStreamAbi>,
    ) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn render_budget(&self) -> ComResult<RenderBudget, NcStatus> {
        ComResult::Ok(RenderBudget::default())
    }
    fn import_texture_result(&mut self, _image: ComRef<'_, ITextureAbi>) -> ComResult<ComBox<ITextureImportResultAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn prepare_texture_result(&mut self, _texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<ComArc<IRenderOutcomeAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn begin_frame(&mut self) -> ComResult<ComBox<IRenderRecordingFrameAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}
impl IRenderEncoder for Device {
    fn capabilities(&self) -> ComResult<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn create_buffer(&mut self, _desc: GpuBufferDesc, _initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_texture(
        &mut self,
        _desc: GpuTextureDesc,
        _initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> ComResult<ComBox<IGpuTextureAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn texture_info(&mut self, _texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn upload_texture(
        &mut self,
        _texture: ComMut<'_, IGpuTextureAbi>,
        _region: GpuTextureRegion,
        _layout: GpuImageLayout,
        _data: ComRef<'_, IGpuDataSourceAbi>,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_sampler(&mut self, _desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_shader_result(
        &mut self,
        _stage: GpuShaderStage,
        _code: ComRef<'_, IGpuDataSourceAbi>,
        _entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_pipeline(
        &mut self,
        _surface: ComRef<'_, IRenderSurfaceAbi>,
        _desc: ComRef<'_, IGpuPipelineSourceAbi>,
        _vertex: ComRef<'_, IGpuShaderAbi>,
        _fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn buffer_info(&mut self, _buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<GpuBufferDesc, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn acquire_upload_page(&mut self, _buffer: ComMut<'_, IGpuBufferAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn current_buffer_page(&mut self, _buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn check_buffer_page(&mut self, _buffer: ComRef<'_, IGpuBufferAbi>, _page: ComRef<'_, IGpuBufferPageAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn page_info(&mut self, _page: ComRef<'_, IGpuBufferPageAbi>) -> ComResult<GpuPageInfo, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn append_buffer(&mut self, _page: ComMut<'_, IGpuBufferPageAbi>, _data: NcCopyFromBufferOffset<'_, u8>) -> ComResult<GpuBufferRange, NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn seal_upload_page(&mut self, _page: ComMut<'_, IGpuBufferPageAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn read_page(&mut self, _page: ComRef<'_, IGpuBufferPageAbi>, _range: GpuBufferRange, _output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn set_geometry_stream(
        &mut self,
        _geometry: ComMut<'_, IGpuGeometryAbi>,
        _slot: u32,
        _page: ComRef<'_, IGpuBufferPageAbi>,
        _stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(RENDER_E_UNSUPPORTED)
    }
    fn begin_view(
        &mut self,
        _frame: ComMut<'_, IRenderRecordingFrameAbi>,
        _surface: ComRef<'_, IRenderSurfaceAbi>,
        _root: RenderViewRoot,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn view_state(&mut self, _frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<RenderViewState, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn take_block(&mut self, _frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<ComBox<IRenderViewBlockAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn expire_view(&mut self, _frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn end_frame(&mut self, _frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn abort_frame(&mut self, _frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn view_info(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<RenderViewInfo, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn push_view(&mut self, _view: ComMut<'_, IRenderViewAbi>, _local: Rect) -> ComResult<RenderViewInfo, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn push_clip(&mut self, _view: ComMut<'_, IRenderViewAbi>, _local: Rect) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn pop(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn begin_query(&mut self, _view: ComMut<'_, IRenderViewAbi>, _kind: GpuQuery) -> ComResult<u32, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn begin_transform_feedback(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _primitive: GpuFeedbackPrimitive,
        _capacities: NcCopyFromBufferOffset<'_, u64>,
    ) -> ComResult<u32, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn pause_transform_feedback(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn resume_transform_feedback(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn end_transform_feedback(&mut self, _view: ComMut<'_, IRenderViewAbi>, _operation: u32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn end_query(&mut self, _view: ComMut<'_, IRenderViewAbi>, _operation: u32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn reset(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn bind_pipeline(&mut self, _view: ComMut<'_, IRenderViewAbi>, _pipeline: ComRef<'_, IGpuPipelineAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_geometry(
        &mut self,
        _primitive: GpuPrimitiveState,
        _slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _streams: [GpuVertexStreamInfo; 16],
        _ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_indexed_geometry_u8(
        &mut self,
        _primitive: GpuPrimitiveState,
        _slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _streams: [GpuVertexStreamInfo; 16],
        _ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        _sets_per_page: u32,
        _indices: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_indexed_geometry_u16(
        &mut self,
        _primitive: GpuPrimitiveState,
        _slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _streams: [GpuVertexStreamInfo; 16],
        _ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        _sets_per_page: u32,
        _indices: NcCopyFromBufferOffset<'_, u16>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn create_indexed_geometry_u32(
        &mut self,
        _primitive: GpuPrimitiveState,
        _slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot8: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot9: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot10: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot11: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot12: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot13: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot14: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _slot15: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        _streams: [GpuVertexStreamInfo; 16],
        _ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        _sets_per_page: u32,
        _indices: NcCopyFromBufferOffset<'_, u32>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn geometry_info(&mut self, _geometry: ComRef<'_, IGpuGeometryAbi>) -> ComResult<GpuGeometryInfo, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn geometry_stream(&mut self, _geometry: ComRef<'_, IGpuGeometryAbi>, _slot: u32) -> ComResult<GpuVertexStreamInfo, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn geometry_range(&mut self, _geometry: ComRef<'_, IGpuGeometryAbi>, _ordinal: u32) -> ComResult<GpuDrawRange, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn append_indices_u8(&mut self, _geometry: ComMut<'_, IGpuGeometryAbi>, _indices: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn append_indices_u16(&mut self, _geometry: ComMut<'_, IGpuGeometryAbi>, _indices: NcCopyFromBufferOffset<'_, u16>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn append_indices_u32(&mut self, _geometry: ComMut<'_, IGpuGeometryAbi>, _indices: NcCopyFromBufferOffset<'_, u32>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn bind_instance_buffer(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _slot: u32,
        _buffer: ComRef<'_, IGpuBufferPageAbi>,
        _stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn draw_geometry(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _geometry: ComRef<'_, IGpuGeometryAbi>,
        _range_index: u32,
        _instances: u32,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn bind_pass_texture(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _stage: GpuShaderStage,
        _slot: u32,
        _producer: u32,
        _point: GpuAttachmentPoint,
        _attachment: ComRef<'_, IRenderAttachmentAbi>,
        _selection: GpuTextureView,
        _sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn bind_texture(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _stage: GpuShaderStage,
        _slot: u32,
        _texture: ComRef<'_, IGpuTextureAbi>,
        _selection: GpuTextureView,
        _sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn bind_uniform_buffer(
        &mut self,
        _view: ComMut<'_, IRenderViewAbi>,
        _stage: GpuShaderStage,
        _slot: u32,
        _buffer: ComRef<'_, IGpuBufferPageAbi>,
        _range: GpuBufferRange,
    ) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn draw(&mut self, _view: ComMut<'_, IRenderViewAbi>, _vertices: u32, _instances: u32, _first_vertex: u32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn clear_color(&mut self, _view: ComMut<'_, IRenderViewAbi>, _rgba: u32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn clear_depth(&mut self, _view: ComMut<'_, IRenderViewAbi>, _depth: f32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn clear_stencil(&mut self, _view: ComMut<'_, IRenderViewAbi>, _value: u32, _mask: u32) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn end_view(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn cancel_view(&mut self, _view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}
impl IRenderDriverBound for Device {
    fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IPlatformWindow for Window {
    /// Borrow the private device interface for this window alone.
    fn device(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, NcStatus> {
        ComResult::Ok(self.device.as_com_mut())
    }
    /// Borrow the private host interface for this window alone.
    fn host(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderHostAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private encoder interface for this window alone.
    fn encoder(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderEncoderAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private targets interface for this window alone.
    fn targets(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTargetsAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private transfer interface for this window alone.
    fn transfer(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTransferAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    /// Borrow the private completion interface for this window alone.
    fn completion(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderCompletionAbi>, NcStatus> {
        self.device.query_mut().into()
    }
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn poll(&self, _destination: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    fn text_input(&self, _area: TextInputArea) -> ComResult<(), NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
}

/// Give each owner a separate destruction witness.
fn device_owner(device: &Rc<()>) -> ComBox<IRenderDeviceAbi> {
    ComBox::new(Device {
        _alive: device.clone(),
        identity: ComArc::new(TestIdentity),
    })
}
fn owner(window: &Rc<()>, device: &Rc<()>) -> ComBox<IPlatformWindowAbi> {
    ComBox::new(Window {
        _alive: window.clone(),
        device: device_owner(device),
    })
}

#[test]
fn one_transfer_and_exclusive_reborrows() {
    let w = Rc::new(());
    let d = Rc::new(());
    let mut report = try_window_creation_result(Ok(owner(&w, &d))).unwrap();
    check_outcome(&report, "pending window").unwrap();
    let mut window = report.take_window().into_result().unwrap();
    assert_eq!(report.take_window().into_result().err(), Some(RENDER_E_STATE));
    assert_eq!(report.status().into_result().err(), Some(RENDER_E_STATE));
    assert_eq!(report.message().into_result().err(), Some(RENDER_E_STATE));
    drop(report);
    assert!(window.query_mut::<IRenderDeviceAbi>().is_err());
    assert!(window.query_mut::<IRenderEncoderAbi>().is_err());
    assert!(window.query_mut::<IRenderHostAbi>().is_err());
    let device = window.device().into_result().unwrap();
    let address = device.as_raw().object;
    let identity = device.driver_identity().into_result().unwrap();
    assert_ne!(window.as_raw().object, address);
    let host = window.host().into_result().unwrap();
    assert_eq!(host.as_raw().object, address);
    assert_eq!(host.driver_identity().into_result().unwrap().as_raw().object, identity.as_raw().object);
    let encoder = window.encoder().into_result().unwrap();
    assert_eq!(encoder.as_raw().object, address);
    assert_eq!(encoder.driver_identity().into_result().unwrap().as_raw().object, identity.as_raw().object);
    // This partial fixture omits these three siblings. Each projection
    // must return the original query error without consuming the owner.
    assert_eq!(window.targets().into_result().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(window.transfer().into_result().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(window.completion().into_result().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(window.device().into_result().unwrap().synchronize_size().into_result().unwrap().width, 12);
    assert_eq!((Rc::strong_count(&w), Rc::strong_count(&d)), (2, 2));
    drop(window);
    assert_eq!((Rc::strong_count(&w), Rc::strong_count(&d)), (1, 1));
}

#[test]
fn abandonment_and_failed_extraction_preserve_ownership() {
    let w = Rc::new(());
    let d = Rc::new(());
    let report = window_creation_result(Ok(owner(&w, &d)));
    assert_eq!((Rc::strong_count(&w), Rc::strong_count(&d)), (2, 2));
    drop(report);
    assert_eq!((Rc::strong_count(&w), Rc::strong_count(&d)), (1, 1));
    let device = device_owner(&d);
    let mut only = render_device_result(Ok(device)).unwrap();
    let device = only.take_device().into_result().unwrap();
    assert_eq!(only.take_device().into_result().err(), Some(RENDER_E_STATE));
    drop(render_device_result(Ok(device)).unwrap());
    assert_eq!(Rc::strong_count(&d), 1);
    let mut rejected = window_creation_result(Err(RenderError::new(RENDER_E_BACKEND, "no drawable")));
    let mut failed = render_device_result(Err(RenderError::new(RENDER_E_BACKEND, "no device"))).unwrap();
    for _ in 0..2 {
        assert_eq!(rejected.take_window().into_result().err(), Some(RENDER_E_BACKEND));
        assert_eq!(check_outcome(&rejected, "open").unwrap_err().message, "no drawable");
        assert_eq!(failed.take_device().into_result().err(), Some(RENDER_E_BACKEND));
        assert_eq!(check_outcome(&failed, "open").unwrap_err().message, "no device");
    }
}

#[path = "device_transfer/runner.rs"]
mod runner;
