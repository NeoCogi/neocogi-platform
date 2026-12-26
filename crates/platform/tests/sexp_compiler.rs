//! Exercise typed frontend, independently owned reports, and actual native validators.
use neocogi_com_sdk::{ComArc, ComStringExt, NcCopyFromBufferOffset, NC_OK};
use neocogi_platform::render::compiler::{Compiler, CompileError, CompilerObject};
use neocogi_platform_contracts::render::{
    abi::{GpuShaderStage, ShaderCompileRequest, ShaderCompilerAbi},
    shader::{PreparedShader, Shader, ShaderTarget, MAX_SHADER_ARTIFACT_BYTES},
};

const TRIANGLE: &str = r#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let points ((array vec2 3) (vec2 -0.8 -0.8) (vec2 0.8 -0.8) (vec2 0.0 0.8)))
    (return (vec4 (index points i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.2 0.7 1.0 1.0))))"#;
const TEXTURED: &str = r#"(module
  (struct Camera (transform mat4))
  (struct Tint (color vec4))
  (struct Surface (clip vec4 (builtin position)) (uv vec2 (location 0)))
  (uniform camera Camera vertex 0)
  (uniform tint Tint fragment 0)
  (texture image fragment 0)
  (fn color ((uv vec2)) (returns vec4)
    (return (+ (sample-level image uv 0.0) (* (load image (ivec2 0)) 0.00001))))
  (vertex vs ((p vec3 (location 0)) (uv vec2 (location 1))) (returns Surface)
    (return (Surface (* (. camera transform) (vec4 p 1.0)) uv)))
  (fragment fs ((surface Surface)) (returns vec4 (location 0))
    (return (* (color (. surface uv)) (. tint color)))))"#;

#[path = "support/compilation.rs"]
mod compilation;
use compilation::{compile, targets, validate};

/// Stage-local bindings share one GLSL global namespace only when the program is linked.
#[test]
fn separately_compiled_uniform_blocks_link() {
    let target = ShaderTarget::GlslEs300;
    if !targets().contains(&target) {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let vert = directory.path().join("shader.vert");
    let frag = directory.path().join("shader.frag");
    let vertex = "(module (struct U (p vec4)) (uniform u U vertex 0)
      (vertex vs () (returns vec4 (builtin position)) (return (. u p))))";
    let fragment = "(module (struct U (c vec4)) (uniform u U fragment 0)
      (fragment fs () (returns vec4 (location 0)) (return (. u c))))";
    let indexed = "(module (struct U (c (array vec4 2))) (uniform u U fragment 3)
      (fragment fs () (returns vec4 (location 0)) (return (index (. u c) 1))))";
    for (vs, fs) in [(vertex, fragment), (vertex, indexed), (TEXTURED, TEXTURED)] {
        for (source, stage, entry, path) in [(vs, GpuShaderStage::Vertex, "vs", &vert), (fs, GpuShaderStage::Fragment, "fs", &frag)] {
            let shader = compile_report(target, stage, entry, source);
            std::fs::write(path, shader.code.glsl().unwrap()).unwrap();
        }
        match std::process::Command::new("glslangValidator").arg("-l").arg(&vert).arg(&frag).output() {
            Ok(result) => assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stdout)),
            Err(e) if std::env::var_os("NEOCOGI_SHADER_VALIDATORS").is_none() && e.kind() == std::io::ErrorKind::NotFound => return,
            Err(e) => panic!("glslangValidator: {e}"),
        }
    }
}

#[test]
fn native_artifacts_and_reflection() {
    for target in targets() {
        for source in [TRIANGLE, TEXTURED] {
            for (stage, entry) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
                let shader = compile(target, stage, source, entry);
                validate(&shader);
                if source == TEXTURED {
                    assert_eq!(shader.uniforms.len(), 1);
                    assert_eq!(shader.uniforms[0].byte_len, if stage == GpuShaderStage::Vertex { 64 } else { 16 });
                    assert_eq!(shader.textures.len(), usize::from(stage == GpuShaderStage::Fragment));
                }
            }
        }
    }
}
#[test]
fn selected_payload_has_an_exact_quota() {
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let full = compile(target, GpuShaderStage::Vertex, TRIANGLE, "vs");
        let size = full.byte_len();
        assert!(compiler.compile(GpuShaderStage::Vertex, TRIANGLE, "vs", size).is_ok());
        assert!(matches!(
            compiler.compile(GpuShaderStage::Vertex, TRIANGLE, "vs", size - 1),
            Err(CompileError::Limit)
        ));
    }
}
#[test]
fn structured_control_flow_and_private_writes() {
    let source = r#"(module
  (struct Values (items (array vec4 2)) (indices uvec4))
  (uniform data Values fragment 0)
  (fragment fs () (returns vec4 (location 0))
    (var result vec4)
    (var local (array vec4 2) ((array vec4 2) (vec4 0.25) (vec4 0.75)))
    (set (index local (. (. data indices) x)) (vec4 1.0))
    (var i u32 0u)
    (while
      (< i 2u)
      (if (== i 1u) (then (set i (+ i 1u)) (continue)))
      (set result (+ result (index (. data items) i)))
      (set i (+ i 1u)))
    (if (> (. result x) 0.0) (then (return (+ result (index local 0)))) (else (return (vec4 0.0))))))"#;
    for target in targets() {
        let shader = compile(target, GpuShaderStage::Fragment, source, "fs");
        validate(&shader);
        assert_eq!(shader.uniforms[0].byte_len, 48);
    }
}
#[test]
fn diagnostics_have_source_locations() {
    let Some(target) = targets().first().copied() else {
        return;
    };
    let error = Compiler::new(target)
        .unwrap()
        .compile(
            GpuShaderStage::Vertex,
            "(module\n  (vertex vs () (returns vec4 (builtin position))\n    (return missing)))",
            "vs",
            MAX_SHADER_ARTIFACT_BYTES,
        )
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("3:13:"), "{error}");
    assert!(error.contains("unknown value 'missing'"));
    assert!(error.contains('^'));
}
#[test]
fn invalid_programs_reject_for_every_target() {
    let cases = [
        "(module",
        "(module))",
        "(module (compute c () (returns void) (return)))",
        "(module (struct A (x A)))",
        "(module (struct A (x f32) (x f32)))",
        "(module (uniform u void vertex 0))",
        "(module (struct A (v mat2)) (uniform u A vertex 0))",
        "(module (struct A (v (array f32 2))) (uniform u A vertex 0))",
        "(module (struct A (v (array vec4 1025))) (uniform u A vertex 0))",
        "(module (fn f () (returns f32) (return (f))))",
        "(module (vertex vs () (returns vec4 (builtin position)) (let x 0.0) (set x 1.0) (return (vec4 x))))",
        "(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 (dpdy 1.0)))))",
        "(module (fragment fs () (returns vec4 (location 4)) (return (vec4 1.0))))",
        "(module (vertex vs ((x vec4 (location 16))) (returns vec4 (builtin position)) (return x)))",
        "(module (fn f () (returns f32) (if true (then (return 1.0)))))",
        "(module (fn f () (returns f32) (return (+ 1.0 1u))))",
        "(module (texture t fragment 0) (fragment fs () (returns vec4 (location 0)) (return (load t (vec2 0.0)))))",
        "(module (texture t fragment 0) (fragment fs () (returns vec4 (location 0)) (return (sample-level t (vec2 0.5) 1u))))",
        #[cfg(not(feature = "extended-rendering"))]
        "(module (texture t fragment 0) (fragment fs () (returns vec4 (location 0)) (return (sample-level t (vec2 0.5) (+ 0.0 0.0)))))",
        "(module (texture t vertex 0) (fragment fs () (returns vec4 (location 0)) (return (sample t (vec2 0.5)))))",
        "(module (fn f () (returns void) (break)))",
        "(module (fn f ((p f32 (location 0))) (returns f32) (return p)))",
        "(module (struct Inner (v vec4 (location 0))) (struct Outer (n Inner)) (vertex vs ((p Outer)) (returns vec4 (builtin position)) (return (. (. p n) v))))",
        "(module (struct Bad (v vec4 (location 0) (interpolate flat center))))",
        "(module (struct Bad (v uvec4 (location 0) (interpolate perspective))))",
        "(module (struct Bad (v vec4 (interpolate flat))))",
        "(module (struct Bad (v vec4 (location 0) (interpolate flat) (interpolate flat))))",
    ];
    for target in targets() {
        let c = Compiler::new(target).unwrap();
        for source in cases {
            // A valid unrelated selection prevents missing-entry rejection from masking a validator bug.
            let source = if source.ends_with(')') && source.matches('(').count() == source.matches(')').count() {
                let body = source.strip_suffix(')').unwrap();
                format!("{body} (vertex selected () (returns vec4 (builtin position)) (return (vec4 1.0))))")
            } else {
                source.to_owned()
            };
            let error = c.compile(GpuShaderStage::Vertex, &source, "selected", MAX_SHADER_ARTIFACT_BYTES).unwrap_err();
            assert!(matches!(error, CompileError::Invalid(_)), "{source}: {error}");
            assert!(!error.to_string().contains("requested graphics entry"), "{source}: {error}");
        }
    }
}

/// Covers scalar/vector overloads, conversions, eager selection, and native matrix products.
fn operator_sources() -> Vec<String> {
    let values = [
        "(vec4 (vec3 0.25) 1.0)",
        "(vec4 (vec3 (ivec3 1)) 1.0)",
        "(vec4 (vec3 (uvec3 1u)) 1.0)",
        "(select (vec4 0.0) (vec4 1.0) (< (vec4 0.0) (vec4 1.0)))",
        "(vec4 (f32 (select 0 1 true)))",
        "(vec4 (f32 (select 0u 1u false)))",
        "(select (vec4 0.0) (vec4 1.0) (select false true true))",
        "(select (vec4 0.0) (vec4 1.0) (! (bvec4 false)))",
        "(vec4 (f32 (. (select (ivec2 0) (ivec2 1) (bvec2 true)) x)))",
        "(vec4 (f32 (>> -8 1u)))",
        "(vec4 (f32 (& (^ 8u 2u) 7u)))",
        "(vec4 (f32 (<< 1u 3u)))",
        "(/ (+ (* (vec4 0.25) 2.0) 1.0) 2.0)",
        "(- 1.0 (vec4 0.25))",
        "(vec4 (round 0.5) (fract 0.25) (trunc 0.5) (abs -0.5))",
        "(vec4 (dot (vec3 1.0) (vec3 0.25)))",
        "(vec4 (cross (vec3 1.0 0.0 0.0) (vec3 0.0 1.0 0.0)) 1.0)",
        "(vec4 (normalize (vec3 0.0 0.0 1.0)) 1.0)",
        "(vec4 (reflect (vec3 1.0) (vec3 0.0 1.0 0.0)) 1.0)",
        "(vec4 (length (vec3 0.5)) (distance (vec3 0.0) (vec3 0.5)) (atan2 0.5 1.0) (inverseSqrt 4.0))",
        "(vec4 (sin 0.25) (cos 0.25) (tan 0.25) (asin 0.25))",
        "(vec4 (acos 0.25) (atan 0.25) (exp 0.25) (exp2 0.25))",
        "(vec4 (log 0.25) (log2 0.25) (pow 0.25 2.0) (sqrt 0.25))",
        "(mix (vec4 0.0) (vec4 1.0) (vec4 0.5))",
        "(vec4 (f32 (min 1u 2u)))",
        "(vec4 (f32 (clamp -1 0 1)))",
        "(vec4 (select 0.0 1.0 (&& (all (bvec2 true)) (any (bvec2 true false)))))",
        "(vec4 (* (mat3 (vec3 1.0 0.0 0.0) (vec3 0.0 1.0 0.0) (vec3 0.0 0.0 1.0)) (vec3 0.5)) 1.0)",
        "(vec4 (index (/ (* (mat3 (vec3 1.0) (vec3 1.0) (vec3 1.0)) 2.0) 2.0) 0) 1.0)",
    ];
    values
        .into_iter()
        .map(|value| format!("(module (fragment fs () (returns vec4 (location 0)) (return {value})))"))
        .collect()
}

#[test]
fn operators_and_intrinsics_emit_valid_native_code() {
    for source in operator_sources() {
        for target in targets() {
            validate(&compile(target, GpuShaderStage::Fragment, &source, "fs"));
        }
    }
}

/// Matrix arguments cause helper expansion to insert statements after the image operand.
fn image_sources() -> impl Iterator<Item = String> {
    [
        "(sample image (uv (mat2 (vec2 0.5) (vec2 0.0))))",
        "(sample-level image (uv (mat2 (vec2 0.5) (vec2 0.0))) 0.0)",
        "(load image (coord (mat2 (vec2 0.0) (vec2 0.0))))",
        "(vec4 (f32 (index (dimensions image) 0)))",
        #[cfg(feature = "extended-rendering")]
        "(load image (coord (mat2 (vec2 0.0) (vec2 0.0))) -1)",
        #[cfg(feature = "extended-rendering")]
        "(vec4 (vec2 (dimensions image 4294967295u)) (vec2 (dimensions image -1)))",
        #[cfg(feature = "extended-rendering")]
        "(+ (sample image (vec2 0.5)) (load image (ivec2 0) (. (dimensions image 1) y)))",
        "(+ (sample image (vec2 0.5)) (load image (coord (mat2 (vec2 0.0) (vec2 0.0)))))",
        "(+ (sample image (vec2 0.5)) (vec4 (f32 (index (dimensions image) 0))))",
    ]
    .into_iter()
    .map(|expression| {
        format!(
            "(module (texture image fragment 0)
      (fn uv ((m mat2)) (returns vec2) (return (index m 0)))
      (fn coord ((m mat2)) (returns ivec2) (return (ivec2 (index m 0))))
      (fragment fs () (returns vec4 (location 0)) (return {expression})))"
        )
    })
}

