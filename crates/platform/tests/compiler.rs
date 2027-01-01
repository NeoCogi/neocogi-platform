//! Schema-generated COM calls verify format selection, ownership and exact quotas.
use neocogi_com_sdk::{ComArc, ComInterface, ComBytesExt, ComStringExt, NcCopyFromBufferOffset, NC_OK, NC_E_INVALID_ARG, NC_E_NOINTERFACE, NC_E_OUT_OF_RANGE};
use neocogi_platform::{
    render::compiler::{Compiler, CompilerObject, Diagnostic},
    render::abi::GpuShaderStage,
    render::shader::{self, PreparedShader, ShaderTarget},
};

// The contracts crate compiles these generated callers independently of the implementation.
use neocogi_platform_contracts::render::abi as gpu_contracts;

const SOURCE: &str = r#"(module
  (struct U (value vec4))
  (uniform u U vertex 0)
  (vertex vs ((p vec2 (location 0))) (returns vec4 (builtin position))
    (return (+ (vec4 p 0.25 1.0) (. u value)))))"#;

/// Build flags determine availability, while each compiler instance retains its renderer-selected representation.
fn targets() -> Vec<ShaderTarget> {
    let mut values = vec![ShaderTarget::Wgsl];
    if cfg!(feature = "vulkan") {
        values.push(ShaderTarget::SpirV);
    }
    if cfg!(any(feature = "glow", feature = "webgl")) {
        values.push(ShaderTarget::GlslEs300);
    }
    values
}

/// Uses the contracts crate's generated caller against the separate renderer implementation.
fn compile(stage: GpuShaderStage, target: ShaderTarget, source: &str, entry: &str, cap: u64) -> ComArc<gpu_contracts::IShaderCompilationAbi> {
    let root: ComArc<gpu_contracts::ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
    root.compile_result(
        gpu_contracts::ShaderCompileRequest { stage, max_output_bytes: cap },
        NcCopyFromBufferOffset::new(0, source.as_bytes()),
        NcCopyFromBufferOffset::new(0, entry.as_bytes()),
    )
    .into_result()
    .unwrap()
}

/// Only selected code is exported; independently retained code/items outlive report and root.
#[test]
fn exactly_one_owned_format_and_target_specific_names() {
    for target in targets() {
        let report = compile(GpuShaderStage::Vertex, target, SOURCE, "vs", 4194304);
        assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
        let header = report.header().into_result().unwrap();
        assert_eq!(header.stage, GpuShaderStage::Vertex);
        assert_eq!(header.target, target);
        let entry = report.entry_point().into_result().unwrap();
        let code = report.code().into_result().unwrap();
        let inputs = report.inputs().into_result().unwrap();
        let uniforms = report.uniforms().into_result().unwrap();
        drop(report);
        assert_eq!(entry.to_string().unwrap(), "vs");
        assert_eq!(inputs.len().into_result().unwrap(), 1);
        assert_eq!(uniforms.len().into_result().unwrap(), 1);
        assert_eq!(inputs.get(1).into_result().unwrap_err(), NC_E_OUT_OF_RANGE);
        let location = inputs.get(0).into_result().unwrap();
        let uniform = uniforms.get(0).into_result().unwrap();
        drop((inputs, uniforms));
        let bytes = code.to_vec().unwrap();
        assert_eq!(code.len().unwrap(), bytes.len() as u64);
        match target {
            ShaderTarget::Wgsl => {
                assert_eq!(uniform.glsl_block_name().into_result().unwrap_err(), NC_E_NOINTERFACE);
                assert!(String::from_utf8(bytes).unwrap().contains("@vertex"));
            }
            ShaderTarget::SpirV => {
                assert_eq!(uniform.glsl_block_name().into_result().unwrap_err(), NC_E_NOINTERFACE);
                assert_eq!(&bytes[..4], &0x07230203u32.to_le_bytes());
            }
            ShaderTarget::GlslEs300 => {
                let name = uniform.glsl_block_name().into_result().unwrap();
                let text = String::from_utf8(bytes).unwrap();
                assert!(text.starts_with("#version 300 es"));
                assert!(text.contains(&name.to_string().unwrap()));
            }
            _ => unreachable!(),
        }
        assert_eq!(location.info().into_result().unwrap().location, 0);
        assert_eq!(uniform.info().into_result().unwrap().byte_len, 16);
    }
}

