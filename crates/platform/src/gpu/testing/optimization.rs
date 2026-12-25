//! Deterministic aggregate workloads for code-generation budgets and real native pixels.
#[cfg(feature = "shader-python")]
mod python;
use crate::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};
use neocogi_com_sdk::{ComBox, ComArc, NcCopyFromBufferOffset};

/// Uniform layout: 64 matrices, four colors, then four matrix/color records.
pub const UNIFORM_BYTES: u32 = 64 * 64 + 4 * 16 + 4 * 80;
/// Full-screen geometry is independent of the aggregate operation being tested.
pub const VERTEX: &str = r#"(vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
  (let positions ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
  (return (vec4 (index positions i) 0.5 1.0)))"#;
/// Source declarations also exercise arrays nested through structures, without arrays of arrays.
const TYPES: &str = r#"(struct Record (matrix mat4) (color vec4))
  (struct Data (palette (array mat4 64)) (colors (array vec4 4)) (records (array Record 4)))
  (uniform data Data fragment 0)"#;
/// Exactly representable colors make native conversion checks independent of float optimizations.
const COLORS: [[u8; 4]; 4] = [[255, 0, 0, 255], [0, 255, 0, 255], [0, 0, 255, 255], [255; 4]];
/// No valid value is selected outside the four-element color bank.
const STRIPE: [[u8; 4]; 8] = [[0; 4], COLORS[0], COLORS[1], COLORS[2], COLORS[3], [0; 4], [0; 4], [0; 4]];
/// Every derivative quad has one admitted store and one skipped store.
const INDEXED_STORE_PIXELS: [[u8; 4]; 8] = [[255; 4], [0; 4], [255; 4], [0; 4], [255; 4], [0; 4], [255; 4], [0; 4]];
/// Red and green encode the scalar and vector controls. Blue encodes a dynamic power of two per column.
const SHIFT_PIXELS: [[u8; 4]; 8] = [
    [255, 255, 2, 255],
    [255, 255, 4, 255],
    [255, 255, 8, 255],
    [255, 255, 16, 255],
    [255, 255, 32, 255],
    [255, 255, 64, 255],
    [255, 255, 128, 255],
    [255, 255, 255, 255],
];

/// One source module, its expected physical-pixel row, and its required binding contract.
pub struct Case {
    /// Stable diagnostic name, also suitable for artifact filenames.
    pub name: &'static str,
    /// Actual frontend source containing complete graphics entries and helper declarations.
    pub source: String,
    /// Every row of an 8x8 RGBA8 rendering must match these columns within one unit.
    pub row: [[u8; 4]; 8],
    /// False for pure-expression controls that read no uniform binding.
    pub uniform: bool,
}

