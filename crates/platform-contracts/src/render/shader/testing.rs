//! Shared S-expression admission cases exercised through compiler and renderer COM calls.
use neocogi_platform_contracts::render::abi::GpuShaderStage;

/// A valid selected entry followed by an independently forbidden declaration or entry.
pub struct Case {
    /// Rule identified in assertion output.
    pub name: &'static str,
    /// Whole module; both selected entries must reject it.
    pub source: String,
    /// Stage of the second entry, named `outside` when present.
    pub stage: GpuShaderStage,
}
/// Resource-free entry cannot itself cause rejection.
const SELECTED: &str = "(vertex selected () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.0 1.0)))";
/// Whole-module admission includes inactive functions, declarations, and stage interfaces.
pub fn cases() -> Vec<Case> {
    [
        (
            "unused linear",
            "(struct Dummy (v f32 (location 0) (interpolate linear)))",
            GpuShaderStage::Vertex,
        ),
        (
            "unused repeated location",
            "(struct Dummy (a vec4 (location 0)) (b f32 (location 0)))",
            GpuShaderStage::Vertex,
        ),
        (
            "unused repeated builtin",
            "(struct Dummy (a vec4 (builtin position)) (b vec4 (builtin position)))",
            GpuShaderStage::Vertex,
        ),
        ("unused out of range", "(struct Dummy (a vec4 (location 64)))", GpuShaderStage::Vertex),
        ("unused matrix crosses the limit", "(struct Dummy (a mat2 (location 63)))", GpuShaderStage::Vertex),
        ("unused builtin shape", "(struct Dummy (a u32 (builtin position)))", GpuShaderStage::Vertex),
        (
            "location sixteen",
            "(vertex outside ((p vec4 (location 16))) (returns vec4 (builtin position)) (return p))",
            GpuShaderStage::Vertex,
        ),
        (
            "interpolated signed input",
            "(vertex outside ((p ivec4 (location 0) (interpolate perspective))) (returns vec4 (builtin position)) (return (vec4 p)))",
            GpuShaderStage::Vertex,
        ),
        (
            "interpolated signed output",
            "(struct V (p vec4 (builtin position)) (n i32 (location 0) (interpolate perspective centroid))) (vertex outside () (returns V) (return (V (vec4 1.0) 1)))",
            GpuShaderStage::Vertex,
        ),
        (
            "wrong stage uniform",
            "(struct U (v vec4)) (uniform u U fragment 0) (vertex outside () (returns vec4 (builtin position)) (return (. u v)))",
            GpuShaderStage::Vertex,
        ),
        (
            "oversized uniform",
            "(struct U (v (array vec4 1025))) (uniform u U vertex 0) (vertex outside () (returns vec4 (builtin position)) (return (index (. u v) 0)))",
            GpuShaderStage::Vertex,
        ),
        (
            "unused oversized declaration",
            "(struct U (v (array vec4 1025))) (uniform u U vertex 0)",
            GpuShaderStage::Vertex,
        ),
        ("void uniform", "(uniform u void vertex 0)", GpuShaderStage::Vertex),
        (
            "image load from the wrong stage",
            "(texture t vertex 0) (fragment outside () (returns vec4 (location 0)) (return (load t (ivec2 0))))",
            GpuShaderStage::Fragment,
        ),
        (
            "size query from the wrong stage",
            "(texture t vertex 0) (fragment outside () (returns vec4 (location 0)) (return (vec4 (vec2 (dimensions t)) 0.0 1.0)))",
            GpuShaderStage::Fragment,
        ),
        (
            "floating load level",
            "(texture t fragment 0) (fragment outside () (returns vec4 (location 0)) (return (+ (sample t (vec2 0.5)) (load t (ivec2 0) 1.0))))",
            GpuShaderStage::Fragment,
        ),
        (
            "vector load level",
            "(texture t fragment 0) (fragment outside ((p vec4 (builtin position))) (returns vec4 (location 0)) (return (load t (ivec2 0) (ivec2 (. p x)))))",
            GpuShaderStage::Fragment,
        ),
        (
            "mip count",
            "(texture t fragment 0) (fn unused () (returns u32) (return (textureNumLevels t)))",
            GpuShaderStage::Fragment,
        ),
        (
            "extra dimensions level",
            "(texture t fragment 0) (fn unused () (returns uvec2) (return (dimensions t 1 1)))",
            GpuShaderStage::Fragment,
        ),
        (
            "duplicate sampled slot",
            "(texture t fragment 0) (texture other fragment 0)",
            GpuShaderStage::Fragment,
        ),
        (
            "wrong stage image",
            "(texture t vertex 0) (fragment outside () (returns vec4 (location 0)) (return (sample t (vec2 0.5))))",
            GpuShaderStage::Fragment,
        ),
    ]
    .into_iter()
    .map(|(name, body, stage)| Case {
        name,
        source: format!("(module {SELECTED} {body})"),
        stage,
    })
    .collect()
}
/// Query use is valid when that entry samples the same implicitly paired texture.
pub fn valid_mixed_module() -> String {
    format!(
        "(module {SELECTED} (texture t fragment 0) (fragment outside () (returns vec4 (location 0)) (let size (vec2 (dimensions t))) (return (/ (sample t (vec2 0.5)) (. size x)))))"
    )
}