/// A panic inside the generated COM method aborts its process. Isolate each writer and
/// require an explicit completion marker so a misnamed child test cannot silently pass.
#[test]
fn image_resource_survives_operand_expansion() {
    const CHILD: &str = "NEOCOGI_IMAGE_EXPANSION_TARGET";
    if let Ok(index) = std::env::var(CHILD) {
        let target = targets()[index.parse::<usize>().unwrap()];
        for source in image_sources() {
            let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &source);
            assert_eq!(shader.textures.len(), 1);
            let info = shader.textures[0].info;
            assert_eq!(info.slot, 0);
            assert_eq!(info.uses_sample, source.contains("(sample"));
            assert_eq!(info.uses_load, source.contains("(load "));
            assert_eq!(info.uses_dimensions, source.contains("(dimensions "));
            validate(&shader);
        }
        println!("image expansion passed");
        return;
    }
    for (index, target) in targets().into_iter().enumerate() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "image_resource_survives_operand_expansion", "--nocapture"])
            .env(CHILD, index.to_string())
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && log.contains("image expansion passed"),
            "{target:?}: {log}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

/// Both frontends pass literal overloads, concrete signed wrapping and floating endpoints to the same writer.
fn literal_sources() -> impl Iterator<Item = &'static str> {
    let sexp = r#"(module (fragment fs () (returns vec4 (location 0))
        (let first 0.1) (let last 0.9) (let weight 0.5)
        (let bounds (&& (== (+ 2147483647 1) -2147483648) (> 3.4028235e38 1e-45)))
        (return (vec4 (mix 0.1 0.9 0.5) (mix (f32 0.1) (f32 0.9) (f32 0.5))
                      (mix first last weight) (select -0.0 (- -0.0) bounds)))))"#;
    let python = r#"@fragment
def fs() -> location[vec4, 0]:
    first = 0.1
    last = 0.9
    weight = 0.5
    bounds = 2147483647 + 1 == -2147483648 and 3.4028235e38 > 1e-45
    return vec4(mix(0.1, 0.9, 0.5), mix(f32(0.1), f32(0.9), f32(0.5)),
                mix(first, last, weight), select(-0.0, -(-0.0), bounds))
"#;
    [Some(sexp), cfg!(feature = "shader-python").then_some(python)].into_iter().flatten()
}

/// Compiles and imports a real generated report before handing the output to an independent validator.
fn compile_report(target: ShaderTarget, stage: GpuShaderStage, entry: &str, source: &str) -> Shader {
    let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
    let report = compiler
        .compile_result(
            ShaderCompileRequest {
                stage,
                max_output_bytes: MAX_SHADER_ARTIFACT_BYTES as u64,
            },
            NcCopyFromBufferOffset::new(0, source.as_bytes()),
            NcCopyFromBufferOffset::new(0, entry.as_bytes()),
        )
        .into_result()
        .unwrap();
    assert_eq!(
        report.status().into_result().unwrap(),
        NC_OK.code(),
        "{}",
        report.diagnostic().into_result().unwrap().to_string().unwrap()
    );
    PreparedShader::new(report, stage, target, entry.as_bytes(), MAX_SHADER_ARTIFACT_BYTES)
        .unwrap()
        .copy()
        .unwrap()
}

#[test]
fn concrete_literals_validate_through_generated_com() {
    for source in literal_sources() {
        for target in targets() {
            let shader = compile_report(target, GpuShaderStage::Fragment, "fs", source);
            validate(&shader);
            if let Some(text) = shader.code.wgsl() {
                assert!(text.contains("mix(0.1f, 0.9f, 0.5f)"), "{text}");
                assert!(text.contains("2147483647i + 1i"), "{text}");
                assert!(text.contains("i32(-2147483648)"), "{text}");
                assert!(text.contains("-0.0f"), "{text}");
            }
        }
    }
}

/// Require a located source diagnostic and no partial artifact through generated COM.
fn rejected_source(source: &str, reason: &str, location: Option<&str>) {
    for target in targets() {
        let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
        let report = compiler
            .compile_result(
                ShaderCompileRequest {
                    stage: GpuShaderStage::Fragment,
                    max_output_bytes: MAX_SHADER_ARTIFACT_BYTES as u64,
                },
                NcCopyFromBufferOffset::new(0, source.as_bytes()),
                NcCopyFromBufferOffset::new(0, b"fs"),
            )
            .into_result()
            .unwrap();
        assert_ne!(report.status().into_result().unwrap(), NC_OK.code(), "{source}");
        assert!(report.code().into_result().is_err());
        assert!(report.header().into_result().is_err());
        let text = report.diagnostic().into_result().unwrap().to_string().unwrap();
        assert!(text.contains(reason), "{source}\n{text}");
        if let Some(location) = location {
            let column = source.find(location).unwrap() + 1;
            assert!(text.starts_with(&format!("1:{column}:")), "{source}\n{text}");
        }
    }
}

/// S-expression operators take precedence, so no public declaration may hide a call.
#[test]
fn subscript_and_private_spellings_reject_at_the_source_token() {
    for value in ["0.0", "0.5"] {
        let source = format!(
            "(module (fn index ((v vec4) (i i32)) (returns f32) (return {value})) (fragment fs () (returns vec4 (location 0)) (return (vec4 (index (vec4 1.0) 0)))))"
        );
        rejected_source(&source, "reserved for subscripting", Some("index"));
    }
    for declaration in ["(struct index (v vec4))", "(fn index () (returns f32) (return 0.0))"] {
        rejected_source(
            &format!("(module {declaration} (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"),
            "reserved for subscripting",
            Some("index"),
        );
    }
    for form in ["($pass)", "(let x ($call pick))", "(let x ($array 1))", "(let x $private)"] {
        rejected_source(
            &format!("(module (fragment fs () (returns vec4 (location 0)) {form} (return (vec4 1.0))))"),
            "private",
            Some("$"),
        );
    }
    for target in targets() {
        let source = "(module ; $call
          (struct Data (index f32)) (fn pick ((index Data)) (returns f32) (return (. index index)))
          (fragment fs () (returns vec4 (location 0)) (let index (Data 1.0)) (return (vec4 (pick index)))))";
        validate(&compile_report(target, GpuShaderStage::Fragment, "fs", source));
    }
}

/// Names that would read as literals or zero-initialized types cannot declare values.
#[test]
fn ambiguous_values_reject_at_the_binding() {
    for (declaration, name) in [
        ("(fn id ((true bool)) (returns bool) (return true))", "true"),
        ("(fn id ((Later bool)) (returns bool) (return Later)) (struct Later (x i32))", "Later"),
        ("(texture false fragment 0)", "false"),
        ("(struct true (x i32))", "true"),
        ("(struct false (x i32))", "false"),
        (
            "(fn id () (returns vec4) (let vec4 (vec4 1.0)) (var copied vec4) (return copied))",
            "vec4 (vec4",
        ),
        ("(fn id () (returns bool) (var false true) (return false))", "false"),
    ] {
        rejected_source(
            &format!("(module {declaration} (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"),
            "reserved value",
            Some(name),
        );
    }
    #[cfg(feature = "shader-python")]
    rejected_source(
        "@fragment\ndef fs() -> location[vec4, 0]:\n    vec4 = 1.0\n    return vec4(vec4)\n",
        "reserved value",
        None,
    );
    #[cfg(feature = "shader-python")]
    rejected_source(
        "class Value:\n    color: vec4\n\ndef modify(Value: Value) -> vec4:\n    return Value.color\n",
        "reserved value",
        None,
    );
    let legal = "(module (struct Data (true bool)) (fn id ((flag bool)) (returns bool) (return flag))
        (fragment fs () (returns vec4 (location 0)) (var copied vec4) (let v (Data (id false)))
        (return (select copied (vec4 1.0) (. v true)))))";
    for target in targets() {
        validate(&compile_report(target, GpuShaderStage::Fragment, "fs", legal));
    }
}

/// Check the type before optimizing helpers or looking for zero divisors.
#[test]
fn remainder_requires_compatible_integer_lanes() {
    for op in [
        "(% 1.0 0.1)",
        "(% 16777228.0 3.0)",
        "(% 2.0 -0.0)",
        "(% x 0.1)",
        "(% (vec2 x) (vec2 1.0))",
        "(% (. u v) x)",
        "(% (mat2 (vec2 x) (vec2 x)) x)",
    ] {
        let source = format!(
            "(module (struct Data (v f32)) (uniform u Data fragment 0) (fn inactive ((x f32)) (returns f32) (if false (then (let bad {op}))) (return x)) (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"
        );
        rejected_source(&source, "remainder requires integer", Some(op));
    }
    for op in ["(% (uvec2 7u) 4u)", "(% 7u (uvec2 4u))", "(% 7 4u)"] {
        rejected_source(
            &format!("(module (fragment fs () (returns vec4 (location 0)) (let bad {op}) (return (vec4 1.0))))"),
            "binary operand",
            Some(op),
        );
    }
    #[cfg(feature = "shader-python")]
    for stmt in ["x %= 0.1", "y = 16777228.0 % 3.0", "y = vec2(x) % vec2(0.1)"] {
        rejected_source(
            &format!("@fragment\ndef fs() -> location[vec4, 0]:\n    x = 1.0\n    {stmt}\n    return vec4(x)\n"),
            "remainder requires integer",
            None,
        );
    }
}

/// Ill-defined operations fail even inside inactive helpers and untaken branches.
#[test]
fn invalid_arithmetic_rejects_at_the_operation() {
    for op in [
        "(/ 0 0)",
        "(/ -2147483648 -1)",
        "(/ (+ 2147483647 1) -1)",
        "(% 1u 0u)",
        "(/ x zero)",
        "(/ (ivec2 x 1) (ivec2 0 2))",
        "(/ (vec2 2.0) (. (vec3 1.0 -0.0 2.0) zy))",
        "(* 3e38 2.0)",
        "(+ 3e38 3e38)",
        "(/ 3e38 0.1)",
        "(/ 1u (<< 0u 33u))",
        "(u32 -1.0)",
        "(u32 4294967296.0)",
        "(i32 2147483648.0)",
        "(ivec2 (vec2 0.0 -3e38))",
        "(/ (mat2 (vec2 0.0) (vec2 1.0)) 0.0)",
        "(/ 1 (& 6 1))",
        "(/ 1 (~ -1))",
    ] {
        let source = format!(
            "(module (fn unused ((x i32)) (returns i32) (let zero (- 4 4)) (if false (then (let bad {op}))) (return x)) (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))"
        );
        rejected_source(&source, "constant", Some(op));
    }
    #[cfg(feature = "shader-python")]
    for op in ["1 / zero", "-2147483648 / -1", "u32(2) % u32(0)", "3e38 * 2.0", "f32(3.0) / -0.0"] {
        rejected_source(
            &format!("@fragment\ndef fs() -> location[vec4, 0]:\n    zero = 1 - 1\n    bad = {op}\n    return vec4(1.0)\n"),
            "constant",
            None,
        );
    }
}

/// Long immutable chains use resolved local indices. Wrapping, splats
/// and swizzles preserve exactly the lane known at the final use.
#[test]
fn arithmetic_facts_follow_immutable_locals() {
    let mut prefix = String::from("(module (fragment fs () (returns vec4 (location 0)) (let n0 (+ 4294967295u 1u)) ");
    for i in 1..900 {
        prefix.push_str(&format!("(let n{i} n{}) ", i - 1));
    }
    let bad = "(/ 1u (. (uvec2 n899) y))";
    rejected_source(&format!("{prefix}(return (vec4 (f32 {bad})))))"), "constant", Some(bad));
    let good = format!(
        "{prefix}(let q (/ 1u (+ n899 1u))) (let r (% -2147483648 -1))
        (return (vec4 (f32 q) (f32 r) (f32 (i32 -2147483648.0)) (f32 (u32 4294967040.0))))))"
    );
    for target in targets() {
        let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &good);
        if let Some(text) = shader.code.wgsl() {
            assert!(!text.contains("nc_runtime_"));
        }
        validate(&shader);
    }
}

/// Substitution can expose unsupported native constant operations. These
/// programs qualify module creation only, without evaluating invalid domains.
fn runtime_sources() -> [&'static str; 3] {
    [
        "(module (fn divide ((m mat2) (d i32)) (returns i32) (return (/ 1 d)))
         (fragment fs () (returns vec4 (location 0))
         (let q (divide (mat2 (vec2 1.0) (vec2 0.0)) 0)) (return (vec4 (f32 q)))))",
        "(module (fragment fs () (returns vec4 (location 0))
         (let a (sqrt -1.0)) (let b (inverseSqrt 0.0)) (let c (asin 2.0)) (let d (acos 2.0))
         (let e (log -1.0)) (let f (exp 1000.0)) (let g (pow -1.0 0.5))
         (let h (normalize (vec2 0.0))) (let j (dot (vec2 3e38) (vec2 3e38)))
         (let k (clamp 1.0 2.0 0.0)) (let l (cross (vec3 3e38) (vec3 3e38)))
         (let m (mix 3e38 -3e38 3e38)) (let n (distance (vec3 3e38) (vec3 -3e38)))
         (let o (length (vec4 3e38))) (let p (reflect (vec3 3e38) (vec3 3e38)))
         (let q (tan 1.0)) (let r (log2 -1.0)) (let s (exp2 1000.0))
         (return (vec4 a b c d))))",
        "(module (fragment fs () (returns vec4 (location 0))
         (let q (select 0 0 true)) (let u (% 1u (u32 q))) (let v (/ 1.0 (f32 q)))
         (let f (i32 (select 3e38 3e38 false))) (let g (* (mat2 (vec2 3e38) (vec2 0.0)) 3e38))
         (return (vec4 (f32 u) v (f32 f) (f32 (u32 -0.75))))))",
    ]
}

/// The marked operand and its typed identity helper both consume output quota.
#[test]
fn expanded_operands_remain_runtime_values() {
    for source in runtime_sources() {
        for target in targets() {
            let shader = compile_report(target, GpuShaderStage::Fragment, "fs", source);
            validate(&shader);
            if let Some(text) = shader.code.wgsl() {
                assert!(text.contains("fn nc_runtime_"), "{text}");
                let compiler = Compiler::new(target).unwrap();
                assert!(matches!(
                    compiler.compile(GpuShaderStage::Fragment, source, "fs", shader.byte_len() - 1),
                    Err(CompileError::Limit)
                ));
            }
        }
    }
}

