//! Release native storage at the last compiler or descriptor callback.
use super::*;
use crate::gpu::source::PipelineDesc;
use neocogi_com_sdk::{ComOption, NcOutputWriter, NC_E_OUT_OF_MEMORY, NC_OK};

const PROGRAM: &[u8] = br#"(module
    (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))
    (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"#;
const ROOTS: RenderViewRoot = RenderViewRoot { local: ROOT, target: ROOT };

/// Retain live observations separately from the hook. Even an unused hook
/// cannot retain the physical owner through the provider.
struct Case {
    device: ComBox<IRenderDeviceAbi>,
    owner: ComArc<IRenderSurfaceAbi>,
    counts: Rc<Counts>,
    probe: NativeProbe,
    mesh: ComBox<IGpuGeometryAbi>,
}
impl Case {
    fn new() -> Self {
        let (mut device, probe, counts) = fixture();
        let owner = surface(&mut device);
        let mesh = indexed_mesh(&mut device).unwrap();
        Self { device, owner, counts, probe, mesh }
    }

    fn pending(&mut self) -> u64 {
        self.probe.local(self.device.as_com_mut()).unwrap().audit_pending(self.mesh.as_com_ref())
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
        let mut frame = self.device.begin_frame().into_result().unwrap();
        let mut view = self
            .device
            .begin_view(frame.as_com_mut(), self.owner.as_com_ref(), ROOTS)
            .into_result()
            .unwrap();
        self.device.clear_color(view.as_com_mut(), 0).into_result().unwrap();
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
        assert_eq!(self.counts.select.remaining.get(), 0);
        assert_eq!(self.pending(), if abandon { 0 } else { before });
        assert_eq!(result.as_ref().err().copied(), prior.or(lose.then_some(RENDER_E_BACKEND)));
        if result.is_err() {
            assert_eq!(charges(), baseline);
        } else {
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
        assert_eq!(self.device.maintain().err().map(|error| error.status), lose.then_some(RENDER_E_BACKEND));
        result
    }

    /// Populate and then retire a real cached GL program, leaving its last
    /// strong reference in the public pipeline about to be released.
    fn warm(&mut self, pipeline: &ComBox<IGpuPipelineAbi>) {
        let device = &mut self.device;
        let mut frame = device.begin_frame().into_result().unwrap();
        let mut view = device.begin_view(frame.as_com_mut(), self.owner.as_com_ref(), ROOTS).into_result().unwrap();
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
    early: bool,
    fail: bool,
    release: Hook,
}
impl Descriptor {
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

#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn pipeline_publication_finishes_native_program_deletion() {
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

#[derive(Clone, Copy, PartialEq)]
enum Release {
    Export,
    OldReport,
    CopyError,
    RegistrationError,
}

#[test]
#[ignore = "requires Mesa surfaceless EGL with ES3"]
fn shader_publication_finishes_export_and_report_deletion() {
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

            // Drop only the final native allocation from the callback. Its
            // registration has already retired, so no later sweep can help.
            let image = device.create_image(Size { width: 1, height: 1 }, InitialGpuData::None).unwrap();
            let retained = Rc::new(Cell::new(Some(
                case.probe.local(device.as_com_mut()).unwrap().image(image.as_com_ref()).unwrap(),
            )));
            drop(image);
            device.maintain().unwrap();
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
