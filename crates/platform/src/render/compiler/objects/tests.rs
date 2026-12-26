//! Exercise the builtin compiler through real writer and program vtables.
use super::*;
use neocogi_com_sdk::ComRef;
use neocogi_platform_contracts::render::shader::{
    ast::{ProgramTables, ProgramView},
    PreparedShader,
};
use std::{cell::Cell, rc::Rc};

/// A reader in front of the native provider observes actual method buffers.
/// The test retains the counter across these shared synchronous COM calls.
#[com_object(persist = false, interfaces(IShaderWriterV2))]
struct InspectingWriter {
    /// Identity advertised before any program is offered.
    profile: ShaderWriterProfile,
    /// Simulate a provider changing its revision after standalone emission.
    change_profile: bool,
    /// Real native-free WGSL implementation.
    inner: ComArc<IShaderWriterV2Abi>,
    /// Total calls and most recent quota seen across the ABI.
    calls: Rc<Cell<(u32, u64)>>,
}
impl IShaderWriterV2 for InspectingWriter {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        let mut profile = self.profile;
        if self.change_profile && self.calls.get().0 != 0 {
            profile.revision = 1;
        }
        ComResult::Ok(profile)
    }
    fn emit_result(
        &self,
        program: ComRef<'_, IShaderProgramV2Abi>,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        limit: u64,
    ) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
        self.calls.set((self.calls.get().0 + 1, limit));
        ComResult::from_fn(|| {
            let (header, rows) = ProgramTables::read(&program)?;
            let view = ProgramView::new(header, &rows)?;
            // This fixture populates all nine buffers and two function rows.
            if view.entry_name() != "fs"
                || header.function_count != 2
                || header.field_count != 1
                || header.resource_count != 1
                || header.operand_count == 0
                || header.local_count == 0
            {
                return Err(NC_E_INVALID_ARG);
            }
            self.inner.emit_result(program, request, assignments, captures, limit).into_result()
        })
    }
}

const SOURCE: &str = "(module (struct Data (v vec4)) (uniform tint Data fragment 0)
  (fn twice ((a vec4)) (returns vec4) (return (+ a a)))
  (fragment fs () (returns vec4 (location 0)) (return (twice (. tint v)))))";