/// A member can serve as a vertex attribute and fragment varying. Only
/// varying declarations receive native GL and SPIR-V interpolation flags.
const QUALIFIERS: &str = "(module
    (struct Shared (a vec4 (interpolate perspective centroid) (location 0)) (b u32 (location 1)) (c f32 (location 2) (interpolate flat)))
    (struct Output (position vec4 (builtin position)) (a vec4 (location 0) (interpolate perspective centroid)) (b u32 (location 1)) (c f32 (location 2) (interpolate flat)))
    (vertex vs ((v Shared)) (returns Output) (return (Output (. v a) (. v a) (. v b) (. v c))))
    (fragment fs ((v Shared)) (returns vec4 (location 0)) (return (+ (. v a) (vec4 (+ (f32 (. v b)) (. v c)))))))";

/// Used types reach the writer via a resource array, an expanded helper and
/// an immediate projection of a constructor with no named storage.
const PROJECTED: &str = "(module
    (struct Never (v vec4))
    (struct Item (v vec4))
    (struct Palette (a (array Item 2)))
    (struct Temp (x vec4))
    (uniform colors Palette fragment 0)
    (fn pick ((p Palette)) (returns vec4) (return (. (index (. p a) 0) v)))
    (fragment fs () (returns vec4 (location 0)) (return (. (Temp (pick colors)) x))))";

/// The COM readback and native writer must agree on normalized metadata.
#[test]
fn normalized_qualifiers_link_across_stages() {
    use neocogi_platform_contracts::render::shader::ShaderQualifier as Q;
    for target in targets() {
        let vertex = compile_report(target, GpuShaderStage::Vertex, "vs", QUALIFIERS);
        let fragment = compile_report(target, GpuShaderStage::Fragment, "fs", QUALIFIERS);
        assert_eq!(vertex.outputs, fragment.inputs);
        assert_eq!(vertex.inputs, fragment.inputs);
        assert_eq!(
            fragment.inputs.iter().map(|l| l.qualifier).collect::<Vec<_>>(),
            [Q::PerspectiveCentroid, Q::Flat, Q::Flat]
        );
        assert_eq!(fragment.outputs[0].qualifier, Q::PerspectiveCenter);
        validate(&vertex);
        validate(&fragment);
    }
}

/// A signed value keeps its integer type and flat interpolation through
/// program tables, native emission, and the public reflection arrays.
#[test]
fn signed_locations_preserve_shape_and_require_flat_interpolation() {
    use neocogi_platform_contracts::render::shader::{ShaderQualifier, ShaderScalar};
    for target in targets() {
        for (ty, width) in [("i32", 1), ("ivec2", 2), ("ivec3", 3), ("ivec4", 4)] {
            let scalar = if width == 1 { "v" } else { "(. v x)" };
            let code = format!(
                "(module
                (struct Output (position vec4 (builtin position)) (v {ty} (location 3)))
                (vertex vs ((v {ty} (location 3))) (returns Output) (return (Output (vec4 1.0) v)))
                (fragment fs ((v {ty} (location 3) (interpolate flat))) (returns vec4 (location 0)) (return (vec4 (f32 {scalar})))))"
            );
            let vs = compile_report(target, GpuShaderStage::Vertex, "vs", &code);
            let fs = compile_report(target, GpuShaderStage::Fragment, "fs", &code);
            assert_eq!(vs.inputs, vs.outputs);
            assert_eq!(vs.outputs, fs.inputs);
            let [field] = fs.inputs.as_slice() else {
                panic!("one input");
            };
            assert_eq!(field.location, 3);
            assert_eq!(field.shape.kind, ShaderScalar::Sint32);
            assert_eq!(field.shape.components, width);
            assert_eq!(field.qualifier, ShaderQualifier::Flat);
            validate(&vs);
            validate(&fs);
        }
    }
}

/// Source admission remains global, while text quota covers only the
/// optimized entry and its dependencies, in original declaration order.
#[test]
fn unused_types_take_no_text_quota() {
    let body = "(fragment fs () (returns vec4 (location 0)) (return (vec4 1.0)))";
    let fields = (0..40).map(|i| format!("(f{i} vec4)")).collect::<String>();
    let unused = (0..160).map(|i| format!("(struct S{i} {fields})")).collect::<String>();
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let shader = compile_report(target, GpuShaderStage::Fragment, "fs", PROJECTED);
        validate(&shader);
        if let Some(text) = shader.code.wgsl().or_else(|| shader.code.glsl()) {
            assert!(!text.contains("nc_s0"));
            assert!(text.contains("nc_s1") && text.contains("nc_s2") && text.contains("nc_s3"), "{text}");
        }
        let small = |prefix: &str| {
            compiler
                .compile(GpuShaderStage::Fragment, &format!("(module {prefix} {body})"), "fs", 1024)
                .unwrap()
        };
        let base = small("").code;
        let actual = small(&unused).code;
        assert_eq!(base.wgsl(), actual.wgsl());
        assert_eq!(base.glsl(), actual.glsl());
        assert_eq!(base.spirv(), actual.spirv());
    }
}

/// The Python frontend also validates unselected declarations before projection.
#[cfg(feature = "shader-python")]
#[test]
fn unused_python_locations_are_checked_then_pruned() {
    let entry = "@fragment\ndef fs() -> location[vec4, 0]:\n    return vec4(1.0)\n";
    let source = format!("class Extra:\n    value: location[vec4, 0, perspective, centroid]\n\n{entry}");
    rejected_source(&source.replace("perspective, centroid", "linear"), "unsupported interpolation", None);
    for target in targets() {
        let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &source);
        let base = compile_report(target, GpuShaderStage::Fragment, "fs", entry);
        assert_eq!(shader.code.wgsl(), base.code.wgsl());
        assert_eq!(shader.code.glsl(), base.code.glsl());
        validate(&shader);
    }
}

/// Validates actual generated WGSL through WGPU's native checked module path.
#[test]
#[cfg(feature = "wgpu")]
#[ignore = "requires a native WGPU adapter, including a software adapter"]
fn generated_wgsl_passes_native_module_validation() {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let validate = |source: &str, text: &str| {
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let _module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("generated compiler output"),
            source: wgpu::ShaderSource::Wgsl(text.into()),
        });
        let error = pollster::block_on(scope.pop());
        assert!(error.is_none(), "invalid WGSL for {source}:\n{text}\n{error:?}");
    };
    for source in literal_sources().chain(runtime_sources()) {
        let shader = compile_report(ShaderTarget::Wgsl, GpuShaderStage::Fragment, "fs", source);
        validate(source, shader.code.wgsl().unwrap());
    }
    let mut programs = operator_sources().into_iter().map(|s| (s, GpuShaderStage::Fragment, "fs")).collect::<Vec<_>>();
    programs.push((PROJECTED.into(), GpuShaderStage::Fragment, "fs"));
    #[cfg(feature = "extended-rendering")]
    for (stage, entry) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
        programs.push((PACKED_IO.into(), stage, entry));
        programs.push((MATRIX_IO.into(), stage, entry));
        programs.push((neocogi_platform_contracts::render::shader::testing::array_source(13), stage, entry));
        programs.push((neocogi_platform_contracts::render::shader::testing::binding_source(16, 12, true), stage, entry));
        if stage == GpuShaderStage::Fragment {
            programs.push((neocogi_platform_contracts::render::shader::testing::STRUCTURED_FRAGMENT.into(), stage, entry));
            programs.push((neocogi_platform_contracts::render::shader::testing::OUTPUT_FRAGMENT.into(), stage, entry));
            programs.push((neocogi_platform_contracts::render::shader::testing::MATH_FRAGMENT.into(), stage, entry));
            programs.push((IMAGE_DIMENSIONS.into(), stage, entry));
            programs.push((DEPTH_READS.into(), stage, entry));
            programs.extend(depth_operations().into_iter().filter(|x| x.2).map(|(s, _, _)| (s, stage, entry)));
            programs.push((VOID_CALL.into(), stage, entry));
            programs.push((DISCARD.into(), stage, entry));
            for name in ["fs", "whole", "empty"] {
                programs.push((READS.into(), stage, name));
            }
        }
    }
    for source in [TRIANGLE, TEXTURED, QUALIFIERS] {
        programs.push((source.into(), GpuShaderStage::Vertex, "vs"));
        programs.push((source.into(), GpuShaderStage::Fragment, "fs"));
    }
    programs.extend(image_sources().map(|source| (source, GpuShaderStage::Fragment, "fs")));
    for (source, stage, entry) in programs {
        let shader = compile(ShaderTarget::Wgsl, stage, &source, entry);
        validate(&source, shader.code.wgsl().unwrap());
    }
}

/// Malformed and adversarial source must reject without panicking or escaping parser bounds.
#[test]
fn bounded_reader_rejects_adversarial_forms() {
    let Some(target) = targets().first().copied() else {
        return;
    };
    let compiler = Compiler::new(target).unwrap();
    let mut seed = 0x9e3779b9u32;
    let alphabet = b"() abcdef0123456789;\n@\"'";
    for length in 0..512 {
        let source = (0..length)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                alphabet[seed as usize % alphabet.len()] as char
            })
            .collect::<String>();
        assert!(compiler.compile(GpuShaderStage::Vertex, &source, "vs", MAX_SHADER_ARTIFACT_BYTES).is_err());
    }
    for source in [
        format!("(module {})", "(".repeat(100)),
        format!("(module {})", "x ".repeat(100_001)),
        "(module (struct Huge (items (array (array vec4 4096) 4096))))".into(),
        "(module (texture t fragment 0) (fn helper () (returns void) (return t)))".into(),
        "(module (fragment fs () (returns vec4 (location 0)) (return (vec4 (bvec4 true)))))".into(),
    ] {
        assert!(compiler.compile(GpuShaderStage::Vertex, &source, "vs", MAX_SHADER_ARTIFACT_BYTES).is_err());
    }
}

/// Compact builds deliberately omit the extended uniformity analysis.
#[cfg(not(feature = "extended-rendering"))]
#[test]
fn conditional_derivatives_and_transitive_implicit_samples_reject() {
    for body in [
        "(if true (then (return (vec4 (dpdy 1.0))))) (return (vec4 0.0))",
        "(if true (then (return (vec4 0.0)))) (return (vec4 (dpdy 1.0)))",
        "(var value vec4) (while true (set value (vec4 (dpdx 1.0))) (break)) (return value)",
    ] {
        for target in targets() {
            let source = format!("(module (fragment fs () (returns vec4 (location 0)) {body}))");
            let error = Compiler::new(target)
                .unwrap()
                .compile(GpuShaderStage::Fragment, &source, "fs", MAX_SHADER_ARTIFACT_BYTES)
                .unwrap_err();
            assert!(error.to_string().contains("unconditional control flow"), "{error}");
        }
    }
    for target in targets() {
        let source = r#"(module
  (texture t fragment 0)
  (fn helper () (returns vec4) (return (sample t (vec2 0.5))))
  (fragment fs () (returns vec4 (location 0)) (if true (then (return (helper)))) (return (vec4 0.0))))"#;
        assert!(
            Compiler::new(target)
                .unwrap()
                .compile(GpuShaderStage::Fragment, source, "fs", MAX_SHADER_ARTIFACT_BYTES)
                .unwrap_err()
                .to_string()
                .contains("unconditional control flow")
        );
    }
}

/// The renderer adapts signed window derivatives at the GLSL token boundary.
#[test]
fn es300_emits_standard_derivative_spelling() {
    let target = ShaderTarget::GlslEs300;
    if targets().contains(&target) {
        let source = "(module (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0)) (return (vec4 (dpdy uv) 0.0 1.0))))";
        let shader = compile(target, GpuShaderStage::Fragment, source, "fs");
        let text = shader.code.glsl().unwrap();
        assert_eq!(text.matches("dFdy(").count(), 1, "{text}");
        assert!(!text.contains("dFdyFine") && !text.contains("dFdyCoarse"));
        validate(&shader);
    }
}

#[path = "support/baseline.rs"]
mod baseline;

/// The attribute and fragment output domains stay separate from logical
/// varyings. This uses both a full row and four different interpolation groups.
#[cfg(feature = "extended-rendering")]
const PACKED_IO: &str = r#"(module
  (struct V (clip vec4 (builtin position))
    (uv vec2 (location 1)) (xy vec2 (location 16))
    (centroid vec2 (location 31) (interpolate perspective centroid))
    (a i32 (location 44)) (b u32 (location 63)))
  (vertex vs ((position vec4 (location 15))) (returns V)
    (return (V position (. position xy) (. position zw) (. position xy) 1 2u)))
  (fragment fs ((v V)) (returns vec4 (location 0))
    (return (+ (vec4 (. v uv) (. v xy)) (vec4 (. v centroid) (f32 (. v a)) (f32 (. v b)))))))"#;

