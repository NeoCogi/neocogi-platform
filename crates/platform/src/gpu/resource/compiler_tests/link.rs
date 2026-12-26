//! Real COM linking across immutable recorded blocks and delayed submissions.
use super::*;
use neocogi_com_sdk::{ComBytesExt, NcString, NC_OK};
use crate::gpu::command::Command;

/// Disturb a specific specialization boundary without changing compilation.
#[derive(Clone, Copy)]
pub(super) enum Action {
    /// Return the actual selected standalone bytes for both stages.
    Identical,
    /// Require the first incoming export to obey the caller's one-byte allowance.
    CheckLimit,
    /// Reject just the first fragment link and emit distinct code on retry.
    Retry,
    /// Complete the operation with a rejected report.
    Reject,
    /// Return a successful report whose payload is invalid UTF-8.
    Malformed,
    /// A writer closes a controller during its first invocation.
    Close,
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

/// Forward through the real V2 writer first. A trailing newline makes a
/// distinct, still valid WGSL variant with a measurable reservation.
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
    if matches!(action, Action::CheckLimit) && calls == 1 && max_code_bytes != 1 {
        return Err(RENDER_E_BUSY);
    }
    let variant = report.inner.specialize_result(request, assignments, captures, max_code_bytes).into_result()?;
    match action {
        Action::Identical | Action::CheckLimit => return Ok(variant),
        Action::Close => {
            report.probe.controller.borrow_mut().as_mut().unwrap().close().into_result()?;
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
fn block(device: &mut Fixture, resources: &ComArc<IRenderResourcesAbi>) -> ComBox<IRenderViewBlockAbi> {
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
    let outcome = device.render_window_result(info, stream.as_com_ref()).into_result().unwrap();
    NcStatus::from_code(outcome.status().into_result().unwrap())
}

/// Late failure must leave no partial code cached. Both stages retry and
/// successful replay observes only one immutable pair for every target key.
#[test]
fn link_failure_rolls_back_both_stages_and_success_reuses_them() {
    let (mut device, resources, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::Retry), 8 * 1024 * 1024);
    let owner = block(&mut device, &resources);
    let snapshot = device.tables().block_snapshot(owner.as_com_ref()).unwrap();
    let draw = snapshot
        .commands
        .iter()
        .find_map(|command| match command {
            Command::Draw(draw) => Some(draw),
            _ => None,
        })
        .unwrap();
    let pipeline = &draw.pipeline;
    let stream = ComArc::<IRenderStreamAbi>::new(Stream { release: None, blocks: vec![owner] });
    let account = device.domain(resources.as_com_ref()).unwrap().account.clone();
    let initial = account.live_bytes();
    assert_eq!(probe.links.get(), 0);
    assert!(pipeline.needs_link());
    assert_eq!(submit(&mut device, &stream, 1), RENDER_E_BUSY);
    assert!(pipeline.needs_link());
    assert_eq!(probe.links.get(), 2);
    assert_eq!(account.live_bytes(), initial);
    assert_eq!(submit(&mut device, &stream, 1), RENDER_E_BACKEND);
    assert!(!pipeline.needs_link());
    assert_eq!(probe.links.get(), 4);
    let vertex = pipeline.vertex_code().byte_len();
    let fragment = pipeline.fragment_code().byte_len();
    assert_eq!(vertex, pipeline.vertex.artifact.code.byte_len() + 1);
    assert_eq!(fragment, pipeline.fragment.artifact.code.byte_len() + 1);
    assert_eq!(account.live_bytes(), initial + (vertex + fragment) as u64);
    assert_eq!(submit(&mut device, &stream, 1), RENDER_E_BACKEND);
    assert_eq!(probe.links.get(), 4);
    let [definition, vs, fs] = pipeline.receipts();
    drop((definition, stream, snapshot));
    device.tables();
    assert_eq!(account.live_bytes(), (vertex + fragment) as u64);
    drop(vs);
    assert_eq!(account.live_bytes(), fragment as u64);
    drop(fs);
    assert_eq!(account.live_bytes(), 0);
}

/// Distinguish writer rejection, corrupt code and an unchanged result. A
/// matched program keeps exactly its previous standalone receipt.
#[test]
fn invalid_linked_exports_never_reach_native_preparation() {
    for (action, status, calls) in [
        (Action::Reject, NC_E_INVALID_ARG, 1),
        (Action::Malformed, NC_E_INVALID_ARG, 1),
        (Action::Identical, RENDER_E_BACKEND, 2),
        (Action::Close, NC_E_DROPPED, 1),
    ] {
        let (mut device, resources, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(action), 8 * 1024 * 1024);
        let stream = ComArc::<IRenderStreamAbi>::new(Stream {
            release: None,
            blocks: vec![block(&mut device, &resources)],
        });
        let account = device.domain(resources.as_com_ref()).unwrap().account.clone();
        let initial = account.live_bytes();
        assert_eq!(submit(&mut device, &stream, 1), status);
        assert_eq!(probe.links.get(), calls);
        assert_eq!(account.live_bytes(), initial);
        drop(stream);
        device.tables();
        assert_eq!(account.live_bytes(), 0);
    }
}

/// A callback from the second group can revoke the first group after its
/// own admission. Earlier work must never reach the driver in this case.
#[test]
fn last_writer_can_revoke_an_earlier_block() {
    let (mut device, first, probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::Close), 8 * 1024 * 1024);
    let controller = device.group(RenderGroupLimits::default(), RenderGroupPermissions::default()).unwrap();
    let second = controller.resources().into_result().unwrap();
    let mut frame = device.begin_frame().into_result().unwrap();
    let target = Rect { x: 0, y: 0, width: 4, height: 4 };
    let mut view = device
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: target, target }, first.as_com_ref())
        .into_result()
        .unwrap();
    device.end_view(view.as_com_mut()).into_result().unwrap();
    let first_block = device.take_block(frame.as_com_mut()).into_result().unwrap();
    device.end_frame(frame.as_com_mut()).into_result().unwrap();
    let stream = ComArc::<IRenderStreamAbi>::new(Stream {
        release: None,
        blocks: vec![first_block, block(&mut device, &second)],
    });
    assert_eq!(submit(&mut device, &stream, 2), NC_E_DROPPED);
    assert_eq!(probe.links.get(), 2);
    assert!(device.domain(second.as_com_ref()).is_ok());
    assert_eq!(device.domain(first.as_com_ref()).err(), Some(NC_E_DROPPED));
}