/// Fill both stage-local namespaces, including the last original resource
/// ordinal. The vertex contribution and the fragment contribution reach
/// separate pixel channels in the shared hardware test. In the extended
/// variant the fragment tint enables all implicit samples at draw time.
pub fn binding_source(textures: u32, uniforms: u32, extended: bool) -> String {
    use std::fmt::Write;
    let mut source = String::from("(module (struct U (value vec4)) (struct V (p vec4 (builtin position)) (c vec4 (location 0)))");
    for stage in ["vertex", "fragment"] {
        for i in (0..textures).rev() {
            write!(source, " (texture {stage}tex{i} {stage} {i})").unwrap();
        }
        for i in (0..uniforms).rev() {
            if extended && i == 2 {
                // One stage-local slot, physical offsets 0, 8 and 12.
                write!(
                    source,
                    " (uniform {stage}rg vec2 {stage} 2) (uniform {stage}b f32 {stage} 2) (uniform {stage}a bool {stage} 2)"
                )
                .unwrap();
            } else if extended && i == 3 {
                write!(source, " (uniform {stage}basis mat2 {stage} 3)").unwrap();
            } else {
                write!(source, " (uniform {stage}block{i} U {stage} {i})").unwrap();
            }
        }
    }
    for stage in ["vertex", "fragment"] {
        if stage == "vertex" {
            source.push_str(
                " (vertex vs ((i u32 (builtin vertex_index))) (returns V)
                (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))",
            );
        } else {
            source.push_str(" (fragment fs ((v V)) (returns vec4 (location 0))");
        }
        source.push_str(" (var colors vec4 (vec4 0.0)) (var tints vec4 (vec4 0.0))");
        if extended && stage == "fragment" {
            source.push_str(" (if (> (. (. fragmentblock0 value) w) 0.5) (then");
            for i in 0..textures {
                write!(source, " (set colors (+ colors (sample fragmenttex{i} (vec2 0.5))))").unwrap();
            }
            source.push_str("))");
        } else {
            for i in 0..textures {
                write!(source, " (set colors (+ colors (sample-level {stage}tex{i} (vec2 0.5) 0.0)))").unwrap();
            }
        }
        for i in 0..uniforms {
            if extended && i == 2 {
                write!(source, " (set tints (+ tints (vec4 {stage}rg {stage}b (select 0.0 1.0 {stage}a))))").unwrap();
            } else if extended && i == 3 {
                write!(source, " (set tints (+ tints (vec4 (index {stage}basis 0) (index {stage}basis 1))))").unwrap();
            } else {
                write!(source, " (set tints (+ tints (. {stage}block{i} value)))").unwrap();
            }
        }
        write!(source, " (let total (+ (/ colors {textures}.0) (/ tints {uniforms}.0)))").unwrap();
        source.push_str(if stage == "vertex" {
            " (return (V (vec4 (index p i) 0.5 1.0) total)))"
        } else {
            " (return (+ total (. v c))))"
        });
    }
    source.push(')');
    source
}

/// A single array reaches the end of the granted texture range. Only
/// its first and last members are live. A subsequent uniform and image
/// test the writer's mapping from declarations to expanded bindings.
pub fn array_source(first: u32) -> String {
    format!(
        r#"(module
        (texture omitted vertex 0)
        (texture images fragment {first} 3)
        (struct Tint (value vec4))
        (uniform tint Tint fragment 0)
        (texture final_image fragment 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
            (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
            (return (vec4 (index p i) 0.5 1.0)))
        (fn last ((img texture) (uv vec2)) (returns vec4) (return (sample-level img uv 0.0)))
        (fragment fs () (returns vec4 (location 0))
            (let a (load (index images 0u) (ivec2 0)))
            (return (+ (+ a (last (index images (+ 1 1)) (vec2 0.5))) (+ (. tint value) (load final_image (ivec2 0)))))))"#
    )
}

/// White requires ordered fallthrough, default selection, a local break,
/// two levels of continue forwarding and both loop header rules. The
/// iteration caps keep a broken continue implementation from hanging a GPU.
pub const STRUCTURED_FRAGMENT: &str = "(module
    (fn test ((iteration i32)) (returns bool)
        (if (== iteration 0) (then (discard)))
        (return (< iteration 2)))
    (fn check ((score i32)) (returns f32)
        (switch score
            (default (return 0.0))
            (case (+ 16 4) (return 1.0))))
    (fragment fs () (returns vec4 (location 0))
        (var total i32 0) (var visits i32 0)
        (for (var i i32 0) (< i 4) (set i (+ i 1))
            (set visits (+ visits 1))
            (if (> visits 4) (then (break)))
            (switch i
                (case 0 (set total (+ total 1)))
                (default (set total (+ total 2)) (break))
                (case 2 (switch i (case 2 (continue)) (default (break))) (break))
                (case 3 (set total (+ total 4)))
                (case 4 (set total (+ total 8))))
            (set total (+ total 1)))
        (var n i32 0)
        (do-while (test n)
            (set n (+ n 1))
            (if (> n 2) (then (break)))
            (continue))
        (if (|| (!= visits 4) (!= n 2)) (then (return (vec4 0.0))))
        (return (vec4 (check total)))))";