/// Verify both public compiler paths and validate the exact emitted bytes.
#[cfg(feature = "extended-rendering")]
#[test]
fn logical_locations_survive_physical_row_packing() {
    for target in targets() {
        for (stage, entry) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
            let direct = compile(target, stage, PACKED_IO, entry);
            let shader = compile_report(target, stage, entry, PACKED_IO);
            assert_eq!(direct.code, shader.code);
            let values = if stage == GpuShaderStage::Vertex {
                assert_eq!(shader.inputs[0].location, 15);
                &shader.outputs
            } else {
                assert_eq!(shader.outputs[0].location, 0);
                &shader.inputs
            };
            assert_eq!(values.iter().map(|v| v.location).collect::<Vec<_>>(), [1, 16, 31, 44, 63]);
            validate(&shader);
            if let Some(text) = shader.code.glsl() {
                assert!(text.contains("nc_varying_63"));
            }
            if let Some(text) = shader.code.wgsl() {
                assert!(text.contains("fn nc_main("));
                assert!(!text.contains("@location(63)"));
            }
        }
        let invalid = PACKED_IO.replace("(location 63)", "(location 64)");
        let compiler = Compiler::new(target).unwrap();
        for source in [
            invalid,
            PACKED_IO.replace("(location 15)", "(location 16)"),
            PACKED_IO.replace("(location 63)", "(location 31)"),
        ] {
            assert!(compiler.compile(GpuShaderStage::Vertex, &source, "vs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        }
    }
}

/// A direct projection and a helper argument have different static uses.
/// The last entry has no live input and keeps its ordinary return value.
#[cfg(feature = "extended-rendering")]
const READS: &str = r#"(module
    (struct Values (first vec4 (location 1)) (second vec4 (location 63)))
    (fn use_all ((v Values)) (returns vec4) (return (+ (. v first) (. v second))))
    (fragment fs ((v Values) (extra vec4 (location 16))) (returns vec4 (location 0))
        (return (. v first)))
    (fragment whole ((v Values)) (returns vec4 (location 0))
        (return (use_all v)))
    (fragment empty ((v Values) (extra vec4 (location 16))) (returns vec4 (location 0))
        (return (vec4 1.0))))"#;

/// Validate shape and metadata at both compiler paths, including an entry
/// whose only live input stays at its original location.
#[cfg(feature = "extended-rendering")]
#[test]
fn fragment_projection_preserves_whole_value_uses() {
    for target in targets() {
        for (entry, ids) in [("fs", &[1][..]), ("whole", &[1, 63]), ("empty", &[])] {
            let shader = compile_report(target, GpuShaderStage::Fragment, entry, READS);
            let direct = compile(target, GpuShaderStage::Fragment, READS, entry);
            assert_eq!(shader.code, direct.code);
            assert_eq!(shader.inputs.iter().map(|i| i.location).collect::<Vec<_>>(), ids);
            validate(&shader);
        }
    }
}

/// Logical matrix columns and a one-element array both require splitting.
/// The fragment indexes the array with a value computed from a live input.
#[cfg(feature = "extended-rendering")]
const MATRIX_IO: &str = r#"(module
    (struct V (p vec4 (builtin position)) (a (array mat3 2) (location 10)) (i (array u32 1) (location 63)))
    (vertex vs ((m mat3 (location 13))) (returns V)
        (return (V (vec4 (index m 0) 1.0) ((array mat3 2) m m) ((array u32 1) 1u))))
    (fragment fs ((v V)) (returns vec4 (location 0))
        (return (vec4 (index (index (. v a) (index (. v i) 0)) 2) 1.0))))"#;

/// Link metadata uses the aggregate origin on every column. Both code paths
/// independently recover the array extent and the attribute's last slot.
#[cfg(feature = "extended-rendering")]
#[test]
fn matrices_and_arrays_retain_their_full_interface_shapes() {
    for target in targets() {
        let vs = compile_report(target, GpuShaderStage::Vertex, "vs", MATRIX_IO);
        let fs = compile_report(target, GpuShaderStage::Fragment, "fs", MATRIX_IO);
        assert_eq!(vs.outputs, fs.inputs);
        assert_eq!(vs.inputs.len(), 3);
        assert_eq!(vs.outputs.len(), 7);
        for (i, l) in vs.inputs.iter().enumerate() {
            assert_eq!(
                (l.location, l.first_location, l.columns, l.elements, l.shape.components),
                (13 + i as u32, 13, 3, 1, 3)
            );
        }
        for (i, l) in vs.outputs[..6].iter().enumerate() {
            assert_eq!(
                (l.location, l.first_location, l.columns, l.elements, l.shape.components),
                (10 + i as u32, 10, 3, 2, 3)
            );
        }
        assert_eq!(vs.outputs[6].location, 63);
        for (stage, entry, report) in [(GpuShaderStage::Vertex, "vs", vs), (GpuShaderStage::Fragment, "fs", fs)] {
            assert_eq!(compile(target, stage, MATRIX_IO, entry).code, report.code);
            validate(&report);
        }
        let compiler = Compiler::new(target).unwrap();
        for invalid in [
            MATRIX_IO.replace("(location 13)", "(location 14)"),
            MATRIX_IO.replace("(location 10)", "(location 59)"),
            MATRIX_IO.replace("(location 63)", "(location 15)"),
            MATRIX_IO.replace("mat3 2", "mat3 0"),
            MATRIX_IO.replace("mat3 2", "mat3 256"),
            MATRIX_IO.replace("(module", "(module (struct Dead (a mat2 (location 1)) (b f32 (location 2)))"),
        ] {
            assert!(
                compiler.compile(GpuShaderStage::Fragment, &invalid, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(),
                "{invalid}"
            );
        }
    }
}

/// Compact receivers and compilers admit only scalar and vector IO.
#[cfg(not(feature = "extended-rendering"))]
#[test]
fn compact_rejects_aggregate_locations_even_in_unused_declarations() {
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for ty in ["mat2", "(array vec2 1)", "(array f32 2)"] {
            let source = format!("(module (struct Unused (a {ty} (location 0))) (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0))))");
            assert!(compiler.compile(GpuShaderStage::Fragment, &source, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        }
    }
}

/// Built-in deductions are based on the selected interface. Attribute
/// and color locations remain independent of the fragment entry flags.
#[test]
fn selected_fragment_builtins_survive_report_import() {
    for target in targets() {
        for (params, p, f) in [
            ("", false, false),
            ("(p vec4 (builtin position))", true, false),
            ("(front bool (builtin front_facing))", false, true),
            ("(p vec4 (builtin position)) (front bool (builtin front_facing))", true, true),
        ] {
            let code = format!("(module (fragment fs ({params}) (returns vec4 (location 0)) (return (vec4 1.0))))");
            let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &code);
            assert_eq!((shader.fragment_position, shader.front_facing), (p, f));
            validate(&shader);
        }
        let shader = compile_report(target, GpuShaderStage::Vertex, "vs", TRIANGLE);
        assert!(!shader.fragment_position && !shader.front_facing);
    }
}

/// Exercise both profiles through static and generated V2 writers. The
/// original module declares both stages in reverse slot order.
#[test]
fn binding_namespaces_admit_exactly_the_profile() {
    use neocogi_platform_contracts::render::shader::{BindingLimits, testing::binding_source};
    let limits = BindingLimits::profile(cfg!(feature = "extended-rendering"));
    let source = binding_source(limits.textures, limits.uniforms, cfg!(feature = "extended-rendering"));
    for target in targets() {
        for (stage, entry) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
            let shader = compile_report(target, stage, entry, &source);
            assert_eq!(shader.textures.len(), limits.textures as usize);
            assert_eq!(shader.uniforms.len(), limits.uniforms as usize);
            assert_eq!(compile(target, stage, &source, entry).code, shader.code);
            validate(&shader);
            for (i, t) in shader.textures.iter().enumerate() {
                assert_eq!(t.info.slot, i as u32);
                if target == ShaderTarget::GlslEs300 {
                    assert_eq!(t.gl_name.as_ref().unwrap(), &format!("nc_{entry}_tex_{i}"));
                }
            }
            for (i, u) in shader.uniforms.iter().enumerate() {
                assert_eq!(u.slot, i as u32);
                if target == ShaderTarget::GlslEs300 {
                    assert_eq!(u.gl_block.as_ref().unwrap(), &format!("nc_{entry}_ubo_{i}"));
                }
            }
        }
        let compiler = Compiler::new(target).unwrap();
        for bad in [
            binding_source(limits.textures + 1, limits.uniforms, cfg!(feature = "extended-rendering")),
            binding_source(limits.textures, limits.uniforms + 1, cfg!(feature = "extended-rendering")),
            source.replace("vertextex1 vertex 1)", "vertextex1 vertex 0)"),
            source.replace("fragmentblock1 U fragment 1)", "fragmentblock1 U fragment 0)"),
        ] {
            assert!(compiler.compile(GpuShaderStage::Vertex, &bad, "vs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        }
    }
}

/// Use flags belong to the selected entry's reachable uses of one declaration.
/// A query introduced by a writer's texel bounds check is not a source query.
#[test]
fn image_operation_flags_track_calls_without_leaking_to_other_slots_or_entries() {
    let source = r#"(module
        (texture full fragment 3)
        (texture sizes fragment 2)
        (texture pixels fragment 1)
        (texture unused fragment 0)
        (fn lookup () (returns vec4) (return (+ (load pixels (ivec2 0)) (load full (ivec2 0)))))
        (fragment other () (returns vec4 (location 0))
            (return (+ (sample pixels (vec2 0.5)) (sample unused (vec2 0.5)))))
        (fragment fs () (returns vec4 (location 0))
            (let extent (+ (dimensions sizes) (dimensions full)))
            (return (+ (+ (lookup) (sample-level full (vec2 0.5) 0.0)) (vec4 (vec2 extent) 0.0 0.0)))))"#;
    for target in targets() {
        let result = compile_report(target, GpuShaderStage::Fragment, "fs", source);
        let ops: Vec<_> = result
            .textures
            .iter()
            .map(|item| {
                let info = item.info;
                (info.slot, info.uses_sample, info.uses_load, info.uses_dimensions)
            })
            .collect();
        assert_eq!(ops, [(1, false, true, false), (2, false, false, true), (3, true, true, true)]);
        validate(&result);
    }
}

/// Validate complete binding spans before reachability and preserve
/// inactive members of a live array through selected V2 serialization.
#[test]
fn paired_arrays_require_disjoint_ranges_and_constant_indices() {
    use neocogi_platform_contracts::render::shader::testing::array_source;
    let src = array_source(13);
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let rejected = |text: &str| {
            assert!(
                compiler.compile(GpuShaderStage::Fragment, text, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(),
                "{text}"
            );
        };
        if !cfg!(feature = "extended-rendering") {
            rejected(&array_source(1));
            continue;
        }
        let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &src);
        assert_eq!(shader.textures.len(), 2);
        let images = &shader.textures[1];
        assert_eq!(images.slots(), 13..16);
        assert!(images.info.uses_load && images.info.uses_sample && !images.info.uses_dimensions);
        if target == ShaderTarget::GlslEs300 {
            assert_eq!(images.gl_name.as_deref(), Some("nc_fs_tex_13"));
            for i in 13..16 {
                assert!(shader.code.glsl().unwrap().contains(&format!("nc_fs_tex_{i}")));
            }
        }
        validate(&shader);
        let full = src
            .replace("images fragment 13 3", "images fragment 0 16")
            .replace("(texture final_image fragment 0)", "")
            .replace("load final_image", "load (index images 15)");
        let shader = compile_report(target, GpuShaderStage::Fragment, "fs", &full);
        assert_eq!(shader.textures[0].slots(), 0..16);
        validate(&shader);
        for fragment in ["14 3", "13 0", "13 4294967295", "4294967295 2", "0 3", "0 17"] {
            rejected(&src.replace("13 3", fragment));
        }
        for element in [
            "-1",
            "3",
            "4294967295u",
            "1.0",
            "(i32 (. (. tint value) x))",
            "(. (ivec2 1 (i32 (. (. tint value) x))) x)",
        ] {
            rejected(&src.replace("(+ 1 1)", element));
        }
        rejected(&src.replace("(index images 0u)", "images"));
        rejected(&src.replace("final_image fragment 0", "final_image fragment 14"));
        rejected(&src.replace("omitted vertex 0", "omitted vertex 15 2"));
    }
}

/// Check both the selected COM report and the native code produced after
/// replacing texture formals with distinct constant array elements.
#[test]
fn opaque_arguments_follow_nested_calls_and_drop_unused_images() {
    let src = r#"(module
        (texture images fragment 1 2)
        (texture unused fragment 0)
        (texture other fragment 3)
        (fn forward ((a texture) (p ivec2) (b texture) (c texture)) (returns vec4)
            (return (combine b (read a p) c p)))
        (fn combine ((x texture) (value vec4) (skip texture) (p ivec2)) (returns vec4)
            (var color value)
            (if (== (. p x) 1) (then (return (sample-level x (vec2 0.5) 0.0))))
            (set color (+ color (read x p)))
            (return color))
        (fn read ((img texture) (coord ivec2)) (returns vec4) (return (load img coord)))
        (fragment fs () (returns vec4 (location 0))
            (return (+ (forward (index images 0) (ivec2 0) other unused)
                       (forward other (ivec2 1) (index images 1) unused)))))"#;
    let singleton = "(module (texture image fragment 0)
        (fn read ((img texture)) (returns vec4) (return (load img (ivec2 0))))
        (fragment fs () (returns vec4 (location 0)) (return (read image))))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(singleton);
            continue;
        }
        validate(&compile_report(target, stage, "fs", singleton));
        let shader = compile_report(target, stage, "fs", src);
        assert_eq!(shader.textures.iter().map(|r| r.slots()).collect::<Vec<_>>(), [1..3, 3..4]);
        assert!(shader.textures.iter().all(|r| r.info.uses_load && r.info.uses_sample));
        validate(&shader);
        reject(&src.replace("unused fragment", "unused vertex"));
        reject(&src.replace("other unused", "other images"));
        reject(&src.replace("(read a p)", "(read p p)"));
        reject(&src.replace("(read a p)", "(read (index a 0) p)"));
        reject(&src.replace("(var color value)", "(let alias skip) (var color value)"));
        reject(&src.replace("(var color value)", "(set skip x) (var color value)"));
        reject(&singleton.replace("fs ()", "fs ((t texture))"));
        reject(&singleton.replace("img texture", "img texture (location 0)"));
        reject(&singleton.replace("img texture", "img (array texture 2)"));
        reject(&singleton.replace("(fn read", "(struct texture (v f32)) (fn read"));
        reject(&singleton.replace("(fn read", "(fn dead ((x texture)) (returns texture) (return x)) (fn read"));
    }
}

/// Forward call, early exit and a texture parameter in a fragment with no color.
const VOID_CALL: &str = "(module
        (texture image fragment 1 2)
        (fragment fs ((p vec2 (location 0))) (returns void)
            (call read (index image 1) p))
        (fn consume ((color vec4)) (returns void)
            (if (< (. color x) 0.0) (then (return))))
        (fn read ((t texture) (p vec2)) (returns void)
            (if (< (. p y) 0.0) (then (return)))
            (call consume (sample-level t p 0.0))))";

