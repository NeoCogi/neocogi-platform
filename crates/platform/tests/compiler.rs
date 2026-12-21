//! Schema-generated COM calls verify format selection, ownership and exact quotas.
use neocogi_com_sdk::{ComArc, ComBytesExt, ComStringExt, NcCopyFromBufferOffset, NC_OK, NC_E_INVALID_ARG, NC_E_NOINTERFACE, NC_E_OUT_OF_RANGE};
use neocogi_platform::{
    render::compiler::CompilerObject,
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
        assert_eq!(report.target().into_result().unwrap().raw(), target.raw());
        let info = report.info().into_result().unwrap();
        assert_eq!(info.target, report.target().into_result().unwrap());
        let inputs = report.inputs().into_result().unwrap();
        assert_eq!(inputs.len().into_result().unwrap(), 1);
        assert_eq!(inputs.get(1).into_result().unwrap_err(), NC_E_OUT_OF_RANGE);
        let location = inputs.get(0).into_result().unwrap();
        let uniforms = report.uniforms().into_result().unwrap();
        let uniform = uniforms.get(0).into_result().unwrap();
        assert_eq!(uniform.info().into_result().unwrap().byte_len, 16);
        assert_eq!(info.uniform_count, uniforms.len().into_result().unwrap());
        match target {
            ShaderTarget::Wgsl => {
                assert_eq!(uniform.glsl_block_name().into_result().unwrap_err(), NC_E_NOINTERFACE);
                let code = report.code().into_result().unwrap();
                assert_eq!(info.code_byte_count, code.len().unwrap());
                drop(report);
                assert!(String::from_utf8(code.to_vec().unwrap()).unwrap().contains("@vertex"));
            }
            ShaderTarget::SpirV => {
                assert_eq!(uniform.glsl_block_name().into_result().unwrap_err(), NC_E_NOINTERFACE);
                let code = report.code().into_result().unwrap();
                assert_eq!(info.code_byte_count, code.len().unwrap());
                drop(report);
                assert_eq!(&code.to_vec().unwrap()[..4], &0x07230203u32.to_le_bytes());
            }
            ShaderTarget::GlslEs300 => {
                let name = uniform.glsl_block_name().into_result().unwrap();
                let code = report.code().into_result().unwrap();
                assert_eq!(info.code_byte_count, code.len().unwrap());
                drop(report);
                let text = String::from_utf8(code.to_vec().unwrap()).unwrap();
                assert!(text.starts_with("#version 300 es"));
                assert!(text.contains(&name.to_string().unwrap()));
            }
            _ => unreachable!(),
        }
        drop((inputs, uniforms));
        assert_eq!(location.info().into_result().unwrap().location, 0);
        assert_eq!(uniform.info().into_result().unwrap().byte_len, 16);
    }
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
        let info = report.info().into_result().unwrap();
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
        let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304).unwrap();
        let size = prepared.byte_len();
        assert_eq!(size as u64, info.entry_point_byte_count + info.code_byte_count);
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