/// White checks value-result parameter order with aliased destinations,
/// an index expression that increments its argument and guarded stores.
pub const OUTPUT_FRAGMENT: &str = "(module
    (fn pair ((a f32 (out)) (b f32 (inout))) (returns f32)
        (set a (+ b 4.0)) (set b (+ b 1.0)) (return 3.0))
    (fn next ((i i32 (inout))) (returns i32)
        (let old i) (set i (+ i 1)) (return old))
    (fn swap ((a vec2 (out)) (b vec2 (inout))) (returns void)
        (set a (vec2 5.0 6.0)) (set b (. b yx)))
    (fn write ((n f32 (out))) (returns void) (set n 7.0))
    (fragment fs () (returns vec4 (location 0))
        (var i i32 0)
        (var a (array f32 2))
        (set (index a 0) 1.0)
        (let r (pair (index a i) (index a i)))
        (call write (index a (+ 1 (next i))))
        (call write (index a (+ 1 i)))
        (var v vec2 (vec2 1.0 2.0))
        (call swap (. v yx) (. v xy))
        (if (|| (!= r 3.0) (!= i 1)) (then (return (vec4 0.0))))
        (if (|| (!= (index a 0) 2.0) (!= (index a 1) 7.0)) (then (return (vec4 0.0))))
        (if (|| (!= (. v x) 2.0) (!= (. v y) 1.0)) (then (return (vec4 0.0))))
        (return (vec4 1.0))))";

/// A white line requires the correct column-major inverse, geometric
/// direction, float modulus, tie-breaking, bit layout and component order.
pub const MATH_FRAGMENT: &str = r#"(module
    (fn increment ((i i32 (inout))) (returns f32)
        (set i (+ i 1))
        (return -1.25))
    (fragment fs ((p vec4 (builtin position))) (returns vec4 (location 0))
        (let one (step 0.0 (. p x)))
        (let a (mat2 (vec2 one 0.0) (vec2 2.0 one)))
        (let b (mat3 (vec3 one 0.0 0.0) (vec3 2.0 one 0.0) (vec3 0.0 3.0 one)))
        (let c (mat4 (vec4 one 0.0 0.0 0.0) (vec4 2.0 one 0.0 0.0)
                     (vec4 0.0 3.0 one 0.0) (vec4 0.0 0.0 4.0 one)))
        (let prod (outerProduct (vec2 2.0 one) (vec3 one 2.0 3.0)))
        (let m (transpose (matrixCompMult prod prod)))
        (let mm (all (== (index m 0) (vec3 4.0 16.0 36.0))))
        (let ia (== (. (index (inverse a) 1) x) -2.0))
        (let ib (== (. (index (inverse b) 2) x) 6.0))
        (let ic (== (. (index (inverse c) 3) x) -24.0))
        (let bits (packHalf2x16 (vec2 one -2.0)))
        (let halfs (== bits 3221240832u))
        (let halves (all (== (unpackHalf2x16 bits) (vec2 1.0 -2.0))))
        (let sn (== (packSnorm2x16 (vec2 -1.0 one)) 2147450881u))
        (let un (== (packUnorm2x16 (vec2 one 0.0)) 65535u))
        (let s (all (== (unpackSnorm2x16 2147450880u) (vec2 -1.0 1.0))))
        (let u (all (== (unpackUnorm2x16 4294901760u) (vec2 0.0 1.0))))
        (let r (all (== (roundEven (vec4 -2.5 -1.5 0.5 1.5)) (vec4 -2.0 -2.0 0.0 2.0))))
        (var count 0)
        (let parts (modf (vec2 (increment count) (* one 2.5))))
        (let frac (all (== (. parts fraction) (vec2 -0.25 0.5))))
        (let whole (all (== (. parts whole) (vec2 -1.0 2.0))))
        (let split (&& (== count 1) (&& frac whole)))
        (let bounds (clamp (min (vec2 -1.0 2.0) one) 0.0 one))
        (let picked (mix bounds (vec2 2.0) (bvec2 true false)))
        (let weights (all (== (mix bounds picked 0.5) (vec2 1.0))))
        (let scalar (== (dot (normalize -2.0) (reflect one one)) 1.0))
        (let math (&& weights scalar))
        (let rem (== (mod -3.5 (* 2.0 one)) 0.5))
        (let direction (== (faceforward one 2.0 3.0) -1.0))
        (let zero (== (floatBitsToUint (uintBitsToFloat 2147483648u)) 2147483648u))
        (let inf (all (isinf (unpackHalf2x16 4227890176u))))
        (return (vec4
            (select 0.0 1.0 (&& (&& ia ib) (&& ic mm)))
            (select 0.0 1.0 (&& (&& sn un) (&& s u)))
            (select 0.0 1.0 (&& (&& r rem) (&& (&& split direction) math)))
            (select 0.0 1.0 (&& (&& zero inf) (&& halfs halves)))))))"#;
