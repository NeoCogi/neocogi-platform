//! Python-like syntax shares validation, optimization, reflection and code with S-expressions.
use neocogi_platform::render::compiler::{Compiler, CompileError};
use neocogi_platform_contracts::render::{
    abi::GpuShaderStage,
    shader::{ShaderCode, MAX_SHADER_ARTIFACT_BYTES},
};
#[path = "support/compilation.rs"]
mod compilation;
use compilation::{compile, targets, validate};

/// Full portable graphics source, with an inferred fixed-size array and explicit IO annotations.
const TRIANGLE: &str = include_str!("../examples/triangle.pysh");

/// Identical typed program in the existing frontend; no frontend should alter backend work.
const SEXP: &str = r#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let positions ((array vec2 3) (vec2 -0.8 -0.8) (vec2 0.8 -0.8) (vec2 0.0 0.8)))
    (return (vec4 (index positions i) 0.5 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (vec4 0.2 0.7 1.0 1.0))))"#;

/// Equality includes the actual exported code, rather than just successful parsing.
#[test]
fn both_frontends_emit_identical_triangle_artifacts() {
    for target in targets() {
        for (stage, entry) in [(GpuShaderStage::Vertex, "vs"), (GpuShaderStage::Fragment, "fs")] {
            let python = compile(target, stage, TRIANGLE, entry);
            let sexp = compile(target, stage, SEXP, entry);
            match (&python.code, &sexp.code) {
                (ShaderCode::Wgsl(a), ShaderCode::Wgsl(b)) | (ShaderCode::GlslEs300(a), ShaderCode::GlslEs300(b)) => assert_eq!(a, b),
                (ShaderCode::SpirV(a), ShaderCode::SpirV(b)) => assert_eq!(a, b),
                _ => panic!("frontend changed output target"),
            }
            assert_eq!(python.inputs, sexp.inputs);
            assert_eq!(python.outputs, sexp.outputs);
            validate(&python);
        }
    }
}

/// Grammar wrappers do not conceal the position of a missing value or invalid type.
fn rejection(source: &str, line: usize, column: usize, message: &str) {
    for target in targets() {
        let error = Compiler::new(target)
            .unwrap()
            .compile(GpuShaderStage::Fragment, source, "fs", MAX_SHADER_ARTIFACT_BYTES)
            .unwrap_err();
        let CompileError::Invalid(error) = error else {
            panic!("wrong rejection: {error}")
        };
        assert!(error.starts_with(&format!("{line}:{column}:")), "{error}");
        assert!(error.contains(message), "{error}");
        assert!(error.contains('^'), "{error}");
    }
}

/// Original line/column information survives indentation, expressions and shared type validation.
#[test]
fn errors_identify_the_original_python_source_location() {
    rejection(
        "@fragment\r\r\ndef fs() -> location[vec4, 0]:\r\n    return vec4(1.0)\r\n",
        1,
        11,
        "expected LF after CR",
    );
    rejection(
        "@fragment\ndef fs() -> location[vec4, 0]:\n    return missing\n",
        3,
        12,
        "unknown value 'missing'",
    );
    rejection("@fragment\ndef fs() -> location[vec4, 0]\n    return vec4(1.0)\n", 2, 30, "expected ':'");
    rejection("@fragment\ndef fs() -> location[vec4, 0]:\n\treturn vec4(1.0)\n", 3, 1, "tabs");
    rejection(
        "@fragment\ndef fs() -> location[vec4, 0]:\n    x = vec4(1.0]\n    return x\n",
        3,
        17,
        "mismatched",
    );
    rejection("@fragment\ndef fs() -> location[vec4, 0]:\n    x = vec4(1.0)\n  return x\n", 4, 3, "dedent");
    rejection("@fragment\ndef fs() -> location[vec4, 0]:\n    return vec4(1e)\n", 3, 19, "exponent");
}

/// Lexical scopes, mutable parameters, unsigned endpoints, matrix multiplication and power compose.
#[test]
fn typed_bindings_helpers_control_and_operators_validate() {
    let source = r#"class Data:
    palette: array[mat4, 4]
    color: vec4

data: uniform[Data, fragment, 0]

def pick(values: array[mat4, 4], i: i32) -> vec4:
    i += 1
    j: i32 = 0
    result = vec4(0.0)
    while j < 4:
        j += 1
        if j == 1:
            continue
        elif j == 3:
            break
        else:
            result += values[i] @ vec4(1.0)
    return result

@fragment
def fs(p: builtin[vec4, position]) -> location[vec4, 0]:
    flag = not (p.x < 0.0) and (True or False)
    lower = -2147483648
    upper = u32(4294967295)
    power = -2.0 ** 2.0 + 2.0 ** 3.0 ** 1.0
    result = pick(data.palette, i32(p.x))
    return select(data.color, result + vec4(power), flag and upper > u32(0) and lower < 0)
"#;
    for target in targets() {
        validate(&compile(target, GpuShaderStage::Fragment, source, "fs"));
    }
}

