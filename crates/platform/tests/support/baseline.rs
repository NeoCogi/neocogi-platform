//! Byte-for-byte fixtures from d3cf102 with explicit unit point size and canonical ES varying and resource names.
//! Use the same independent expectations for the direct and generated COM paths.
use super::*;
use neocogi_platform_contracts::render::shader::ShaderCode;
use neocogi_com_sdk::{NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
use neocogi_platform_contracts::render::abi::IShaderCompilationAbi;
use std::fmt::Write;

/// Encounter right shifts before left shifts, unsigned before signed, and vector
/// runtime helpers before scalars. Allocation order must not determine emission.
const HELPERS: &str = "(module
    (fragment fs () (returns vec4 (location 0))
      (let u (>> 10u 1u)) (let i (<< -2 2u))
      (let v (normalize (vec2 0.0))) (let s (sqrt -1.0))
      (return (vec4 v (+ s (f32 i)) (f32 u)))))";

/// Human-readable reflection followed by the exact text or SPIR-V words.
/// Numeric tags keep the format independent of Rust's Debug implementation.
fn snapshot(shader: &Shader) -> String {
    let mut out = format!(
        "{}\nentry {} stage {} target {}\n",
        shader.byte_len(),
        shader.entry,
        shader.stage.raw(),
        shader.code.target().raw()
    );
    for (direction, list) in [("in", &shader.inputs), ("out", &shader.outputs)] {
        for item in list {
            writeln!(
                out,
                "{direction} {} {} {} {}",
                item.location,
                item.shape.kind.raw(),
                item.shape.components,
                item.qualifier.raw()
            )
            .unwrap();
        }
    }
    for item in &shader.uniforms {
        writeln!(out, "uniform {} {} {}", item.slot, item.byte_len, item.gl_block.as_deref().unwrap_or("-")).unwrap();
    }
    for item in &shader.textures {
        writeln!(out, "texture {} {}", item.info.slot, item.gl_name.as_deref().unwrap_or("-")).unwrap();
    }
    match &shader.code {
        ShaderCode::GlslEs300(text) | ShaderCode::Wgsl(text) => out.push_str(text),
        ShaderCode::SpirV(words) => {
            for line in words.chunks(8) {
                for word in line {
                    write!(out, "{word:08x}").unwrap();
                }
                out.push('\n');
            }
        }
    }
    out
}

/// Compile into a report that outlives its compiler. Failed reports are also
/// returned so the caller can distinguish transport and compilation failures.
fn report(target: ShaderTarget, source: &str, stage: GpuShaderStage, entry: &str, budget: usize) -> ComArc<IShaderCompilationAbi> {
    let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
    compiler
        .compile_result(
            ShaderCompileRequest { stage, max_output_bytes: budget as u64 },
            NcCopyFromBufferOffset::new(0, source.as_bytes()),
            NcCopyFromBufferOffset::new(0, entry.as_bytes()),
        )
        .into_result()
        .unwrap()
}

/// Pin the quota to the old writer, including the entry name. Comparing only the
/// two new paths would let a common renumbering change both artifacts silently.
fn check(name: &str, source: &str, stage: GpuShaderStage, entry: &str) {
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let extension = match target {
            ShaderTarget::GlslEs300 => "glsl",
            ShaderTarget::SpirV => "spv",
            ShaderTarget::Wgsl => "wgsl",
            _ => unreachable!(),
        };
        // Native Vulkan view mapping restores byte-for-byte agreement
        // with the compact shader for this level-zero texture program.
        let name = if cfg!(feature = "extended-rendering") && target != ShaderTarget::SpirV && name == "fragment" {
            "fragment_extended"
        } else {
            name
        };
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/support/baseline/{name}.{extension}.txt"));
        let reference = std::fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        let cap: usize = reference.lines().next().unwrap().parse().unwrap();
        let direct = compiler.compile(stage, source, entry, cap).unwrap();
        assert_eq!(snapshot(&direct), reference, "{name}.{extension} direct");
        let result = report(target, source, stage, entry, cap);
        let imported = PreparedShader::new(result, stage, target, entry.as_bytes(), cap).unwrap().copy().unwrap();
        assert_eq!(snapshot(&imported), reference, "{name}.{extension} COM");
        assert!(matches!(compiler.compile(stage, source, entry, cap - 1), Err(CompileError::Limit)));
        let rejected = report(target, source, stage, entry, cap - 1);
        assert_eq!(rejected.status().into_result().unwrap(), NC_E_OUT_OF_RANGE.code());
        assert_eq!(rejected.code().into_result().err(), Some(NC_E_OUT_OF_RANGE));
    }
}