/// The source header stays absolute when the diagnostic window moves.
/// Both frontends expose the same text through Rust and the generated COM caller.
#[test]
fn diagnostic_windows_keep_the_token_and_caret_together() {
    let stage = GpuShaderStage::Fragment;
    for (prefix, suffix, line) in [
        ("(module (fragment fs () (returns vec4 (location 0)) (return ", ")))", 1),
        #[cfg(feature = "shader-python")]
        ("@fragment\ndef fs() -> location[vec4, 0]:\n    return ", "\n", 3),
    ] {
        let first = prefix.lines().last().unwrap().len() + 1;
        for column in [first, 159, 160, 161, 162, first + 200] {
            let padding = " ".repeat(column - first);
            let source = format!("{prefix}{padding}missing{suffix}");
            for target in targets() {
                let text = Compiler::new(target)
                    .unwrap()
                    .compile(stage, &source, "fs", shader::MAX_SHADER_ARTIFACT_BYTES)
                    .unwrap_err()
                    .to_string();
                let report = compile(stage, target, &source, "fs", shader::MAX_SHADER_ARTIFACT_BYTES as u64);
                assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
                let diagnostic = report.diagnostic().into_result().unwrap();
                drop(report);
                assert_eq!(diagnostic.to_string_bounded(shader::MAX_DIAGNOSTIC_BYTES).unwrap(), text);
                let mut lines = text.lines();
                assert_eq!(lines.next().unwrap(), format!("{line}:{column}: unknown value 'missing'"));
                let excerpt = lines.next().unwrap();
                assert!(excerpt.len() <= 160 && excerpt.contains("missing"), "{text}");
                assert_eq!(lines.next().unwrap(), format!("{}^", " ".repeat(excerpt.find("missing").unwrap())));
            }
        }
    }
}

/// Offsets are bytes, columns count Unicode scalars, and tabs must align on both lines.
#[test]
fn diagnostic_windows_preserve_utf8_tabs_and_insertion_points() {
    let render = |source: &str, offset| Diagnostic { offset, message: "error".into() }.render(source);
    let source = format!("first\n{}\té!{}", "λ".repeat(210), "β".repeat(200));
    let text = render(&source, source.find('é').unwrap() + 1);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some("2:212: error"));
    let excerpt = lines.next().unwrap();
    assert_eq!(excerpt.chars().count(), 160);
    let (left, _) = excerpt.split_once("\té!").unwrap();
    assert_eq!(lines.next().unwrap(), format!("{}\t^", " ".repeat(left.chars().count())));

    let line = "λ".repeat(200);
    let expected = format!("1:201: error\n{}\n{}^", "λ".repeat(160), " ".repeat(160));
    assert_eq!(render(&format!("{line}\r\nnext"), line.len()), expected);
    assert_eq!(render(&line, usize::MAX), expected);
    assert_eq!(render("end\n", 4), "2:1: error\n\n^");
    assert_eq!(render("", 0), "1:1: error\n\n^");
}

/// Explicit annotations cannot be reinterpreted as inferred values by the shared checker.
#[cfg(feature = "shader-python")]
#[test]
fn python_annotations_are_type_only_even_in_unused_helpers() {
    let source = "@fragment\ndef fs() -> location[vec4, 0]:\n    color = vec4(0.75)\n    result: TYPE\n    return result\n";
    for target in targets() {
        let compile_fragment = |source: &str| compile(GpuShaderStage::Fragment, target, source, "fs", 4194304);
        for annotation in ["color", "color = vec4(0.5)", "false", "Missing"] {
            let report = compile_fragment(&source.replace("TYPE", annotation));
            assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code(), "{annotation} {target:?}");
            let diagnostic = report.diagnostic().into_result().unwrap().to_string().unwrap();
            assert!(diagnostic.starts_with("4:13:") && diagnostic.contains("unknown type"), "{diagnostic}");
            assert_eq!(report.header().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.entry_point().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.code().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.inputs().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.outputs().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.uniforms().into_result().err(), Some(NC_E_INVALID_ARG));
            assert_eq!(report.sampled_textures().into_result().err(), Some(NC_E_INVALID_ARG));
        }
        let valid = source.replace("TYPE", "vec4");
        assert_eq!(compile_fragment(&valid).status().into_result().unwrap(), NC_OK.code());
        for body in ["y: x", "y: Missing", "y: f32\n    y: f32"] {
            let module = format!("def unused(x: f32):\n    {body}\n\n{valid}");
            assert_eq!(compile_fragment(&module).status().into_result().unwrap(), NC_E_INVALID_ARG.code());
        }
        let inferred = "(module (fragment fs () (returns vec4 (location 0)) (let y (vec4 1.0)) (var x y) (return x)))";
        assert_eq!(compile_fragment(inferred).status().into_result().unwrap(), NC_OK.code());
    }
}