/// Parse-time admission and complete-module checks apply before choosing an unrelated valid entry.
#[test]
fn unsupported_or_invalid_python_never_silently_falls_back() {
    let cases = [
        "import os\n",
        "class Empty:\n    pass\n",
        "def f(x):\n    return x\n",
        "@compute\ndef f():\n    pass\n",
        "x = 1.0\n",
        "class Bad:\n    value: array[f32, 2]\nu: uniform[Bad, vertex, 0]\n",
        "def f() -> f32:\n    return f()\n",
        "def f() -> f32:\n    if True:\n        return 1.0\n",
        "def f() -> bool:\n    return True == True == False\n",
        "def f() -> f32:\n    return 2.0 @ 3.0\n",
        "def f() -> f32:\n    return [1.0, True][0]\n",
        "def f():\n    break\n",
        "def f() -> u32:\n    return u32(4294967296)\n",
        "def f() -> i32:\n    return -2147483649\n",
        "def f() -> i32:\n    if True:\n        x = 1\n    return x\n",
        "def f():\n    pass\n    return 1.0\n",
        "def f() -> f32:\n    return 1.0\n    return 2.0\n",
        "def f() -> f32:\n    return \"native shader\"\n",
        "def f() -> f32:\n    return [][0]\n",
        "def f() -> f32:\n    return sqrt(value=1.0)\n",
        "def f() -> f32:\n    elif True:\n        return 1.0\n    return 0.0\n",
        "def f() -> f32:\n    true = 1.0\n    return true\n",
        "def f() -> bool:\n    return True == not False\n",
        "def f():\n    True = 1\n",
        "def f():\n    False: bool = True\n",
        "def f():\n    x = 1\n    x = 2\n    +x = 3\n",
        "def f() -> bool:\n    return +True\n",
    ];
    for target in targets() {
        for bad in cases {
            let source = format!("{bad}\n@fragment\ndef fs() -> location[vec4, 0]:\n    return vec4(1.0)\n");
            let error = Compiler::new(target)
                .unwrap()
                .compile(GpuShaderStage::Fragment, &source, "fs", MAX_SHADER_ARTIFACT_BYTES)
                .unwrap_err()
                .to_string();
            assert!(!error.contains("requested graphics entry"), "{source}\n{error}");
            assert!(error.contains('^'), "{source}\n{error}");
        }
    }
}

/// Flat expressions and unary/control chains cannot evade the syntax-tree height limit.
#[test]
fn complexity_limits_cover_written_and_generated_python_trees() {
    for expression in [
        "not ".repeat(200) + "True",
        "1.0 + ".repeat(200) + "1.0",
        "(".repeat(200) + "1.0" + &")".repeat(200),
        "2.0 ** ".repeat(200) + "1.0",
    ] {
        let source = format!("@fragment\ndef fs() -> location[vec4, 0]:\n    return vec4({expression})\n");
        for target in targets() {
            let error = Compiler::new(target)
                .unwrap()
                .compile(GpuShaderStage::Fragment, &source, "fs", MAX_SHADER_ARTIFACT_BYTES)
                .unwrap_err()
                .to_string();
            assert!(error.contains("complexity limit"), "{error}");
        }
    }
}

/// LF and CRLF, with or without a final newline, must produce the same shader.
#[test]
fn crlf_and_missing_final_newline_preserve_the_program() {
    // The packaged fixture may already use CRLF. Split it into logical lines before joining.
    let lines = TRIANGLE.lines().collect::<Vec<_>>();
    let lf = lines.join("\n");
    let crlf = lines.join("\r\n");
    let reference = format!("{lf}\n");
    let variants = [format!("{crlf}\r\n"), lf, crlf];
    for target in targets() {
        let expected = compile(target, GpuShaderStage::Fragment, &reference, "fs");
        for source in &variants {
            let actual = compile(target, GpuShaderStage::Fragment, source, "fs");
            assert_eq!(actual.code, expected.code, "{source:?}");
        }
    }
}

