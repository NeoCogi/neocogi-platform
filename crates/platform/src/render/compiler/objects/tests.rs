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
#[com_object(persist = false, interfaces(IShaderWriterV1))]
struct InspectingWriter {
    /// Identity advertised before any program is offered.
    profile: ShaderWriterProfile,
    /// Real native-free WGSL implementation.
    inner: ComArc<IShaderWriterV1Abi>,
    /// Total calls and most recent quota seen across the ABI.
    calls: Rc<Cell<(u32, u64)>>,
}
impl IShaderWriterV1 for InspectingWriter {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        ComResult::Ok(self.profile)
    }
    fn emit_result(&self, program: ComRef<'_, IShaderProgramV1Abi>, limit: u64) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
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
            self.inner.emit_result(program, limit).into_result()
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
        ComArc::<IShaderWriterV1Abi>::new(InspectingWriter {
            profile: ShaderWriterProfile { target, revision },
            inner: crate::assembly::cpu_writer(ShaderTarget::Wgsl).unwrap(),
            calls: calls.clone(),
        })
    };
    assert!(matches!(CompilerObject::bind(target, provider(target, 2)), Err(NC_E_INVALID_ARG)));
    assert!(matches!(CompilerObject::bind(target, provider(ShaderTarget::SpirV, 1)), Err(NC_E_INVALID_ARG)));
    let compiler = ComArc::<ShaderCompilerAbi>::new(CompilerObject::bind(target, provider(target, 1)).unwrap());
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
    assert_eq!(calls.get(), (1, (size - 2) as u64));
    let rejected = request(SOURCE, (size - 1) as u64);
    assert_eq!(calls.get(), (2, (size - 3) as u64));
    drop(compiler);
    assert_eq!(Rc::strong_count(&calls), 1);
    assert_eq!(rejected.status().into_result().unwrap(), NC_E_OUT_OF_RANGE.code());
    assert_eq!(
        rejected.diagnostic().into_result().unwrap().to_string_bounded(4096).unwrap(),
        CompileError::Limit.to_string()
    );
    let imported = PreparedShader::new(report, stage, target, b"fs", size).unwrap().copy().unwrap();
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
    let writer = ComArc::<IShaderWriterV1Abi>::new(InspectingWriter {
        profile,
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
#[com_object(persist = false, interfaces(IShaderWriterV1))]
struct Disconnected;
impl IShaderWriterV1 for Disconnected {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        ComResult::Ok(ShaderWriterProfile {
            target: ShaderTarget::Wgsl,
            revision: PROGRAM_REVISION,
        })
    }
    fn emit_result(&self, _: ComRef<'_, IShaderProgramV1Abi>, _: u64) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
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
