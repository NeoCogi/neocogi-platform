//! Real COM calls through the built-in factory and a loaded platform plugin.
#[path = "support/isolation.rs"]
mod isolation;
use isolation::assert_no_bootstrap;
use neocogi_com_sdk::{ComArc, NcCopyFromBufferOffset, ComStringExt, ComBytesExt, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use neocogi_platform_contracts::render::{
    abi::*,
    shader::{ShaderTarget, PreparedShader},
};

/// Position-only vertices require a stage even when all reflection collections are empty.
#[test]
fn static_com_factory_and_owned_reports() {
    let _runtime = neocogi_com_host::initialize_runtime();
    let factory: ComArc<ShaderCompilerFactoryAbi> = ComArc::new(neocogi_platform::render::compiler::Factory);
    let source = b"(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0))))";
    for (target, enabled) in [
        (ShaderTarget::Wgsl, cfg!(any(feature = "wgpu", feature = "test-support"))),
        (ShaderTarget::GlslEs300, cfg!(any(feature = "glow", feature = "webgl"))),
        (ShaderTarget::SpirV, cfg!(feature = "vulkan")),
    ] {
        if !enabled {
            assert!(matches!(
                factory.create(target),
                neocogi_com_sdk::ComResult::Err(neocogi_platform_contracts::render::shader::SHADER_E_TARGET_UNAVAILABLE)
            ));
            continue;
        }
        let compiler = factory.create(target).into_result().unwrap();
        let request = ShaderCompileRequest {
            stage: GpuShaderStage::Vertex,
            max_output_bytes: 4194304,
        };
        let bad = compiler
            .compile_result(request, NcCopyFromBufferOffset::new(0, b"(module"), NcCopyFromBufferOffset::new(0, b"vs"))
            .into_result()
            .unwrap();
        assert_eq!(bad.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
        assert_eq!(bad.header().into_result().err(), Some(NC_E_INVALID_ARG));
        assert_eq!(bad.code().into_result().unwrap_err(), NC_E_INVALID_ARG);
        let diagnostic = bad.diagnostic().into_result().unwrap();
        drop(bad);
        let result = compiler
            .compile(request, NcCopyFromBufferOffset::new(0, source), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let header = result.header().into_result().unwrap();
        assert_eq!(header.stage, GpuShaderStage::Vertex);
        assert_eq!(header.target, target);
        assert!(matches!(
            PreparedShader::new(result.clone(), GpuShaderStage::Fragment, target, b"vs", 4194304),
            Err(NC_E_INVALID_ARG)
        ));
        let prepared = PreparedShader::new(result.clone(), GpuShaderStage::Vertex, target, b"vs", 4194304).unwrap();
        let shader = prepared.copy().unwrap();
        assert_eq!(shader.entry, "vs");
        assert!(shader.inputs.is_empty() && shader.outputs.is_empty() && shader.uniforms.is_empty() && shader.textures.is_empty());
        let code = result.code().into_result().unwrap();
        let inputs = result.inputs().into_result().unwrap();
        assert_eq!(inputs.get(0).into_result().unwrap_err(), NC_E_OUT_OF_RANGE);
        drop((result, prepared, compiler));
        assert!(!code.to_vec().unwrap().is_empty());
        assert!(diagnostic.to_string().unwrap().contains("unclosed parenthesis"));
    }
}

/// Loads one actual platform library and obtains its built-in compiler through QueryInterface.
/// This also exercises executable literals with the min-size profile's Debug formatting disabled.
#[test]
#[ignore = "set NEOCOGI_PLATFORM_DYLIB to the selected platform library"]
fn dynamic_platform_plugin_exposes_its_builtin_compiler() {
    const CHILD: &str = "NEOCOGI_BUILTIN_COMPILER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", "dynamic_platform_plugin_exposes_its_builtin_compiler", "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let path = std::env::var_os("NEOCOGI_PLATFORM_DYLIB").expect("NEOCOGI_PLATFORM_DYLIB must name the final platform shim");
    let bytes = std::fs::metadata(&path).unwrap().len();
    if let Some(limit) = std::env::var_os("NEOCOGI_PLATFORM_SIZE_LIMIT") {
        let limit = limit.to_str().unwrap().parse::<u64>().unwrap();
        assert!(bytes < limit, "platform dylib is {bytes} bytes, expected less than {limit}");
    }
    let runtime = neocogi_com_host::initialize_runtime();
    // SAFETY: Qualification explicitly selects the trusted Cargo-built shim; the host pins it.
    let plugin = unsafe { runtime.load_plugin_library(std::path::PathBuf::from(path)) };
    let backend = std::env::var("NEOCOGI_TEST_BACKEND").unwrap_or_else(|_| "vulkan".into());
    let target = match backend.as_str() {
        "glow" => ShaderTarget::GlslEs300,
        "vulkan" => ShaderTarget::SpirV,
        "wgpu" => ShaderTarget::Wgsl,
        _ => panic!("unknown test backend"),
    };
    assert_eq!(
        plugin.plugin_id(),
        neocogi_com_sdk::guid_from_qualified_name(&format!("neocogi.platform.{backend}"))
    );
    let platform: ComArc<neocogi_platform_contracts::render::platform::PlatformAbi> = plugin.acquire_root().unwrap();
    let factory = platform.query::<ShaderCompilerFactoryAbi>().unwrap();
    assert_no_bootstrap(&platform.query().unwrap());
    assert_no_bootstrap(&factory.query().unwrap());
    drop(platform);
    // This is a production library even when the test executable has virtual WGSL.
    for other in [ShaderTarget::Wgsl, ShaderTarget::GlslEs300, ShaderTarget::SpirV] {
        if other != target {
            assert_eq!(
                factory.create(other).into_result().err(),
                Some(neocogi_platform_contracts::render::shader::SHADER_E_TARGET_UNAVAILABLE)
            );
        }
    }
    {
        let compiler = factory.create(target).into_result().unwrap();
        assert_no_bootstrap(&compiler.query().unwrap());
        drop(factory);
        // The loaded library's features are independent of this test executable's.
        let python_enabled = std::env::var("NEOCOGI_TEST_SHADER_PYTHON").is_ok_and(|value| value == "1");
        for source in [
            "(module (vertex vs ((p snorm8x4 (location 0))) (returns vec4 (builtin position)) (return (+ p (vec4 0.25 0.5 0.75 1.0)))))",
            "@vertex\ndef vs(p: location[snorm8x4, 0]) -> builtin[vec4, position]:\n    return p + vec4(0.25, 0.5, 0.75, 1.0)\n",
        ] {
            let result = compiler.compile(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Vertex,
                    max_output_bytes: 4194304,
                },
                NcCopyFromBufferOffset::new(0, source.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"vs"),
            );
            if source.starts_with('@') && !python_enabled {
                let error = result.unwrap_err();
                assert_eq!(error.status, NC_E_INVALID_ARG);
                assert!(error.message.contains("disabled") && error.message.contains("shader-python"), "{error}");
                continue;
            }
            let result = result.unwrap();
            assert_no_bootstrap(&result.query().unwrap());
            let header = result.header().into_result().unwrap();
            assert_eq!(header.stage, GpuShaderStage::Vertex);
            assert_eq!(header.target, target);
            let shader = PreparedShader::new(result, GpuShaderStage::Vertex, target, b"vs", 4194304)
                .unwrap()
                .copy()
                .unwrap();
            assert_eq!(header.revision, 3);
            assert_eq!(shader.inputs.len(), 1);
            assert_eq!(shader.inputs[0].qualifier, ShaderQualifier::PerspectiveCenter);
            assert_eq!(shader.inputs[0].vertex_format, Some(GpuVertexFormat::Snorm8x4));
            match shader.code {
                neocogi_platform_contracts::render::shader::ShaderCode::Wgsl(s) | neocogi_platform_contracts::render::shader::ShaderCode::GlslEs300(s) => {
                    assert!(s.contains("0.25"))
                }
                neocogi_platform_contracts::render::shader::ShaderCode::SpirV(words) => assert!(words.contains(&0.25f32.to_bits())),
            }
        }
        let error = compiler
            .compile(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Vertex,
                    max_output_bytes: 4194304,
                },
                NcCopyFromBufferOffset::new(0, b"(module (vertex vs () (returns vec4 (builtin position)) (return unknown)))"),
                NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap_err();
        assert_eq!(error.status, NC_E_INVALID_ARG);
        assert!(error.message.contains("unknown value 'unknown'"));
    }
}

/// Both frontend parsers and shared type validation preserve exact original locations across COM.
#[test]
#[cfg(feature = "shader-python")]
fn both_frontends_export_owned_source_diagnostics_through_com() {
    let _runtime = neocogi_com_host::initialize_runtime();
    let factory: ComArc<ShaderCompilerFactoryAbi> = ComArc::new(neocogi_platform::render::compiler::Factory);
    let mut diagnostics = Vec::new();
    for (target, enabled) in [
        (ShaderTarget::Wgsl, cfg!(any(feature = "wgpu", feature = "test-support"))),
        (ShaderTarget::GlslEs300, cfg!(any(feature = "glow", feature = "webgl"))),
        (ShaderTarget::SpirV, cfg!(feature = "vulkan")),
    ] {
        if !enabled {
            continue;
        }
        let compiler = factory.create(target).into_result().unwrap();
        for (source, prefix, detail) in [
            (
                "(module\n  (fragment fs () (returns vec4 (location 0))\n    (return missing)))",
                "3:13:",
                "unknown value 'missing'",
            ),
            (
                "@fragment\ndef fs() -> location[vec4, 0]:\n    return missing\n",
                "3:12:",
                "unknown value 'missing'",
            ),
            ("@fragment\ndef fs() -> location[vec4, 0]:\n\treturn vec4(1.0)\n", "3:1:", "tabs"),
            ("(module", "1:1:", "unclosed parenthesis"),
        ] {
            let result = compiler
                .compile_result(
                    ShaderCompileRequest {
                        stage: GpuShaderStage::Fragment,
                        max_output_bytes: 4194304,
                    },
                    NcCopyFromBufferOffset::new(0, source.as_bytes()),
                    NcCopyFromBufferOffset::new(0, b"fs"),
                )
                .into_result()
                .unwrap();
            assert_eq!(result.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
            assert_eq!(result.code().into_result().unwrap_err(), NC_E_INVALID_ARG);
            diagnostics.push((result.diagnostic().into_result().unwrap(), prefix, detail));
        }
    }
    drop(factory);
    // Each diagnostic remains valid after its result, compiler and factory are released.
    for (diagnostic, prefix, detail) in diagnostics {
        let text = diagnostic.to_string().unwrap();
        assert!(text.starts_with(prefix) && text.contains(detail) && text.contains('^'), "{text}");
    }
}

/// Keep location, token context and caret after releasing a near-limit source
/// together with its report and compiler. The returned text is the only owner.
#[cfg(feature = "test-support")]
#[test]
fn huge_declaration_keeps_useful_owned_diagnostic() {
    let _runtime = neocogi_com_host::initialize_runtime();
    let diagnostic = {
        let source = format!("(module\n (unknown{} item))", "x".repeat(1_000_000));
        let factory: ComArc<ShaderCompilerFactoryAbi> = ComArc::new(neocogi_platform::render::compiler::Factory);
        let compiler = factory.create(ShaderTarget::Wgsl).into_result().unwrap();
        let report = compiler
            .compile_result(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Vertex,
                    max_output_bytes: 4096,
                },
                NcCopyFromBufferOffset::new(0, source.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .into_result()
            .unwrap();
        assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
        report.diagnostic().into_result().unwrap()
    };
    let text = diagnostic.to_string().unwrap();
    assert!(text.starts_with("2:3: unsupported declaration 'unknownxxx"), "{text}");
    assert!(text.ends_with("\n  ^"));
    assert!(text.len() < 512);
}

/// Load the trusted pre-device Glow library in a separate process. Its root
/// has the current IID but its window creation result has the old signature.
/// Reject binding before the old factory can transfer an incompatible object.
#[test]
#[ignore = "set NEOCOGI_PRE_DEVICE_DYLIB to the trusted Glow library built from cfea5f5"]
fn pre_device_platform_is_rejected_before_root_acquisition() {
    reject_old_renderer(
        "pre_device_platform_is_rejected_before_root_acquisition",
        "NEOCOGI_PRE_DEVICE_DYLIB",
        "neocogi.platform.glow",
    );
}

/// The pre-geometry device has a different encoder vtable. Reject it during
/// binding even when both binaries have the same backend and root IID.
#[test]
#[ignore = "set NEOCOGI_PRE_GEOMETRY_DYLIB to the trusted Vulkan library built from d60c234"]
fn pre_geometry_platform_is_rejected_before_root_acquisition() {
    reject_old_renderer(
        "pre_geometry_platform_is_rejected_before_root_acquisition",
        "NEOCOGI_PRE_GEOMETRY_DYLIB",
        "neocogi.platform.vulkan",
    );
}

/// This provider uses group-based resource creation and the old window vtable.
/// Binding must fail before a caller could pass a budget to that vtable.
#[test]
#[ignore = "set NEOCOGI_PRE_BUDGET_DYLIB to the trusted Vulkan library built from ef99176"]
fn pre_budget_platform_is_rejected_before_root_acquisition() {
    reject_old_renderer(
        "pre_budget_platform_is_rejected_before_root_acquisition",
        "NEOCOGI_PRE_BUDGET_DYLIB",
        "neocogi.platform.vulkan",
    );
}

/// The previous renderer and shader schemas share the discovery protocol
/// but expose incompatible layout, reflection and provider signatures.
#[test]
#[ignore = "set NEOCOGI_PRE_DIRECT_DYLIB to the trusted Vulkan library built from 0736dd9"]
fn pre_direct_platform_is_rejected_before_root_acquisition() {
    reject_old_renderer(
        "pre_direct_platform_is_rejected_before_root_acquisition",
        "NEOCOGI_PRE_DIRECT_DYLIB",
        "neocogi.platform.vulkan",
    );
}

/// Give each incompatible module a fresh runtime. Do not acquire its root.
fn reject_old_renderer(test: &str, variable: &str, plugin_name: &str) {
    const CHILD: &str = "NEOCOGI_OLD_RENDERER_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--ignored", "--exact", test, "--nocapture"])
            .env(CHILD, "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let path = std::env::var_os(variable).unwrap_or_else(|| panic!("missing trusted library in {variable}"));
    let runtime = neocogi_com_host::initialize_runtime();
    // SAFETY: the opt-in test uses the known Cargo-built library and the same
    // COM runtime ABI. bind_root checks the signed contract without invoking it.
    let plugin = unsafe { runtime.load_plugin_library(std::path::PathBuf::from(path)) };
    assert_eq!(plugin.plugin_id(), neocogi_com_sdk::guid_from_qualified_name(plugin_name));
    assert_eq!(
        plugin.bind_root::<neocogi_platform_contracts::render::platform::PlatformAbi>().err(),
        Some(neocogi_com_sdk::NC_E_ABI_VERSION)
    );
}