/// Augmented assignment must not duplicate an expensive index helper call.
#[test]
fn augmented_assignment_calls_its_index_helper_once() {
    let source = r#"def choose(i: i32) -> i32:
    return i - 1

@fragment
def fs(p: builtin[vec4, position]) -> location[vec4, 0]:
    values = [vec4(0.0), vec4(0.25), vec4(0.5), vec4(1.0)]
    values[choose(i32(p.x))].x += 0.25
    return values[0]
"#;
    for target in targets() {
        let shader = compile(target, GpuShaderStage::Fragment, source, "fs");
        validate(&shader);
        match shader.code {
            ShaderCode::Wgsl(text) | ShaderCode::GlslEs300(text) => assert!(text.matches("nc_f0(").count() <= 2, "index helper duplicated:\n{text}"),
            ShaderCode::SpirV(words) => {
                let mut calls = 0;
                let mut remaining = &words[5..];
                while !remaining.is_empty() {
                    let count = (remaining[0] >> 16) as usize;
                    assert!(count > 0 && count <= remaining.len());
                    if remaining[0] & 0xffff == 57 {
                        calls += 1;
                    } // OpFunctionCall, including the entry wrapper.
                    remaining = &remaining[count..];
                }
                assert!(calls <= 2, "index helper duplicated: {calls} calls");
            }
        }
    }
}

/// Eager derivative arguments must stay outside an expanded helper's conditional returns.
#[cfg(feature = "wgpu")]
#[test]
#[ignore = "requires a native WGPU adapter"]
fn python_helper_arguments_pass_native_wgsl_uniformity_validation() {
    let source = r#"class Data:
    values: array[vec4, 4]
data: uniform[Data, fragment, 0]

def pick(values: array[vec4, 4], i: i32, unused: f32) -> vec4:
    if i < 0:
        return vec4(0.0)
    return values[i]

@fragment
def fs(p: builtin[vec4, position]) -> location[vec4, 0]:
    return pick(data.values, i32(p.x) - 1, dpdx(p.x))
"#;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default())).unwrap();
    let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
    let shader = compile(
        neocogi_platform_contracts::render::shader::ShaderTarget::Wgsl,
        GpuShaderStage::Fragment,
        source,
        "fs",
    );
    let ShaderCode::Wgsl(code) = shader.code else { unreachable!() };
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let _module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("Python frontend eager helper derivative"),
        source: wgpu::ShaderSource::Wgsl(code.into()),
    });
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "{error:?}");
}

/// Generated old-value and index locals cannot capture handwritten names
/// before or after the assignment. Oversize suffixes remain ordinary words.
#[test]
fn augmented_assignment_skips_handwritten_temporary_names() {
    let source = r#"@fragment
def fs(p: builtin[vec4, position]) -> location[vec4, 0]:
    __shader0 = p.x
    __shader000 = p.y
    values = [vec4(0.0), vec4(0.25)]
    values[i32(__shader0)].x += __shader000
    __shader1 = values[1]
    __shader18446744073709551616 = __shader1
    return __shader18446744073709551616 + values[0]
"#;
    let renamed = source.replace("__shader", "handwritten");
    for target in targets() {
        let actual = compile(target, GpuShaderStage::Fragment, source, "fs");
        let expected = compile(target, GpuShaderStage::Fragment, &renamed, "fs");
        assert_eq!(actual.code, expected.code);
        validate(&actual);
    }
}

