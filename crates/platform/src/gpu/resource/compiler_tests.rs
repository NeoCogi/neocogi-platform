//! Hostile-but-ABI-valid provider probes exercise the actual COM transfer rather
//! than the unrelated counted GPU input-source protocol.
use super::*;
use neocogi_com_sdk::NcCopyFromBufferOffset;
use crate::render::shader::ShaderTarget;
/// Pair the CPU fixtures with the compiler used by this native backend.
const NATIVE_TARGET: ShaderTarget = if cfg!(feature = "vulkan") {
    ShaderTarget::SpirV
} else {
    ShaderTarget::GlslEs300
};
fn new_device(compiler: ComArc<ShaderCompilerAbi>) -> Fixture {
    crate::gpu::testing::device_with_target(compiler, NATIVE_TARGET, Default::default()).unwrap()
}
type Fixture = crate::gpu::testing::TestDevice<crate::gpu::testing::Backend>;
use neocogi_platform::render::abi::*;
use neocogi_com_sdk::{ComResult, INcStringAbi, INcBytesAbi, NcBytes, ComObject, NcObjectUnknownVTable, IUnknownVTable, __ComSharedInner};
use std::{ffi::c_void, ptr::NonNull};
/// Valid source with a small deterministic artifact.
const SOURCE: &str = "(module\n(vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))\n)";

use neocogi_platform::render::shader::testing as admission;

/// Matching report metadata is insufficient when the actual output belongs to another backend.
#[test]
fn foreign_fixed_format_is_rejected_without_publishing_or_leaking_quota() {
    use crate::render::compiler::CompilerObject;
    let compiler = ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap());
    let mut gpu = new_device(compiler);

    let source = crate::render::source::Bytes::source(SOURCE.as_bytes().to_vec());
    for _ in 0..2 {
        let error = gpu
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap_err();
        assert_eq!(error.status, NC_E_INVALID_ARG);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.resources().occupied::<IGpuShaderAbi>(), 0);
    }
    // Rejection restores the operation gate and all input/provider reservations.
    let bytes = crate::render::source::Bytes::source(vec![0; 4]);
    let buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 4,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(bytes.as_com_ref()),
        )
        .into_result()
        .unwrap();
    drop(buffer);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}

/// Production device composition chooses its compiler without receiving one from a caller.
#[test]
fn device_owned_compilers_follow_their_immutable_backend_format() {
    for target in [ShaderTarget::Wgsl, NATIVE_TARGET] {
        let mut gpu = Fixture::new(crate::gpu::testing::Core::with_target(target)).unwrap();

        let source = crate::render::source::Bytes::source(SOURCE.as_bytes().to_vec());
        let shader = gpu
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let snapshot = gpu.shader_snapshot(shader.as_com_ref()).unwrap();
        assert_eq!(snapshot.artifact.code.target(), target);
        assert!(gpu.live_bytes().unwrap() > 0);
        drop((snapshot, shader));
        assert_eq!(gpu.live_bytes().unwrap(), 0);
    }
}