/// Output-free fragments may still read inputs, invoke a helper and write
/// depth through fixed-function state. A void result cannot become a value.
#[test]
fn void_fragments_call_helpers_and_keep_live_bindings() {
    let source = VOID_CALL;
    let simple = "(module (fragment fs () (returns void) (return)))";
    let call = "(module (fragment fs () (returns void) (call helper 0.5))
        (fn helper ((a f32)) (returns void) (return)))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let stage = GpuShaderStage::Fragment;
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(simple);
            reject(&call.replace(
                "fs () (returns void) (call helper 0.5)",
                "fs () (returns vec4 (location 0)) (call helper 0.5) (return (vec4 0.0))",
            ));
            continue;
        }
        for text in [simple, call, source] {
            let shader = compile_report(target, stage, "fs", text);
            assert!(shader.outputs.is_empty());
            validate(&shader);
            if text == source {
                assert_eq!(shader.textures[0].slots(), 1..3);
                assert!(shader.textures[0].info.uses_sample);
                assert_eq!(shader.inputs[0].location, 0);
            }
        }
        for replacement in [
            "(call)",
            "(call missing)",
            "(call fs)",
            "(call helper)",
            "(call helper 0)",
            "(let v (helper 0.5))",
            "(return (helper 0.5))",
        ] {
            reject(&call.replace("(call helper 0.5)", replacement));
        }
        reject(&call.replace("(returns void) (return)", "(returns f32) (return a)"));
        reject(&call.replace("(return)", "(call helper a)"));
        reject(&simple.replace("(returns void)", "(returns void (location 0))"));
        reject(&source.replace("sample-level t p 0.0", "sample t p"));
        reject(&source.replace("(texture image fragment", "(texture image vertex"));
        let derivative = call.replace("(returns void) (return)", "(returns void) (let d (dpdx a))");
        validate(&compile_report(target, stage, "fs", &derivative));
        validate(&compile_report(
            target,
            stage,
            "fs",
            &derivative.replace("(call helper 0.5)", "(if true (then (call helper 0.5)))"),
        ));
        reject(
            &derivative
                .replace("fs ()", "fs ((x f32 (location 0)))")
                .replace("(call helper 0.5)", "(if (> x 0.0) (then (call helper 0.5)))"),
        );
        let vertex = derivative.replace(
            "fragment fs () (returns void) (call helper 0.5)",
            "vertex fs () (returns vec4 (builtin position)) (call helper 0.5) (return (vec4 1.0))",
        );
        assert!(compiler.compile(GpuShaderStage::Vertex, &vertex, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        assert!(
            compiler
                .compile(GpuShaderStage::Vertex, &simple.replace("fragment", "vertex"), "fs", MAX_SHADER_ARTIFACT_BYTES)
                .is_err()
        );
    }
}

/// A statement helper can suppress attachment writes of its caller,
/// including when reached through an expression helper.
const DISCARD: &str = "(module
    (fn shade ((a f32)) (returns vec4)
        (call cut a) (return (vec4 a)))
    (fn cut ((a f32)) (returns void)
        (if (< a 0.5) (then (discard))))
    (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
        (return (shade x))))";

/// Cross-check COM reflection with the emitted graphics artifact. Test
/// early termination through both call forms, sibling paths and expressions.
#[test]
fn discard_tracks_surviving_paths_and_terminates_the_fragment() {
    let all = "(module (fragment fs () (returns vec4 (location 0)) (discard)))";
    let direct = DISCARD.replace("(call cut a)", "(if (< a 0.5) (then (discard)))");
    let before = DISCARD.replace("(return (shade x))", "(return (+ (vec4 (dpdx x)) (shade x)))");
    let after = DISCARD.replace("(return (shade x))", "(return (+ (shade x) (vec4 (dpdx x))))");
    let opaque = "(module (texture image fragment 0)
        (fn stop ((img texture)) (returns void) (let v (load img (ivec2 0))) (discard))
        (fragment fs () (returns void) (call stop image)))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(all);
            reject(&direct);
            continue;
        }
        for s in [DISCARD, &direct, all, opaque, &before] {
            let shader = compile_report(target, stage, "fs", s);
            assert!(shader.uses_discard);
            validate(&shader);
        }
        let dead = DISCARD.replace("(return (shade x))", "(return (vec4 x))");
        assert!(!compile_report(target, stage, "fs", &dead).uses_discard);
        reject(&after);
        reject(&DISCARD.replace("(return (vec4 a))", "(return (vec4 (dpdx a)))"));
        reject(&DISCARD.replace("(discard)", "(discard 0.0)"));
        reject(&DISCARD.replace("(discard)", "(discard) (return)"));
        reject(&DISCARD.replace("(shade x)", "(discard)"));
        reject(&all.replace("(discard)", "(if true (then (discard)))"));
        let vertex = DISCARD
            .replace("fragment fs", "vertex fs")
            .replace("(returns vec4 (location 0))", "(returns vec4 (builtin position))");
        assert!(compiler.compile(GpuShaderStage::Vertex, &vertex, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
    }
}

/// Reproduce the native GL adapter's source translation without depending
/// on a window or a specific driver. Even a value helper whose only exit
/// is discard needs a syntactic return in the final GLSL.
#[cfg(all(feature = "extended-rendering", feature = "wgpu", target_os = "linux"))]
#[test]
fn discard_only_helpers_survive_wgsl_to_glsl_translation() {
    use neocogi_platform_contracts::render::shader::ShaderCode;
    use wgpu::naga::{self, back::glsl, valid};
    for source in [
        "(module (fn doomed () (returns vec4) (discard))
             (fragment fs () (returns vec4 (location 0)) (return (doomed))))",
        "(module (fragment fs ((p f32 (location 0))) (returns vec4 (location 0))
             (if (> p 0.0) (then (discard)) (else (discard)))))",
    ] {
        let mut shader = compile_report(ShaderTarget::Wgsl, GpuShaderStage::Fragment, "fs", source);
        let module = naga::front::wgsl::parse_str(shader.code.wgsl().unwrap()).unwrap();
        let info = valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
            .validate(&module)
            .unwrap();
        let options = glsl::PipelineOptions {
            shader_stage: naga::ShaderStage::Fragment,
            entry_point: module.entry_points[0].name.clone(),
            multiview: None,
        };
        let mut text = String::new();
        glsl::Writer::new(&mut text, &module, &info, &glsl::Options::default(), &options, Default::default())
            .unwrap()
            .write()
            .unwrap();
        assert!(text.contains("discard"), "{text}");
        shader.code = ShaderCode::GlslEs300(text);
        validate(&shader);
    }
}

/// Apply identical controls to all three native writers. The fragment
/// input can vary, while the uniform block selects one path for the draw.
#[cfg(feature = "extended-rendering")]
#[test]
fn uniform_control_tracks_arguments_loops_and_survivors() {
    let module = |body: &str| {
        format!(
            "(module
        (struct Flags (data vec4)) (uniform flags Flags fragment 0)
        (texture img fragment 0)
        (fn slope ((pred bool) (a f32)) (returns f32)
            (if pred (then (return (dpdx a)))) (return 0.0))
        (fn forward ((v f32) (p bool)) (returns f32) (return (slope p v)))
        (fn shade ((p bool)) (returns vec4)
            (if p (then (return (sample img (vec2 0.5))))) (return (vec4 0.0)))
        (fn cut ((p bool)) (returns void) (if p (then (discard))))
        (fn guard ((p bool)) (returns bool) (if p (then (return true))) (return false))
        (fn rejoin ((p bool)) (returns void) (if p (then (return))))
        (fn skip ((p bool)) (returns void) (if p (then (return))) (discard))
        (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
            (let same (> (. (. flags data) x) 0.0)) (let varying (> x 0.0))
            {body}))"
        )
    };
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let check = |body: &str, valid: bool| {
            let source = module(body);
            if valid {
                let shader = compile_report(target, stage, "fs", &source);
                validate(&shader);
                #[cfg(feature = "wgpu")]
                if let Some(code) = shader.code.wgsl() {
                    use wgpu::naga::{front::wgsl, valid};
                    let module = wgsl::parse_str(code).unwrap_or_else(|e| panic!("{e:?}\n{code}"));
                    valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
                        .validate(&module)
                        .unwrap_or_else(|e| panic!("{e:?}\n{code}"));
                }
            } else {
                let failure = compiler.compile(stage, &source, "fs", MAX_SHADER_ARTIFACT_BYTES).unwrap_err();
                assert!(failure.to_string().contains("uniform control flow"), "{failure}\n{body}");
            }
        };
        for body in [
            "(return (vec4 (forward x same)))",
            "(return (shade same))",
            "(if same (then (return (sample-offset img (vec2 x) (ivec2 -8 7))))) (return (vec4 0.0))",
            "(if same (then (return (sample-bias-offset img (vec2 x) x (ivec2 1))))) (return (vec4 0.0))",
            "(if same (then (return (sample-bias img (vec2 x) x)))) (return (vec4 0.0))",
            "(if same (then (return (vec4 0.0)))) (return (vec4 (dpdy x)))",
            "(call cut same) (return (vec4 (fwidth x)))",
            "(call skip same) (return (vec4 (dpdy x)))",
            "(if (guard same) (then (return (vec4 (dpdx x))))) (return (vec4 0.0))",
            "(let test (&& same (> (dpdx x) 0.0))) (return (vec4 0.0))",
            "(var acc vec4) (while same (set acc (vec4 (dpdx x))) (break)) (return acc)",
            "(var i i32 0) (var acc vec4) (while (< i 4) (set i (+ i 1))
                 (if same (then (continue))) (set acc (vec4 (dpdx x)))) (return acc)",
            "(var i i32 0) (var acc vec4) (while (< i 4) (set i (+ i 1))
                 (set acc (vec4 (dpdx x))) (if same (then (break)))) (return acc)",
            "(var test bool false) (if same (then (set test true))) (return (shade test))",
            "(var test bool same) (var copy bool test) (set test copy) (return (shade test))",
        ] {
            check(body, true);
            check(&body.replace("same", "varying"), false);
        }
        for body in [
            "(call rejoin varying) (return (vec4 (dpdx x)))",
            "(var v f32 0.0) (if varying (then (set v x))) (return (vec4 (dpdx v)))",
            "(while true (if varying (then (break))) (break)) (return (vec4 (dpdy x)))",
            "(if varying (then (return (sample-grad-offset img (vec2 x) (vec2 x) (vec2 0.0) (ivec2 1))))) (return (vec4 0.0))",
            "(if varying (then (return (sample-grad img (vec2 x) (vec2 x) (vec2 0.0))))) (return (vec4 0.0))",
            "(if varying (then (return (sample-level img (vec2 x) 0.0)))) (return (vec4 0.0))",
        ] {
            check(body, true);
        }
        for body in [
            "(var i i32 0) (while (< i 4) (let d (dpdx x)) (set i (i32 x))) (return (vec4 x))",
            "(var test bool false) (var copy bool test) (set test varying) (set copy test) (return (shade copy))",
            "(let test (|| varying (> (dpdy x) 0.0))) (return (vec4 0.0))",
            "(if varying (then (call cut true))) (return (shade true))",
            "(if (> (. (load img (ivec2 0)) x) 0.0) (then (return (shade true)))) (return (vec4 0.0))",
        ] {
            check(body, false);
        }
    }
}

/// The checked helper is uniform. The result slot introduced by expansion
/// no longer fits in the proof, so only mandatory expansion may fail.
#[cfg(feature = "extended-rendering")]
#[test]
fn uniform_control_keeps_calls_when_optional_expansion_loses_proof() {
    let source = |count: usize, texture: bool| {
        let locals = (0..count).map(|i| format!("(var n{i} f32 x)")).collect::<String>();
        let (image, param, arg) = if texture {
            ("(texture img fragment 0)", "(t texture)", "img")
        } else {
            ("", "", "")
        };
        format!(
            "(module {image}
                (fn ok ({param} (m mat2)) (returns bool)
                    (if (> (. (index m 0) x) 0.0) (then (return true))) (return false))
                (fragment fs ((x f32 (location 0))) (returns vec4 (location 0)) {locals}
                    (if (ok {arg} (mat2 (vec2 1.0) (vec2 0.0))) (then (return (vec4 (dpdx x)))))
                    (return (vec4 0.0))))"
        )
    };
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        for (count, texture) in [(13, true), (14, false), (15, false)] {
            validate(&compile_report(target, stage, "fs", &source(count, texture)));
        }
        let err = Compiler::new(target)
            .unwrap()
            .compile(stage, &source(14, true), "fs", MAX_SHADER_ARTIFACT_BYTES)
            .unwrap_err();
        assert!(err.to_string().contains("uniform control flow after"), "{err}");
    }
}

