//! Vertex input annotations cross the selected compiler and writer interfaces.
//! Equivalent value types should yield identical native instructions.
use super::*;
use neocogi_platform::{gpu::compiler::Compiler, render::shader::Shader};

/// Round-trip reflection and both standalone and linked artifacts after
/// dropping the original compiler. The direct path must agree with COM.
fn raster(target: ShaderTarget, source: &str) -> (Shader, Vec<u8>) {
    let stage = GpuShaderStage::Vertex;
    let cap = shader::MAX_SHADER_ARTIFACT_BYTES;
    let report = compile_source(target, source);
    assert_eq!(
        report.status().into_result(),
        Ok(NC_OK.code()),
        "{source}\n{}",
        report.diagnostic().into_result().unwrap().to_string().unwrap()
    );
    assert_eq!(report.header().into_result().unwrap().revision, 3);
    let linked = report
        .specialize_result(
            ShaderVariantRequest {
                kind: ShaderVariantKind::Raster,
                feedback: None.into(),
            },
            NcCopyFromBufferOffset::new(0, &[]),
            NcCopyFromBufferOffset::new(0, &[]),
            cap as u64,
        )
        .into_result()
        .unwrap();
    assert_eq!(linked.status().into_result(), Ok(NC_OK.code()));
    let shader = PreparedShader::new(report, stage, target, b"vs", cap).unwrap().copy().unwrap();
    let direct = Compiler::new(target).unwrap().compile(stage, source, "vs", cap).unwrap();
    assert_eq!(direct.inputs, shader.inputs);
    assert_eq!(direct.outputs, shader.outputs);
    assert_eq!(direct.code, shader.code);
    (shader, linked.code().into_result().unwrap().to_vec().unwrap())
}

/// Test a standalone parameter and a bound member for each spelling. A
/// second legal entry shares the record. Both read the delivered value.
#[test]
fn all_vertex_formats_keep_the_exact_encoding_and_emit_the_delivered_type() {
    for target in [ShaderTarget::GlslEs300, ShaderTarget::SpirV, ShaderTarget::Wgsl]
        .into_iter()
        .filter(|&t| supported(t))
    {
        for format in GpuVertexFormat::ALL {
            let name = format.shader_name().unwrap();
            let info = format.info().unwrap();
            let (scalar, vector) = match info.scalar {
                ShaderScalar::Float32 => ("f32", "vec"),
                ShaderScalar::Uint32 => ("u32", "uvec"),
                ShaderScalar::Sint32 => ("i32", "ivec"),
                _ => panic!("invalid vertex format"),
            };
            let (value_type, sum) = if info.components == 1 {
                (scalar.to_owned(), "(+ a (. r b))")
            } else {
                (format!("{vector}{}", info.components), "(. (+ a (. r b)) x)")
            };
            let sexp = format!(
                "(module
                (struct Record (b {name} (location 15)))
                (vertex other ((r Record)) (returns vec4 (builtin position)) (return (vec4 1.0)))
                (vertex vs ((a {name} (location 3)) (r Record)) (returns vec4 (builtin position))
                    (return (vec4 (f32 {sum})))))"
            );
            let (exact, linked) = raster(target, &sexp);
            let (generic, generic_linked) = raster(target, &sexp.replace(name, &value_type));
            assert_eq!(exact.code, generic.code, "{name}");
            assert_eq!(linked, generic_linked, "{name}");
            assert_eq!(exact.inputs.len(), 2);
            assert_eq!(generic.inputs.len(), 2);
            for (index, location) in [3, 15].into_iter().enumerate() {
                let input = exact.inputs[index];
                assert_eq!(input.location, location);
                assert_eq!(input.first_location, location);
                assert_eq!(input.count(), 1);
                assert_eq!(input.vertex_format, Some(format));
                assert_eq!(input.shape.kind, info.scalar);
                assert_eq!(input.shape.components, info.components);
                assert_eq!(generic.inputs[index], shader::IoLocation { vertex_format: None, ..input });
                if info.scalar != ShaderScalar::Float32 {
                    assert_eq!(input.qualifier, ShaderQualifier::Flat);
                }
            }
            if cfg!(feature = "shader-python") {
                let lane = if info.components == 1 { "" } else { ".x" };
                let python = format!(
                    "class Record:
    b: location[{name}, 15]

@vertex
def other(r: Record) -> builtin[vec4, position]:
    return vec4(1.0)

@vertex
def vs(a: location[{name}, 3], r: Record) -> builtin[vec4, position]:
    return vec4(f32((a + r.b){lane}))
"
                );
                let (translated, translated_linked) = raster(target, &python);
                assert_eq!(exact.inputs, translated.inputs);
                assert_eq!(exact.code, translated.code);
                assert_eq!(linked, translated_linked);
            }
        }
    }
}