/// A rejected module publishes no GPU resource and leaves quota and operation admission usable.
#[test]
fn inactive_profile_violations_reject_through_the_resource_factory() {
    let compiler = ComArc::new(neocogi_platform::render::compiler::CompilerObject::new(NATIVE_TARGET).unwrap());
    let mut gpu = new_device(compiler);

    // Input syntax is independent of the provider's output format.
    for (code, accepted) in [
        (SOURCE, true),
        ("@vertex fn vs() -> @builtin(position) vec4<f32> { return vec4<f32>(0.0); }", false),
        (
            "@vertex\ndef vs() -> builtin[vec4, position]:\n    return vec4(0.0)\n",
            cfg!(feature = "shader-python"),
        ),
    ] {
        let source = crate::gpu::source::Bytes::source(code.as_bytes().to_vec());
        let mut result = gpu
            .create_shader_result(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .into_result()
            .unwrap();
        let status = result.status().into_result().unwrap();
        if accepted {
            assert_eq!(status, 0);
            drop(result.take_shader().into_result().unwrap());
        } else {
            use neocogi_com_sdk::ComStringExt;
            assert_eq!(status, NC_E_INVALID_ARG.code());
            assert!(!result.message().into_result().unwrap().to_string().unwrap().is_empty());
        }
        assert_eq!(gpu.live_bytes().unwrap(), 0);
    }
    for case in admission::cases() {
        let source = crate::gpu::source::Bytes::source(case.source.into_bytes());
        for (stage, entry) in [(GpuShaderStage::Vertex, "selected"), (case.stage, "outside")] {
            assert_eq!(
                gpu.create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry.as_bytes()))
                    .map_err(|error| error.status)
                    .unwrap_err(),
                NC_E_INVALID_ARG,
                "{} / {entry}",
                case.name
            );
            assert_eq!(gpu.live_bytes().unwrap(), 0);
        }
    }
    let source = crate::gpu::source::Bytes::source(admission::valid_mixed_module().into_bytes());
    for (stage, entry) in [(GpuShaderStage::Vertex, "selected"), (GpuShaderStage::Fragment, "outside")] {
        let shader = gpu
            .create_shader(stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry.as_bytes()))
            .unwrap();
        assert!(gpu.live_bytes().unwrap() > 0);
        drop(shader);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
    }
}
/// One observable intervention at a legitimate foreign-call boundary.
#[derive(Clone, Copy)]
enum Fault {
    /// Interventions in an otherwise valid linked stage, after shader import.
    Link(link::Action),
    /// Fully valid transfer.
    None,
    /// Error text getter fails independently of the original compilation status.
    Diagnostic,
    /// A valid string export exceeds the receiver diagnostic limit.
    LongDiagnostic,
    /// Missing selected code must not fall back to request source.
    MissingCode,
    /// Invalid SPIR-V magic or UTF-8, with initialized backing.
    Binary,
    /// Wrong stage in the initial header.
    Stage,
    /// The initial header disagrees with the device's immutable format.
    Target,
    /// A header getter failure preserves its status.
    HeaderError,
    /// Unknown target tag in otherwise valid header storage.
    HeaderTag,
    /// The second header changes the admitted stage.
    ChangedStage,
    /// The second header changes the admitted target.
    ChangedTarget,
    /// Obsolete artifact revision at first admission.
    OldRevision,
    /// Fragment built-ins are invalid on a vertex report, even on reread.
    FragmentFlag(bool),
    /// A vertex shader cannot acquire a fragment termination effect.
    Discard(bool),
    /// Reject a depth replacement flag on vertex imports, including late changes.
    Depth(bool),
    /// A vertex module may never read point coordinates.
    PointCoord(bool),
    /// Even valid vertex flags must remain stable across report copies.
    ChangedPointSize,
    /// Drawing state requirements cannot change between header reads.
    ChangedDepthRange,
    /// Change revision after the importer has already copied the code.
    ChangedRevision,
    /// Claim more decoded rows than a V3 program can contain.
    HugeProgram,
    /// Alter the retained size during the receiving copy.
    ChangedProgram,
    /// Supply a standalone-only provider to a linking device.
    MissingProgram,
    /// Release a surface from a getter.
    ReleaseGetter,
    /// Release a surface from final report Release.
    ReleaseReport,
    /// Release a surface together with the temporary code export.
    ReleaseExport,
    /// Oversized observed code length, with valid backing.
    HugeLength,
    /// Length changes after an initialized successful copy.
    ChangingLength,
    /// A returned copy error preserves rollback.
    CopyError,
    /// Second traversal adds a valid location to the initially empty inputs.
    ChangedInputs,
    /// Foreign collection exceeds the fixed reflection bound.
    LocationCount,
    /// Unknown scalar family crosses valid raw storage.
    LocationEnum,
    /// A present format can have an unknown tag or conflict with a float pair.
    VertexFormat(GpuVertexFormat),
    /// Both encodings deliver the same shape but disagree across item reads.
    ChangedVertexFormat,
    /// Stable items disagree across the two collection traversals.
    ChangedFormatList,
    /// Vertex outputs cannot constrain vertex fetch.
    OutputFormat,
    /// Exercise each normalized qualifier with initialized wire storage.
    Qualifier(ShaderScalar, ShaderQualifier),
    /// Both reads are legal individually, but their interpolation differs.
    ChangedQualifier,
    /// Invalid origin, column count, element count or truncated interval.
    Aggregate(u32, u8, u8),
    /// Change only a newly introduced layout field on the second getter.
    ChangedColumns,
    /// Repeated location does not gain authority through aggregate counts.
    DuplicateLocation,
    /// Item belongs to the wrong entry direction.
    LocationDirection,
}
/// Each callback is consumed before invocation, including when it releases another provider.
#[derive(Default)]
pub(crate) struct Publication {
    /// Drop a previous allocation while reading the report, before reserving the receiving copy.
    code: Cell<Option<Box<dyn FnOnce()>>>,
    /// Destruction of the transient code export, after the receiving copy.
    pub(crate) export: Cell<Option<Box<dyn FnOnce()>>>,
    /// Destruction of a retained report.
    pub(crate) report: Cell<Option<Box<dyn FnOnce()>>>,
    /// The candidate keeps its report only if publication succeeds.
    pub(crate) reports_dropped: Cell<u32>,
    /// Fail the copy before releasing its export.
    pub(crate) fail_copy: Cell<bool>,
}