/// Compile real calls and check both the low-level writer inputs and the
/// final shader. The shared fragment also runs as a native pixel test.
#[test]
fn structured_iteration_and_switches_share_checked_lowering() {
    use neocogi_platform_contracts::render::shader::testing::STRUCTURED_FRAGMENT;
    let stage = GpuShaderStage::Fragment;
    let module = |body: &str| {
        format!(
            "(module
        (fn select_arm ((v f32)) (returns u32) (return (u32 v)))
        (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
            (var color vec4) {body} (return color)))"
        )
    };
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        for body in [
            "(do-while false (break))",
            "(for () true () (break))",
            "(for (var i i32 0) (< i 4) (set i (+ i 1)) (let i x) (set color (vec4 (dpdx i))))",
            "(switch (select_arm x) (case 0u) (case 1u (set color (vec4 1.0))) (default (break)))",
            "(let low -1) (switch 0 (case low (break)) (case (+ low 1) (set color (vec4 (dpdx x)))))",
            "(switch (i32 x) (case 0 (while true (break))) (default (break))) (set color (vec4 (dpdy x)))",
            "(for () true () (switch 2 (default (do-while false (continue))) (case 2 (break))) (break))",
        ] {
            let source = module(body);
            if cfg!(feature = "extended-rendering") {
                validate(&compile_report(target, stage, "fs", &source));
            } else {
                reject(&source);
            }
        }
        if cfg!(feature = "extended-rendering") {
            validate(&compile_report(target, stage, "fs", STRUCTURED_FRAGMENT));
        } else {
            reject(STRUCTURED_FRAGMENT);
        }
        for body in [
            "(for () true ())",
            "(for (break) true () (break))",
            "(for (var i i32 0) true (var j i32) (break))",
            "(for (var i i32) true () (break)) (let copy i)",
            "(for () true (set i 1) (var i i32))",
            "(for () x () (break))",
            "(do-while true)",
            "(do-while 1 (break))",
            "(do-while later (let later false))",
            "(switch x (default (break)))",
            "(switch (i32 x))",
            "(switch 1 (case))",
            "(switch 1 (case 1u (break)))",
            "(switch 1 (case (i32 x)))",
            "(switch 1 (case 1) (case (- 3 2)))",
            "(switch 1 (default) (case 1) (default))",
            "(switch 1 (default (continue)))",
            "(switch 0 (case 0 (let t x)) (case 1 (set color (vec4 t))))",
            "(switch (i32 x) (case 0 (set color (vec4 (dpdx x)))))",
            "(for (var i i32 0) (< i 3) (set i (+ i 1)) (switch (i32 x) (case 1 (continue))) (set color (vec4 (dpdx x))))",
            "(do-while (> x 0.0) (set color (vec4 (dpdy x))))",
        ] {
            reject(&module(body));
        }
    }
}

/// Callers retain their mutable storage. Only input values and a single
/// result structure cross the checked helper boundary.
#[test]
fn writable_parameters_use_value_result_semantics() {
    use neocogi_platform_contracts::render::shader::testing::OUTPUT_FRAGMENT;
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(OUTPUT_FRAGMENT);
            continue;
        }
        validate(&compile_report(target, stage, "fs", OUTPUT_FRAGMENT));
        reject(&OUTPUT_FRAGMENT.replace("(. v yx) (. v xy)", "(. v xx) (. v xy)"));
        reject(&OUTPUT_FRAGMENT.replace("(pair (index a i)", "(pair 1.0"));
        reject(&OUTPUT_FRAGMENT.replace("(var i i32 0)", "(let i 0)"));
        reject(&OUTPUT_FRAGMENT.replace("a f32 (out)", "a texture (out)"));
        reject(&OUTPUT_FRAGMENT.replace("fs ()", "fs ((p f32 (inout)))"));
        let helper = |body: &str| {
            format!(
                "(module
            (fn fill ((a vec2 (out)) (p f32)) (returns void) {body})
            (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
                (var v vec2) (call fill v x) (return (vec4 v v))))"
            )
        };
        for body in [
            "(set a (vec2 p))",
            "(set (. a x) p) (set (. a y) (. a x))",
            "(if (> p 0.0) (then (set a (vec2 p)) (return))) (set a (vec2 0.5))",
            "(if (> p 0.0) (then (discard))) (set a (vec2 1.0))",
            "(if (> p 0.0) (then (set a (vec2 p))) (else (set a (vec2 0.5))))",
        ] {
            validate(&compile_report(target, stage, "fs", &helper(body)));
        }
        for body in [
            "(return)",
            "(set (. a x) p)",
            "(set (. a x) p) (set (. a y) (. a y))",
            "(if (> p 0.0) (then (set a (vec2 p))))",
            "(if (> p 0.0) (then (return))) (set a (vec2 p))",
            "(while (> p 0.0) (set a (vec2 p)) (break))",
            "(set a (. a yx))",
            "(set (index a (i32 p)) p)",
        ] {
            let err = compiler.compile(stage, &helper(body), "fs", MAX_SHADER_ARTIFACT_BYTES).unwrap_err();
            assert!(err.to_string().contains("out parameter"), "{err}\n{body}");
        }
    }
}

/// Cover composition with optional aggregate expansion, opaque inputs,
/// dynamic and invalid guarded indices, short-circuiting and nested calls.
#[cfg(feature = "extended-rendering")]
#[test]
fn writable_parameters_preserve_aggregate_and_opaque_calls() {
    let fields = "(module
        (struct Pair (x vec2) (y (array f32 2)))
        (fn seed ((a f32 (out))) (returns void) (set a 1.0))
        (fn make ((p Pair (out))) (returns void)
            (set (. p x) (vec2 2.0))
            (call seed (index (. p y) 0)) (set (index (. p y) 1) (. (. p x) y)))
        (fn shift ((p Pair (inout))) (returns f32)
            (let v (index (. p y) 0)) (set (. p x) (vec2 v)) (return v))
        (fragment fs () (returns vec4 (location 0))
            (var pair Pair) (call make pair) (let r (shift pair)) (return (vec4 (. pair x) r 1.0))))";
    let texture = "(module (texture image fragment 0)
        (fn read ((v vec4 (out)) (t texture) (p vec2)) (returns void)
            (set v (sample-level t p 0.0)))
        (fragment fs () (returns vec4 (location 0))
            (var color vec4) (call read color image (vec2 0.5)) (return color)))";
    let conditional = "(module
        (fn inc ((n i32 (inout))) (returns bool)
            (set n (+ n 1)) (return (< n 4)))
        (fragment fs () (returns vec4 (location 0))
            (var n i32) (while (&& (< n 4) (inc n)) (continue))
            (return (vec4 (f32 n)))))";
    let alias = "(module
        (fn promote ((v f32 (inout)) (a f32 (out))) (returns void)
            (set a v) (set v 2.0))
        (fragment fs () (returns vec4 (location 0))
            (var z (array f32 2)) (var i i32 0)
            (call promote (index z i) (index z i))
            (call promote (index z -1) (index z 2))
            (return (vec4 (index z 0)))))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for source in [fields, texture, conditional, alias] {
            validate(&compile_report(target, stage, "fs", source));
        }
        for invalid in [
            fields.replace("(call seed (index (. p y) 0))", ""),
            fields.replace("(index (. p y) 1)", "(index (. p y) 2)"),
            fields.replace("(set (. p x) (vec2 2.0))", "(set (. p x) (. p x))"),
            fields.replace(
                "(set (. p x) (vec2 2.0))",
                "(let missing (index (vec2 (. (. p x) x)) -1)) (set (. p x) (vec2 2.0))",
            ),
            fields.replace("a f32 (out)", "a f32 (inout)"),
            "(module (fn huge ((a (array vec4 4096) (inout)) (b f32 (inout))) (returns void) (return))
             (fragment fs () (returns void) (return)))"
                .into(),
        ] {
            assert!(compiler.compile(stage, &invalid, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{invalid}");
        }
    }
}

/// Generated result types share the bounded ordinal domain with source
/// structures but must never count as another user declaration.
#[cfg(feature = "extended-rendering")]
#[test]
fn writable_parameters_fit_the_declaration_boundary() {
    let stage = GpuShaderStage::Fragment;
    let source = |helpers: usize, extra: usize| {
        let mut text = String::from("(module");
        for i in 0..helpers {
            text.push_str(&format!("(fn fill{i} ((x f32 (out))) (returns void) (set x 1.0))"));
        }
        for i in 0..extra {
            text.push_str(&format!("(fn quiet{i} () (returns void) (return))"));
        }
        text.push_str(&format!("(fragment fs () (returns void) (var x f32) (call fill{} x)))", helpers - 1));
        text
    };
    for target in targets() {
        for (helpers, extra) in [(1, 254), (128, 0), (255, 0)] {
            validate(&compile_report(target, stage, "fs", &source(helpers, extra)));
        }
        let compiler = Compiler::new(target).unwrap();
        assert!(compiler.compile(stage, &source(255, 1), "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
    }
}

/// Check breaks, continues and zero-trip edges independently from the
/// existence of a syntactic store in a loop or switch.
#[cfg(feature = "extended-rendering")]
#[test]
fn writable_parameters_require_assignment_on_every_surviving_exit() {
    let helper = |body: &str| {
        format!(
            "(module
        (fn fill ((a f32 (out)) (n i32)) (returns void) {body})
        (fragment fs ((x f32 (location 0))) (returns vec4 (location 0))
            (var v f32) (call fill v (i32 x)) (return (vec4 v))))"
        )
    };
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        for body in [
            "(do-while false (set a 1.0))",
            "(do-while (> a 2.0) (set a 1.0) (continue))",
            "(do-while false (if (== n 1) (then (set a 2.0) (break))) (set a 1.0))",
            "(while true (set a 1.0) (break))",
            "(for () true () (set a 1.0) (break))",
            "(switch n (case 0 (set a 1.0) (break)) (default (set a 2.0) (break)))",
            "(switch n (default (set a 1.0) (break)) (case 1) (case 2 (set a 2.0)))",
        ] {
            validate(&compile_report(target, stage, "fs", &helper(body)));
        }
        let compiler = Compiler::new(target).unwrap();
        for body in [
            "(do-while false (if (== n 1) (then (continue))) (set a 1.0))",
            "(do-while false (if (== n 1) (then (break))) (set a 1.0))",
            "(while true (if (== n 1) (then (break))) (set a 1.0) (break))",
            "(for () (> n 0) () (set a 1.0) (break))",
            "(switch n (case 0 (set a 1.0) (break)))",
            "(switch n (case 0 (break)) (default (set a 2.0)))",
        ] {
            let err = compiler.compile(stage, &helper(body), "fs", MAX_SHADER_ARTIFACT_BYTES).unwrap_err();
            assert!(err.to_string().contains("out parameter"), "{err}\n{body}");
        }
    }
}

/// Exercise each signature through V2, including overloads where an edge
/// or the divisor is scalar. Extra arguments must never be ignored.
#[test]
fn extended_math_signatures_and_native_validation() {
    use neocogi_platform_contracts::render::shader::ast::Math;
    use Math::*;
    let stage = GpuShaderStage::Fragment;
    let source = |expr: &str| format!("(module (fragment fs () (returns vec4 (location 0)) (let result {expr}) (return (vec4 1.0))))");
    let matrix = "(mat2x3 (vec3 1.0) (vec3 2.0))";
    let square = "(mat2 (vec2 1.0 0.0) (vec2 0.0 1.0))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        let check = |s: &str| {
            let shader = compile_report(target, stage, "fs", s);
            validate(&shader);
            #[cfg(feature = "wgpu")]
            if let Some(text) = shader.code.wgsl() {
                use wgpu::naga::{front::wgsl, valid};
                let module = wgsl::parse_str(text).unwrap_or_else(|e| panic!("{}\n{text}", e.emit_to_string(text)));
                valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
                    .validate(&module)
                    .unwrap_or_else(|e| panic!("{e:?}\n{text}"));
            }
        };
        for overload in [
            "(atan 0.5 0.25)",
            "(atan (vec3 0.5) (vec3 0.25))",
            "(min (vec3 1.0) 0.5)",
            "(max (ivec2 -1) 0)",
            "(clamp (uvec4 2u) 0u 1u)",
            "(dot 1.0 2.0)",
            "(distance -1.0 1.0)",
            "(normalize -3.0)",
            "(reflect -1.0 1.0)",
            "(mix (vec2 1.0) (vec2 0.0) 0.5)",
            "(mix 1.0 0.0 true)",
            "(mix (vec3 1.0) (vec3 0.0) (bvec3 true))",
        ] {
            let s = source(overload);
            if cfg!(feature = "extended-rendering") {
                check(&s);
            } else {
                reject(&s);
            }
        }
        for &op in Math::ALL {
            let name = op.name();
            assert_eq!(Math::parse(name), Some(op));
            assert_eq!(Math::from_tag(op.tag()), Some(op));
            let args: &[&str] = match op {
                MatrixCompMult => &[&format!("{matrix} {matrix}")],
                Transpose => &[matrix],
                Inverse | Determinant => &[square],
                OuterProduct => &["(vec2 1.0) (vec3 2.0)"],
                IntBitsToFloat => &["-1", "(ivec4 0)"],
                UintBitsToFloat => &["1u", "(uvec3 1u)"],
                PackSnorm2x16 | PackUnorm2x16 | PackHalf2x16 => &["(vec2 0.5)"],
                UnpackSnorm2x16 | UnpackUnorm2x16 | UnpackHalf2x16 => &["65535u"],
                FaceForward => &["1.0 1.0 1.0", "(vec2 1.0) (vec2 1.0) (vec2 1.0)"],
                Refract => &["1.0 1.0 1.0", "(vec2 1.0) (vec2 1.0) 0.5"],
                Sign => &["-2", "(ivec2 -1)", "(vec4 0.0)", "1.0"],
                Mod => &["1.5 2.0", "(vec3 -1.0) 2.0", "(vec2 1.0) (vec2 2.0)"],
                Step => &["0.5 1.0", "0.5 (vec3 1.0)", "(vec2 0.5) (vec2 1.0)"],
                Smoothstep => &["0.0 1.0 0.5", "0.0 1.0 (vec3 0.5)", "(vec2 0.0) (vec2 1.0) (vec2 0.5)"],
                _ => &["1.0", "(vec4 0.5)"],
            };
            for actual in args {
                let valid = source(&format!("({name} {actual})"));
                if cfg!(feature = "extended-rendering") {
                    check(&valid);
                } else {
                    reject(&valid);
                }
                reject(&source(&format!("({name} {actual} true)")));
            }
            reject(&source(&format!("({name} true)")));
        }
        if cfg!(feature = "extended-rendering") {
            check(neocogi_platform_contracts::render::shader::testing::MATH_FRAGMENT);
        }
        for invalid in [
            "min 2.0 (vec3 1.0)",
            "clamp (vec2 0.5) 0.0 (vec2 1.0)",
            "max (uvec2 0u) 1",
            "mix (vec2 1.0) (vec2 0.0) true",
            "mix (ivec2 0) (ivec2 1) (bvec2 false)",
            "mix (vec2 1.0) (vec2 0.0) (bvec3 true)",
            "dot 0.0 (vec2 1.0)",
            "inverse (mat2x3 (vec3 1.0) (vec3 1.0))",
            "determinant (vec2 1.0)",
            "matrixCompMult (vec2 1.0) (vec2 1.0)",
            "outerProduct 1.0 (vec3 1.0)",
            "smoothstep 0.0 (vec2 1.0) (vec2 0.5)",
            "step (vec3 1.0) 1.0",
            "mod 1.0 (vec2 2.0)",
            "sign 1u",
            "floatBitsToUint 1",
            "uintBitsToFloat 1",
            "refract (vec2 1.0) (vec2 1.0) (vec2 0.5)",
            "packSnorm2x16 (vec3 0.0)",
        ] {
            reject(&source(&format!("({invalid})")));
        }
    }
}

