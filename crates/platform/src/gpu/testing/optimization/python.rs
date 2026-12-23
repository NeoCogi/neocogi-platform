//! Python frontend workloads rendered by every native backend and actual WebGL2.
use super::{Case, COLORS, SHIFT_PIXELS, STRIPE};

/// Identical uniform layout to the S-expression corpus, including a large matrix palette.
const DECLARATIONS: &str = r#"class Record:
    matrix: mat4
    color: vec4

class Data:
    palette: array[mat4, 64]
    colors: array[vec4, 4]
    records: array[Record, 4]

data: uniform[Data, fragment, 0]

@vertex
def vs(i: builtin[u32, vertex_index]) -> builtin[vec4, position]:
    positions = [vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0)]
    return vec4(positions[i], 0.5, 1.0)
"#;
/// Complete modules use ordinary Python-like assignment; mutability is inferred by the frontend.
pub(super) fn cases() -> Vec<Case> {
    let definitions = [
        // Both shadow initializers read the enclosing parameter, including earlier writes.
        (
            "python_parameter_shadow",
            "def original(x: f32) -> f32:\n    x: f32 = x\n    return x\ndef changed(x: f32) -> f32:\n    x *= 0.5\n    x: f32 = x\n    return x\n",
            "    values: array[vec4, 2]\n    return vec4(changed(1.0), original(1.0), values[0].z, 1.0)\n",
            [[128, 255, 0, 255]; 8],
            false,
        ),
        (
            "python_helper_black",
            "def index(v: vec4, i: i32) -> f32:\n    return 0.0\n",
            "    return vec4(index(vec4(1.0), 0))\n",
            [[0; 4]; 8],
            false,
        ),
        (
            "python_helper_gray",
            "def index(v: vec4, i: i32) -> f32:\n    return 0.5\n",
            "    return vec4(index(vec4(1.0), 0))\n",
            [[128; 4]; 8],
            false,
        ),
        ("python_subscript_white", "", "    return vec4(vec4(1.0)[0])\n", [[255; 4]; 8], false),
        (
            "python_index_snapshot",
            "",
            r#"    i = i32(p.x) - 1
    record = data.records[i]
    i += 1
    return record.color
"#,
            STRIPE,
            true,
        ),
        (
            "python_mutable_snapshot",
            "",
            r#"    values = data.colors
    saved = values
    values[0] = vec4(1.0, 1.0, 0.0, 1.0)
    return saved[i32(p.x) - 1]
"#,
            STRIPE,
            true,
        ),
        (
            "python_parameter_snapshot",
            r#"def paint(values: array[vec4, 4], i: i32) -> vec4:
    values[0] = vec4(1.0, 1.0, 0.0, 1.0)
    i -= 1
    return values[i]
"#,
            r#"    values = data.colors
    painted = paint(values, i32(p.x))
    return select(values[i32(p.x) - 1], painted, i32(p.x) == 1)
"#,
            [[0; 4], [255, 255, 0, 255], COLORS[1], COLORS[2], COLORS[3], [0; 4], [0; 4], [0; 4]],
            true,
        ),
        (
            "python_helper_loop",
            r#"def before(values: array[mat4, 64], i: i32) -> bool:
    if i < 0:
        return False
    elif i >= 4:
        return False
    return values[i][0].x >= 0.0
"#,
            r#"    i = 0
    total = 0.0
    while i < i32(p.x) and before(data.palette, i):
        i += 1
        if i == 1:
            continue
        total += 0.25
    return vec4(total, 0.0, 0.0, 1.0)
"#,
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
            "python_augmented_index",
            r#"def index(values: array[vec4, 4], i: i32) -> i32:
    return i - 1
"#,
            r#"    values = data.colors
    values[index(data.colors, i32(p.x))].y += 0.25
    return values[0]
"#,
            [COLORS[0], [255, 64, 0, 255], COLORS[0], COLORS[0], COLORS[0], COLORS[0], COLORS[0], COLORS[0]],
            true,
        ),
        (
            "python_precedence",
            "",
            r#"    amount = -2.0 ** 2.0 + 2.0 ** 3.0 ** 1.0
    amount *= 0.0625
    transform = mat4(
        vec4(1.0, 0.0, 0.0, 0.0),
        vec4(0.0, 1.0, 0.0, 0.0),
        vec4(0.0, 0.0, 1.0, 0.0),
        vec4(0.0, 0.0, 0.0, 1.0),
    )
    value = transform @ vec4(amount, 0.0, 0.0, 1.0)
    flag = not 1.0 > 2.0 and False or True
    return select(vec4(0.0), value, flag)
"#,
            [[64, 0, 0, 255]; 8],
            false,
        ),
        (
            "python_parameter_snapshot",
            r#"class Value:
    color: vec4

def modify(item: Value) -> vec4:
    local = item
    local.color += vec4(0.25, 0.0, 0.0, 0.0)
    item.color += vec4(0.5, 0.0, 0.0, 0.0)
    return local.color
"#,
            r#"    value = Value(vec4(0.25, 0.0, 0.0, 1.0))
    result = modify(value)
    return result + (value.color - vec4(0.25, 0.0, 0.0, 1.0))
"#,
            [[128, 0, 0, 255]; 8],
            false,
        ),
        (
            "python_integer_shifts",
            "def count(x: u32) -> u32:\n    return x + u32(32)\n",
            r#"    wrap = (u32(1) << u32(32)) == u32(1) and (u32(1) << (u32(16) + u32(17))) == u32(2)
    left = wrap and (u32(2) << u32(31)) == u32(0) and (1 << u32(31)) == -2147483648
    right = (-8 >> u32(33)) == -4 and (u32(2147483648) >> u32(33)) == u32(1073741824)
    signed = ivec3(-1, 2, 3) << uvec3(u32(31), u32(32), u32(33))
    unsigned = uvec3(u32(2147483648), u32(4), u32(1)) >> uvec3(u32(33), u32(32), u32(33))
    vectors = all(signed == ivec3(-2147483648, 2, 6)) and all(unsigned == uvec3(u32(1073741824), u32(4), u32(0)))
    return vec4(select(0.0, 1.0, left and right), select(0.0, 1.0, vectors), f32(u32(1) << count(u32(p.x))) / 128.0, 1.0)
"#,
            SHIFT_PIXELS,
            false,
        ),
        (
            "python_unsigned_remainder",
            "",
            "    a = uvec2(u32(7), u32(8)) % uvec2(u32(4), u32(3))\n    return vec4(select(0.0, 1.0, u32(7) % u32(4) == u32(3) and all(a == uvec2(u32(3), u32(2)))))\n",
            [[255; 4]; 8],
            false,
        ),
        (
            "python_signed_remainder",
            "def remainder(a: i32, b: i32) -> i32:\n    return a % b\n",
            r#"    one = i32(data.colors[0].x)
    seven = 6 + one
    four = 3 + one
    zero = one - 1
    signs = remainder(seven, four) == 3 and -7 % four == -3 and seven % -four == 3 and -7 % -4 == -3
    endpoints = -2147483648 % -1 == 0 and -2147483648 % 2147483647 == -1 and 2147483647 % -2147483648 == 2147483647 and 7 % 0 == 0
    eager = select(seven % zero, -7 % 0, False) == 0
    vector = ivec4(seven, -7, -2147483648, 2147483647) % ivec4(four, -4, 2147483647, -2147483648)
    mixed = ivec4(-2147483648, seven, -7, -7) % ivec4(-1, zero, four, -four)
    left = -7 % ivec2(four, -four)
    right = ivec3(seven, -7, -2147483648) % four
    vectors = all(vector == ivec4(3, -3, -1, 2147483647)) and all(mixed == ivec4(0, 0, -3, -3))
    broadcast = all(left == ivec2(-3, -3)) and all(right == ivec3(3, -3, 0))
    return vec4(select(0.0, 1.0, signs and endpoints and eager), select(0.0, 1.0, vectors), select(0.0, 1.0, broadcast), 1.0)
"#,
            [[255; 4]; 8],
            true,
        ),
    ];
    definitions
        .into_iter()
        .map(|(name, helpers, body, row, uniform)| Case {
            name,
            source: format!("{DECLARATIONS}\n{helpers}\n@fragment\ndef fs(p: builtin[vec4, position]) -> location[vec4, 0]:\n{body}"),
            row,
            uniform,
        })
        .collect()
}
