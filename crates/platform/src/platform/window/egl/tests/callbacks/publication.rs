//! Release native storage at the last compiler or descriptor callback.
use super::*;
use crate::gpu::source::PipelineDesc;
use neocogi_com_sdk::{ComOption, NcOutputWriter, NC_E_OUT_OF_MEMORY, NC_OK};

/// Procedural entry points let a failed pipeline release all candidate storage.
const PROGRAM: &[u8] = br#"(module
    (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))
    (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;

/// Retain live observations separately from the hook. Even an unused hook
/// cannot retain the physical owner through the provider.
struct Case {
    /// The generated device is the only path used to create resources.
    device: ComBox<IRenderDeviceAbi>,
    /// Same target for warming and replacing the pipeline.
    owner: ComArc<IRenderSurfaceAbi>,
    /// The provider can drop a frame and fail selection independently.
    counts: Rc<Counts>,
    /// Observe quota without triggering a normal reclamation pass.
    probe: NativeProbe,
}
impl Case {
    /// Each terminal fault needs a fresh EGL generation.
    fn new() -> Self {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        Self { device, owner, counts, probe }
    }

    /// Pending bytes establish whether the abandoned frame was discarded.
    fn pending(&mut self) -> u64 {
        self.probe.local(self.device.as_com_mut()).unwrap().audit_publications().0
    }

    /// Observe all counters before entering another collecting method.
    fn check<T>(
        &mut self,
        (abandon, lose): (bool, bool),
        baseline: (u32, u64),
        prior: Option<NcStatus>,
        create: impl FnOnce(&mut ComBox<IRenderDeviceAbi>) -> Result<T, NcStatus>,
    ) -> Result<T, NcStatus> {
        let charges = self.probe.local(self.device.as_com_mut()).unwrap().observe_charges();
        assert_eq!(self.pending(), 0);
        let (frame, mut view) = charged_view(&mut self.device, &self.owner, None);
        let before = self.pending();
        assert!(before > 0);

        let mut live = Some(frame);
        let dropped = if abandon { live.take() } else { None };
        let weak = Rc::downgrade(&self.counts);
        self.counts.select.arm(1, move || {
            drop(dropped);
            weak.upgrade().unwrap().fail_select.set(lose);
        });
        let result = create(&mut self.device);
        assert_eq!(result.as_ref().err().copied(), prior);
        assert_eq!(self.pending(), before);
        assert_eq!(charges().0, baseline.0 + u32::from(result.is_ok()));
        check_deferred(&mut self.device, &self.counts, lose);
        assert_eq!(self.pending(), if abandon { 0 } else { before });
        if result.is_err() && !lose {
            assert_eq!(charges(), baseline);
        } else if result.is_ok() {
            assert_eq!(charges().0, baseline.0 + 1);
            assert!(charges().1 > baseline.1);
        }
        if !lose {
            if let Some(mut frame) = live.take() {
                self.device.end_view(view.as_com_mut()).into_result().unwrap();
                let _block = self.device.take_block(frame.as_com_mut()).into_result().unwrap();
                self.device.end_frame(frame.as_com_mut()).into_result().unwrap();
            } else {
                assert_eq!(self.device.end_view(view.as_com_mut()), ComResult::Err(NC_E_DROPPED));
            }
        }
        drop(live);
        check_retirement(&mut self.device, &self.counts, lose);
        result
    }

    /// Populate and then retire a real cached GL program, leaving its last
    /// strong reference in the public pipeline about to be released.
    fn warm(&mut self, pipeline: &ComBox<IGpuPipelineAbi>) {
        let device = &mut self.device;
        let (mut frame, mut view) = charged_view(device, &self.owner, None);
        device.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        device.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        device.end_view(view.as_com_mut()).into_result().unwrap();
        let block = device.take_block(frame.as_com_mut()).into_result().unwrap();
        device.end_frame(frame.as_com_mut()).into_result().unwrap();
        let stream: ComArc<IRenderStreamAbi> = ComArc::new(Stream {
            blocks: vec![block],
            last: Hook::default(),
            calls: Rc::new(Cell::new(0)),
        });
        let pass = GpuPassInfo::window(SIZE, 1, 1, INFO.clear.to_le_bytes().map(|b| f32::from(b) / 255.));
        let receipt = device.submit_window_result(pass, stream.as_com_ref(), ComOption::None).into_result().unwrap();
        assert_eq!(receipt.status().into_result(), Ok(NC_OK.code()));
        let wait = device.query_mut::<IRenderCompletionAbi>().unwrap().wait(receipt.as_com_ref(), 5_000_000_000);
        assert_eq!(wait.into_result(), Ok(GpuCompletion::Complete));
        drop((receipt, stream, frame, view));
        device.maintain().unwrap();
    }
}

/// Release on the header as a control, or at the last bulk read.
#[com_object(persist = false, interfaces(IGpuPipelineSource))]
struct Descriptor {
    /// Trigger at the header instead of the final bulk read.
    early: bool,
    /// Return a descriptor failure that must outrank any later device loss.
    fail: bool,
    /// The only public pipeline owner, released from the chosen callback.
    release: Hook,
}
impl Descriptor {
    /// Trigger exactly once at the selected read.
    fn read(&self, early: bool) -> Result<(), NcStatus> {
        if self.early == early {
            self.release.run();
            if self.fail {
                return Err(NC_E_INVALID_ARG);
            }
        }
        Ok(())
    }
}
impl IGpuPipelineSource for Descriptor {
    fn info(&self) -> ComResult<GpuPipelineInfo, NcStatus> {
        self.read(true).and_then(|_| PipelineDesc::default().info().into_result()).into()
    }
    fn vertex_buffers(&self, out: NcOutputWriter<'_, GpuVertexBufferLayout>) -> ComResult<(), NcStatus> {
        PipelineDesc::default().vertex_buffers(out)
    }
    fn attributes(&self, out: NcOutputWriter<'_, GpuVertexAttribute>) -> ComResult<(), NcStatus> {
        PipelineDesc::default().attributes(out)
    }
    fn feedback_varyings(&self, out: NcOutputWriter<'_, GpuFeedbackVarying>) -> ComResult<(), NcStatus> {
        PipelineDesc::default().feedback_varyings(out)
    }
    fn bindings(&self, out: NcOutputWriter<'_, GpuShaderBinding>) -> ComResult<(), NcStatus> {
        self.read(false).and_then(|_| PipelineDesc::default().bindings(out).into_result()).into()
    }
}

/// Neither release point may select EGL while publishing a replacement.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn pipeline_publication_defers_native_program_deletion() {
    let _session = native_session();
    for early in [true, false] {
        for (abandon, lose, fail) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (true, true, false),
            (true, true, true),
        ] {
            let mut case = Case::new();
            let device = &mut case.device;
            let source = Bytes::source(PROGRAM.to_vec());
            let vs = device
                .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
                .unwrap();
            let fs = device
                .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
                .unwrap();
            let baseline = case.probe.local(device.as_com_mut()).unwrap().observe_charges()();
            let owner = case.owner.clone();
            let desc = PipelineDesc::default().source().unwrap();
            let old = device
                .create_pipeline(owner.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()
                .unwrap();
            case.warm(&old);
            let release = Hook::default();
            release.arm(1, move || drop(old));
            let desc: ComArc<IGpuPipelineSourceAbi> = ComArc::new(Descriptor { early, fail, release });
            let _result = case.check((abandon, lose), baseline, fail.then_some(NC_E_INVALID_ARG), |device| {
                device
                    .create_pipeline(owner.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                    .into_result()
            });
        }
    }
}

/// The provider destructor that owns the final native reference.
#[derive(Clone, Copy, PartialEq)]
enum Release {
    /// New code export after a valid copy.
    Export,
    /// Prior report released when draining the handle dropped by the new export.
    OldReport,
    /// New code export after a failed copy.
    CopyError,
    /// Candidate report destroyed on failed publication.
    RegistrationError,
}

/// Valid candidates retain their own report. Rejection refunds both copies.
#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn shader_publication_defers_native_deletion_from_export_and_report() {
    let _session = native_session();
    use Release::*;
    for release in [Export, OldReport, CopyError, RegistrationError] {
        for action in [(false, false), (true, false), (false, true), (true, true)] {
            let mut case = Case::new();
            let device = &mut case.device;
            let local = case.probe.local(device.as_com_mut()).unwrap();
            let events = local.observe_compiler();
            let baseline = local.observe_charges()();
            let source = Bytes::source(PROGRAM.to_vec());
            let compile = |device: &mut ComBox<IRenderDeviceAbi>| {
                device
                    .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
                    .map_err(|error| error.status)
            };

            // A public mesh release queues its private indices.
            // The weak hook cannot retain that mesh through its own provider.
            let retained = Rc::new(Cell::new(Some(indexed_mesh(device).unwrap())));
            let weak = Rc::downgrade(&retained);
            let delete = Box::new(move || drop(weak.upgrade().unwrap().take()));
            let prior = match release {
                Export | CopyError => {
                    events.export.set(Some(delete));
                    events.fail_copy.set(release == CopyError);
                    (release == CopyError).then_some(NC_E_INVALID_ARG)
                }
                OldReport => {
                    let old = compile(device).unwrap();
                    events.export.set(Some(Box::new(move || drop(old))));
                    events.report.set(Some(delete));
                    None
                }
                RegistrationError => {
                    case.probe.local(device.as_com_mut()).unwrap().fail_shader_registration();
                    events.report.set(Some(delete));
                    Some(NC_E_OUT_OF_MEMORY)
                }
            };
            let shader = case.check(action, baseline, prior, compile);
            assert!(retained.take().is_none());
            assert_eq!(events.reports_dropped.get(), u32::from(release == OldReport) + u32::from(shader.is_err()));
        }
    }
}