/// General access paths, temporal snapshots, branch/loop returns, eager operators and lvalues.
pub fn cases() -> Vec<Case> {
    let definitions = [
        (
            "helper_black",
            "(fn pick ((v vec4) (i i32)) (returns f32) (return 0.0))",
            "(return (vec4 (pick (vec4 1.0) 0)))",
            [[0; 4]; 8],
            false,
        ),
        (
            "helper_gray",
            "(fn pick ((v vec4) (i i32)) (returns f32) (return 0.5))",
            "(return (vec4 (pick (vec4 1.0) 0)))",
            [[128; 4]; 8],
            false,
        ),
        ("subscript_white", "", "(return (vec4 (index (vec4 1.0) 0)))", [[255; 4]; 8], false),
        (
            "uniform_nested_fields",
            "",
            r#"(let i (- (i32 (. p x)) 1))
              (let record (index (. data records) i))
              (return (. record color))"#,
            STRIPE,
            true,
        ),
        (
            "uniform_index_snapshot",
            "",
            r#"(var i i32 (- (i32 (. p x)) 1))
              (let record (index (. data records) i))
              (set i (+ i 1))
              (return (. record color))"#,
            STRIPE,
            true,
        ),
        (
            "uniform_matrix_columns",
            "",
            r#"(let i (- (i32 (. p x)) 1))
              (return (index (index (. data palette) i) (- i 1)))"#,
            [
                [0; 4],
                [0; 4],
                COLORS[1],
                [64, 128, 191, 255],
                [191, 64, 128, 255],
                [255, 255, 0, 255],
                [0; 4],
                [0; 4],
            ],
            true,
        ),
        (
            "private_snapshot_alias",
            "",
            r#"(var values (array vec4 4) (. data colors))
              (let saved values)
              (let alias saved)
              (set (index values 0) (vec4 1.0 1.0 0.0 1.0))
              (return (index alias (- (i32 (. p x)) 1)))"#,
            STRIPE,
            true,
        ),
        (
            "returned_snapshot",
            "(fn identity ((values (array vec4 4))) (returns (array vec4 4)) (return values))",
            r#"(var values (array vec4 4) (. data colors))
              (let saved (identity values))
              (set (index values 0) (vec4 1.0 1.0 0.0 1.0))
              (return (index saved (- (i32 (. p x)) 1)))"#,
            STRIPE,
            true,
        ),
        (
            "helper_array_branch",
            r#"(fn pick ((values (array mat4 64)) (i i32)) (returns vec4)
                (if (< i 0) (then (return (vec4 0.0))))
                (let alias values)
                (return (index (index alias i) 0)))"#,
            r#"(let x (i32 (. p x)))
              (let i (select (- x 2) (+ x 60) (>= x 4)))
              (return (pick (. data palette) i))"#,
            [[0; 4], [0; 4], COLORS[0], COLORS[1], [0; 4], [0; 4], [0; 4], [0; 4]],
            true,
        ),
        (
            "helper_array_loop",
            r#"(fn pick ((values (array mat4 64)) (i i32)) (returns vec4)
                (var j i32 0)
                (while (< j 2)
                  (if (== j 1) (then (return (index (index values i) 0))))
                  (set j (+ j 1))
                  (continue))
                (return (vec4 0.0)))"#,
            r#"(let x (i32 (. p x)))
              (let i (select (- x 2) (+ x 60) (>= x 4)))
              (return (pick (. data palette) i))"#,
            [[0; 4], [0; 4], COLORS[0], COLORS[1], [0; 4], [0; 4], [0; 4], [0; 4]],
            true,
        ),
        (
            "helper_in_store_index",
            "(fn first ((values (array mat4 64))) (returns i32) (return 0))",
            r#"(var values (array vec4 4) (. data colors))
              (set (index values (first (. data palette))) (vec4 1.0 1.0 0.0 1.0))
              (return (index values (- (i32 (. p x)) 1)))"#,
            [[0; 4], [255, 255, 0, 255], COLORS[1], COLORS[2], COLORS[3], [0; 4], [0; 4], [0; 4]],
            true,
        ),
        (
            "folded_index_controls",
            "",
            r#"(var bank (vec4 1.0))
              (let past (+ 3 1))
              (let before (- 0 1))
              (set (index bank past) 0.0)
              (set (index bank before) 0.0)
              (return (vec4 (index bank 0) (index bank past) (index bank before) (index bank 3)))"#,
            [COLORS[0]; 8],
            false,
        ),
        (
            "indexed_store_derivative",
            "",
            r#"(var slots (array vec4 1))
              (set (index slots (& (i32 (. p x)) 1)) (vec4 (dpdx (. p x))))
              (return (index slots 0))"#,
            INDEXED_STORE_PIXELS,
            false,
        ),
        (
            "indexed_store_explicit_rhs",
            "",
            r#"(var slots (array vec4 1))
              (let value (vec4 (dpdx (. p x))))
              (set (index slots (& (i32 (. p x)) 1)) value)
              (return (index slots 0))"#,
            INDEXED_STORE_PIXELS,
            false,
        ),
        (
            "helper_short_circuit",
            "(fn positive ((values (array mat4 64)) (i i32)) (returns bool) (return (> (. (index (index values i) 0) x) 0.5)))",
            r#"(let x (i32 (. p x)))
              (let value (|| (== x 0) (positive (. data palette) (- x 1))))
              (return (vec4 (select 0.0 1.0 value) 0.0 0.0 1.0))"#,
            [
                [255, 0, 0, 255],
                COLORS[0],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
                COLORS[0],
                COLORS[0],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
            ],
            true,
        ),
        (
            "helper_loop_condition",
            r#"(fn before ((values (array mat4 64)) (i i32)) (returns bool)
                (if (>= i 4) (then (return false)))
                (return (>= (. (index (index values i) 0) x) 0.0)))"#,
            r#"(var i i32 0)
              (var result f32 0.0)
              (while (&& (< i (i32 (. p x))) (before (. data palette) i))
                (set i (+ i 1))
                (if (== i 1) (then (continue)))
                (set result (+ result 0.25)))
              (return (vec4 result 0.0 0.0 1.0))"#,
            [
                [0, 0, 0, 255],
                [0, 0, 0, 255],
                [64, 0, 0, 255],
                [128, 0, 0, 255],
                [191, 0, 0, 255],
                [191, 0, 0, 255],
                [191, 0, 0, 255],
                [191, 0, 0, 255],
            ],
            true,
        ),
        (
            "helper_nested_return",
            r#"(fn leaf ((values (array vec4 4)) (i i32)) (returns vec4)
                (return (index values i)))
              (fn pick ((values (array vec4 4)) (i i32)) (returns vec4)
                (var outer i32 0)
                (while (< outer 2)
                  (var inner i32 0)
                  (while (< inner 2)
                    (set inner (+ inner 1))
                    (if (== inner 1) (then (continue)))
                    (if (== outer 1) (then (return (leaf values i)))))
                  (set outer (+ outer 1)))
                (return (vec4 1.0 0.0 1.0 1.0)))"#,
            r#"(return (pick (. data colors) (- (i32 (. p x)) 1)))"#,
            STRIPE,
            true,
        ),
        (
            "computed_vector_index",
            "(fn value () (returns vec4) (return (vec4 0.25 0.5 0.75 1.0)))",
            r#"(let i (- (i32 (. p x)) 1))
              (return (vec4 (index (value) i) 0.0 0.0 1.0))"#,
            [
                [0, 0, 0, 255],
                [64, 0, 0, 255],
                [128, 0, 0, 255],
                [191, 0, 0, 255],
                COLORS[0],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
                [0, 0, 0, 255],
            ],
            false,
        ),
        (
            "integer_shifts",
            "(fn count ((x u32)) (returns u32) (return (+ x 32u)))",
            r#"(let wrap (&& (== (<< 1u 32u) 1u) (== (<< 1u (+ 16u 17u)) 2u)))
              (let left (&& wrap (&& (== (<< 2u 31u) 0u) (== (<< 1 31u) -2147483648))))
              (let right (&& (== (>> -8 33u) -4) (== (>> 2147483648u 33u) 1073741824u)))
              (let signed (<< (ivec3 -1 2 3) (uvec3 31u 32u 33u)))
              (let unsigned (>> (uvec3 2147483648u 4u 1u) (uvec3 33u 32u 33u)))
              (let vectors (&& (all (== signed (ivec3 -2147483648 2 6))) (all (== unsigned (uvec3 1073741824u 4u 0u)))))
              (return (vec4 (select 0.0 1.0 (&& left right)) (select 0.0 1.0 vectors)
                            (/ (f32 (<< 1u (count (u32 (. p x))))) 128.0) 1.0))"#,
            SHIFT_PIXELS,
            false,
        ),
        (
            "unsigned_remainder",
            "",
            "(let a (% (uvec2 7u 8u) (uvec2 4u 3u))) (return (vec4 (select 0.0 1.0 (&& (== (% 7u 4u) 3u) (all (== a (uvec2 3u 2u)))))))",
            [[255; 4]; 8],
            false,
        ),
        (
            "signed_remainder",
            "(fn remainder ((a i32) (b i32)) (returns i32) (return (% a b)))",
            r#"(let one (i32 (. (index (. data colors) 0) x)))
              (let seven (+ 6 one))
              (let four (+ 3 one))
              (let zero (- one 1))
              (let signs (&& (== (remainder seven four) 3) (&& (== (% -7 four) -3)
                            (&& (== (% seven (- four)) 3) (== (% -7 -4) -3)))))
              (let endpoints (&& (== (% -2147483648 -1) 0) (&& (== (% -2147483648 2147483647) -1)
                                (&& (== (% 2147483647 -2147483648) 2147483647) (== (% 7 0) 0)))))
              (let eager (== (select (% seven zero) (% -7 0) false) 0))
              (let vector (% (ivec4 seven -7 -2147483648 2147483647) (ivec4 four -4 2147483647 -2147483648)))
              (let mixed (% (ivec4 -2147483648 seven -7 -7) (ivec4 -1 zero four (- four))))
              (let left (% -7 (ivec2 four (- four))))
              (let right (% (ivec3 seven -7 -2147483648) four))
              (let vectors (&& (all (== vector (ivec4 3 -3 -1 2147483647))) (all (== mixed (ivec4 0 0 -3 -3)))))
              (let broadcast (&& (all (== left (ivec2 -3 -3))) (all (== right (ivec3 3 -3 0)))))
              (return (vec4 (select 0.0 1.0 (&& signs (&& endpoints eager)))
                            (select 0.0 1.0 vectors) (select 0.0 1.0 broadcast) 1.0))"#,
            [[255; 4]; 8],
            true,
        ),
    ];
    let mut cases: Vec<_> = definitions
        .into_iter()
        .map(|(name, helpers, body, row, uniform)| Case {
            name,
            source: format!("(module {TYPES} {helpers} {VERTEX} (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0)) {body}))"),
            row,
            uniform,
        })
        .collect();
    // Link all three normalized modes in the same real pipeline. Endpoints
    // have identical values at each vertex, independent of sample position.
    cases.push(Case {
        name: "normalized_varyings",
        source: "(module
          (struct V (p vec4 (builtin position)) (a f32 (location 0)) (b f32 (location 1) (interpolate perspective centroid)) (c f32 (location 2) (interpolate flat)))
          (vertex vs ((i u32 (builtin vertex_index))) (returns V)
            (let points ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
            (return (V (vec4 (index points i) 0.5 1.0) 1.0 0.0 1.0)))
          (fragment fs ((v V)) (returns vec4 (location 0)) (return (vec4 (. v a) (. v b) (. v c) 1.0))))".into(),
        row: [[255,0,255,255];8],
        uniform:false,
    });
    #[cfg(feature = "shader-python")]
    let cases = cases.into_iter().chain(python::cases()).collect();
    cases
}