/// Observe charges without retaining the driver through its compiler.
struct Probe {
    /// Optional interventions while receiving or releasing a compilation.
    publication: Rc<Publication>,
    /// Device account is installed after construction.
    account: RefCell<Weak<Account>>,
    /// The provider can drop a public surface from any callback.
    released_surface: RefCell<Option<ComArc<IRenderSurfaceAbi>>>,
    /// Chosen fault, immutable for a test.
    fault: Fault,
    /// Allow reentrant queries after the provider releases its owner.
    surface: RefCell<Option<neocogi_com_sdk::ComWeak<IRenderSurfaceAbi>>>,
    /// Count provider and report callbacks.
    calls: Cell<u32>,
    /// Shared synchronous writer callbacks can observe the retry order
    /// without changing the immutable program or compilation response.
    links: Cell<u32>,
    /// Live charge at report destruction.
    release_bytes: Cell<u64>,
}
impl Probe {
    /// Start without any owners, so callbacks remain inert until explicitly armed.
    fn new(fault: Fault) -> Rc<Self> {
        Rc::new(Self {
            publication: Rc::default(),
            account: RefCell::new(Weak::new()),
            released_surface: RefCell::new(None),
            fault,
            surface: RefCell::new(None),
            calls: Cell::new(0),
            links: Cell::new(0),
            release_bytes: Cell::new(0),
        })
    }
    /// A surface never grants access to an exclusive encoder.
    fn call(&self) {
        if self.account.borrow().upgrade().is_some() {
            if let Some(surface) = self.surface.borrow().as_ref().and_then(|weak| weak.upgrade().unwrap()) {
                assert_eq!(surface.query::<IRenderEncoderAbi>().unwrap_err(), neocogi_com_sdk::NC_E_NOINTERFACE);
            }
            self.calls.set(self.calls.get() + 1);
        }
    }
}
/// Proxy compiler still invokes the real validator/emitter through COM.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::ShaderCompiler))]
struct CompilerProxy {
    /// Real compiler fixed to the backend format.
    inner: ComArc<ShaderCompilerAbi>,
    /// Shared observations only.
    probe: Rc<Probe>,
}
impl ShaderCompiler for CompilerProxy {
    fn compile_result(
        &self,
        request: ShaderCompileRequest,
        source: NcCopyFromBufferOffset<'_, u8>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComArc<IShaderCompilationAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.probe.call();
            let inner = self.inner.compile_result(request, source, entry).into_result()?;
            ComArc::try_new(ReportProxy {
                inner,
                probe: self.probe.clone(),
                header_seen: Cell::new(false),
                inputs_seen: Cell::new(false),
            })
        })
    }
}
/// Complete report forwarding keeps each fault isolated to an observable valid ABI call.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderCompilation))]
struct ReportProxy {
    /// Real immutable report.
    inner: ComArc<IShaderCompilationAbi>,
    /// Weak reentry target and chosen intervention.
    probe: Rc<Probe>,
    /// The shared COM getter must distinguish admission from the post-copy check.
    header_seen: Cell<bool>,
    /// The shared collection getter tracks its own traversal independently.
    inputs_seen: Cell<bool>,
}
impl Drop for ReportProxy {
    fn drop(&mut self) {
        let publication = &self.probe.publication;
        publication.reports_dropped.set(publication.reports_dropped.get() + 1);
        if let Some(action) = publication.report.take() {
            action();
        }
        self.probe.call();
        if let Some(account) = self.probe.account.borrow().upgrade() {
            self.probe.release_bytes.set(account.live_bytes());
            if matches!(self.probe.fault, Fault::ReleaseReport) {
                drop(self.probe.released_surface.borrow_mut().take());
            }
        }
    }
}
impl IShaderCompilation for ReportProxy {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.probe.call();
        self.inner.status()
    }
    fn diagnostic(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        match self.probe.fault {
            Fault::Diagnostic => ComResult::Err(RENDER_E_BUSY),
            Fault::LongDiagnostic => ComResult::Ok(neocogi_com_sdk::NcString::from_utf8_str(&"x".repeat(4097))),
            _ => self.inner.diagnostic(),
        }
    }
    fn specialize_result(
        &self,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        max_code_bytes: u64,
    ) -> ComResult<ComArc<IShaderVariantAbi>, NcStatus> {
        if let Fault::Link(action) = self.probe.fault {
            return link::respond(self, action, request, assignments, captures, max_code_bytes).into();
        }
        self.inner.specialize_result(request, assignments, captures, max_code_bytes)
    }
    fn header(&self) -> ComResult<ShaderHeader, NcStatus> {
        ComResult::from_fn(|| {
            self.probe.call();
            let mut header = self.inner.header().into_result()?;
            let repeat = self.header_seen.replace(true);
            match self.probe.fault {
                Fault::Stage => header.stage = GpuShaderStage::Fragment,
                Fault::OldRevision => header.revision = 2,
                Fault::FragmentFlag(false) => header.fragment_position = true,
                Fault::FragmentFlag(true) if repeat => header.front_facing = true,
                Fault::Discard(late) if !late || repeat => header.uses_discard = true,
                Fault::Depth(late) if !late || repeat => header.writes_depth = true,
                Fault::ChangedDepthRange if repeat => header.reads_depth_range = true,
                Fault::PointCoord(late) if !late || repeat => header.reads_point_coord = true,
                Fault::ChangedPointSize if repeat => header.writes_point_size = true,
                Fault::HugeProgram => header.program_bytes = u32::MAX,
                Fault::ChangedProgram if repeat => header.program_bytes += 1,
                Fault::MissingProgram => header.program_bytes = 0,
                Fault::ChangedRevision if repeat => header.revision = 2,
                Fault::Target => header.target = ShaderTarget::Wgsl,
                Fault::HeaderError => return Err(RENDER_E_BUSY),
                Fault::HeaderTag => header.target = ShaderTarget::from_raw(255),
                Fault::ChangedStage if repeat => header.stage = GpuShaderStage::Fragment,
                Fault::ChangedTarget if repeat => header.target = ShaderTarget::Wgsl,
                _ => {}
            }
            Ok(header)
        })
    }
    fn entry_point(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        // A distinct error would expose a read past the obsolete header.
        if matches!(self.probe.fault, Fault::OldRevision) {
            return ComResult::Err(RENDER_E_BUSY);
        }
        self.inner.entry_point()
    }
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.probe.call();
            if matches!(self.probe.fault, Fault::MissingCode) {
                return Err(NC_E_INVALID_ARG);
            }
            if matches!(self.probe.fault, Fault::ReleaseGetter) && self.probe.account.borrow().upgrade().is_some() {
                drop(self.probe.released_surface.borrow_mut().take());
            }
            if matches!(self.probe.fault, Fault::Binary) {
                use neocogi_com_sdk::ComBytesExt;
                let size = self.inner.code().into_result()?.len()?;
                return Ok(NcBytes::from_vec(vec![0xff; size as usize]));
            }
            let bytes = self.inner.code().into_result()?;
            if let Some(action) = self.probe.publication.code.take() {
                action();
            }
            if matches!(
                self.probe.fault,
                Fault::ReleaseExport | Fault::HugeLength | Fault::ChangingLength | Fault::CopyError
            ) {
                Ok(ExportProbe::create(bytes, self.probe.clone()))
            } else {
                Ok(bytes)
            }
        })
    }
    fn inputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        if matches!(self.probe.fault, Fault::ChangedFormatList) {
            let format = if self.inputs_seen.replace(true) {
                GpuVertexFormat::Snorm8x2
            } else {
                GpuVertexFormat::Unorm8x2
            };
            return ComArc::try_new(LocationsProbe { fault: Fault::VertexFormat(format) }).into();
        }
        if matches!(
            self.probe.fault,
            Fault::Aggregate(..)
                | Fault::ChangedColumns
                | Fault::LocationCount
                | Fault::LocationEnum
                | Fault::VertexFormat(_)
                | Fault::ChangedVertexFormat
                | Fault::DuplicateLocation
                | Fault::LocationDirection
                | Fault::Qualifier(..)
                | Fault::ChangedQualifier
        ) || (matches!(self.probe.fault, Fault::ChangedInputs) && self.inputs_seen.replace(true))
        {
            return ComArc::try_new(LocationsProbe { fault: self.probe.fault }).into();
        }
        self.inner.inputs()
    }
    fn outputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        if matches!(self.probe.fault, Fault::OutputFormat) {
            return ComArc::try_new(LocationsProbe { fault: self.probe.fault }).into();
        }
        self.inner.outputs()
    }
    fn uniforms(&self) -> ComResult<ComArc<IShaderUniformsAbi>, NcStatus> {
        self.inner.uniforms()
    }
    fn sampled_textures(&self) -> ComResult<ComArc<IShaderSampledTexturesAbi>, NcStatus> {
        self.inner.sampled_textures()
    }
}
/// Use the native device's actual compiler and replace only the two export owners.
#[cfg(all(feature = "glow", target_os = "linux"))]
pub(crate) fn observe_publication(compiler: &mut ComArc<ShaderCompilerAbi>) -> Rc<Publication> {
    let probe = Probe::new(Fault::ReleaseExport);
    let publication = probe.publication.clone();
    *compiler = ComArc::new(CompilerProxy { inner: compiler.clone(), probe });
    publication
}