/// Unselected functions on both sides of the vertex entry reserve SPIR-V IDs.
/// The fragment entry retains sparse resource and function ordinals.
#[test]
fn sparse_declarations_and_helper_order() {
    check("vertex", TEXTURED, GpuShaderStage::Vertex, "vs");
    check("fragment", TEXTURED, GpuShaderStage::Fragment, "fs");
    check("projection", PROJECTED, GpuShaderStage::Fragment, "fs");
    check("helpers", HELPERS, GpuShaderStage::Fragment, "fs");
}

/// A mutation after copying a composite must not change the captured value.
#[cfg(feature = "test-support")]
#[test]
fn captured_array() {
    let case = neocogi_platform::gpu::testing::optimization::cases()
        .into_iter()
        .find(|case| case.name == "private_snapshot_alias")
        .unwrap();
    check("alias", &case.source, GpuShaderStage::Fragment, "fs");
}

/// A dynamic subscript in Python exercises lowering before writer selection.
#[cfg(feature = "shader-python")]
#[test]
fn python_vertex() {
    check("python", include_str!("../../examples/triangle.pysh"), GpuShaderStage::Vertex, "vs");
}

/// Unused declarations must still fail before selection and retain source offsets.
#[test]
fn diagnostics() {
    for (source, expected) in [
        (
            "(module\n  (fn unused () (returns f32) (return missing))\n  (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))",
            "2:39: unknown value 'missing'\n  (fn unused () (returns f32) (return missing))\n                                      ^",
        ),
        #[cfg(feature = "shader-python")]
        (
            "@fragment\ndef fs() -> location[vec4, 0]:\n    return missing\n",
            "3:12: unknown value 'missing'\n    return missing\n           ^",
        ),
    ] {
        for target in targets() {
            let compiler = Compiler::new(target).unwrap();
            let direct = compiler.compile(GpuShaderStage::Fragment, source, "fs", MAX_SHADER_ARTIFACT_BYTES);
            let Err(CompileError::Invalid(text)) = direct else {
                panic!("expected source error")
            };
            assert_eq!(text, expected);
            let failed = report(target, source, GpuShaderStage::Fragment, "fs", MAX_SHADER_ARTIFACT_BYTES);
            assert_eq!(failed.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
            assert_eq!(failed.diagnostic().into_result().unwrap().to_string_bounded(4096).unwrap(), expected);
        }
    }
}

/// Median wall time of nine warmed batches. Both paths include destruction of
/// their result and reuse an existing compiler. COM includes report construction
/// and status lookup but excludes artifact import and external validation.
#[test]
#[ignore = "comparative timing only, run with --nocapture --test-threads=1"]
fn compile_timings() {
    fn median_ns(mut compile: impl FnMut()) -> u128 {
        const BATCH: usize = 100;
        let mut samples = [0; 9];
        for _ in 0..BATCH {
            compile();
        }
        for sample in &mut samples {
            let start = std::time::Instant::now();
            for _ in 0..BATCH {
                compile();
            }
            *sample = start.elapsed().as_nanos() / BATCH as u128;
        }
        samples.sort_unstable();
        samples[4]
    }

    // Both the direct and generated paths must use the same enabled dialects.
    const SOURCES: &[(&str, &str)] = &[
        ("sexp", TEXTURED),
        #[cfg(feature = "shader-python")]
        ("python", include_str!("../../examples/triangle.pysh")),
    ];
    for target in targets() {
        let direct = Compiler::new(target).unwrap();
        let com: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
        for &(name, source) in SOURCES {
            let stage = GpuShaderStage::Vertex;
            let rust_ns = median_ns(|| {
                std::hint::black_box(direct.compile(stage, source, "vs", MAX_SHADER_ARTIFACT_BYTES).unwrap());
            });
            let com_ns = median_ns(|| {
                let result = com
                    .compile_result(
                        ShaderCompileRequest {
                            stage,
                            max_output_bytes: MAX_SHADER_ARTIFACT_BYTES as u64,
                        },
                        NcCopyFromBufferOffset::new(0, source.as_bytes()),
                        NcCopyFromBufferOffset::new(0, b"vs"),
                    )
                    .into_result()
                    .unwrap();
                assert_eq!(result.status().into_result().unwrap(), NC_OK.code());
            });
            println!("{name} target={} rust_ns={rust_ns} com_ns={com_ns}", target.raw());
        }
    }
}
