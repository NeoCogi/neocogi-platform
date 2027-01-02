//! Real COM linking across immutable recorded blocks and delayed submissions.
use super::*;
use neocogi_com_sdk::{ComBytesExt, NcString, NC_OK};
use crate::gpu::source::{Bytes, PipelineDesc};

/// Disturb a specific specialization boundary without changing compilation.
#[derive(Clone, Copy)]
pub(super) enum Action {
    /// Return the actual selected standalone bytes for both stages.
    Identical,
    /// Reject just the first fragment link and emit distinct code on retry.
    Retry,
    /// Complete the operation with a rejected report.
    Reject,
    /// Return a successful report whose payload is invalid UTF-8.
    Malformed,
    /// Release the first surface while linking a later block.
    ReleaseSurface,
}

/// Short-lived response testing payload import and operation diagnostics.
#[com_object(persist = false, interfaces(IShaderVariant))]
struct Variant {
    /// The result must be checked before accessing code.
    status: NcStatus,
    /// Caller-owned UTF-8 or deliberately malformed data.
    code: ComArc<INcBytesAbi>,
}
impl IRenderOutcome for Variant {
    fn status(&self) -> ComResult<i32, NcStatus> {
        ComResult::Ok(self.status.code())
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::Ok(NcString::from_utf8_str("variant rejected"))
    }
}
impl IShaderVariant for Variant {
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        if self.status.is_err() {
            return ComResult::Err(RENDER_E_BUSY);
        }
        ComResult::Ok(self.code.clone())
    }
}

/// Forward through the real V3 writer first. A trailing newline makes a
/// distinct, still valid WGSL variant.
pub(super) fn respond(
    report: &ReportProxy,
    action: Action,
    request: ShaderVariantRequest,
    assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
    captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
    max_code_bytes: u64,
) -> Result<ComArc<IShaderVariantAbi>, NcStatus> {
    let calls = report.probe.links.get() + 1;
    report.probe.links.set(calls);
    let variant = report.inner.specialize_result(request, assignments, captures, max_code_bytes).into_result()?;
    match action {
        Action::Identical => return Ok(variant),
        Action::ReleaseSurface => {
            drop(report.probe.released_surface.borrow_mut().take());
            return Ok(variant);
        }
        Action::Retry if calls == 2 => return Err(RENDER_E_BUSY),
        _ => {}
    }
    let status = if matches!(action, Action::Reject) { NC_E_INVALID_ARG } else { NC_OK };
    let mut bytes = variant.code().into_result()?.to_vec()?;
    bytes.push(if matches!(action, Action::Malformed) { 0xff } else { b'\n' });
    ComArc::try_new(Variant { status, code: NcBytes::from_vec(bytes) })
}

/// The stream and test share the one optional handle until its callback.
type ReleaseOnView = Rc<Cell<Option<ComBox<IGpuBufferAbi>>>>;

/// A replayable stream with stable block identities.
#[com_object(persist = false, interfaces(IRenderStream))]
struct Stream {
    /// Optional handle released from the shared view callback. The test
    /// keeps the same owner across replays while injecting a single drop.
    release: Option<ReleaseOnView>,
    /// Real view contributions from the device being tested.
    blocks: Vec<ComBox<IRenderViewBlockAbi>>,
}
impl IRenderStream for Stream {
    fn view(&self, _: u64, index: u32) -> ComResult<ComRef<'_, IRenderViewBlockAbi>, NcStatus> {
        if let Some(handle) = &self.release {
            drop(handle.take());
        }
        self.blocks.get(index as usize).map(ComBox::as_com_ref).ok_or(NC_E_INVALID_ARG).into()
    }
}

/// Record one draw with exactly one smooth varying.
fn block(device: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>) -> ComBox<IRenderViewBlockAbi> {
    crate::gpu::testing::sampled::block(
        device,
        resources,
        Rect { x: 0, y: 0, width: 4, height: 4 },
        Size { width: 1, height: 1 },
        &[128; 4],
    )
}

/// The CPU driver always returns BACKEND when reached. Earlier statuses
/// therefore identify failures in preparation before native work.
fn submit(device: &mut Fixture, stream: &ComArc<IRenderStreamAbi>, count: u32) -> NcStatus {
    let info = RenderInfo {
        size: Size { width: 64, height: 64 },
        clear: 0,
        invocation: 1,
        block_count: count,
    };
    let drawable = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result().unwrap();
    let outcome = device.render_window_result(drawable.as_com_ref(), info, RenderBlocks::Stream(stream.as_com_ref())).into_result().unwrap();
    NcStatus::from_code(outcome.status().into_result().unwrap())
}