/// The callback gets access to actual device charges after construction.
fn fixture(target: ShaderTarget, fault: Fault, limit: u64) -> (Fixture, ComArc<IRenderSurfaceAbi>, Rc<Probe>) {
    let probe = Probe::new(fault);
    let inner = ComArc::new(crate::render::compiler::CompilerObject::new(target).unwrap());
    let root = ComArc::new(CompilerProxy { inner, probe: probe.clone() });
    let mut device = Fixture::with_compiler_and_budget(
        crate::gpu::testing::Core::with_target(target),
        root,
        RenderBudget {
            live_bytes: limit,
            transfer_bytes: 0,
            feedback_bytes: 0,
            ..Default::default()
        },
    );
    let surface = device.framebuffer().unwrap();
    *probe.surface.borrow_mut() = Some(surface.downgrade());
    *probe.account.borrow_mut() = Rc::downgrade(&device.account().unwrap());
    *probe.released_surface.borrow_mut() = Some(surface.clone());
    (device, surface, probe)
}
/// Every failure rolls back both charges after releasing provider objects.
#[test]
fn transfer_failures_and_reentry_are_atomic() {
    for (fault, expected) in [
        (Fault::MissingCode, NC_E_INVALID_ARG),
        (Fault::Binary, NC_E_INVALID_ARG),
        (Fault::Stage, NC_E_INVALID_ARG),
        (Fault::Target, NC_E_INVALID_ARG),
        (Fault::OldRevision, NC_E_INVALID_ARG),
        (Fault::FragmentFlag(false), NC_E_INVALID_ARG),
        (Fault::FragmentFlag(true), NC_E_INVALID_ARG),
        (Fault::Discard(false), NC_E_INVALID_ARG),
        (Fault::Discard(true), NC_E_INVALID_ARG),
        (Fault::Depth(false), NC_E_INVALID_ARG),
        (Fault::Depth(true), NC_E_INVALID_ARG),
        (Fault::PointCoord(true), NC_E_INVALID_ARG),
        (Fault::PointCoord(false), NC_E_INVALID_ARG),
        (Fault::ChangedPointSize, NC_E_INVALID_ARG),
        (Fault::ChangedDepthRange, NC_E_INVALID_ARG),
        (Fault::ChangedRevision, NC_E_INVALID_ARG),
        (Fault::HeaderError, RENDER_E_BUSY),
        (Fault::HeaderTag, neocogi_com_sdk::NC_E_INVALID_TAG),
        (Fault::ChangedStage, NC_E_INVALID_ARG),
        (Fault::ChangedTarget, NC_E_INVALID_ARG),
        (Fault::HugeProgram, NC_E_OUT_OF_RANGE),
        (Fault::ChangedProgram, NC_E_INVALID_ARG),
        (Fault::MissingProgram, RENDER_E_UNSUPPORTED),
        (Fault::HugeLength, NC_E_OUT_OF_RANGE),
        (Fault::ChangingLength, NC_E_INVALID_ARG),
        (Fault::CopyError, NC_E_INVALID_ARG),
        (Fault::ChangedInputs, NC_E_INVALID_ARG),
        (Fault::LocationCount, NC_E_OUT_OF_RANGE),
        (Fault::LocationEnum, neocogi_com_sdk::NC_E_INVALID_TAG),
        (Fault::VertexFormat(GpuVertexFormat::from_raw(255)), neocogi_com_sdk::NC_E_INVALID_TAG),
        (Fault::VertexFormat(GpuVertexFormat::Float16x4), NC_E_INVALID_ARG),
        (Fault::VertexFormat(GpuVertexFormat::Uint8x2), NC_E_INVALID_ARG),
        (Fault::ChangedVertexFormat, NC_E_INVALID_ARG),
        (Fault::ChangedFormatList, NC_E_INVALID_ARG),
        (Fault::OutputFormat, NC_E_INVALID_ARG),
        (
            Fault::Qualifier(ShaderScalar::Float32, ShaderQualifier::from_raw(255)),
            neocogi_com_sdk::NC_E_INVALID_TAG,
        ),
        (Fault::ChangedQualifier, NC_E_INVALID_ARG),
        (Fault::Aggregate(u32::MAX, 1, 1), NC_E_INVALID_ARG),
        (Fault::Aggregate(0, 0, 1), NC_E_INVALID_ARG),
        (Fault::Aggregate(0, 1, 0), NC_E_INVALID_ARG),
        (Fault::Aggregate(0, 2, 1), NC_E_INVALID_ARG),
        (Fault::Aggregate(0, 1, 2), NC_E_INVALID_ARG),
        (Fault::Aggregate(0, 255, 255), NC_E_INVALID_ARG),
        (Fault::ChangedColumns, NC_E_INVALID_ARG),
        (Fault::DuplicateLocation, NC_E_INVALID_ARG),
        (Fault::LocationDirection, NC_E_INVALID_ARG),
    ] {
        let (mut device, _surface, probe) = fixture(NATIVE_TARGET, fault, 8 * 1024 * 1024);
        let source = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
        assert_eq!(
            device
                .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
                .map_err(|error| error.status)
                .err(),
            Some(expected)
        );
        assert_eq!(probe.account.borrow().upgrade().unwrap().live_bytes(), 0);
        assert!(probe.calls.get() >= 3);
        assert!(probe.release_bytes.get() > 0);
        assert_eq!(device.resources().occupied::<IGpuShaderAbi>(), 0);
    }
}
/// Valid shader exports stay valid across a callback that drops the final surface reference.
#[test]
fn shader_creation_survives_surface_release() {
    for fault in [Fault::ReleaseGetter, Fault::ReleaseExport] {
        let (mut device, surface, probe) = fixture(NATIVE_TARGET, fault, 8 * 1024 * 1024);
        drop(surface);
        let data = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
        let shader = device
            .create_shader(GpuShaderStage::Vertex, data.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        assert!(probe.released_surface.borrow().is_none());
        assert!(device.live_bytes().unwrap() > 0);
        drop(shader);
        assert_eq!(device.live_bytes().unwrap(), 0);
    }
}
/// A successful provider can exceed receiving-copy headroom; its foreign payload
/// remains charged until Release and no shader is partially registered.
#[test]
fn receiving_copy_headroom_and_final_retention_are_exact() {
    let large = format!(
        "(module (vertex vs () (returns vec4 (builtin position)) (var n i32 7) {}(return (vec4 (f32 n)))))",
        "(set n (% n 3)) ".repeat(3000)
    );
    for (target, input) in [(NATIVE_TARGET, SOURCE), (ShaderTarget::Wgsl, large.as_str())] {
        let (mut device, _surface, probe) = fixture(target, Fault::None, 8 * 1024 * 1024);
        let source = crate::gpu::source::Bytes::source(input.as_bytes().to_vec());
        let shader = device
            .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let account = device.account().unwrap();
        let core = device.core();
        let current = device.resources().shader(&core, shader.as_com_ref()).unwrap();
        let p = current.artifact.byte_len() as u64;
        if target == ShaderTarget::Wgsl {
            assert!(p > 1024 * 1024);
        }
        let rows = {
            let rows = u64::from(current.compilation.report.header().into_result().unwrap().program_bytes);
            assert!(rows > 0);
            assert_eq!(probe.release_bytes.get(), 0);
            assert_eq!(account.live_bytes(), 2 * p + rows);
            rows
        };
        drop(current);
        drop(shader);
        assert_eq!(device.live_bytes().unwrap(), 0);
        assert_eq!(probe.release_bytes.get(), 2 * p + rows);
        drop(probe);
        let (mut device, _surface, probe) = fixture(target, Fault::None, p * 2 + rows - 1);
        assert_eq!(
            device
                .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
                .map_err(|error| error.status)
                .err(),
            Some(NC_E_OUT_OF_RANGE)
        );
        assert_eq!(probe.release_bytes.get(), p + rows);
        assert_eq!(device.live_bytes().unwrap(), 0);
        assert_eq!(device.resources().occupied::<IGpuShaderAbi>(), 0);
    }
}
/// A release in the report getter must refund the last bytes needed by the receiver.
#[test]
fn report_admission_reclaims_quota_before_copying() {
    let source = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
    let compile = |device: &mut Fixture| device.create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"));
    let required = {
        let (mut device, _surface, _) = fixture(NATIVE_TARGET, Fault::None, 8 * 1024 * 1024);
        let _shader = compile(&mut device).unwrap();
        device.live_bytes().unwrap()
    };
    for release in [false, true] {
        let (mut device, _surface, probe) = fixture(NATIVE_TARGET, Fault::None, required);
        let data = crate::gpu::source::Bytes::source(vec![0; 4]);
        let buffer = device
            .create_buffer(
                GpuBufferDesc {
                    byte_len: 4,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                neocogi_com_sdk::ComOption::Some(data.as_com_ref()),
            )
            .into_result()
            .unwrap();
        if release {
            probe.publication.code.set(Some(Box::new(move || drop(buffer))));
        }
        let shader = compile(&mut device);
        assert_eq!(shader.as_ref().err().map(|error| error.status), (!release).then_some(NC_E_OUT_OF_RANGE));
        assert_eq!(probe.account.borrow().upgrade().unwrap().live_bytes(), if release { required } else { 4 });
    }
}

/// Failure text remains owned after success, another failure, and final device destruction.
#[test]
fn shader_errors_outlive_success_and_device_destruction() {
    let (mut device, surface, _probe) = fixture(NATIVE_TARGET, Fault::None, 8 * 1024 * 1024);
    let bad = crate::gpu::source::Bytes::source(b"invalid S-expression".to_vec());
    let error = device
        .create_shader(GpuShaderStage::Vertex, bad.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap_err();
    assert_eq!(error.status, NC_E_INVALID_ARG);
    assert!(error.message.contains("invalid"));
    let good = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
    drop(
        device
            .create_shader(GpuShaderStage::Vertex, good.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap(),
    );
    let second = device
        .create_shader(GpuShaderStage::Vertex, good.as_com_ref(), NcCopyFromBufferOffset::new(0, b"missing"))
        .unwrap_err();
    drop((surface, device));
    assert!(error.message.contains("invalid"));
    assert!(!second.message.is_empty());
}

/// Losing error text must never replace the compiler's original failure code.
#[test]
fn failed_diagnostic_exports_preserve_compilation_status() {
    for fault in [Fault::Diagnostic, Fault::LongDiagnostic] {
        let (mut device, _surface, _probe) = fixture(NATIVE_TARGET, fault, 8 * 1024 * 1024);
        let bad = crate::gpu::source::Bytes::source(b"invalid S-expression".to_vec());
        let error = device
            .create_shader(GpuShaderStage::Vertex, bad.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap_err();
        assert_eq!(error.status, NC_E_INVALID_ARG);
        assert!(error.message.contains("error text unavailable"));
        assert!(error.message.len() <= MAX_RENDER_ERROR_BYTES);
    }
}

/// Raw SDK byte projection with valid initialized storage and observable final Release.
/// It models a foreign implementation without violating exact-write success semantics.
struct ExportProbe {
    /// Real independently owned immutable bytes.
    inner: ComArc<INcBytesAbi>,
    /// Destructor/reentry observations; contains a weak account and a releasable surface.
    probe: Rc<Probe>,
    /// Length becomes inconsistent only after an otherwise complete copy.
    copied: Cell<bool>,
}
// SAFETY: Both local tables use the SDK shared allocation for this exact
// payload. Each byte method borrows it through the same live shared header.
unsafe impl ComObject for ExportProbe {
    const UNKNOWN_VTABLE: &'static NcObjectUnknownVTable = &NcObjectUnknownVTable::ordinary(concat!(module_path!(), "::ExportProbe"));
    const VTABLES: &'static [*const IUnknownVTable] = &[Self::UNKNOWN_VTABLE.as_unknown_ptr(), (&raw const EXPORT_TABLE).cast()];

    unsafe fn borrow_abi_ref<'a>(object: NonNull<c_void>) -> Result<&'a Self, NcStatus> {
        // SAFETY: The matched allocation and live receiver cover the requested borrow.
        Ok(unsafe { __ComSharedInner::<Self>::borrow_ref(object) })
    }
}

impl ExportProbe {
    /// The intrinsic byte interface uses a handwritten table. The SDK owns
    /// allocation, interface selection, weak promotion and final destruction.
    fn create(inner: ComArc<INcBytesAbi>, probe: Rc<Probe>) -> ComArc<INcBytesAbi> {
        // SAFETY: EXPORT_TABLE is registered for this exact shared storage.
        unsafe { __ComSharedInner::into_shared(Self { inner, probe, copied: Cell::new(false) }) }
    }
}
impl Drop for ExportProbe {
    fn drop(&mut self) {
        if let Some(action) = self.probe.publication.export.take() {
            action();
        }
        self.probe.call();
        if let Some(account) = self.probe.account.borrow().upgrade() {
            self.probe.release_bytes.set(account.live_bytes());
            if matches!(self.probe.fault, Fault::ReleaseExport) {
                drop(self.probe.released_surface.borrow_mut().take());
            }
        }
    }
}
/// Exact INcBytes table. All pointers supplied by these tests have matching live storage.
static EXPORT_TABLE: neocogi_com_sdk::INcBytesVTable = neocogi_com_sdk::INcBytesVTable {
    unknown: neocogi_com_sdk::IUnknownVTable { interface_id: &INcBytesAbi::INTERFACE_ID },
    len: export_len,
    byte_at: export_at,
    copy_to: export_copy,
};
/// SAFETY: caller supplies a matching live object and one writable u64 output.
unsafe extern "C" fn export_len(this: *mut core::ffi::c_void, out: *mut u64) -> NcStatus {
    use neocogi_com_sdk::ComBytesExt;
    // SAFETY: EXPORT_TABLE is paired with a borrowed shared ExportProbe allocation.
    let value = unsafe { __ComSharedInner::<ExportProbe>::borrow_ref(NonNull::new_unchecked(this)) };
    value.probe.call();
    match value.inner.len() {
        Ok(len) => {
            unsafe {
                out.write(if matches!(value.probe.fault, Fault::HugeLength) {
                    u64::MAX
                } else if matches!(value.probe.fault, Fault::ChangingLength) && value.copied.get() {
                    len + 4
                } else {
                    len
                });
            }
            neocogi_com_sdk::NC_OK
        }
        Err(e) => e,
    }
}
/// SAFETY: valid COM output and matched live object are provided; the inner exact ABI validates index.
unsafe extern "C" fn export_at(this: *mut core::ffi::c_void, index: u64, out: *mut u8) -> NcStatus {
    // SAFETY: EXPORT_TABLE is paired with a borrowed shared ExportProbe allocation.
    let value = unsafe { __ComSharedInner::<ExportProbe>::borrow_ref(NonNull::new_unchecked(this)) };
    let raw = value.inner.as_raw();
    // SAFETY: The retained byte owner and output satisfy the forwarded byte_at contract.
    unsafe { ((*raw.vtable).byte_at)(raw.object, index, out) }
}
/// SAFETY: caller provides a valid nonoverlapping output of len bytes. Successful
/// forwarding initializes all bytes; an injected error returns before touching output.
unsafe extern "C" fn export_copy(this: *mut core::ffi::c_void, offset: u64, len: u64, out: *mut u8) -> NcStatus {
    // SAFETY: EXPORT_TABLE is paired with a borrowed shared ExportProbe allocation.
    let value = unsafe { __ComSharedInner::<ExportProbe>::borrow_ref(NonNull::new_unchecked(this)) };
    value.probe.call();
    if matches!(value.probe.fault, Fault::CopyError) || value.probe.publication.fail_copy.get() {
        return NC_E_INVALID_ARG;
    }
    let raw = value.inner.as_raw();
    // SAFETY: The caller grants a disjoint destination for the complete forwarded request.
    let status = unsafe { ((*raw.vtable).copy_to)(raw.object, offset, len, out) };
    value.copied.set(true);
    status
}

/// Malformed metadata remains initialized and ABI-valid, exercising value validation.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderLocations))]
struct LocationsProbe {
    /// Chosen bounded or oversized value case.
    fault: Fault,
}
impl IShaderLocations for LocationsProbe {
    fn len(&self) -> ComResult<u32, NcStatus> {
        ComResult::Ok(match self.fault {
            Fault::LocationCount => 17,
            Fault::DuplicateLocation => 2,
            _ => 1,
        })
    }
    fn get(&self, index: u32) -> ComResult<ComArc<IShaderLocationAbi>, NcStatus> {
        ComResult::from_fn(|| {
            if index >= self.len().into_result()? {
                return Err(NC_E_OUT_OF_RANGE);
            }
            ComArc::try_new(LocationProbe {
                fault: self.fault,
                seen: Cell::new(false),
            })
        })
    }
}
/// Independent item owns only numeric wire values, including open-enum unknown tags.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderLocation))]
struct LocationProbe {
    /// The COM getter has a shared receiver. Only the instability test changes its second answer.
    seen: Cell<bool>,
    /// One finite metadata intervention.
    fault: Fault,
}
impl IShaderLocation for LocationProbe {
    fn info(&self) -> ComResult<ShaderLocationInfo, NcStatus> {
        let (first_location, columns, elements) = match self.fault {
            Fault::Aggregate(first, c, n) => (first, c, n),
            Fault::ChangedColumns if self.seen.replace(true) => (0, 2, 1),
            _ => (0, 1, 1),
        };
        ComResult::Ok(ShaderLocationInfo {
            stage: GpuShaderStage::Vertex,
            direction: if matches!(self.fault, Fault::LocationDirection | Fault::OutputFormat) {
                ShaderDirection::Output
            } else {
                ShaderDirection::Input
            },
            location: 0,
            first_location,
            columns,
            elements,
            scalar: match self.fault {
                Fault::LocationEnum => ShaderScalar::from_raw(255),
                Fault::Qualifier(kind, _) => kind,
                _ => ShaderScalar::Float32,
            },
            components: 2,
            vertex_format: match self.fault {
                Fault::VertexFormat(format) => Some(format),
                Fault::ChangedVertexFormat if self.seen.replace(true) => Some(GpuVertexFormat::Snorm8x2),
                Fault::ChangedVertexFormat | Fault::OutputFormat => Some(GpuVertexFormat::Unorm8x2),
                _ => None,
            }
            .into(),
            qualifier: match self.fault {
                Fault::Qualifier(_, q) => q,
                Fault::ChangedQualifier if self.seen.replace(true) => ShaderQualifier::Flat,
                _ => ShaderQualifier::PerspectiveCenter,
            },
        })
    }
}

/// A valid generated tag still has to agree with its scalar family.
#[test]
fn import_checks_each_location_qualifier() {
    use ShaderQualifier as Q;
    for scalar in [ShaderScalar::Float32, ShaderScalar::Uint32, ShaderScalar::Sint32] {
        for qualifier in [Q::Flat, Q::PerspectiveCenter, Q::PerspectiveCentroid] {
            let (mut device, _surface, _) = fixture(NATIVE_TARGET, Fault::Qualifier(scalar, qualifier), 8 * 1024 * 1024);
            let source = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
            let result = device.create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"));
            if scalar != ShaderScalar::Float32 && qualifier != Q::Flat {
                assert_eq!(result.unwrap_err().status, NC_E_INVALID_ARG);
            } else {
                let shader = result.unwrap();
                let snapshot = device.shader_snapshot(shader.as_com_ref()).unwrap();
                assert_eq!(snapshot.artifact.inputs[0].qualifier, qualifier);
            }
            assert_eq!(device.live_bytes().unwrap(), 0);
        }
    }
}

/// Only shader versions keep the compilation report. Final release may drop a surface.
#[test]
fn compilation_report_lives_until_the_last_shader_version_owner() {
    let (mut device, _surface, probe) = fixture(NATIVE_TARGET, Fault::ReleaseReport, 8 * 1024 * 1024);
    let account = device.account().unwrap();
    let core = device.core();
    let source = crate::gpu::source::Bytes::source(SOURCE.as_bytes().to_vec());
    let shader = device
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let version = device.resources().shader(&core, shader.as_com_ref()).unwrap();
    let retained = account.live_bytes();
    let code = version.artifact.byte_len() as u64;
    let receipt = version.receipt();
    drop(shader);
    assert_eq!(device.resources().occupied::<IGpuShaderAbi>(), 0);
    assert_eq!(probe.release_bytes.get(), 0);
    assert_eq!(account.live_bytes(), retained);
    assert!(probe.released_surface.borrow().is_some());
    drop(version);
    assert_eq!(probe.release_bytes.get(), retained);
    assert!(probe.released_surface.borrow().is_none());
    assert_eq!(account.live_bytes(), code);
    drop(receipt);
    assert_eq!(account.live_bytes(), 0);
}
mod link;