/// The optional resource count uses the same paired declaration as
/// S-expressions. Subscripts resolve to constants in both frontends.
#[test]
fn texture_arrays_share_reflection_and_artifacts() {
    let python = r#"images: texture[fragment, 13, 3]
def fetch(img: texture) -> vec4:
    return load(img, ivec2(0))
@fragment
def fs() -> location[vec4, 0]:
    return fetch(images[1 + 1])
"#;
    let sexp = "(module (texture images fragment 13 3)
        (fn fetch ((img texture)) (returns vec4) (return (load img (ivec2 0))))
        (fragment fs () (returns vec4 (location 0)) (return (fetch (index images (+ 1 1))))))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let fragment = GpuShaderStage::Fragment;
        let invalid = |text: &str| assert!(compiler.compile(fragment, text, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        {
            let a = compile(target, fragment, python, "fs");
            let b = compile(target, fragment, sexp, "fs");
            assert_eq!(a.code, b.code);
            assert_eq!(a.textures, b.textures);
            assert_eq!(a.textures[0].slots(), 13..16);
            validate(&a);
            for (name, value) in [
                ("texture_i32", "ivec4"),
                ("texture_u32", "uvec4"),
                ("texture_3d", "vec4"),
                ("texture_2d_array_i32", "ivec4"),
            ] {
                let coord = if matches!(name, "texture_3d" | "texture_2d_array_i32") {
                    "ivec3"
                } else {
                    "ivec2"
                };
                let python = python.replace("ivec2", coord);
                let sexp = sexp.replace("ivec2", coord);
                let python = python.replace("texture", name).replace("vec4", value);
                let sexp = sexp.replace("texture", name).replace("vec4", value);
                let p = compile(target, fragment, &python, "fs");
                let s = compile(target, fragment, &sexp, "fs");
                assert_eq!(p.code, s.code);
                assert_eq!(p.textures, s.textures);
                assert_eq!(p.textures[0].slots(), 13..16);
                validate(&p);
                invalid(&python.replace(&format!("img: {name}"), "img: texture"));
                invalid(&python.replace("fetch(images[1 + 1])", "fetch(images)"));
            }
        }
        invalid(&python.replace("    return load", "    img = images[0]\n    return load"));
        invalid(&python.replace("    return load", "    other = img\n    return load"));
        invalid(&python.replace("13, 3", "14, 3"));
        invalid(&python.replace("1 + 1", "3"));
        invalid(&python.replace("fs()", "fs(i: builtin[vec4, position])").replace("1 + 1", "i32(i.x)"));
    }
}

/// A bare call is valid only for a void helper. Falling off the end of
/// a Python-like function yields the same program as an explicit return.
#[test]
fn void_statement_calls_share_the_checked_representation() {
    let s = "def consume(p: vec2):\n    if p.x < 0.0:\n        return\n@fragment\ndef fs(q: location[vec2, 0]):\n    consume(q)\n";
    let sexp = "(module (fn consume ((p vec2)) (returns void) (if (< (. p x) 0.0) (then (return))) (return))
         (fragment fs ((q vec2 (location 0))) (returns void) (call consume q) (return)))";
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let stage = GpuShaderStage::Fragment;
        {
            let a = compile(target, stage, s, "fs");
            let b = compile(target, stage, sexp, "fs");
            assert!(a.outputs.is_empty());
            assert_eq!(a.code, b.code);
            validate(&a);
        }
        for bad in ["q", "abs(q)", "consume()", "value = consume(q)", "consume(q) = q"] {
            assert!(
                compiler.compile(stage, &s.replace("consume(q)", bad), "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(),
                "{bad}"
            );
        }
    }
}

/// Discard has no value. It is legal in a helper when reached only from
/// a fragment, and is distinct from returning from that helper.
#[test]
fn discard_propagates_from_a_statement_helper() {
    let source =
        "def cut(a: f32):\n    if a < 0.5:\n        discard\n@fragment\ndef fs(x: location[f32, 0]) -> location[vec4, 0]:\n    cut(x)\n    return vec4(x)\n";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        {
            let shader = compile(target, stage, source, "fs");
            assert!(shader.uses_discard);
            validate(&shader);
            let returns = compile(target, stage, &source.replace("discard", "return"), "fs");
            assert!(!returns.uses_discard);
        }
        for invalid in ["discard x", "value = discard", "discard()", "discard\n        return"] {
            assert!(
                compiler
                    .compile(stage, &source.replace("discard", invalid), "fs", MAX_SHADER_ARTIFACT_BYTES)
                    .is_err(),
                "{invalid}"
            );
        }
    }
}

/// A call to a later helper is enough to make an otherwise immutable
/// local writable. Both source forms must deliver identical V2 artifacts.
#[test]
fn writable_parameter_annotations_resolve_forward_and_nested_calls() {
    let source = r#"
@fragment
def fs(p: location[f32, 0]) -> location[vec4, 0]:
    v = vec2(p, 1.0)
    x: f32
    if p > 0.0:
        fill(x, v.y)
    r = swap(v.yx, v.xy)
    return vec4(v, x, r)

def fill(y: out[f32], z: inout[f32]):
    y = z
    z = z + 1.0

def swap(a: out[vec2], b: inout[vec2]) -> f32:
    a = b.yx
    b = vec2(0.5)
    return 1.0
"#;
    let sexp = "(module
        (fragment fs ((p f32 (location 0))) (returns vec4 (location 0))
            (var v (vec2 p 1.0)) (var x f32)
            (if (> p 0.0) (then (call fill x (. v y))))
            (let r (swap (. v yx) (. v xy))) (return (vec4 v x r)))
        (fn fill ((y f32 (out)) (z f32 (inout))) (returns void)
            (set y z) (set z (+ z 1.0)))
        (fn swap ((a vec2 (out)) (b vec2 (inout))) (returns f32)
            (set a (. b yx)) (set b (vec2 0.5)) (return 1.0)))";
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(stage, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{s}");

        let shader = compile(target, stage, source, "fs");
        validate(&shader);
        assert_eq!(shader.code, compile(target, stage, sexp, "fs").code);
        for invalid in [
            source.replace("a = b.yx", "a = a.yx"),
            source.replace("fill(x, v.y)", "fill(0.5, v.y)"),
            source.replace("v.yx", "v.xx"),
            source.replace("location[f32, 0]", "out[f32]"),
            source.replace("out[f32]", "out[texture]"),
        ] {
            reject(&invalid);
        }
        validate(&compile(target, stage, &source.replace("fill(x, v.y)", "fill(x, p)"), "fs"));
    }
}