/// Each stage has an incoming export and a receiving copy. An identity
/// pair refunds both temporary receipts, even if the second one failed.
#[test]
fn linked_copy_needs_exact_temporary_headroom() {
    let (mut device, resources, _probe) = fixture(ShaderTarget::Wgsl, Fault::Link(Action::CheckLimit), 8 * 1024 * 1024);
    let owner = block(&mut device, &resources);
    let snapshot = device.tables().block_snapshot(owner.as_com_ref()).unwrap();
    let pipeline = snapshot
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            Command::Draw(draw) => Some(&draw.pipeline),
            _ => None,
        })
        .unwrap();
    let release = Rc::new(Cell::new(None));
    let stream = ComArc::<IRenderStreamAbi>::new(Stream {
        release: Some(release.clone()),
        blocks: vec![owner],
    });
    let account = device.domain(resources.as_com_ref()).unwrap().account.clone();
    let required = 2 * pipeline.vertex.artifact.code.byte_len().max(pipeline.fragment.artifact.code.byte_len());
    let remaining = account.remaining_bytes() as usize;
    let mut reservation = account.bytes(remaining - 1).unwrap();
    assert_eq!(submit(&mut device, &stream, 1), NC_E_OUT_OF_RANGE);
    assert_eq!(account.remaining_bytes(), 1);
    reservation.shrink(remaining - required + 1).unwrap();
    assert_eq!(submit(&mut device, &stream, 1), NC_E_OUT_OF_RANGE);
    assert!(pipeline.needs_link());
    assert_eq!(account.remaining_bytes() as usize, required - 1);
    reservation.shrink(remaining - required).unwrap();
    // A real resource is released by the final view callback. Its bytes
    // have to be available before linking this same submission.
    let source = crate::gpu::source::Bytes::source(vec![0; 4]);
    let buffer = device
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    release.set(Some(buffer));
    assert_eq!(account.remaining_bytes() as usize, required - 4);
    assert_eq!(submit(&mut device, &stream, 1), RENDER_E_BACKEND);
    assert!(!pipeline.needs_link());
    assert_eq!(account.remaining_bytes() as usize, required);
}