/// Parameter copies share the local limit and remain outside all source declaration scopes.
#[cfg(feature = "shader-python")]
#[test]
fn parameter_copies_count_as_locals_and_allow_nested_shadows() {
    let entry = "@fragment\ndef fs() -> location[vec4, 0]:\n    return vec4(f(1.0))\n";
    let prefix = "def f(x: f32) -> f32:\n    x = 0.5\n";
    let nested = format!("{prefix}    x: f32 = x\n    if x > 0.0:\n        x: f32 = x\n        return x\n    return x\n{entry}");
    let locals: String = (0..1022).map(|i| format!("    z{i}: f32\n")).collect();
    let boundary = format!("{prefix}{locals}    return x\n{entry}");
    let excess = format!("{prefix}{locals}    extra: f32\n    return x\n{entry}");
    for target in targets() {
        for source in [&nested, &boundary] {
            let report = compile(GpuShaderStage::Fragment, target, source, "fs", 4194304);
            assert_eq!(
                report.status().into_result().unwrap(),
                NC_OK.code(),
                "{}",
                report.diagnostic().into_result().unwrap().to_string().unwrap()
            );
        }
        let report = compile(GpuShaderStage::Fragment, target, &excess, "fs", 4194304);
        assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
        assert!(report.diagnostic().into_result().unwrap().to_string().unwrap().contains("local variable limit"));
    }
}

/// A nominal report IID paired with a different generated signature fails before dispatch.
#[test]
fn report_requires_the_current_generated_signature() {
    let report = compile(GpuShaderStage::Vertex, ShaderTarget::Wgsl, SOURCE, "vs", 4194304);
    let stale = neocogi_com_sdk::NcInterfaceId {
        iid: gpu_contracts::IShaderCompilationAbi::INTERFACE_ID.iid,
        abi_signature: gpu_contracts::ShaderCompilerAbi::INTERFACE_ID.abi_signature,
    };
    assert_eq!(report.supports_interface_id(&stale).unwrap_err(), neocogi_com_sdk::NC_E_ABI_VERSION);
    assert!(report.query::<gpu_contracts::IShaderCompilationAbi>().is_ok());
}

/// Every output uses the same whole-module admission, including unused forbidden declarations.
#[test]
fn complete_module_profile_admission_precedes_selected_exports() {
    for target in targets() {
        for case in shader::testing::cases() {
            for (stage, entry) in [(GpuShaderStage::Vertex, "selected"), (case.stage, "outside")] {
                let report = compile(stage, target, &case.source, entry, 4194304);
                assert_eq!(
                    report.status().into_result().unwrap(),
                    NC_E_INVALID_ARG.code(),
                    "{} / {entry} / {target:?}",
                    case.name
                );
                assert_eq!(report.header().into_result().err(), Some(NC_E_INVALID_ARG));
                assert_eq!(report.code().into_result().unwrap_err(), NC_E_INVALID_ARG);
            }
        }
        let source = shader::testing::valid_mixed_module();
        for (stage, entry, count) in [(GpuShaderStage::Vertex, "selected", 0), (GpuShaderStage::Fragment, "outside", 1)] {
            let report = compile(stage, target, &source, entry, 4194304);
            assert_eq!(
                report.status().into_result().unwrap(),
                NC_OK.code(),
                "{}",
                report.diagnostic().into_result().unwrap().to_string().unwrap()
            );
            assert_eq!(report.sampled_textures().into_result().unwrap().len().into_result().unwrap(), count);
        }
    }
}