/// A forwarded output is initialized by the inner helper. A typed shadow
/// uses a separate lexical binding and cannot initialize its parent.
#[test]
fn writable_arguments_follow_scope_and_expression_order() {
    let source = r#"
@fragment
def fs(p: location[f32, 0]) -> location[vec4, 0]:
    a = [p, p]
    i = 0
    if bump(i) > 0:
        fill(a[i])
    return vec4(a[i])

def fill(result: out[f32]):
    write(result)

def write(value: out[f32]):
    value = 1.0

def bump(n: inout[i32]) -> i32:
    n += 1
    return n
"#;
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        validate(&compile(target, stage, source, "fs"));
        let shadow = source.replace("    write(result)", "    if True:\n        result: f32 = 0.0\n        write(result)");
        let error = Compiler::new(target)
            .unwrap()
            .compile(stage, &shadow, "fs", MAX_SHADER_ARTIFACT_BYTES)
            .unwrap_err();
        assert!(error.to_string().contains("out parameter"), "{error}");
    }
}

/// Unary plus returns a value even when the operand has writable storage.
/// Neither direct nor projected uses may gain an implicit copy-out.
#[test]
fn writable_arguments_require_a_path_before_simplification() {
    let stage = GpuShaderStage::Fragment;
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for mode in ["out", "inout"] {
            for (ret, body, prefix) in [("", "", ""), (" -> f32", "    return y\n", "r = ")] {
                for (path, invalid) in [("x", "+x"), ("v.x", "(+v).x")] {
                    let source = format!(
                        "def fill(y: {mode}[f32]){ret}:
    y = 1.0
{body}@fragment
def fs() -> location[vec4, 0]:
    x: f32
    v: vec2
    {prefix}fill({path})
    return vec4(x, v, 1.0)
"
                    );
                    validate(&compile(target, stage, &source, "fs"));
                    let bad = source.replace(&format!("fill({path})"), &format!("fill({invalid})"));
                    let err = compiler.compile(stage, &bad, "fs", MAX_SHADER_ARTIFACT_BYTES).unwrap_err();
                    assert!(err.to_string().contains("writable argument"), "{bad}\n{err}");
                }
            }
        }
    }
}

/// Extended math uses identical spellings and operation keys in both syntaxes.
#[test]
fn extended_math_matrix_and_bit_operations_share_lowering() {
    let stage = GpuShaderStage::Fragment;
    let source = r#"
@fragment
def fs() -> location[vec4, 0]:
    m = outerProduct(vec2(1.0), vec3(2.0))
    v = transpose(m)[0]
    return vec4(roundEven(v), uintBitsToFloat(floatBitsToUint(1.0)))
"#;
    let sexp = "(module (fragment fs () (returns vec4 (location 0))
        (let m (outerProduct (vec2 1.0) (vec3 2.0)))
        (let v (index (transpose m) 0))
        (return (vec4 (roundEven v) (uintBitsToFloat (floatBitsToUint 1.0))))))";
    for target in targets() {
        {
            let shader = compile(target, stage, source, "fs");
            validate(&shader);
            assert_eq!(shader.code, compile(target, stage, sexp, "fs").code);
        }
    }
}