/// A simple varying forces both writers through the real creation ABI.
fn pipeline(device: &mut Fixture, target: &ComArc<IRenderSurfaceAbi>) -> Result<ComBox<IGpuPipelineAbi>, NcStatus> {
    let source = Bytes::source(br#"(module
      (struct V (p vec4 (builtin position)) (color vec4 (location 0)))
      (vertex vs () (returns V) (return (V (vec4 0.0 0.0 0.0 1.0) (vec4 1.0 0.0 0.0 1.0))))
      (fragment fs ((v V)) (returns vec4 (location 0)) (return (. v color))))"#.to_vec());
    let vs = device.create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs")).unwrap();
    let fs = device.create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs")).unwrap();
    let desc = PipelineDesc::default().source().unwrap();
    device.create_pipeline(target.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref()).into_result()
}

/// A failed second stage publishes no pipeline. Retry creation and verify
/// the linked replacements before recording. Replay never calls the writer.
#[test]
fn link_failure_rolls_back_both_stages_and_success_reuses_them() {
    let (mut device, resources, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::Retry));
    assert_eq!(pipeline(&mut device, &resources).err(), Some(RENDER_E_BUSY));
    assert_eq!(probe.links.get(), 2);
    let owner = pipeline(&mut device, &resources).unwrap();
    assert_eq!(probe.links.get(), 4);
    let linked = device.pipeline_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(linked.vertex_code().byte_len(), linked.vertex.artifact.code.byte_len() + 1);
    assert_eq!(linked.fragment_code().byte_len(), linked.fragment.artifact.code.byte_len() + 1);

    let mut frame = device.begin_frame().into_result().unwrap();
    let rect = Rect { x: 0, y: 0, width: 4, height: 4 };
    let mut view = device.begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: rect, target: rect }).into_result().unwrap();
    device.bind_pipeline(view.as_com_mut(), owner.as_com_ref()).into_result().unwrap();
    device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop((linked, owner));
    let stream = ComArc::<IRenderStreamAbi>::new(Stream { release: None, blocks: vec![block] });
    for _ in 0..2 {
        assert_eq!(submit(&mut device, &stream, 1), RENDER_E_BACKEND);
        assert_eq!(probe.links.get(), 4);
    }
}

/// Rejected and malformed code fail at creation. A byte-identical link
/// shares both original programs without asking the writer again.
#[test]
fn invalid_linked_exports_never_reach_native_preparation() {
    for action in [Action::Reject, Action::Malformed] {
        let (mut device, resources, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(action));
        assert_eq!(pipeline(&mut device, &resources).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(probe.links.get(), 1);
    }
    let (mut device, resources, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::Identical));
    let owner = pipeline(&mut device, &resources).unwrap();
    let linked = device.pipeline_snapshot(owner.as_com_ref()).unwrap();
    assert!(std::ptr::eq(linked.vertex_code(), &linked.vertex.artifact.code));
    assert!(std::ptr::eq(linked.fragment_code(), &linked.fragment.artifact.code));
    assert_eq!(probe.links.get(), 2);
}

/// The first block is already sealed when a later writer drops its last surface reference.
#[test]
fn last_writer_cannot_invalidate_a_sealed_block() {
    let (mut device, first, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::ReleaseSurface));
    let second = device.framebuffer().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let target = Rect { x: 0, y: 0, width: 4, height: 4 };
    let mut view = device
        .begin_view(frame.as_com_mut(), first.as_com_ref(), RenderViewRoot { local: target, target })
        .into_result()
        .unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let first_block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    drop(first);
    assert!(probe.released_surface.borrow().is_some());
    let stream = ComArc::<IRenderStreamAbi>::new(Stream {
        release: None,
        blocks: vec![first_block, block(&mut device, &second)],
    });
    assert!(probe.released_surface.borrow().is_none());
    assert_eq!(probe.links.get(), 2);
    // BACKEND confirms both blocks reached the CPU driver.
    assert_eq!(submit(&mut device, &stream, 2), RENDER_E_BACKEND);
}