/// Target mismatch is rejected before code import; exact caps charge entry plus selected bytes only.
#[test]
fn exact_selected_payload_limit_and_bounded_snapshot() {
    for target in targets() {
        let report = compile(GpuShaderStage::Vertex, target, SOURCE, "vs", 4194304);
        let entry_len = report.entry_point().into_result().unwrap().byte_len().unwrap();
        let code_len = report.code().into_result().unwrap().len().unwrap();
        let size = usize::try_from(entry_len + code_len).unwrap();
        let report = report.query::<neocogi_platform::render::abi::IShaderCompilationAbi>().unwrap();
        let other = if target == ShaderTarget::Wgsl {
            ShaderTarget::SpirV
        } else {
            ShaderTarget::Wgsl
        };
        assert!(matches!(
            PreparedShader::new(report.clone(), GpuShaderStage::Vertex, other, b"vs", 4194304),
            Err(NC_E_INVALID_ARG)
        ));
        assert!(matches!(
            PreparedShader::new(report.clone(), GpuShaderStage::Vertex, target, b"vs", size - 1),
            Err(NC_E_OUT_OF_RANGE)
        ));
        let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", size).unwrap();
        assert_eq!(prepared.byte_len(), size);
        let artifact = prepared.copy().unwrap();
        assert_eq!(artifact.byte_len(), size);
        assert_eq!(artifact.code.target(), target);
        assert_eq!(
            compile(GpuShaderStage::Vertex, target, SOURCE, "vs", size as u64)
                .status()
                .into_result()
                .unwrap(),
            NC_OK.code()
        );
        assert_eq!(
            compile(GpuShaderStage::Vertex, target, SOURCE, "vs", size as u64 - 1)
                .status()
                .into_result()
                .unwrap(),
            NC_E_OUT_OF_RANGE.code()
        );
    }
}

/// Output selection belongs to construction; malformed wire stages still reject before dispatch.
#[test]
fn unavailable_configurations_and_unknown_wire_stages_reject() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300] {
        if !targets().contains(&target) {
            assert!(matches!(CompilerObject::new(target), Err(shader::SHADER_E_TARGET_UNAVAILABLE)));
        }
    }
    assert!(matches!(CompilerObject::new(ShaderTarget::from_raw(255)), Err(NC_E_INVALID_ARG)));
    let root: ComArc<gpu_contracts::ShaderCompilerAbi> = ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap());
    let result = root.compile_result(
        gpu_contracts::ShaderCompileRequest {
            stage: gpu_contracts::GpuShaderStage::from_raw(255),
            max_output_bytes: 4194304,
        },
        NcCopyFromBufferOffset::new(0, SOURCE.as_bytes()),
        NcCopyFromBufferOffset::new(0, b"vs"),
    );
    assert!(matches!(result, neocogi_com_sdk::ComResult::Err(neocogi_com_sdk::NC_E_INVALID_TAG)));
}

/// Owned failures remain independent of later calls and compiler lifetime for every target.
#[test]
fn rejection_is_complete_and_diagnostics_are_per_call() {
    for target in targets() {
        for (source, entry, cap, expected) in [
            ("invalid", "vs", 4194304, NC_E_INVALID_ARG),
            (SOURCE, "missing", 4194304, NC_E_INVALID_ARG),
            (SOURCE, "vs", 1, NC_E_OUT_OF_RANGE),
        ] {
            let report = compile(GpuShaderStage::Vertex, target, source, entry, cap);
            assert_eq!(report.status().into_result().unwrap(), expected.code());
            assert_eq!(report.header().into_result().err(), Some(expected));
            assert_eq!(report.code().into_result().unwrap_err(), expected);
            let diagnostic = report.diagnostic().into_result().unwrap();
            drop(report);
            assert!(!diagnostic.to_string_bounded(4096).unwrap().is_empty());
        }
        let root: ComArc<neocogi_platform::render::abi::ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
        let request = neocogi_platform::render::abi::ShaderCompileRequest {
            stage: GpuShaderStage::Vertex,
            max_output_bytes: 4194304,
        };
        let error = root
            .compile(request, NcCopyFromBufferOffset::new(0, b"invalid"), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap_err();
        assert_eq!(error.status, NC_E_INVALID_ARG);
        let text = error.message.clone();
        drop(
            root.compile(
                request,
                NcCopyFromBufferOffset::new(0, SOURCE.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"vs"),
            )
            .unwrap(),
        );
        drop(root);
        assert_eq!(error.message, text);
    }
}