/// Exact encodings never propagate to adjacent matrix/array leaves.
#[test]
fn aggregate_origins_survive_mixed_vertex_inputs() {
    let source = "(module (vertex vs ((a (array mat3 2) (location 9)) (b snorm8x4 (location 15)))
        (returns vec4 (builtin position)) (return (+ b (vec4 (index (index a 0) 0) 1.0)))))";
    for target in [ShaderTarget::GlslEs300, ShaderTarget::SpirV, ShaderTarget::Wgsl]
        .into_iter()
        .filter(|&t| supported(t))
    {
        let (shader, _) = raster(target, source);
        assert_eq!(shader.inputs.len(), 7);
        for (index, leaf) in shader.inputs[..6].iter().enumerate() {
            assert_eq!(leaf.location, 9 + index as u32);
            assert_eq!((leaf.first_location, leaf.columns, leaf.elements, leaf.vertex_format), (9, 3, 2, None));
        }
        assert_eq!(shader.inputs[6].vertex_format, Some(GpuVertexFormat::Snorm8x4));
    }
}

/// A rejected declaration must preserve the source location even if the
/// selected entry is valid and cannot reference that declaration.
fn rejected(source: &str, reason: &str) {
    for target in [ShaderTarget::GlslEs300, ShaderTarget::SpirV, ShaderTarget::Wgsl]
        .into_iter()
        .filter(|&t| supported(t))
    {
        let report = compile_source(target, source);
        assert_eq!(report.status().into_result(), Ok(NC_E_INVALID_ARG.code()), "{source}");
        assert_eq!(report.code().into_result().err(), Some(NC_E_INVALID_ARG));
        let text = report.diagnostic().into_result().unwrap().to_string().unwrap();
        assert!(text.contains('^') && text.contains(reason), "{source}\n{text}");
    }
}

/// Test every context capable of introducing a type, including ordinary
/// constructors and helper signatures with no graphics stage.
#[test]
fn reject_non_vertex_uses_before_selection() {
    for (declaration, reason) in [
        ("(struct snorm8x4 (x vec4))", "reserved declaration"),
        (
            "(vertex bad ((n snorm8x3 (location 0))) (returns vec4 (builtin position)) (return (vec4 0.0)))",
            "unknown type",
        ),
        (
            "(vertex bad ((n (array snorm8x4 1) (location 0))) (returns vec4 (builtin position)) (return (vec4 0.0)))",
            "vertex input location",
        ),
        (
            "(vertex bad ((n uint8 (builtin vertex_index))) (returns vec4 (builtin position)) (return (vec4 0.0)))",
            "vertex input location",
        ),
        (
            "(vertex bad ((n uint8x4 (location 1) (interpolate perspective))) (returns vec4 (builtin position)) (return (vec4 0.0)))",
            "integer interpolation",
        ),
        (
            "(vertex bad ((n uint8x4 (location 1))) (returns vec4 (builtin position)) (let x (+ n (ivec4 1))) (return (vec4 0.0)))",
            "binary operand",
        ),
        (
            "(fragment bad ((n snorm8x4 (location 0))) (returns vec4 (location 0)) (return n))",
            "vertex input location",
        ),
        ("(fragment bad () (returns snorm8x4 (location 0)) (return (vec4 0.0)))", "vertex input location"),
        (
            "(fragment bad ((v Input)) (returns vec4 (location 0)) (return (. v n)))",
            "vertex input location",
        ),
        ("(vertex bad ((v Input)) (returns Input) (return v))", "vertex input location"),
        ("(struct Nested (v Input))", "cannot be nested"),
        ("(struct Unbound (n snorm8x4))", "vertex input location"),
        ("(uniform n snorm8x4 vertex 0)", "vertex input location"),
        ("(uniform n Input vertex 0)", "uniform requires"),
        ("(fn bad ((n uint8x4)) (returns void) (return))", "vertex input location"),
        ("(fn bad ((n Input)) (returns void) (return))", "helper signatures"),
        ("(fn bad () (returns void) (var n snorm8x4 (vec4 0.0)) (return))", "vertex input location"),
        ("(fn bad () (returns void) (var n Input) (return))", "local values"),
        ("(fn bad () (returns void) (let n (snorm8x4 1.0)) (return))", "unknown operation"),
        ("(fn bad () (returns void) (let n (Input (vec4 1.0))) (return))", "constructor arguments"),
    ] {
        rejected(
            &format!(
                "(module
            (struct Input (n snorm8x4 (location 1)))
            (vertex vs ((v Input)) (returns vec4 (builtin position)) (return (. v n)))
            {declaration})"
            ),
            reason,
        );
    }
    if cfg!(feature = "shader-python") {
        for (declaration, reason) in [
            ("class snorm8x4:\n    x: vec4", "reserved declaration"),
            ("@fragment\ndef bad(v: Input) -> location[vec4, 0]:\n    return v.n", "vertex input location"),
            ("@fragment\ndef bad() -> location[snorm8x4, 0]:\n    return vec4(0.0)", "vertex input location"),
            ("def bad():\n    x: array[uint8x4, 1]", "vertex input location"),
            ("def bad():\n    x: snorm8x4", "vertex input location"),
            ("def bad():\n    x = snorm8x4(1.0)", "unknown operation"),
            ("def bad():\n    x: Input", "local values"),
        ] {
            rejected(
                &format!(
                    "class Input:
    n: location[snorm8x4, 1]

@vertex
def vs(v: Input) -> builtin[vec4, position]:
    return v.n

{declaration}
"
                ),
                reason,
            );
        }
    }
}