/// Compare one normal admission, a quota refusal and frontend refusal.
/// Successful public output and failure diagnostics survive every provider.
#[test]
fn profiled_writer_observes_each_selected_program_once() {
    let stage = GpuShaderStage::Fragment;
    let target = ShaderTarget::Wgsl;
    let calls = Rc::new(Cell::new((0, 0)));
    let provider = |target, revision| {
        ComArc::<IShaderWriterV2Abi>::new(InspectingWriter {
            change_profile: false,
            profile: ShaderWriterProfile { target, revision },
            inner: crate::assembly::cpu_writer(ShaderTarget::Wgsl).unwrap(),
            calls: calls.clone(),
        })
    };
    assert!(matches!(
        CompilerObject::bind(target, provider(target, PROGRAM_REVISION + 1)),
        Err(NC_E_INVALID_ARG)
    ));
    assert!(matches!(
        CompilerObject::bind(target, provider(ShaderTarget::SpirV, PROGRAM_REVISION)),
        Err(NC_E_INVALID_ARG)
    ));
    assert!(matches!(CompilerObject::bind(target, provider(target, 1)), Err(NC_E_INVALID_ARG)));
    let compiler = ComArc::<ShaderCompilerAbi>::new(CompilerObject::bind(target, provider(target, PROGRAM_REVISION)).unwrap());
    let request = |source: &str, limit: u64| {
        compiler
            .compile_result(
                ShaderCompileRequest { stage, max_output_bytes: limit },
                NcCopyFromBufferOffset::new(0, source.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .into_result()
            .unwrap()
    };
    let bad = request("(", 4096);
    assert_eq!(bad.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
    assert_eq!(calls.get().0, 0);
    let direct = super::super::Compiler::new(target).unwrap().compile(stage, SOURCE, "fs", 4096).unwrap();
    let size = direct.byte_len();
    let report = request(SOURCE, size as u64);
    let expected = if cfg!(feature = "extended-rendering") {
        let selected = super::super::prepare(stage, SOURCE, "fs", size).unwrap();
        selected.view(stage, "fs").unwrap().header().storage().unwrap().decoded_bytes
    } else {
        0
    };
    assert_eq!(u64::from(report.header().into_result().unwrap().program_bytes), expected);
    assert_eq!(calls.get(), (1, (size - 2) as u64));
    let rejected = request(SOURCE, (size - 1) as u64);
    assert_eq!(calls.get(), (2, (size - 3) as u64));
    drop(compiler);
    let specialize = |report: &IShaderCompilationWrapper, kind| {
        report
            .specialize_result(
                ShaderVariantRequest {
                    kind,
                    feedback: neocogi_com_sdk::ComOption::None,
                },
                NcCopyFromBufferOffset::new(0, &[]),
                NcCopyFromBufferOffset::new(0, &[]),
                u64::MAX,
            )
            .into_result()
    };
    assert_eq!(specialize(&rejected, ShaderVariantKind::Raster).err(), Some(NC_E_OUT_OF_RANGE));
    let linked = specialize(&report, ShaderVariantKind::Raster);
    #[cfg(feature = "extended-rendering")]
    let artifact = {
        assert_eq!(Rc::strong_count(&calls), 2);
        assert_eq!(specialize(&report, ShaderVariantKind::Standalone).err(), Some(NC_E_INVALID_ARG));
        let variant = linked.unwrap();
        assert_eq!(calls.get(), (3, (size - 2) as u64));
        // The caller can lower the allowance for a single linked stage.
        // The same unmodified program remains available after rejection.
        let limited = report
            .specialize_result(
                ShaderVariantRequest {
                    kind: ShaderVariantKind::Raster,
                    feedback: neocogi_com_sdk::ComOption::None,
                },
                NcCopyFromBufferOffset::new(0, &[]),
                NcCopyFromBufferOffset::new(0, &[]),
                1,
            )
            .into_result()
            .unwrap();
        assert_eq!(calls.get(), (4, 1));
        assert_eq!(limited.status().into_result(), Ok(NC_E_OUT_OF_RANGE.code()));
        assert_eq!(limited.code().into_result().err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(variant.status().into_result(), Ok(NC_OK.code()));
        variant.code().into_result().unwrap()
    };
    #[cfg(not(feature = "extended-rendering"))]
    {
        assert_eq!(linked.err(), Some(RENDER_E_UNSUPPORTED));
        assert_eq!(Rc::strong_count(&calls), 1);
    }
    assert_eq!(rejected.status().into_result().unwrap(), NC_E_OUT_OF_RANGE.code());
    assert_eq!(
        rejected.diagnostic().into_result().unwrap().to_string_bounded(4096).unwrap(),
        CompileError::Limit.to_string()
    );
    let imported = PreparedShader::new(report, stage, target, b"fs", size).unwrap().copy().unwrap();
    assert_eq!(Rc::strong_count(&calls), 1);
    #[cfg(feature = "extended-rendering")]
    {
        assert_eq!(artifact.len().unwrap(), (size - 2) as u64);
        let mut bytes = vec![0; size - 2];
        artifact.copy_to(0, &mut bytes).unwrap();
        assert_eq!(bytes, direct.code.wgsl().unwrap().as_bytes());
    }
    assert_eq!(imported.code.wgsl(), direct.code.wgsl());
    assert_eq!(imported.uniforms, direct.uniforms);
    assert_eq!(imported.outputs, direct.outputs);
}

/// The assembly checks the advertised target once. The importer must
/// independently reject a successful report with a different encoding.
#[test]
fn emission_cannot_change_its_profile() {
    let profile = ShaderWriterProfile {
        target: ShaderTarget::SpirV,
        revision: PROGRAM_REVISION,
    };
    let writer = ComArc::<IShaderWriterV2Abi>::new(InspectingWriter {
        profile,
        change_profile: false,
        inner: crate::assembly::cpu_writer(ShaderTarget::Wgsl).unwrap(),
        calls: Rc::new(Cell::new((0, 0))),
    });
    let compiler = CompilerObject::bind(profile.target, writer).unwrap();
    let result = compiler.lower(
        ShaderCompileRequest {
            stage: GpuShaderStage::Fragment,
            max_output_bytes: 4096,
        },
        SOURCE,
        "fs",
    );
    assert!(matches!(result, Err(Failure::Transport(NC_E_INVALID_ARG))));
}

/// A failed writer call has no readable operation report.
#[com_object(persist = false, interfaces(IShaderWriterV2))]
struct Disconnected;
impl IShaderWriterV2 for Disconnected {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        ComResult::Ok(ShaderWriterProfile {
            target: ShaderTarget::Wgsl,
            revision: PROGRAM_REVISION,
        })
    }
    fn emit_result(
        &self,
        _: ComRef<'_, IShaderProgramV2Abi>,
        _: ShaderVariantRequest,
        _: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        _: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        _: u64,
    ) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
        ComResult::Err(neocogi_com_sdk::NC_E_DROPPED)
    }
}

/// A transport failure must not masquerade as a compilation rejection.
#[test]
fn failed_writer_call_propagates_outside_report() {
    let object = CompilerObject::bind(ShaderTarget::Wgsl, ComArc::new(Disconnected)).unwrap();
    let compiler = ComArc::<ShaderCompilerAbi>::new(object);
    let call = compiler.compile_result(
        ShaderCompileRequest {
            stage: GpuShaderStage::Fragment,
            max_output_bytes: 4096,
        },
        NcCopyFromBufferOffset::new(0, SOURCE.as_bytes()),
        NcCopyFromBufferOffset::new(0, b"fs"),
    );
    assert!(matches!(call, ComResult::Err(neocogi_com_sdk::NC_E_DROPPED)));
}

/// An independently acquired writer must enforce the invocation contract
/// even when a caller bypasses the compiler's specialization checks.
#[test]
fn writer_checks_requests_against_imported_programs() {
    let selected = super::super::prepare(GpuShaderStage::Fragment, SOURCE, "fs", 4096).unwrap();
    let program = ComArc::<IShaderProgramV2Abi>::new(selected.program);
    let writer = crate::assembly::cpu_writer(ShaderTarget::Wgsl).unwrap();
    let emit = |kind, offset, rows: &[ShaderVaryingAssignment], captures: &[GpuFeedbackVarying]| {
        writer
            .emit_result(
                program.as_com_ref(),
                ShaderVariantRequest {
                    kind,
                    feedback: neocogi_com_sdk::ComOption::None,
                },
                NcCopyFromBufferOffset::new(offset, rows),
                NcCopyFromBufferOffset::new(0, captures),
                selected.available as u64,
            )
            .into_result()
    };
    let assignment = ShaderVaryingAssignment { location: 0, row: 0, component: 0 };
    assert_eq!(emit(ShaderVariantKind::Standalone, 1, &[], &[]).err(), Some(NC_E_INVALID_ARG));
    assert_eq!(emit(ShaderVariantKind::Standalone, 0, &[assignment; 65], &[]).err(), Some(NC_E_OUT_OF_RANGE));
    let linked_error = if cfg!(feature = "extended-rendering") {
        NC_E_INVALID_ARG
    } else {
        RENDER_E_UNSUPPORTED
    };
    for (result, reason) in [
        (emit(ShaderVariantKind::Standalone, 0, &[assignment], &[]), NC_E_INVALID_ARG),
        (emit(ShaderVariantKind::Standalone, 0, &[], &[GpuFeedbackVarying::PointSize]), NC_E_INVALID_ARG),
        (emit(ShaderVariantKind::Raster, 0, &[assignment], &[]), linked_error),
        (emit(ShaderVariantKind::CaptureOnly, 0, &[], &[GpuFeedbackVarying::Position]), linked_error),
    ] {
        let report = result.unwrap();
        assert_eq!(report.status().into_result(), Ok(reason.code()));
        assert_eq!(report.code().into_result().err(), Some(reason));
    }
    assert_eq!(
        emit(ShaderVariantKind::Standalone, 0, &[], &[]).unwrap().status().into_result(),
        Ok(NC_OK.code())
    );
}

/// A changed writer profile rejects further compilations and links before
/// another emission. The independent standalone artifact stays usable.
#[test]
fn changed_profile_rejects_new_work_before_emission() {
    let target = ShaderTarget::Wgsl;
    let calls = Rc::new(Cell::new((0, 0)));
    let writer = ComArc::new(InspectingWriter {
        profile: ShaderWriterProfile { target, revision: PROGRAM_REVISION },
        change_profile: true,
        calls: calls.clone(),
        inner: crate::assembly::cpu_writer(target).unwrap(),
    });
    let compiler = ComArc::<ShaderCompilerAbi>::new(CompilerObject::bind(target, writer).unwrap());
    let compile = || {
        compiler
            .compile_result(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Fragment,
                    max_output_bytes: 4096,
                },
                NcCopyFromBufferOffset::new(0, SOURCE.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .into_result()
    };
    let report = compile().unwrap();
    assert_eq!(compile().err(), Some(NC_E_INVALID_ARG));
    assert_eq!(calls.get().0, 1);
    drop(compiler);
    let result = report.specialize_result(
        ShaderVariantRequest {
            kind: ShaderVariantKind::Raster,
            feedback: neocogi_com_sdk::ComOption::None,
        },
        NcCopyFromBufferOffset::new(0, &[]),
        NcCopyFromBufferOffset::new(0, &[]),
        u64::MAX,
    );
    let expected = if cfg!(feature = "extended-rendering") {
        NC_E_INVALID_ARG
    } else {
        RENDER_E_UNSUPPORTED
    };
    assert_eq!(result.into_result().err(), Some(expected));
    assert_eq!(calls.get().0, 1);
    assert!(!report.code().into_result().unwrap().is_empty().unwrap());
}

/// A caller can hold the raw writer interface without the compiler.
/// At full occupancy it can still capture the original clip position
/// through a second projection with no ordinary output rows.
#[cfg(all(feature = "extended-rendering", any(feature = "vulkan", feature = "glow", feature = "webgl")))]
#[test]
fn writer_validates_feedback_before_emitting_at_the_varying_limit() {
    use GpuFeedbackVarying::{Location, PointSize, Position};
    use neocogi_com_sdk::ComOption;
    let fields = (0..16).map(|i| format!("(v{i} vec4 (location {i}))")).collect::<String>();
    let source = format!(
        "(module (struct S (p vec4 (builtin position)) {fields})
        (vertex vs () (returns S) (return (S (vec4 1.0) {}))))",
        "(vec4 0.5) ".repeat(16)
    );
    let selected = super::super::prepare(GpuShaderStage::Vertex, &source, "vs", 65536).unwrap();
    let program = ComArc::<IShaderProgramV2Abi>::new(selected.program);
    let target = if cfg!(feature = "vulkan") {
        ShaderTarget::SpirV
    } else {
        ShaderTarget::GlslEs300
    };
    let writer = crate::assembly::cpu_writer(target).unwrap();
    let rows = (0..16)
        .map(|row| ShaderVaryingAssignment { location: row, row, component: 0 })
        .collect::<Vec<_>>();
    let mut selectors = (0..16).map(Location).collect::<Vec<_>>();
    let emit = |kind, mode, rows: &[ShaderVaryingAssignment], selectors: &[GpuFeedbackVarying], limit| {
        let variant = writer
            .emit_result(
                program.as_com_ref(),
                ShaderVariantRequest { kind, feedback: ComOption::Some(mode) },
                NcCopyFromBufferOffset::new(0, rows),
                NcCopyFromBufferOffset::new(0, selectors),
                limit,
            )
            .into_result()
            .unwrap();
        variant.status().into_result().unwrap()
    };
    let only = ShaderVariantKind::CaptureOnly;
    let both = ShaderVariantKind::RasterAndCapture;
    let packed = GpuFeedbackMode::Interleaved;
    let separate = GpuFeedbackMode::Separate;
    assert_eq!(emit(both, packed, &rows, &[Position], 65536), NC_E_OUT_OF_RANGE.code());
    assert_eq!(emit(both, packed, &rows[..15], &[Position], 65536), NC_OK.code());
    assert_eq!(emit(only, packed, &[], &[Position], 65536), NC_OK.code());
    assert_eq!(emit(only, packed, &[], &[PointSize], 65536), NC_E_INVALID_ARG.code());
    assert_eq!(emit(only, packed, &[], &[Position, Position], 65536), NC_E_INVALID_ARG.code());
    assert_ne!(emit(only, packed, &[], &[Position], 1), NC_OK.code());
    assert_eq!(emit(only, separate, &rows[..4], &selectors[..4], 65536), NC_OK.code());
    assert_eq!(emit(only, separate, &rows[..5], &selectors[..5], 65536), NC_E_OUT_OF_RANGE.code());
    assert_eq!(emit(only, packed, &rows, &selectors, 65536), NC_OK.code());
    selectors.push(Position);
    assert_eq!(emit(only, packed, &rows, &selectors, 65536), NC_E_OUT_OF_RANGE.code());
}