/// Each width has a distinct private record. The operation is legal even
/// after the last public declaration slot has been consumed.
#[test]
fn modf_results_retain_width_and_use_no_public_declaration() {
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        let program = |arg: &str, pad: &str| {
            format!(
                "(module {pad} (fragment fs () (returns vec4 (location 0))
            (let pair (modf {arg})) (let sum (+ (. pair fraction) (. pair whole))) (return (vec4 1.0))))"
            )
        };
        for arg in ["", "1", "true", "1.0 2.0", "(ivec2 2)", "(mat2 (vec2 1.0) (vec2 0.0))"] {
            reject(&program(arg, ""));
        }
        for arg in ["1.25", "(vec2 2.25)", "(vec3 -3.5)", "(vec4 4.125)"] {
            let s = program(arg, "");
            if !cfg!(feature = "extended-rendering") {
                reject(&s);
                continue;
            }
            validate(&compile_report(target, stage, "fs", &s));
            reject(&s.replace(". pair whole", ". pair invalid"));
        }
        if cfg!(feature = "extended-rendering") {
            let pad = (0..255).map(|i| format!("(struct S{i} (x f32))")).collect::<String>();
            validate(&compile_report(target, stage, "fs", &program("(vec4 1.25)", &pad)));
        }
    }
}

/// Values at one stage and slot form a single explicit block, independent
/// of declaration interleaving. Even an unused member keeps its offset.
#[test]
fn packed_uniform_names_resolve_to_one_stage_local_block() {
    let source = "(module
        (uniform scale f32 fragment 2)
        (uniform matrix mat2 vertex 2)
        (uniform disabled bool fragment 2)
        (uniform options bvec2 fragment 2)
        (struct Item (tint vec4))
        (uniform list (array Item 2) fragment 2)
        (uniform unused f32 fragment 1)
        (uniform tail f32 fragment 2)
        (vertex vs () (returns vec4 (builtin position))
            (return (vec4 (* matrix (vec2 1.0)) 0.0 1.0)))
        (fn gain () (returns f32) (return (select scale 0.0 (any options))))
        (fragment fs () (returns vec4 (location 0))
            (return (* (. (index list 1) tint) (+ (gain) tail)))))";
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(source);
            reject("(module (uniform u vec4 fragment 0) (fragment fs () (returns vec4 (location 0)) (return u)))");
            continue;
        }
        for (stage, entry, size) in [(GpuShaderStage::Vertex, "vs", 32), (stage, "fs", 64)] {
            let shader = compile_report(target, stage, entry, source);
            validate(&shader);
            assert_eq!(shader.uniforms.len(), 1);
            assert_eq!((shader.uniforms[0].slot, shader.uniforms[0].byte_len), (2, size));
            #[cfg(feature = "wgpu")]
            if let Some(text) = shader.code.wgsl() {
                use wgpu::naga::{front::wgsl, valid};
                let module = wgsl::parse_str(text).unwrap_or_else(|e| panic!("{}\n{text}", e.emit_to_string(text)));
                valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
                    .validate(&module)
                    .unwrap_or_else(|e| panic!("{e:?}\n{text}"));
            }
        }
        for bad in [
            source.replace("tail f32", "scale f32"),
            source.replace("tail f32", "tail Item"),
            source.replace("scale f32 fragment", "scale f32 vertex"),
            source.replace("(return (select", "(var scale 0.0) (return (select"),
            source.replace("mat2 vertex", "bool vertex"),
            source.replace("unused f32", "unused void"),
            source.replace("(fn gain", "(texture disabled fragment 1) (fn gain"),
            source.replace("(fn gain", "(uniform big (array vec4 1024) fragment 2) (fn gain"),
            source.replace("(fn gain", "(uniform old Item fragment 3) (uniform value f32 fragment 3) (fn gain"),
        ] {
            reject(&bad);
        }
    }
}

/// Check both limits after packing, with an entry that reads the first
/// field only. Dead fields still contribute to the shared block layout.
#[cfg(feature = "extended-rendering")]
#[test]
fn packed_uniform_field_and_byte_limits_include_unused_fields() {
    let stage = GpuShaderStage::Fragment;
    let source = |fields: &str| format!("(module {fields} (fragment fs () (returns vec4 (location 0)) (return (vec4 item0))))");
    let fields = |n| (0..n).map(|i| format!("(uniform item{i} f32 fragment 0)")).collect::<String>();
    let full = "(uniform item0 vec4 fragment 0) (uniform spare (array vec4 1023) fragment 0)";
    for target in targets() {
        for (declarations, expected) in [(fields(64), 256), (full.to_owned(), 16384)] {
            let shader = compile_report(target, stage, "fs", &source(&declarations));
            assert_eq!(shader.uniforms[0].byte_len, expected);
            validate(&shader);
        }
        for declarations in [
            fields(65),
            format!("{full} (uniform extra f32 fragment 0)"),
            format!("{} (uniform invalid (array f32 4) fragment 0)", fields(1)),
        ] {
            assert!(
                Compiler::new(target)
                    .unwrap()
                    .compile(stage, &source(&declarations), "fs", MAX_SHADER_ARTIFACT_BYTES)
                    .is_err()
            );
        }
    }
}

/// Returning the typed result writes fragment depth on every surviving
/// path. Position and facing remain input-only built-ins in this stage.
#[test]
fn fragment_depth_is_a_typed_output_separate_from_color_locations() {
    let depth = "(module (fragment fs () (returns f32 (builtin frag_depth)) (return 0.25)))";
    let colors = "(module
        (struct Out (z f32 (builtin frag_depth)) (color vec4 (location 0)))
        (fragment fs ((p vec4 (builtin position))) (returns Out)
            (if (< (. p x) 0.5) (then (discard)))
            (return (Out 0.75 (vec4 1.0)))))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        for (source, count) in [(depth, 0), (colors, 1)] {
            if !cfg!(feature = "extended-rendering") {
                reject(source);
                continue;
            }
            let shader = compile_report(target, stage, "fs", source);
            assert!(shader.writes_depth);
            assert_eq!(shader.outputs.len(), count);
            assert_eq!(shader.uses_discard, count != 0);
            assert_eq!(shader.code, compile(target, stage, source, "fs").code);
            validate(&shader);
            #[cfg(feature = "wgpu")]
            if let Some(text) = shader.code.wgsl() {
                use wgpu::naga::{front::wgsl, valid};
                let module = wgsl::parse_str(text).unwrap_or_else(|e| panic!("{}\n{text}", e.emit_to_string(text)));
                valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
                    .validate(&module)
                    .unwrap_or_else(|e| panic!("{e:?}\n{text}"));
            }
        }
        assert!(!compile_report(target, stage, "fs", TRIANGLE).writes_depth);
        for bad in [
            depth.replace("f32", "i32").replace("0.25", "1"),
            depth.replace("(return 0.25)", "(if true (then (return 0.25)))"),
            colors
                .replace("(color vec4 (location 0))", "(color f32 (builtin frag_depth))")
                .replace("(vec4 1.0)", "1.0"),
            depth.replace("fs ()", "fs ((input f32 (builtin frag_depth)))"),
            depth.replace(
                "(fragment fs",
                "(vertex bad ((p f32 (builtin frag_depth))) (returns vec4 (builtin position)) (return (vec4 p))) (fragment fs",
            ),
            depth.replace("(fragment fs", "(vertex bad () (returns f32 (builtin frag_depth)) (return 0.25)) (fragment fs"),
        ] {
            reject(&bad);
        }
    }
}

/// Point interfaces must be usable by the selected writer. An unselected
/// entry with these interfaces cannot poison an ordinary shader in WGSL.
#[test]
fn programmable_point_builtins_have_typed_directions_and_target_limits() {
    let source = "(module
        (struct V (p vec4 (builtin position)) (d f32 (builtin point_size)))
        (vertex vs () (returns V) (return (V (vec4 0.0) 4.0)))
        (struct F (uv vec2 (builtin point_coord)))
        (fragment fs ((f F)) (returns vec4 (location 0)) (return (vec4 (. f uv) 0.0 1.0)))
        (fragment ordinary () (returns vec4 (location 0)) (return (vec4 1.0))))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for (stage, name) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
            if !cfg!(feature = "extended-rendering") || target == ShaderTarget::Wgsl {
                assert!(compiler.compile(stage, source, name, MAX_SHADER_ARTIFACT_BYTES).is_err());
            } else {
                let shader = compile_report(target, stage, name, source);
                assert_eq!(shader.writes_point_size, stage == GpuShaderStage::Vertex);
                assert_eq!(shader.reads_point_coord, stage == GpuShaderStage::Fragment);
                validate(&shader);
                assert_eq!(shader.code, compile(target, stage, source, name).code);
            }
        }
        if cfg!(feature = "extended-rendering") {
            let ordinary = compile_report(target, GpuShaderStage::Fragment, "ordinary", source);
            validate(&ordinary);
            assert!(!ordinary.reads_point_coord);
        }
        for bad in [
            source.replace("(d f32", "(d i32").replace("4.0", "4"),
            source.replace("(d f32 (builtin point_size))", "(d f32 (builtin frag_depth))"),
            source
                .replace("(p vec4 (builtin position))", "(p f32 (builtin point_size))")
                .replace("(vec4 0.0)", "1.0"),
            source.replace("(uv vec2", "(uv vec3").replace("0.0 1.0", "1.0"),
            source.replace("vs ()", "vs ((q vec2 (builtin point_coord)))"),
            source.replace("fs ((f F))", "fs ((f F) (q vec2 (builtin point_coord)))"),
        ] {
            assert!(
                compiler.compile(GpuShaderStage::Fragment, &bad, "ordinary", MAX_SHADER_ARTIFACT_BYTES).is_err(),
                "{bad}"
            );
        }
    }
}

/// Sparse attachment numbers survive writer import and wrapper emission.
/// For arrays each native color owns one consecutive location.
#[test]
fn sparse_fragment_colors_keep_types_components_and_location_holes() {
    use neocogi_platform_contracts::render::abi::ShaderScalar as S;
    let sparse = "(module
        (struct Out (id u32 (location 2)) (color vec4 (location 0)) (z f32 (builtin frag_depth)))
        (fragment fs () (returns Out) (return (Out 7u (vec4 1.0) 0.5))))";
    let array = "(module
        (fragment fs () (returns (array ivec2 2) (location 2))
            (return ((array ivec2 2) (ivec2 -3) (ivec2 2)))))";
    let single = "(module (fragment fs () (returns vec3 (location 3)) (return (vec3 1.0))))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        for (source, expected) in [
            (sparse, &[(0, S::Float32, 4), (2, S::Uint32, 1)][..]),
            (array, &[(2, S::Sint32, 2), (3, S::Sint32, 2)]),
            (single, &[(3, S::Float32, 3)][..]),
        ] {
            if !cfg!(feature = "extended-rendering") {
                reject(source);
                continue;
            }
            let shader = compile_report(target, stage, "fs", source);
            assert_eq!(
                shader
                    .outputs
                    .iter()
                    .map(|v| (v.location, v.shape.kind, v.shape.components))
                    .collect::<Vec<_>>(),
                expected
            );
            assert_eq!(shader.writes_depth, source == sparse);
            assert_eq!(shader.code, compile(target, stage, source, "fs").code);
            validate(&shader);
            #[cfg(feature = "wgpu")]
            if let Some(text) = shader.code.wgsl() {
                use wgpu::naga::{front::wgsl, valid};
                let module = wgsl::parse_str(text).unwrap_or_else(|e| panic!("{}\n{text}", e.emit_to_string(text)));
                valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
                    .validate(&module)
                    .unwrap_or_else(|e| panic!("{e:?}\n{text}"));
            }
        }
        for bad in [
            sparse.replace("location 2", "location 0"),
            sparse.replace("location 2", "location 4"),
            array.replace("location 2", "location 3"),
            "(module (fragment fs () (returns mat2 (location 0)) (return (mat2 (vec2 1.0) (vec2 0.0)))))".to_owned(),
            single.replace("vec3", "bool").replace("(bool 1.0)", "true"),
        ] {
            reject(&bad);
        }
    }
}

/// The viewport interval occupies a private uniform row, never a
/// location. Both direct parameters and record fields are uniform.
#[test]
fn depth_range_is_uniform_in_both_stages() {
    let source = "(module
        (struct F (p vec4 (builtin position)) (d vec3 (builtin depth_range)))
        (vertex vs ((d vec3 (builtin depth_range))) (returns vec4 (builtin position))
          (return (vec4 d 1.0)))
        (fragment fs ((f F)) (returns vec4 (location 0))
          (if (> (. (. f d) z) 0.0) (then (return (dpdx (. f p))))) (return (vec4 0.0)))
        (fragment direct ((d vec3 (builtin depth_range))) (returns vec4 (location 0))
          (if (> (. d z) 0.0) (then (return (dpdx (vec4 d 1.0))))) (return (vec4 0.0)))
        (fragment ordinary () (returns vec4 (location 0)) (return (vec4 1.0))))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for (stage, name) in [
            (GpuShaderStage::Vertex, "vs"),
            (GpuShaderStage::Fragment, "fs"),
            (GpuShaderStage::Fragment, "direct"),
        ] {
            if cfg!(feature = "extended-rendering") {
                let shader = compile_report(target, stage, name, source);
                assert!(shader.reads_depth_range);
                assert!(shader.inputs.is_empty() && shader.uniforms.is_empty() && shader.textures.is_empty());
                assert_eq!(shader.code, compile(target, stage, source, name).code);
                validate(&shader);
            } else {
                assert!(compiler.compile(stage, source, name, MAX_SHADER_ARTIFACT_BYTES).is_err());
            }
        }
        if cfg!(feature = "extended-rendering") {
            let ordinary = compile_report(target, GpuShaderStage::Fragment, "ordinary", source);
            assert!(!ordinary.reads_depth_range);
            validate(&ordinary);
        }
        for bad in [
            source.replace("(d vec3", "(d vec4"),
            source.replace("fs ((f F))", "fs ((f F) (d vec3 (builtin depth_range)))"),
            source.replace("(returns vec4 (builtin position))", "(returns vec4 (builtin depth_range))"),
            source.replace("(. (. f d) z)", "(. (. f p) z)"),
            source.replace(
                "(fragment ordinary",
                "(fragment bad () (returns vec3 (builtin depth_range)) (return (vec3 1.0))) (fragment ordinary",
            ),
        ] {
            assert!(
                compiler.compile(GpuShaderStage::Fragment, &bad, "ordinary", MAX_SHADER_ARTIFACT_BYTES).is_err(),
                "{bad}"
            );
        }
    }
}

