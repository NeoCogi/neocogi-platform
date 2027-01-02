//! Private assembly tests exercise real shared owner slots and exclusive results.
use super::*;
use neocogi_com_sdk::{NC_E_DROPPED, NC_OK};

/// Offers a plausible profile with independently controlled writer responses.
#[com_object(persist = false, interfaces(IRenderBackend, IShaderWriterV3))]
struct Probe {
    /// Deliberately separate declarations expose disagreement before native work.
    backend: BackendProfile,
    /// Either a completed profile or a transport failure.
    writer: Result<ShaderWriterProfile, NcStatus>,
}

/// A backend without the mandatory second projection.
#[com_object(persist = false, interfaces(IRenderBackend))]
struct Missing;
impl IRenderBackend for Missing {
    fn profile(&self) -> ComResult<BackendProfile, NcStatus> {
        ComResult::Ok(profile())
    }
    fn open_result(&self, _: SharedBorrow<'_, IDrawableAbi>, _: SharedBorrow<'_, ShaderCompilerAbi>) -> ComResult<ComBox<IRenderDeviceResultAbi>, NcStatus> {
        panic!("native setup during activation")
    }
}
impl IRenderBackend for Probe {
    fn profile(&self) -> ComResult<BackendProfile, NcStatus> {
        ComResult::Ok(self.backend)
    }
    fn open_result(&self, _: SharedBorrow<'_, IDrawableAbi>, _: SharedBorrow<'_, ShaderCompilerAbi>) -> ComResult<ComBox<IRenderDeviceResultAbi>, NcStatus> {
        panic!("native setup during activation")
    }
}
impl IShaderWriterV3 for Probe {
    fn writer_profile(&self) -> ComResult<ShaderWriterProfile, NcStatus> {
        self.writer.into()
    }
    fn emit_result(
        &self,
        _: ComRef<'_, IShaderProgramV3Abi>,
        _: ShaderVariantRequest,
        _: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        _: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        _: u64,
    ) -> ComResult<ComArc<IShaderEmissionAbi>, NcStatus> {
        panic!("unexpected emission during activation")
    }
}

/// Select a registered factory independently from the caller's supplied projection.
fn bind(selected: ComArc<IRenderBackendAbi>, offered: &ComArc<IRenderBackendAbi>) -> Result<ComBox<IPlatformBindingResultAbi>, NcStatus> {
    let assembly: ComArc<IPlatformAssemblyAbi> = ComArc::new(Assembly { gate: Gate::default(), selected });
    assembly.bind_result(SharedBorrow::from_arc(offered)).into_result()
}

/// A mismatch must yield a stable rejection even across repeated take attempts.
fn rejects(selected: ComArc<IRenderBackendAbi>, offered: &ComArc<IRenderBackendAbi>, status: NcStatus) {
    let mut report = bind(selected, offered).unwrap();
    for _ in 0..2 {
        assert_eq!(report.status().into_result().unwrap(), status.code());
        assert_eq!(report.take_platform().into_result().err(), Some(status));
    }
}

/// Choose a different known tag regardless of CPU-only feature selection.
fn other() -> ShaderTarget {
    if profile().writer.target == ShaderTarget::Wgsl {
        ShaderTarget::SpirV
    } else {
        ShaderTarget::Wgsl
    }
}

/// Correct backend metadata cannot authorize a missing or different writer.
/// Distinguish malformed service composition from an unreadable projection.
#[test]
fn independent_profiles_and_identity_precede_any_native_calls() {
    let expected = profile();
    let wrong_target = ShaderWriterProfile { target: other(), ..expected.writer };
    let wrong_revision = ShaderWriterProfile {
        revision: PROGRAM_REVISION + 1,
        ..expected.writer
    };
    let obsolete = ShaderWriterProfile { revision: 2, ..expected.writer };
    for writer in [wrong_target, wrong_revision, obsolete] {
        for (backend, writer) in [(expected, writer), (BackendProfile { writer, ..expected }, expected.writer)] {
            let offered: ComArc<IRenderBackendAbi> = ComArc::new(Probe { backend, writer: Ok(writer) });
            rejects(offered.clone(), &offered, NC_E_INVALID_ARG);
        }
    }
    let drawable = if expected.drawable == DrawableRequest::WebGl2 {
        DrawableRequest::VulkanWindow
    } else {
        DrawableRequest::WebGl2
    };
    let wrong: ComArc<IRenderBackendAbi> = ComArc::new(Probe {
        backend: BackendProfile { drawable, ..expected },
        writer: Ok(expected.writer),
    });
    rejects(wrong.clone(), &wrong, NC_E_INVALID_ARG);
    let absent: ComArc<IRenderBackendAbi> = ComArc::new(Missing);
    rejects(absent.clone(), &absent, NC_E_NOINTERFACE);
    let broken: ComArc<IRenderBackendAbi> = ComArc::new(Probe {
        backend: expected,
        writer: Err(NC_E_DROPPED),
    });
    assert_eq!(bind(broken.clone(), &broken).err(), Some(NC_E_DROPPED));
    rejects(builtin(Gate::default()).unwrap(), &builtin(Gate::default()).unwrap(), NC_E_INVALID_ARG);
}

/// Both constructors expose only public services. Each compiler remains
/// usable after activation objects and the application root are gone.
#[test]
fn registered_and_direct_roots_keep_their_factory_private() {
    let gate = Gate::default();
    let backend = builtin(gate.clone()).unwrap();
    let assembly: ComArc<IPlatformAssemblyAbi> = ComArc::new(Assembly { gate, selected: backend.clone() });
    let mut report = assembly.bind_result(SharedBorrow::from_arc(&backend)).into_result().unwrap();
    drop((assembly, backend));
    assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
    let registered = report.take_platform().into_result().unwrap();
    assert_eq!(report.take_platform().into_result().err(), Some(RENDER_E_STATE));
    assert_eq!(report.status().into_result().err(), Some(RENDER_E_STATE));
    drop(report);
    for root in [registered, ComArc::new(PlatformObject::new())] {
        assert!(root.query::<IRenderBackendAbi>().is_err());
        assert!(root.query::<IPlatformAssemblyAbi>().is_err());
        assert!(root.query::<IWindowAttachmentFactoryAbi>().is_err());
        assert!(root.query::<IShaderWriterV3Abi>().is_err());
        let factory = root.query::<ShaderCompilerFactoryAbi>().unwrap();
        let target = profile().writer.target;
        let compiler = factory.create(target).into_result().unwrap();
        drop((root, factory));
        assert!(compiler.query::<IRenderBackendAbi>().is_err());
        assert!(compiler.query::<IShaderWriterV3Abi>().is_err());
        let result = compiler
            .compile(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Fragment,
                    max_output_bytes: 65536,
                },
                NcCopyFromBufferOffset::new(0, b"(module (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .unwrap();
        drop(compiler);
        assert_eq!(result.header().into_result().unwrap().target, target);
    }
}

/// A profiled compiler for a different family cannot enter this device.
#[test]
fn mismatched_device_domain_rejected_before_publication() {
    let mut foreign = profile();
    foreign.writer.target = other();
    assert_eq!(
        crate::gpu::device::backend_driver::validate_target(profile().writer.target, foreign),
        Err(NC_E_INVALID_ARG)
    );
}