/// Every body is checked at the opening bracket, even when selecting fs will
/// remove that body. The COM report must carry exactly the source diagnostic.
#[test]
fn private_results_cannot_be_array_elements_before_entry_selection() {
    use neocogi_com_sdk::{ComArc, ComStringExt, NcCopyFromBufferOffset, NC_E_INVALID_ARG};
    use neocogi_platform::render::compiler::CompilerObject;
    use neocogi_platform_contracts::render::abi::{ShaderCompileRequest, ShaderCompilerAbi};

    let called = "def read(x: f32) -> f32:
    xs = [modf(x)]
    return xs[0].whole
@fragment
def fs(uv: location[vec2, 0]) -> location[vec4, 0]:
    return vec4(read(uv.x))
";
    let unused = called.replace("read(uv.x)", "1.0");
    let inactive = "@fragment
def other() -> location[vec4, 0]:
    xs = [modf(1.0)]
    return vec4(xs[0].whole)
@fragment
def fs() -> location[vec4, 0]:
    return vec4(1.0)
";
    for (source, line) in [
        (called.to_owned(), 2),
        (unused, 2),
        (inactive.to_owned(), 3),
        (called.replace("modf(x)", "modf(vec2(x))").replace("].whole", "].whole.x"), 2),
        (called.replace("xs = [modf(x)]", "p = modf(x)\n    xs = [p]"), 3),
        (format!("# café\n{called}"), 3),
    ] {
        let excerpt = source.lines().nth(line - 1).unwrap();
        let expected = format!("{line}:10: array elements cannot be private result records\n{excerpt}\n         ^");
        for target in targets() {
            let error = Compiler::new(target)
                .unwrap()
                .compile(GpuShaderStage::Fragment, &source, "fs", MAX_SHADER_ARTIFACT_BYTES)
                .unwrap_err();
            let CompileError::Invalid(message) = error else {
                panic!("wrong rejection: {error}")
            };
            assert_eq!(message, expected, "{source}");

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
            assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
            assert!(report.header().into_result().is_err());
            assert!(report.code().into_result().is_err());
            assert_eq!(report.diagnostic().into_result().unwrap().to_string().unwrap(), message);
        }
    }
}

/// Ordinary records with the same fields as modf remain valid array elements.
/// A field projection also works directly or through writable helper output.
#[test]
fn array_elements_can_be_user_records_or_projected_fields() {
    let source = "class Pair:
    fraction: f32
    whole: f32

def split(x: f32, y: out[f32]):
    parts = modf(x)
    y = parts.fraction

@fragment
def fs(uv: location[vec2, 0]) -> location[vec4, 0]:
    x = uv.x
    xs = [modf(x).whole]
    y = 0.0
    split(x, y)
    pairs = [Pair(y, xs[0])]
    return vec4(pairs[0].fraction, pairs[0].whole, 0.0, 1.0)
";
    for target in targets() {
        validate(&compile(target, GpuShaderStage::Fragment, source, "fs"));
    }
}

/// Python attribute lookup projects the shared private result type.
#[test]
fn modf_result_fields_are_available_in_both_frontends() {
    let stage = GpuShaderStage::Fragment;
    let py = "@fragment\ndef fs() -> location[vec4, 0]:\n    p = modf(vec2(-1.25, 2.5))\n    return vec4(p.fraction, p.whole)\n";
    let sexp = "(module (fragment fs () (returns vec4 (location 0))
        (let p (modf (vec2 -1.25 2.5))) (return (vec4 (. p fraction) (. p whole)))))";
    for target in targets() {
        {
            let shader = compile(target, stage, py, "fs");
            validate(&shader);
            assert_eq!(shader.code, compile(target, stage, sexp, "fs").code);
        }
    }
}

/// Shared packing preserves identical byte lengths and shader code.
#[test]
fn packed_uniform_values_match_sexpressions() {
    let py = r#"
scale: uniform[f32, fragment, 4]
flags: uniform[bvec2, fragment, 4]
m: uniform[mat2, fragment, 4]

@fragment
def fs() -> location[vec4, 0]:
    uv = m @ vec2(scale)
    return vec4(uv, select(vec2(0.0), vec2(1.0), flags))
"#;
    let sexp = "(module
        (uniform scale f32 fragment 4)
        (uniform flags bvec2 fragment 4)
        (uniform m mat2 fragment 4)
        (fragment fs () (returns vec4 (location 0))
            (let uv (* m (vec2 scale)))
            (return (vec4 uv (select (vec2 0.0) (vec2 1.0) flags)))))";
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        {
            let shader = compile(target, stage, py, "fs");
            validate(&shader);
            assert_eq!(shader.uniforms.len(), 1);
            assert_eq!((shader.uniforms[0].slot, shader.uniforms[0].byte_len), (4, 48));
            assert_eq!(shader.code, compile(target, stage, sexp, "fs").code);
        }
    }
}