/// Integer and float resources may have equal lengths. Each declaration
/// still needs a distinct image type, native read and swizzle operation.
/// WGSL supports integer fetches independently of sampler operations.
#[test]
fn integer_textures_preserve_signedness_and_reject_unsupported_samples() {
    use neocogi_platform_contracts::render::abi::GpuSampleType;
    let src = "(module
        (texture_i32 a fragment 0)
        (texture_u32 b fragment 1)
        (texture c fragment 2)
        (texture_i32 d fragment 3)
        (fn signed_load ((s texture_i32)) (returns ivec4)
           (return (load-offset s (ivec2 -1 0) 0 (ivec2 1 0))))
        (fragment fs () (returns vec4 (location 0))
           (let x (+ (signed_load a) (signed_load d)))
           (let y (load b (uvec2 1u) 0u))
           (let z (load c (ivec2 0)))
           (return (+ z (+ (vec4 x) (vec4 y))))))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        for (kind, ty, sample) in [("texture_i32", "ivec4", GpuSampleType::Sint), ("texture_u32", "uvec4", GpuSampleType::Uint)] {
            let simple = format!("(module ({kind} img fragment 0) (fragment fs () (returns {ty} (location 0)) (return (load img (ivec2 0)))))");
            if !cfg!(feature = "extended-rendering") {
                reject(&simple);
                reject(&simple.replace(ty, "vec4"));
                continue;
            }
            let shader = compile_report(target, stage, "fs", &simple);
            assert_eq!(shader.textures[0].info.sampled.sample, sample);
            validate(&shader);
            reject(&simple.replace(ty, "vec4"));
            let split = simple.replace(
                "(fragment fs",
                &format!(
                    "(fn tap ((t {kind})) (returns {ty}) (return (sample-level t (vec2 0.0) 0.0)))
                 (fragment other () (returns {ty} (location 0)) (return (tap img)))
                 (fragment fs"
                ),
            );
            validate(&compile_report(target, stage, "fs", &split));
            if target == ShaderTarget::Wgsl {
                assert!(compiler.compile(stage, &split, "other", MAX_SHADER_ARTIFACT_BYTES).is_err());
            } else {
                validate(&compile_report(target, stage, "other", &split));
            }
            for operation in [
                "sample img (vec2 0.5)",
                "sample-level img (vec2 0.5) 0.0",
                "sample-grad-offset img (vec2 0.0) (vec2 0.0) (vec2 0.0) (ivec2 1)",
            ] {
                let source = simple.replace("load img (ivec2 0)", operation);
                if target == ShaderTarget::Wgsl {
                    reject(&source);
                } else {
                    let s = compile_report(target, stage, "fs", &source);
                    assert!(s.textures[0].info.uses_sample);
                    validate(&s);
                }
            }
        }
        if !cfg!(feature = "extended-rendering") {
            continue;
        }
        let shader = compile_report(target, stage, "fs", src);
        assert_eq!(
            shader.textures.iter().map(|t| t.info.sampled.sample).collect::<Vec<_>>(),
            [GpuSampleType::Sint, GpuSampleType::Uint, GpuSampleType::Float, GpuSampleType::Sint]
        );
        validate(&shader);
        reject(&src.replace("(signed_load a)", "(signed_load b)"));
        reject(&src.replace("s texture_i32", "s texture_i32 (out)"));
        reject(&src.replace("texture_i32 a", "texture a"));
        reject(&src.replace("texture_i32 a", "texture_bad a"));
    }
}

/// Exercise overlapping names and widths in one module. A declaration
/// array of volume textures still has an independent spatial Z axis.
const IMAGE_DIMENSIONS: &str = "(module
    (texture_2d_array layers fragment 0)
    (texture_3d volumes fragment 1 2)
    (texture_cube environment fragment 3)
    (texture_2d_array_i32 ids fragment 4)
    (texture_3d_u32 values fragment 5)
    (texture_cube_u32 lookup fragment 6)
    (fn read_volume ((v texture_3d) (p vec3)) (returns vec4)
        (return (sample-grad-offset v p (vec3 0.1) (vec3 0.2) (ivec3 0 1 -8))))
    (fragment fs ((p vec3 (location 0))) (returns vec4 (location 0))
        (let xyz (dimensions (index volumes 1) 1))
        (let layers_size (dimensions layers 1u))
        (let face (dimensions environment))
        (let size (dimensions lookup 0))
        (let color (sample-grad environment p (vec3 0.1) (vec3 0.2)))
        (let voxel (read_volume (index volumes 0) p))
        (let texel (sample-grad-offset layers p (vec2 0.1) (vec2 0.2) (ivec2 1)))
        (let bias (sample-bias-offset layers p 0.5 (ivec2 -1)))
        (let shifted (load-offset ids (ivec3 -1 1 0) 0 (ivec2 1)))
        (let volume (load-offset values (uvec3 0u) 0u (ivec3 1 -1 7)))
        (let combined (+ (vec4 (uvec4 (+ xyz layers_size) 1u)) (vec4 (uvec4 face size))))
        (return (+ (+ (+ color texel) (+ voxel bias)) (+ combined (+ (vec4 shifted) (vec4 volume)))))))";

/// Cube directions have no integer fetch or texel offsets. Array layer
/// coordinates participate in bounds checks and never in derivatives.
#[test]
fn image_dimensions_preserve_spatial_and_layer_operands() {
    use neocogi_platform_contracts::render::abi::GpuTextureDimension as D;
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        if !cfg!(feature = "extended-rendering") {
            reject(IMAGE_DIMENSIONS);
            for name in ["texture_3d", "texture_cube", "texture_2d_array"] {
                reject(&format!(
                    "(module ({name} img fragment 0)
                   (fragment fs () (returns vec4 (location 0)) (return (sample img (vec3 1.0)))))"
                ));
            }
            continue;
        }
        let shader = compile_report(target, stage, "fs", IMAGE_DIMENSIONS);
        validate(&shader);
        assert_eq!(
            shader.textures.iter().map(|t| t.info.sampled.dimension).collect::<Vec<_>>(),
            [D::D2Array, D::D3, D::Cube, D::D2Array, D::D3, D::Cube]
        );
        for (from, to) in [
            ("v texture_3d", "v texture_2d_array"),
            ("(ivec3 0 1 -8)", "(ivec2 0 1)"),
            ("(ivec3 0 1 -8)", "(ivec3 0 1 -9)"),
            ("(vec2 0.1)", "(vec3 0.1)"),
            ("(ivec2 1)", "(ivec3 1)"),
            ("(ivec3 -1 1 0)", "(ivec2 -1 1)"),
            ("(uvec3 0u)", "(uvec2 0u)"),
            ("sample-grad environment p (vec3 0.1) (vec3 0.2)", "load environment (ivec3 0) 0"),
            ("sample-grad environment p (vec3 0.1) (vec3 0.2)", "sample-offset environment p (ivec3 0)"),
            ("sample-grad environment p (vec3 0.1) (vec3 0.2)", "sample-level environment (vec2 0.0) 0.0"),
            ("dimensions lookup 0", "dimensions ids 0"),
            ("texture_2d_array_i32", "texture_2d_array_i32_u32"),
        ] {
            let changed = IMAGE_DIMENSIONS.replace(from, to);
            assert_ne!(changed, IMAGE_DIMENSIONS);
            reject(&changed);
        }
    }
}

/// Mix color, raw depth and comparison views so native type interning
/// has to distinguish every meaningful dimension and comparison flag.
const DEPTH_READS: &str = "(module
    (texture color fragment 0)
    (texture_depth depth fragment 1)
    (texture_shadow shadow fragment 2)
    (texture_2d_array_depth layers fragment 3)
    (texture_2d_array_shadow atlas fragment 4)
    (texture_cube_shadow sky fragment 5)
    (texture_cube_depth radial fragment 6)
    (fn project ((p vec3)) (returns vec3) (return (* p (vec3 2.0))))
    (fragment fs ((p vec3 (location 0))) (returns vec4 (location 0))
        (let a (sample-compare-proj-level-offset shadow (project p) 0.7 0.0 (ivec2 1)))
        (let b (sample-compare atlas p 0.25))
        (let c (sample-compare sky p 0.5))
        (let d (load-offset layers (ivec3 -1 0 1) 0 (ivec2 1 0)))
        (let e (sample-level depth (. p xy) 1.0))
        (let f (sample radial p))
        (let g (load depth (ivec2 0) 0))
        (let h (dimensions shadow 0))
        (let i (sample-proj color (project p)))
        (return (+ i (vec4 (+ a b) (+ c d) (+ e f) (+ g (f32 (. h x))))))))";

/// Generate each projected, comparison and raw depth spelling separately.
/// The allowed set follows the overloads in the ES 3.0 shading language.
fn depth_operations() -> Vec<(String, bool, bool)> {
    let mut cases = vec![];
    for (kind, compare, proj, width) in [
        ("texture", false, true, 2),
        ("texture_3d", false, true, 3),
        ("texture_depth", false, true, 2),
        ("texture_shadow", true, false, 2),
        ("texture_shadow", true, true, 2),
        ("texture_cube_shadow", true, false, 3),
        ("texture_2d_array_shadow", true, false, 3),
    ] {
        let spatial = if kind.contains("array") { 2 } else { width };
        for (suffix, params) in [
            ("", String::new()),
            ("-level", " 0.0".to_owned()),
            ("-bias", " 0.25".to_owned()),
            ("-grad", format!(" (vec{spatial} 0.0) (vec{spatial} 0.5)")),
        ] {
            for offset in [false, true] {
                let mut name = "sample".to_owned();
                if compare {
                    name.push_str("-compare");
                }
                if proj {
                    name.push_str("-proj");
                }
                name.push_str(suffix);
                let mut args = format!("img (vec{} 1.0)", width + usize::from(proj));
                if compare {
                    args.push_str(" 0.5");
                }
                args.push_str(&params);
                if offset {
                    name.push_str("-offset");
                    args.push_str(&format!(" (ivec{spatial} 1)"));
                }
                let scalar = compare || kind.ends_with("depth");
                let read = format!("({name} {args})");
                let read = if scalar { format!("(vec4 {read})") } else { read };
                let source = format!(
                    "(module ({kind} img fragment 0)
                    (fragment fs () (returns vec4 (location 0)) (return {read})))"
                );
                let es = match kind {
                    "texture_cube_shadow" => !offset && suffix != "-level",
                    "texture_2d_array_shadow" => suffix == "-grad" || (suffix.is_empty() && !offset),
                    _ => true,
                };
                let wgsl = es && (!scalar || matches!(suffix, "" | "-level"));
                cases.push((source, es, wgsl));
            }
        }
    }
    cases
}

/// Depth returns a scalar. A comparison requires a reference immediately
/// after the coordinate. Only the appropriate depth mode can be fetched.
#[test]
fn projected_and_depth_sampling_preserve_overloads() {
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");
        for (source, es, wgsl) in depth_operations() {
            if cfg!(feature = "extended-rendering") && (if target == ShaderTarget::Wgsl { wgsl } else { es }) {
                validate(&compile_report(target, stage, "fs", &source));
            } else {
                reject(&source);
            }
        }
        if !cfg!(feature = "extended-rendering") {
            reject(DEPTH_READS);
            continue;
        }
        let shader = compile_report(target, stage, "fs", DEPTH_READS);
        validate(&shader);
        use neocogi_platform_contracts::render::abi::GpuSampleType as S;
        assert_eq!(
            shader.textures.iter().map(|x| x.info.sampled.sample).collect::<Vec<_>>(),
            [S::Float, S::Depth, S::Shadow, S::Depth, S::Shadow, S::Shadow, S::Depth]
        );
        for (from, to) in [
            ("texture_depth depth", "texture_3d_depth depth"),
            ("texture_shadow shadow", "texture_3d_shadow shadow"),
            ("sample-compare sky p 0.5", "sample sky p"),
            ("sample-compare sky p 0.5", "sample-compare-proj sky (vec4 0.5) 0.5"),
            ("sample-compare sky p 0.5", "sample-compare sky p"),
            ("sample-compare sky p 0.5", "sample-compare radial p 0.5"),
            ("sample-compare sky p 0.5", "sample-compare sky p 1u"),
            ("sample-compare atlas p 0.25", "sample-compare-proj atlas (vec4 0.0) 0.25"),
            ("load depth", "load shadow"),
            ("sample-proj color (project p)", "sample-proj color (. p xy)"),
        ] {
            let changed = DEPTH_READS.replace(from, to);
            assert_ne!(changed, DEPTH_READS);
            reject(&changed);
        }
        for source in [
            DEPTH_READS.replace("0.7 0.0 (ivec2", "0.7 1.0 (ivec2"),
            DEPTH_READS.replace("depth (. p xy) 1.0", "depth (. p xy) 0.5"),
        ] {
            if target == ShaderTarget::Wgsl {
                reject(&source);
            } else {
                validate(&compile_report(target, stage, "fs", &source));
            }
        }
    }
}