/// Explicit bytes honor the same column-major and std140 layout as the frontend reflection.
pub fn uniform_bytes() -> Vec<u8> {
    let mut values = Vec::new();
    for color in COLORS.into_iter().cycle().take(64) {
        values.extend(color.map(|c| f32::from(c) / 255.0));
        values.extend([0.25, 0.5, 0.75, 1.0, 0.75, 0.25, 0.5, 1.0, 1.0, 1.0, 0.0, 1.0]);
    }
    for color in COLORS {
        values.extend(color.map(|c| f32::from(c) / 255.0));
    }
    for color in COLORS {
        values.extend([0.0; 16]);
        values.extend(color.map(|c| f32::from(c) / 255.0));
    }
    let bytes: Vec<_> = values.into_iter().flat_map(f32::to_le_bytes).collect();
    assert_eq!(bytes.len(), UNIFORM_BYTES as usize);
    bytes
}

/// Production COM compilation, binding and recording; no native test shader bypasses the compiler.
pub fn block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, case: &Case) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(case.source.as_bytes().to_vec());
    let vertex = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fragment = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let desc = PipelineDesc {
        bindings: if case.uniform {
            vec![GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(UNIFORM_BYTES),
            }]
        } else {
            Vec::new()
        },
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
        .into_result()
        .unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniform = if case.uniform {
        Some(super::bind_uniform(gpu, resources.as_com_ref(), &mut view, GpuShaderStage::Fragment, 0, &uniform_bytes()).unwrap())
    } else {
        None
    };
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// One native readback verifies every pixel, including invalid-index alpha and snapshot isolation.
pub fn assert_pixels(case: &Case, pixels: &[u8]) {
    assert_target_pixels(case, pixels, false);
}
/// SDL's opaque default framebuffer has no stored alpha channel; RGB semantics
/// remain identical, and strict RGBA is checked separately on texture targets.
pub fn assert_opaque_pixels(case: &Case, pixels: &[u8]) {
    assert_target_pixels(case, pixels, true);
}
/// Compare the actual target format without treating opaque presentation alpha as shader output.
fn assert_target_pixels(case: &Case, pixels: &[u8], opaque: bool) {
    assert_eq!(pixels.len(), 8 * 8 * 4);
    // Native qualification can also compare the exact readbacks on one
    // machine. Keep driver tolerance below for portable tests across devices.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    if let Some(directory) = std::env::var_os("NEOCOGI_SHADER_PIXEL_DIR") {
        let target = if opaque { "window" } else { "texture" };
        let file = std::path::PathBuf::from(directory).join(format!("{}.{target}.rgba", case.name));
        std::fs::write(file, pixels).unwrap();
    }
    for row in pixels.as_chunks::<32>().0 {
        for (column, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            for (channel, (actual, expected)) in pixel.iter().zip(case.row[column]).enumerate() {
                let expected = if opaque && channel == 3 { 255 } else { expected };
                assert!(
                    (i16::from(*actual) - i16::from(expected)).abs() <= 1,
                    "{} column {column}: {pixel:?}, expected {:?}",
                    case.name,
                    case.row[column]
                );
            }
        }
    }
}