/// The output annotation follows the shared builtin type and stage rules.
#[test]
fn fragment_depth_annotation_selects_a_depth_only_entry() {
    let source = "@fragment\ndef fs() -> builtin[f32, frag_depth]:\n    return 0.5\n";
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        {
            let shader = compile(target, stage, source, "fs");
            validate(&shader);
            assert!(shader.writes_depth && shader.outputs.is_empty());
        }
    }
}

/// The Python frontend preserves holes and signed outputs in result classes.
#[test]
fn sparse_fragment_colors_preserve_python_member_locations() {
    let source = "class Out:\n    color: location[vec4, 0]\n    id: location[i32, 2]\n\n@fragment\ndef fs() -> Out:\n    return Out(vec4(1.0), -4)\n";
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        {
            let shader = compile(target, stage, source, "fs");
            validate(&shader);
            assert_eq!(shader.outputs.iter().map(|v| v.location).collect::<Vec<_>>(), [0, 2]);
            assert_eq!(shader.outputs[1].shape.kind, neocogi_platform_contracts::render::abi::ShaderScalar::Sint32);
        }
    }
}

/// Both frontends retain sample use through reflection. Bias depends
/// on fragment derivatives, while explicit gradients can sample in a vertex.
#[test]
fn texture_bias_and_gradients_use_the_selected_stage() {
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        for (name, stage, output) in [
            ("fragment", GpuShaderStage::Fragment, "location[vec4, 0]"),
            ("vertex", GpuShaderStage::Vertex, "builtin[vec4, position]"),
        ] {
            let result = if name == "vertex" { "(builtin position)" } else { "(location 0)" };
            for (py, sx, valid) in [
                ("sample_grad(image, uv, uv, uv)", "(sample-grad image uv uv uv)", true),
                ("sample_bias(image, uv, uv.x)", "(sample-bias image uv (. uv x))", name == "fragment"),
                ("sample_grad(image, uv, uv)", "(sample-grad image uv uv)", false),
                ("sample_grad(image, uv, uv, uv.y)", "(sample-grad image uv uv (. uv y))", false),
                ("sample_grad(image, uv.x, uv, uv)", "(sample-grad image (. uv x) uv uv)", false),
                ("sample_bias(image, uv, 1)", "(sample-bias image uv 1)", false),
            ] {
                let python = format!("image: texture[{name}, 0]\n@{name}\ndef main_entry(uv: location[vec2, 0]) -> {output}:\n    return {py}\n");
                let sexp = format!("(module (texture image {name} 0) ({name} main_entry ((uv vec2 (location 0))) (returns vec4 {result}) (return {sx})))");
                if valid {
                    let a = compile(target, stage, &python, "main_entry");
                    let b = compile(target, stage, &sexp, "main_entry");
                    assert_eq!(a.code, b.code);
                    assert_eq!(a.textures, b.textures);
                    assert!(a.textures[0].info.uses_sample);
                    validate(&a);
                } else {
                    for source in [python, sexp] {
                        assert!(compiler.compile(stage, &source, "main_entry", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{source}");
                    }
                }
            }
        }
    }
}

/// The same signed spatial offset occupies the final argument in both
/// languages. It remains constant even when the level is per fragment.
#[test]
fn constant_texture_offsets_are_checked_and_folded_before_selection() {
    for target in targets() {
        let compiler = Compiler::new(target).unwrap();
        let stage = GpuShaderStage::Fragment;
        for (py, sx, fetch) in [
            ("sample_offset(img, uv, O)", "(sample-offset img uv O)", false),
            ("sample_bias_offset(img, uv, uv.x, O)", "(sample-bias-offset img uv (. uv x) O)", false),
            ("sample_level_offset(img, uv, uv.y, O)", "(sample-level-offset img uv (. uv y) O)", false),
            ("sample_grad_offset(img, uv, uv, uv, O)", "(sample-grad-offset img uv uv uv O)", false),
            ("load_offset(img, ivec2(uv), O)", "(load-offset img (ivec2 uv) O)", true),
            (
                "load_offset(img, uvec2(uv), i32(uv.x), O)",
                "(load-offset img (uvec2 uv) (i32 (. uv x)) O)",
                true,
            ),
        ] {
            let python = format!("img: texture[fragment, 0]\n@fragment\ndef fs(uv: location[vec2, 0]) -> location[vec4, 0]:\n    return {py}\n");
            let sexp = format!("(module (texture img fragment 0) (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0)) (return {sx})))");
            for (py_arg, sx_arg, valid) in [
                ("ivec2(-4 * 2, 3 + 4)", "(ivec2 -8 7)", true),
                ("ivec2(-9, 0)", "(ivec2 -9 0)", false),
                ("ivec2(0, 8)", "(ivec2 0 8)", false),
                ("ivec2(uv)", "(ivec2 uv)", false),
                ("uvec2(0u)", "(uvec2 0u)", false),
                ("ivec3(0)", "(ivec3 0)", false),
                ("1", "1", false),
            ] {
                let a = python.replace('O', py_arg);
                let b = sexp.replace('O', sx_arg);
                if valid {
                    let actual = compile(target, stage, &a, "fs");
                    let expected = compile(target, stage, &b, "fs");
                    assert_eq!(actual.code, expected.code);
                    assert_eq!(actual.textures, expected.textures);
                    let info = actual.textures[0].info;
                    assert_eq!((info.uses_load, info.uses_sample), (fetch, !fetch));
                    validate(&actual);
                } else {
                    for source in [a, b] {
                        assert!(compiler.compile(stage, &source, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err(), "{source}");
                    }
                }
            }
        }
    }
}

/// The explicit LOD survives source resolution and V2 projection.
#[test]
fn explicit_sample_level_uses_the_float_expression() {
    let python = r#"image: texture[fragment, 0]
@fragment
def fs(uv: location[vec2, 0]) -> location[vec4, 0]:
    return sample_level(image, uv, uv.x + 1.0)
"#;
    let sexp = "(module (texture image fragment 0)
        (fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
          (return (sample-level image uv (+ (. uv x) 1.0)))))";
    for target in targets() {
        let stage = GpuShaderStage::Fragment;
        let compiler = Compiler::new(target).unwrap();
        {
            let actual = compile(target, stage, python, "fs");
            let expected = compile(target, stage, sexp, "fs");
            assert_eq!(actual.code, expected.code);
            assert_eq!(actual.textures, expected.textures);
            validate(&actual);
        }
        assert!(
            compiler
                .compile(stage, &python.replace("uv.x + 1.0", "uv"), "fs", MAX_SHADER_ARTIFACT_BYTES)
                .is_err()
        );
    }
}

/// Explicit integer levels are an overload in both
/// frontends. The V2 schema uses the existing Load and Dimensions tags.
#[test]
fn explicit_fetch_levels_match_across_frontends() {
    let python = r#"img: texture[fragment, 0]
@fragment
def fs() -> location[vec4, 0]:
    return load(img, ivec2(0), dimensions(img, 1).y)
"#;
    let sexp = "(module (texture img fragment 0)
        (fragment fs () (returns vec4 (location 0)) (return (load img (ivec2 0) (. (dimensions img 1) y)))))";
    for target in targets() {
        let fragment = GpuShaderStage::Fragment;
        {
            let a = compile(target, fragment, python, "fs");
            let b = compile(target, fragment, sexp, "fs");
            assert_eq!(a.code, b.code);
            assert!(a.textures[0].info.uses_load && a.textures[0].info.uses_dimensions);
            assert!(a.uniforms.is_empty());
            validate(&a);
        }
    }
}

/// Both frontends must keep the homogeneous position as one expression
/// through serialization, including an immediately following reference.
#[test]
fn projected_and_depth_operations_share_frontends() {
    let python = "depth: texture_depth[fragment, 0]
shadow: texture_shadow[fragment, 1]
@fragment
def fs(p: location[vec3, 0]) -> location[vec4, 0]:
    z = load(depth, ivec2(0))
    k = sample_compare_proj_level_offset(shadow, p, z, 0.0, ivec2(1))
    return vec4(k)
";
    let sexp = "(module
        (texture_depth depth fragment 0)
        (texture_shadow shadow fragment 1)
        (fragment fs ((p vec3 (location 0))) (returns vec4 (location 0))
            (let z (load depth (ivec2 0)))
            (let k (sample-compare-proj-level-offset shadow p z 0.0 (ivec2 1)))
            (return (vec4 k))))";
    for target in targets() {
        let fragment = GpuShaderStage::Fragment;
        let compiler = Compiler::new(target).unwrap();
        let reject = |s: &str| assert!(compiler.compile(fragment, s, "fs", MAX_SHADER_ARTIFACT_BYTES).is_err());
        {
            let a = compile(target, fragment, python, "fs");
            let b = compile(target, fragment, sexp, "fs");
            assert_eq!(a.code, b.code);
            assert_eq!(a.textures, b.textures);
            validate(&a);
            reject(&python.replace("texture_shadow", "texture_depth"));
            reject(&python.replace("shadow, p, z,", "shadow, p,"));
        }
    }
}
