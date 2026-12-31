# Portable shader compilation, version 1

`neocogi-platform::render::compiler` implements the shader service built into the
existing platform COM plugin. Each backend is delivered in its one existing
platform library, `libnc_platform.so` on Linux. The platform compiler owns
parsing, semantic checking, optimization, selection and immutable reports.
The contracts crate defines the typed arena and its checked reader. Each
backend consumes this program through its own writer. Glow and WebGL
share one GLSL ES 3.00 writer.
The existing platform-dylib shim exports only the platform descriptor. There is
no separate shader descriptor or registration, and
no additional shared library to deploy. WGPU retains its internal translation dependency.

The contracts crate owns `neocogi.renderer` compiler declarations in
`schemas/neocogi/renderer/compiler.ncidl`. Static and loaded callers use exactly
these generated interfaces and `render::shader` snapshots/readers.

## COM acquisition and outcomes

Register or load only the selected platform descriptor. Its root implements both
`Platform` and `ShaderCompilerFactory`; QueryInterface obtains the typed shader
factory without initializing SDL, a window, or a graphics device. `create(target)`
returns an independent `ShaderCompiler` fixed to an enabled output format.

Each renderer device constructs and retains its built-in compiler with its native
output format. Shader creation and drawing perform no plugin lookup. Linked
CPU-only tools may instantiate the same `render::compiler::Factory` COM object,
or use the pure Rust `Compiler` facade. There is no global runtime lookup, erased
payload, downcast registry, or mutable last-error slot.

`ShaderCompileRequest` carries a graphics stage and output quota. The source is
UTF-8 S-expressions or Python-like shader syntax, and the separate entry argument
selects an exact named entry. S-expressions are always available with the compiler.
Python-like input requires the optional `shader-python` Cargo feature, disabled
by default and never enabled by a backend or `test-support`. The shim forwards
that same feature to its compiler. It adds no registration, dependency or Python
runtime; both enabled frontends lower to one typed graphics IR.
WGSL source input has been removed. Requests cannot change a compiler's target.
`compile_result` returns either complete success or a rejection report containing
its original status and diagnostic. The Rust `compile` facade reads that same
report and returns an owned `RenderError` on rejection.

Every successful report supplies a required `ShaderHeader` through `header()`.
It carries the selected stage, even for a vertex with no user locations, and the
target derived from the compiler's typed code. The report owns one `INcBytes`
code export, its entry name, typed input/output/uniform/texture collections and
an empty diagnostic. Code, entry, collections, items and GL native names can each
outlive the report and factory. An item retains no unrelated code. Query each
export for its own length or count. The report has no counts-only shortcut.
Individual reflection items retain their typed `info()` getters.

Rejection returns the original compiler status from the header and all artifact
getters. Invalid source/configuration, unavailable targets, exhausted quotas and
fallible output reservations retain distinct statuses. Outer COM transport or
report-allocation errors remain outer failures.

The reported entry name identifies the selected source declaration. A WGSL
module emits one independently named entry for its stage, so WGPU selects the
unique stage entry. SPIR-V uses the source entry name and GLSL uses `main`.

Syntax and validation diagnostics include one-based line/column, a bounded source
excerpt, and a caret. Raw COM diagnostics are capped at 4096 UTF-8 bytes without
splitting a character. The same bound applies to retained string capacity,
excluding object overhead and temporary formatting. Unknown identifiers in
semantic errors show at most 80 characters to keep the caret visible.
Allocation failures in infallible parser/IR/SDK allocations
may abort; the quota is an exported-artifact bound, not a total scratch-memory or
shader-execution-time guarantee.

## Vertex input types

Both frontends accept all [40 direct formats](../architecture/RENDERER_LIMITS.md#direct-vertex-formats)
as types at vertex input locations. Use the lowercase format name, keeping
lane counts and underscores. The type requires that exact storage encoding
in the pipeline. The shader operates on the value delivered by native fetch.

| S-expression parameter | Python-like parameter | Value in the shader |
| --- | --- | --- |
| `(normal snorm8x4 (location 0))` | `normal: location[snorm8x4, 0]` | `vec4` in [−1, 1] |
| `(uv float16x2 (location 1))` | `uv: location[float16x2, 1]` | `vec2` |
| `(delta sint16x2 (location 2))` | `delta: location[sint16x2, 2]` | `ivec2` |
| `(joints uint8x4 (location 3))` | `joints: location[uint8x4, 3]` | `uvec4` |
| `(color unorm10_10_10_2 (location 4))` | `color: location[unorm10_10_10_2, 4]` | `vec4` in [0, 1] |

An ordinary `uvec4` input accepts `Uint8x4`, `Uint16x4` or `Uint32x4`. The `uint8x4` declaration accepts only `Uint8x4`. Likewise `snorm8x4` rejects `Unorm8x4` even though both yield `vec4`. An application can use the ordinary type when the pipeline should choose the encoding.

These spellings reserve type and helper names. Each one requires a single
location on a vertex entry parameter or a directly bound member of its
input record. Use ordinary value types for matrices and arrays. The
compiler rejects unsupported widths such as `snorm8x3`, annotations on
builtins and other stage interfaces, and uses as uniforms, local types or
constructors. It checks every declaration, including unselected entries.

Several vertex entries may share an input record. When any member
specifies an exact format, the record can only serve as a vertex input.
All its fields require direct vertex input bindings. Pass the delivered
fields to helpers and use them in expressions or locals. For example,
`(. normal xyz)` selects three lanes of a `snorm8x4` input. Interpolation,
uniform layout and feedback keep their existing 32-bit value types.

`ProgramBinding::Location` and `ShaderLocationInfo` carry the optional
`vertex_format` as `ComOption<GpuVertexFormat>`. The Rust snapshot uses
`IoLocation::vertex_format`. The writer checks imported bindings against
the declared type, stage and direction, including the distinction between
a scalar and a one-element array. Reflection import checks direction,
stage, width, scalar family and both metadata traversals. Pipeline creation
checks each reflected input against its storage before publication.
All writers emit the delivered value type. The GPU fetch unit performs
normalization once.

## S-expression frontend

The parser accepts exactly one `(module ...)`, ASCII atoms, parentheses, whitespace,
and semicolon comments. Unicode is allowed in comments. Strings, quoting, macros,
implicit native-source escape hatches, storage/workgroup resources, and compute
entries are unsupported and reject. Identifiers start with a letter or underscore and contain
at most 128 ASCII letters, digits, or underscores. Source identifiers are resolved
before emission. The WGSL function namespace is generated independently, including
the native entry.

```lisp
(module
  (struct Camera (transform mat4))
  (struct Surface
    (clip vec4 (builtin position))
    (uv vec2 (location 0)))
  (uniform camera Camera vertex 0)
  (texture image fragment 0)

  (vertex vs ((position vec3 (location 0)) (uv vec2 (location 1)))
    (returns Surface)
    (return (Surface (* (. camera transform) (vec4 position 1.0)) uv)))

  (fragment fs ((surface Surface)) (returns vec4 (location 0))
    (return (sample image (. surface uv)))))
```

| Form | Meaning |
| --- | --- |
| `(struct NAME (FIELD TYPE [ATTRS...])...)` | Ordered value structure; referenced types are declared first. |
| `(uniform NAME TYPE STAGE SLOT)` | Named uniform block or ordinary value. The resulting block must fit 16 KiB. |
| `(texture NAME STAGE SLOT [COUNT])` | Read-only float 2D texture with a paired sampler. The optional count reserves consecutive pairs. |
| `(texture_i32 NAME STAGE SLOT [COUNT])`, `(texture_u32 NAME STAGE SLOT [COUNT])` | Signed and unsigned 2D textures. The suffix denotes the shader component type for all integer storage widths. |
| `(fn NAME (PARAMS...) (returns TYPE) BODY...)` | Helper with forward calls and no recursion. Helpers can return `void`. |
| `(vertex NAME (PARAMS...) (returns TYPE [ATTRS...]) BODY...)` | Vertex entry requiring exactly one position builtin. |
| `(fragment NAME (PARAMS...) (returns TYPE [ATTRS...]) BODY...)` | Fragment entries allow sparse color outputs, depth, both, or an unbound `void`. |

STAGE is `vertex` or `fragment`. Parameters use `(NAME TYPE [ATTRS...])`. Interface attributes are `(location N)`,
`(builtin position|vertex_index|instance_index|front_facing|frag_depth|point_size|point_coord|depth_range)`, and
`(interpolate perspective|flat [center|centroid])`. Builtin stage/direction/types
are checked, including inactive entries. Integer varyings are flat. Linear
interpolation and sample-frequency qualifiers reject because ES 3.00 cannot
represent the complete requested portable contract. User locations admit `f32`, `i32` and `u32`
scalars or vectors, with no duplicate IDs in one stage and direction.
Vertex attributes use locations 0–15. Vertex outputs and fragment
inputs use logical IDs 0–63.
Fragment colors use independent locations 0–3. Float, signed
and unsigned scalars and vectors each consume one location. Arrays of
these types consume consecutive locations, one per element. Matrices
and booleans are invalid as colors. Declarations can leave holes between
them. For instance, this entry writes two colors and reserves no slot 1.

```lisp
(struct Result (rgba vec4 (location 0)) (id u32 (location 2)))
(fragment fs () (returns Result) (return (Result (vec4 1.0) 42u)))
```

The stage packer never moves these locations. Reflection preserves the
scalar kind and width per leaf. [Pipeline validation](GPU_RENDERING.md)
checks the result against the target before any native calls.

An output-free fragment has no output locations. Its pipeline must disable
color writes. It still runs per fragment and can affect fixed-function depth.
A fragment can return `f32` with `(builtin frag_depth)`, or
include one such field in its result alongside color.

```lisp
(struct Output (color vec4 (location 0)) (depth f32 (builtin frag_depth)))
(fragment fs ((p vec4 (builtin position))) (returns Output)
    (if (< (. p x) 0.5) (then (discard)))
    (return (Output (vec4 1.0) 0.25)))
```

Every surviving path must return the entire typed value. The wrapper
writes depth on every such exit. A depth-only result uses no color
location and requires a zero channel mask. `ShaderHeader.writes_depth`
and `Shader.writes_depth` distinguish that entry from a void fragment.
The V3 reader checks the stage, direction, type and uniqueness. The
writers use `gl_FragDepth`, WGSL `@builtin(frag_depth)` and SPIR-V
`FragDepth` with `DepthReplacing`. Use `builtin[f32, frag_depth]` for
the Python-like result annotation. Pipeline creation requires a depth
attachment for either result shape, even with depth writes disabled.

Both stages accept a `vec3` input bound to `depth_range`.
The components are the clamped near and far values followed by far
minus near. The value comes from the [pipeline depth state](GPU_RENDERING.md#depth-state)
and is uniform throughout the draw.

```lisp
(fragment fs ((d vec3 (builtin depth_range))) (returns vec4 (location 0))
  (return (vec4 d 1.0)))
```

`reads_depth_range` records this requirement independently of texture
use. GLSL reads `gl_DepthRange`. The SPIR-V and WGSL writers load
the last vector of the private stage block at binding 12, offset 128.
A direct input or its member in an entry record consumes no varying
location or public uniform slot. A shader may use it to guard a
derivative without making control flow nonuniform.

ES and Vulkan shaders can write `point_size` on every vertex
return and read `point_coord` as a fragment input for point lists.
These are an `f32` diameter in pixels and a normalized `vec2` from the
upper-left corner of the rasterized point. For example,

```lisp
(struct Point (p vec4 (builtin position)) (d f32 (builtin point_size)))
(vertex vs () (returns Point) (return (Point (vec4 0.0 0.0 0.5 1.0) 4.0)))
(fragment fs ((uv vec2 (builtin point_coord))) (returns vec4 (location 0))
  (return (vec4 uv 0.0 1.0)))
```

`writes_point_size` distinguishes an explicit result from the one-pixel
default emitted by the vertex writer. `reads_point_coord` reserves two
fragment components. The [GL adapter](../../crates/platform/src/gpu/backends/glow/shader_adapter.rs)
inverts the local Y component on offscreen targets. Vulkan uses the
[native point origin](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-builtin-variables-pointcoord).
The WGSL writer rejects either built-in on the selected entry. See
[the device size limits](GPU_RENDERING.md#primitive-assembly).

Entry structures use directly bound members. Nested IO structures and
IO attributes on helper signatures reject.

Locations also admit floating-point matrices and one-dimensional
arrays of numeric scalars, vectors and matrices. A declaration reserves one
consecutive interval starting at the specified ID. A matrix uses one ID per
column. Arrays use index order, then column order within each element. For
example, `(basis (array mat3 2) (location 10))` occupies 10 through 15.
Every `ShaderLocationInfo` row reports `first_location = 10`, `columns = 3`,
`elements = 2` and `components = 3`. An ordinary scalar or vector reports
its own location and both counts equal to one. The wire representation
treats an array of length one like its element.

The receiver checks both metadata traversals, including the origin and
shape of every leaf, and rejects incomplete or overlapping intervals.
A static read of any column or element keeps the full declaration live.
Both stages must agree on the interval and shape even when different types
would occupy the same physical lanes. For instance, a `mat2x3` cannot
link to two individual `vec3` inputs. `PreparedShader` reads the full
interface for inspection.

Every declared structure checks the shape of each bound member and rejects
duplicate locations or builtins, even when no entry uses that structure.
Reflection carries one `ShaderQualifier` per location. Floating-point values
default to `PerspectiveCenter` and also allow `PerspectiveCentroid` and
`Flat`. Signed and unsigned integers always use `Flat`. The compiler,
program reader and writer retain the distinction between `Sint32` and
`Uint32` when linking attributes and varyings. An explicit `flat` takes no
sampling argument. Both sides of a varying must agree on the normalized
qualifier. Rebuild producers and consumers together for the changed
`ShaderLocationInfo` signature. Generated text includes only structures
needed by the selected optimized functions and their resources. Validation
and source limits still cover the complete module.

Types are `f32`, `i32`, `u32`, `bool`, `vec2`..`vec4`, `ivec2`..`ivec4`,
`uvec2`..`uvec4`, `bvec2`..`bvec4`, `mat2`..`mat4`, rectangular `matCxR`,
`(array TYPE COUNT)`, and named structures. Decimal/exponent literals are finite
f32 values, and integral literals are i32 unless suffixed `u`. Literals keep those
types in backend expressions, including direct intrinsic arguments. Explicit
constructors perform numeric conversions. Booleans do not implicitly convert to numbers.
Vector constructors pack components or splat one scalar; matrix constructors
supply columns; arrays/structures supply every element/member. No value exceeds
64 KiB. Arrays contain 1..4096 elements; direct arrays of arrays reject for ES300
portability (structure elements may contain arrays). Uniform matrix rows and array/member
strides must agree with std140; incompatible layouts reject before emission.
Uniform reflection retains exact WGSL bytes, with native trailing padding private
to the backend.

### Packed uniform values

A named structure reserves its entire stage-local uniform slot. Ordinary declarations with the same stage and slot
pack into one buffer. The following fragment values all use slot 2.

```lisp
(uniform scale f32 fragment 2)
(uniform enabled bool fragment 2)
(uniform bias vec2 fragment 2)
(uniform basis mat2 fragment 2)
```

In Python-like source, write `scale: uniform[f32, fragment, 2]` and
declare the remaining fields in the same order. Read `scale` directly.
Bind a single 48-byte range with `GpuBindingKind::Uniform(48)`.

| Field | Byte offset | Host representation |
|---|---:|---|
| `scale` | 0 | One `f32` |
| `enabled` | 4 | One `u32`, zero is false |
| `bias` | 8 | Two `f32` components |
| `basis` | 16, 32 | Two `f32` components followed by two padding words per column |

Boolean vectors likewise use one unsigned word per component. Ordinary
two-row matrices use a 16-byte column stride. Other numeric fields and
arrays must satisfy the existing shared WGSL/std140 layout rules.
For example `(array vec4 4)` is portable and `(array f32 4)` requires
explicit padding in the element type. A named block keeps its own
declared layout.

The compiler groups declarations in source order even across intervening
bindings. Each group becomes one private structure and one explicit
uniform binding before body checking. Source and expanded declarations
must each fit the 256-declaration bound. A block has at most 64 fields.
A selected entry retains all fields of any block it reads, preserving
offsets across entries. Unused blocks disappear. Slot and byte length
in reflection describe the full block. The vertex and fragment stages
can use the same slot number with different fields.

### Literal and expression rules

Both frontends use the same [decimal parser](../../crates/platform/src/render/compiler/decimal.rs)
for binary32 literals. It scans the entire bounded token and stores 45 integer
places and 153 fractional places in 22 fixed words. Every binary32 rounding
midpoint is a multiple of 2⁻¹⁵⁰ and has at most 150 fractional decimal
places. A single bit records whether any discarded digit was nonzero.
The parser normalizes with integer arithmetic and rounds to nearest with
ties to even. This keeps large exponent tables out of the platform library
and makes rounding independent of the host floating-point environment.

The parser preserves Rust's handling of extreme exponents. It
accumulates the magnitude up to and including the first digit that takes
it to 65,536 or above, then validates the remaining digits without changing
the value. This matters for long fractions with compensating exponents.
Tests compare accepted spellings and exact single-precision bits with
Rust, including halfway rounding, subnormals and signed zero.

The checker and the frozen program reader resolve binary operator
signatures with the same `render::shader::ast::binary_type` function.
Constant evaluation and source diagnostics remain in the checker.

Statements are `(let NAME VALUE)`, `(let NAME TYPE VALUE)`, `(var NAME VALUE)`,
`(var NAME TYPE [VALUE])`, `(set LVALUE VALUE)`,
`(if CONDITION (then BODY...) [(else BODY...)])`, `(while CONDITION BODY...)`,
`(break)`, `(continue)`, and `(return [VALUE])`. Typed variables without an
initializer start at zero. In `(var copied vec4)`, `vec4` always denotes the
type. Parameter, local and resource names cannot be `true`, `false`, a built-in
type or any structure name in the module. A structure name also cannot
be a boolean literal. Structure members use explicit
member selection and can use those names. Assignment requires a mutable local or its member,
single component, or indexed element. Resource writes and mutable globals are
absent. Conditions are bool; every path of a value-returning function must return.

The S-expression frontend also accepts these structured statements.

```lisp
(var total i32 0)
(for (var i i32 0) (< i 4) (set i (+ i 1))
  (switch i
    (case 0 (set total (+ total 1)))
    (default (set total (+ total 2)) (break))
    (case 2 (continue))
    (case 3 (set total (+ total 8))))
  (set total (+ total 1)))
(do-while (< total 20) (set total (+ total 1)))
```

- `(for INIT CONDITION STEP BODY...)` runs the initializer once. It accepts
  one `let`, `var`, `set` or `call`. A declaration stays visible through the
  test, body and step. The step accepts `set` or `call`. Use `()` to omit
  either action and `true` for an unbounded test. A private first-iteration
  flag skips the update on entry. Fallthrough and `continue` run it before
  the next test. A loop-local `break` skips the update and test.
- `(do-while CONDITION BODY...)` puts the test first in the source like
  `while`. The body runs once before that test. The generated loop guards
  the test with `!first`, so every `continue` reaches the trailing test.
- `(switch SELECTOR ARM...)` evaluates one scalar `i32` or `u32` selector.
  Labels in `(case CONSTANT BODY...)` use distinct constant integers of
  the same signedness. The optional `(default BODY...)` may appear anywhere.
  The compiler starts at the matching arm, otherwise at default or the end,
  and executes subsequent arms in order. Each arm has its own lexical
  scope. An empty arm falls through. The example reaches 16 before the
  final loop and 20 after it.
- A switch-local `break` exits the switch. When needed, the compiler wraps
  its guarded arms in a single iteration of `While`. A `continue` sets a
  private flag and breaks out of that wrapper. At its end the compiler
  forwards the jump through each remaining switch to the surrounding
  source loop. A real loop nested inside a switch owns its own jumps.
  Without local jumps an exhaustive switch can end in a terminal return
  or discard in its final arm.

The compiler lowers these forms into typed locals, conditionals and loops
before V3 serialization. The selector, test, step and arm bodies each have
one occurrence. Generated locals count against the same 1,024-local limit
as other function locals. Short-circuit `&&` and `||` use a conditional
assignment in the text writers and branch with `OpPhi` in SPIR-V. When
expansion introduces work before the right operand, the optimizer moves
that work and its result assignment together inside a guarded block.

A statement can call a void helper. The Python-like
form is a bare invocation such as `consume(p)`.

```lisp
(module
  (fn consume ((p f32)) (returns void)
    (if (< p 0.5) (then (return))))
  (fragment fs ((alpha f32 (location 0))) (returns void)
    (call consume alpha)))
```

For void helpers without writable parameters and for void entries, every
surviving path ends in an explicit `Return(None)` after lowering fallthrough.
A statement call evaluates its arguments once from left to right. When the
callee remains void in V3, its `ProgramStatement::Call` owns a range in
the caller's operand table. Both kinds of calls contribute to resource use, stage restrictions
and reachability. The reader checks the callee comes first, each operand
belongs to this call, types match, and the result is void for a statement
or non-void for a value. An unbound void result never creates a local,
output variable or empty result structure. SPIR-V still requires a result
ID on the void `OpFunctionCall` instruction.

S-expression helpers can declare writable value
parameters. An entry or texture parameter cannot use these qualifiers.

```lisp
(module
  (fn pair ((a f32 (out)) (b f32 (inout))) (returns f32)
    (set a (+ b 4.0))
    (set b (+ b 1.0))
    (return 3.0))
  (fragment fs () (returns vec4 (location 0))
    (var values (array f32 2))
    (var i i32 0)
    (set (index values i) 1.0)
    (let r (pair (index values i) (index values i)))
    (return (vec4 r (index values i) 0.0 1.0))))
```

Both destinations name element zero. The helper computes 5 for `a` and 2
for `b`. Copy-out writes 5 and then 2 to the same element. The ordinary
result `r` is 3. The same rule applies when swizzles of separate arguments
overlap. A single destination swizzle must have distinct lanes.

1. Evaluate arguments left to right. Save each dynamic index once, including
   indices of a pure `out` argument. Snapshot ordinary values and `inout`
   inputs before the call. A pure `out` destination contributes no input.
   A guarded read outside the valid range contributes zero.
2. The callee updates private locals. All reads of `out` require definite
   assignment, including the implicit read on each normal return. Track
   individual scalar components of structures, arrays, matrices and vectors.
   Keep assignments common to all surviving branches. A dynamic subscript
   alone cannot establish a particular element. A loop that can run zero
   times cannot establish assignment solely inside its body.
3. Lower each normal return to one structure, with the ordinary value first
   when present, followed by the output members in parameter order. Its
   combined layout must fit the 64 KiB value limit. A void source helper
   with outputs returns just those members. A discard returns nothing
   and suppresses all copy-out.
4. Capture that call exactly once. Project its members and store through
   the saved destinations left to right. Skip invalid stores individually.
   The writer receives immutable inputs, captures and typed stores.
   Writable caller storage never crosses the boundary as a borrowed path.

<a id="private-result-records"></a>

In V3, let `base = 256 - original_function_count`. Source
structures occupy the low ordinals. The return structure of a writable
helper uses `base + original_function_ordinal`. This charges each
source declaration once within the first 256 ordinals. Writers
also reserve four entries at ordinals 256–259 for the private `modf`
result types.
A retained helper must own its result type. An expanded helper can leave
its private result in the selected program after the call has disappeared.
These structures cannot be nested, serve as parameters or uniforms,
carry interface bindings or be returned by the graphics entry.

Fragments can terminate an invocation with `(discard)`, spelled
`discard` in the Python-like frontend. A discard inside a helper terminates
the calling fragment too. A normal `return` in a void helper returns to its
caller. Each surviving path in a value function still requires a return
value. The following fragment leaves its attachments unchanged for alpha
below 0.5.

```lisp
(module
  (fn cut ((alpha f32)) (returns void)
    (if (< alpha 0.5) (then (discard))))
  (fragment fs ((alpha f32 (location 0))) (returns vec4 (location 0))
    (call cut alpha)
    (return (vec4 alpha))))
```

`ShaderHeader.uses_discard` and `Shader.uses_discard` describe reachable
code in the selected entry. Vertex shaders reject
the flag. The compiler and V3 reader compute effects independently with
`shader::ast::UniformControl`. Callee summaries precede
callers. An ordinary return rejoins the caller, while discard also removes
the invocation from the caller's subsequent operations. Ordered evaluation
distinguishes a derivative before a possible discard from one after it.

The text writers materialize calls and derivative expressions at their
evaluation sites in shaders with discard. GLSL ES needs a syntactic return
even if all paths in a value function discard. Both the GLSL and WGSL
writers enclose such a body in `if (true)` and add an unreachable typed
return outside it. This keeps WGSL valid when wgpu translates it to GLSL.
SPIR-V closes the block
with `OpKill`. Each target preserves fragment termination through nested
calls, conditional evaluation and guarded accesses.

In S-expressions, `index` in operator position always selects a subscript.
It cannot name a helper or structure, even an unused one. It can name fields,
parameters, locals, resources and entries. Atoms starting with `$` are private
to frontend lowering. Python-like `index(v, i)` calls a helper and `v[i]` subscripts.

Expressions include `(. VALUE MEMBER_OR_SWIZZLE)`, `(index VALUE INDEX)`, typed
constructors, helper calls, unary `- ! ~`, arithmetic `+ - * / %`, comparisons,
integer bit operations/shifts, and scalar `&& ||`. Shifts use the low five bits
of each unsigned count lane. Left shift discards high bits. Signed right shift
extends the sign bit and unsigned right shift fills with zero. Numeric scalar/vector arithmetic
broadcasts scalars explicitly during lowering. Matrix multiplication uses column
semantics. Intrinsics include min/max/clamp, rounding, trigonometry, exponential
functions, vector products, normalize/reflect, mix/select, all/any, and graphics
derivatives. Source checking and V3 program admission both use
`shader::ast::{binary_type, builtin_type, valid_constructor}`. Each pass
resolves the ordered argument IDs in its own tables. This checks nominal
structure identity, scalar families, lane counts, arity and required literals
before a writer runs. The source checker separately evaluates constant
arithmetic for diagnostics. The receiving writer independently validates
the table structure, scopes, effects and declared result of each operation.
### Extended arithmetic

Both source languages use [GLSL ES 3.00 built-in names](https://registry.khronos.org/OpenGL/specs/es/3.0/GLSL_ES_Specification_3.00.pdf#page=87).
The shared `shader::ast::Math` table maps each name to one V3 operation.
All rows are available in both stages without derivative restrictions.
Each argument is evaluated once. The first operand crosses a runtime
boundary in WGSL so out-of-domain literals follow runtime shader rules.

| Operations | Operand and result rules |
|---|---|
| `radians`, `degrees`, `sinh`, `cosh`, `tanh`, `asinh`, `acosh`, `atanh`, `roundEven`, `sign` | Preserve a floating scalar or vector. `sign` also preserves signed integers. Halfway values round to even. |
| `mod(x,y)` | Compute `x - y * floor(x/y)`. Floating `y` may match `x` or be scalar. Integer `%` remains a remainder. |
| `step(edge,x)`, `smoothstep(lo,hi,x)` | Floating edges match `x` or are all scalar. Return the shape of `x`. |
| `isnan`, `isinf` | One boolean per floating component. WGSL compares the magnitude bits with the infinity encoding. |
| `faceforward(N,I,Nref)`, `refract(I,N,eta)` | Directions are matching floating scalars or vectors. `eta` is scalar. Return the direction type. |
| `matrixCompMult`, `outerProduct`, `transpose` | Componentwise multiplication requires identical matrix shapes. The outer product of vectors with R and C lanes gives C columns of R rows. Transpose exchanges dimensions. |
| `inverse`, `determinant` | Square matrices of sizes 2–4. Return a matrix and a scalar respectively. WGSL inverse uses the transposed cofactor matrix divided by the determinant. Singular input has no portable inverse. |
| `floatBitsToInt`, `floatBitsToUint`, `intBitsToFloat`, `uintBitsToFloat` | Reinterpret 32-bit components, preserving lane count. |
| `packSnorm2x16`, `packUnorm2x16`, `packHalf2x16` and corresponding `unpack` operations | Pack a `vec2` into `u32` with X in the low 16 bits. Unpack in the same order. |

The compiler also accepts `atan(y,x)` as the two-argument
form of `atan`, with the same operation as `atan2(y,x)`. For `min` and
`max` the second operand can be a matching scalar. For `clamp` both
bounds must match the input shape or both must be matching scalars.
For matching floating inputs `mix` accepts a scalar weight, a matching
floating weight, or one boolean per component for selection. False
selects the first input. `normalize`, `dot`, `distance` and `reflect`
accept scalar floating directions as well as vectors.

`modf` evaluates a float scalar or vector once. Its private structure has
two fields of that same type. `whole` truncates toward zero and `fraction`
retains the signed fractional part. In either frontend bind the result to
a local to reuse both fields. The following returns `(-0.25, 0.5, -1, 2)`.

```lisp
(let parts (modf (vec2 -1.25 2.5)))
(return (vec4 (. parts fraction) (. parts whole)))
```

The Python-like equivalent is `parts = modf(vec2(-1.25, 2.5))` followed
by `return vec4(parts.fraction, parts.whole)`. The receiving writer
checks the ordinal against the input width, verifies both member types
and rejects bindings on the private record. GLSL evaluates its native
`out` argument before constructing the record. WGSL stores the inferred
result once and SPIR-V uses `ModfStruct`.

For example, `(mod (vec2 -3.5 3.5) 2.0)` returns `(vec2 0.5 1.5)`.
Use `(index (inverse basis) 1)` to read the second column.
WGSL half packing uses 32-bit operations with round-to-nearest-even,
including subnormals and overflow, so a device lacking `SHADER_F16_IN_F32`
can still run it. The native `half_conversion_rounds_all_binary16_intervals`
test compares decoding and encoding against the half crate and checks
both sides of every finite midpoint. NaN payloads are excluded.
The compiler does not promise identical NaN payloads or rounding in
implementation-dependent cases.

### Uniform control

Selection is eager in every writer. Derivatives and implicit `sample` operations
require uniform fragment control. The checker
accepts conditions it can prove uniform, for example the following branch.

```lisp
(struct Flags (data vec4))
(uniform flags Flags fragment 0)
(fragment fs ((uv vec2 (location 0))) (returns vec4 (location 0))
  (let enabled (> (. (. flags data) x) 0.0))
  (if enabled (then (return (vec4 (dpdx uv) 0.0 1.0))))
  (return (vec4 0.0)))
```

Replacing `enabled` with `(> (. uv x) 0.0)` fails the proof. Arguments to
a derivative may vary. Conditions on the way to that operation must agree.
Both passes check the right side of `&&` and `||` under the left operand,
rejoin sibling branches, and propagate predicates on early exits to the
remaining statements. Loop conditions, breaks, continues and function exits
can affect the next iteration. Break and continue stop affecting control at
the end of their own loop. Helpers carry separate dependencies for their
result, required uniform arguments and discard. A caller substitutes the
actual arguments after evaluating each once, including unused arguments.

The proof uses a 32-bit set per dependency. Sixteen bits identify formal
arguments, fifteen track writes to mutable locals and one means unknown
or varying. Loop-carried updates include data, destination indices and
controlling conditions. All writes to a local contribute, including writes
to other members or later in the same function. Remaining mutable locals,
a reference preceding its initializer in V3 expression table order, entry
inputs, texture reads and derivative results are conservatively varying.
Literal values and uniform bindings start uniform. Unproven control produces
a diagnostic. Explicit `sample-level` and `sample-grad` remain usable under varying control.

Both frontends check numeric operations in every function before optimization,
including inactive entries and untaken branches. Facts propagate lane by lane
through literals, immutable locals, signs, arithmetic, bit operations, shifts,
scalar and vector constructors, conversions and swizzles. A known zero divisor
rejects division and unsigned remainder, even with an unknown
dividend. Signed minimum divided by −1 and nonfinite f32 results reject.
Integer addition, subtraction, multiplication and negation wrap to 32 bits.
Float-to-integer conversion truncates toward zero and checks the truncated
value against the exact destination range. Integer casts preserve bits.

Parameters, calls, mutable reads, aggregate projections, matrices and
intrinsics leave their result unknown. The checker still visits each child
and checks scalar divisors of matrix division. WGSL uses typed identity
calls where native constant evaluation could reject an operation after
helper expansion. This preserves evaluation order and leaves dynamic
domain errors unspecified. For example, an invalid constant quotient in
a helper body rejects at the division, while a parameter supplied by a
caller remains a runtime value.

Both frontends restrict `%` to matching 32-bit integer families. Only signed
remainder broadcasts a scalar against a vector. Floating remainder is rejected
because intermediate rounding in GLES can change the result even for constants.

Signed 32-bit remainder uses a quotient truncated toward zero. A nonzero
remainder carries the dividend's sign. A zero divisor yields zero, as does
`i32::MIN % -1`. The rule applies independently to each scalar or vector lane
in both frontends, including scalar broadcasts and eager selections.

`(sample IMAGE UV)` and `(sample-level IMAGE UV LOD)` use the declaration's
paired sampler. The last operand is an arbitrary
`f32` expression, including a varying such as `(+ (. uv x) 1.0)`.
Python uses `sample_level(image, uv, uv.x + 1.0)`. Explicit levels need
no implicit derivatives.

Shaders have two more ways to choose the mip level.

| S-expression | Python | Rule for a 2D texture |
| --- | --- | --- |
| `(sample-bias image uv bias)` | `sample_bias(image, uv, bias)` | Add an `f32` bias to the implicit LOD. Requires uniform fragment control, including through helper calls. |
| `(sample-grad image uv dx dy)` | `sample_grad(image, uv, dx, dy)` | Supply two `vec2` gradients of the normalized coordinates, one per screen axis. Both shader stages can use them. |

The writer clamps the bias to `[-2.0, 2.0]` before sampling. The device
reports this magnitude as `GpuLimits.max_lod_bias`. Positive bias favors coarser mips. A gradient of `(vec2 0.5 0.0)`
on a four-texel-wide image spans two texels per pixel along X. With zero
gradient along Y, a nearest mip filter selects relative level one when
that level is available. The gradients already follow the canonical
texture axes and pixel directions used by the shader.

`(load IMAGE INTEGER_VEC2)` and `(dimensions IMAGE)` operate at relative
level zero. Shaders may append an `i32` or `u32` level to either
operation, including an expression computed per fragment.

```lisp
(let level (i32 (. uv x)))
(let size (dimensions image level))
(return (load image (ivec2 0) level))
```

The Python forms are `dimensions(image, level)` and `load(image, ivec2(0), level)`.
All writers check the level against the [selected interval and sampler](GPU_RENDERING.md#selecting-a-mip-interval)
before looking up the size, then check the coordinates before fetching.
Invalid levels and coordinates return the zero value of the result type.
The image swizzle applies only to successful color reads. Exact queries
ignore filtering LOD clamps. A disabled mip filter limits exact reads to
the first selected level. Count queries reject.

Shaders may append a constant `ivec2` offset to a 2D read.
Use `sample-offset`, `sample-bias-offset`, `sample-level-offset`,
`sample-grad-offset` or `load-offset`. The offset is always last,
after the optional level for a load. Python uses underscores. Both
frontends fold pure integer expressions into signed literal components.
Imported V3 programs must provide the resulting vector constructor.
`GpuLimits.min_texel_offset` and `max_texel_offset` report the inclusive
range from −8 through 7 on each axis.

```lisp
(let shift (ivec2 (+ 1 1) 0))
(let color (sample-grad-offset image uv dx dy shift))
(return (load-offset image (ivec2 -2 0) 0 shift))
```

Filtered reads measure the offset in texels of the selected mip and
apply the sampler's address modes. A load uses integer addressing. In
this example the first coordinate becomes zero and reads the first
texel. The writer checks `-shift <= coordinate < extent - shift`
component by component before adding. Unsigned coordinates with the
high bit set fail immediately. This keeps large inputs from wrapping
into range and preserves zero on failure even with a constant-one
channel in the texture view.

A load or size query alone retains
the declared image and sampler pair in reflection and the pipeline.
The draw must bind both objects even if the native shader only reads
the image. `ProgramType::Texture { sampled, count }` carries a single
`GpuSampledType` shared by all elements of a texture declaration.
The type survives helper specialization. A formal accepts an element
of a larger declaration only when both dimension and sample class agree.
`ShaderSampledTextureInfo.sampled` is the same type in reflection and
each [pipeline binding](GPU_RENDERING.md). The report reader rejects
a changing type across observations. The declaration also reports
the union of `uses_sample`,
`uses_load` and `uses_dimensions` for that declaration in the selected
entry and its reachable helpers. Writer-inserted bounds checks do not
count as source queries. An empty use set or any change to the flags
between reads rejects the report. Helper expansion preserves the declared image
identity when computing coordinates. Operand temporaries hold values only.
Binding groups follow the renderer contract:
vertex texture/sampler pairs use group 0, vertex uniforms 1, fragment pairs 2,
fragment uniforms 3. Pair bindings are `2*slot` and `2*slot+1`.
Uniform bindings use `slot`. `BindingLimits::profile` defines independent
zero-based counts per stage and class. The compiler allows
16 pairs and 12 blocks.
Check the device's [binding limits](GPU_RENDERING.md) at import.
Stage-crossing resource use rejects.

### Image dimensions

Declarations, opaque parameters, and Python annotations use the
same type names. Append `_i32` or `_u32` to any base name for integer
components. Access to native images depends on `IGpuCapabilities::format`
and `texture_support` for that dimension and encoding.

| Base name | Sample coordinate | Each gradient | Load coordinate | Offset | Dimensions |
| --- | --- | --- | --- | --- | --- |
| `texture` | `vec2` | `vec2` | `ivec2` or `uvec2` | `ivec2` | `uvec2` |
| `texture_3d` | `vec3` | `vec3` | `ivec3` or `uvec3` | `ivec3` | `uvec3` |
| `texture_cube` | `vec3` direction | `vec3` | Unavailable | Unavailable | `uvec2` per face |
| `texture_2d_array` | `vec3` with layer in Z | `vec2` | `ivec3` or `uvec3` | `ivec2` | `uvec3` with layers in Z |

For a filtered array read, the layer is `floor(z + 0.5)` clamped to the
available layers. An exact read checks the integer layer against the layer
count and returns zero out of range. Offsets affect only X and Y in an
array. A volume uses spatial Z, so its depth shrinks with each mip level.

```lisp
(texture_2d_array_u32 labels fragment 2)
(texture_3d densities fragment 3 2)
(let label (load-offset labels (ivec3 -1 0 4) 0 (ivec2 1 0)))
(let density (sample-level (index densities 1) (vec3 0.5) 0.0))
```

The label comes from column zero of layer four. The density comes from
the second separately bound volume. The optional declaration count
always counts texture and sampler pairs, independent of the layer count.

### Projected sampling and depth

Use `texture_depth` for a raw scalar depth or `texture_shadow` for a
comparison. The cube and array spellings are `texture_cube_depth`,
`texture_cube_shadow`, `texture_2d_array_depth` and `texture_2d_array_shadow`.
Volumes have no depth type. A comparison requires a comparison sampler
and returns `f32`. Its `f32` reference follows the coordinate. A raw
read also returns `f32` and requires comparison disabled. Only a raw
depth image permits `load`, subject to the usual restriction on cubes.
Both modes permit `dimensions`. Actual storage support is reported by
the renderer for each format and dimension.

```lisp
(texture_depth atlas fragment 0)
(texture_shadow shadow fragment 1)
(let z (load atlas (ivec2 0)))
(let pass (sample-compare shadow uv z))
(let projected (sample-compare-proj-level-offset shadow stq z 0.0 (ivec2 1)))
```

Compose the operation name in this order. Start with `sample`, append
`-compare` for shadow reads, `-proj` for projection, then an optional
`-bias`, `-level` or `-grad`, followed by an optional `-offset`.
Python uses underscores, for example
`sample_compare_proj_level_offset(shadow, stq, z, 0.0, ivec2(1))`.

Projection evaluates one homogeneous coordinate. A 2D image accepts
`vec3(s, t, q)` or `vec4(s, t, unused, q)`. A volume accepts
`vec4(s, t, r, q)`. Divide the spatial coordinates and any separate
comparison reference by Q before the sample. Supply explicit
gradients in the projected coordinate system. Use nonzero Q. Cubes
and arrays reject projection.

| Comparison target | GLES and SPIR-V operations |
|---|---|
| 2D | Implicit, bias, level and gradient, each with optional projection and offset |
| Cube | Implicit, bias and gradient |
| 2D array | Implicit without offset, gradient with or without offset |

WGSL accepts implicit depth reads. Explicit raw depth levels must be
integral floating-point literals representable as `i32`. Explicit comparison
reads require literal level zero. Depth bias and gradient sample forms
reject during WGSL emission. Implicit and biased samples require uniform
fragment control, including when projection or a comparison is present.

### Integer textures

Use `texture_i32` for signed integer texels and `texture_u32` for unsigned
integer texels. A read returns `ivec4` or `uvec4`, including when the
underlying component is 8 or 16 bits. A 2D size query returns `uvec2`
for either class. Each declared array and helper parameter has one
fixed sample type. Here a helper reads an unsigned image from a pair.

```lisp
(module
  (texture_u32 ids fragment 1 2)
  (fn read_id ((t texture_u32) (p ivec2)) (returns u32)
    (return (. (load t p) x)))
  (fragment fs () (returns vec4 (location 0))
    (let id (read_id (index ids 1) (ivec2 0)))
    (return (vec4 (select 0.0 1.0 (== id 17u))))))
```

The Python declaration is `ids: texture_u32[fragment, 1, 2]`.
`load`, `load-offset` and `dimensions` work on all three targets.
GLSL ES and SPIR-V also support the sampling operations with a nearest
sampler. WGSL has no integer overload for these sampler operations.
The WGSL writer and report reader reject a selected integer declaration
with `uses_sample`, including a call made through a helper. An unused entry
containing that operation leaves a load-only entry usable.

Swizzle and zero guards operate directly on integer components. For
instance an out-of-bounds unsigned load produces four zeroes even if
the view forces an alpha of one. This keeps IDs above 16,777,216 exact.

### Arrays of paired textures

`(texture images fragment 13 3)` reserves
pairs 13, 14 and 15. A count of one is equivalent to a single declaration.
Both source validation and table import check the entire nonempty interval
before shifting a slot mask. A declaration starting at 14 with count three
fails even if the entry never uses it. So does any overlap in the same
stage and binding class.

```lisp
(module
  (texture images fragment 13 3)
  (fragment fs () (returns vec4 (location 0))
    (return (load (index images (+ 1 1)) (ivec2 0)))))
```

The Python-like equivalent uses `images: texture[fragment, 13, 3]` and
`load(images[1 + 1], ivec2(0))`. An index must resolve to a nonnegative
integer constant within the array. Reading an entire multi-element
declaration as a scalar image, using a dynamic index or attempting to
store a sampler in a value array fails before native compilation.

A helper can take an immutable parameter of any
[image type](#image-dimensions). Supply a
single declaration, a constant array element or a texture parameter of
the calling helper. The same function can read different slots at different
call sites.

```lisp
(module
  (texture images fragment 13 3)
  (fn read ((img texture) (p ivec2)) (returns vec4)
    (return (load img p)))
  (fragment fs () (returns vec4 (location 0))
    (return (read (index images 2) (ivec2 0)))))
```

The corresponding Python-like signature is
`def read(img: texture, p: ivec2) -> vec4:`. A texture cannot be an
entry parameter, a writable local, a field or a return value. Stage checks
include unused arguments. Reflection includes a texture only if an image
operation consumes it, directly or through forwarding. An unused numeric
argument such as `(load image p)` still evaluates and keeps its binding.

The V3 table has one `ProgramResource` per declaration. Its opaque
`ProgramType::Texture { count }` records the span. A `ResourceId` holds
the declaration index and a validated constant element. Blocks require
element zero. Selection remaps declaration indices and preserves element
numbers. The element expression is resolved during checking, so no
dynamic descriptor indexing reaches a writer. Use flags describe the
union over the complete selected declaration.

Each writer expands a reachable declaration once, before resolving
native references. Its first row index plus the element gives the real
binding row even for a block after a large texture array. The example
above reflects one `ShaderSampledTextureInfo` with `slot = 13` and
`count = 3`. All three pairs remain required by the pipeline. The GL
writer must return `nc_fs_tex_13`, `nc_fs_tex_14` and `nc_fs_tex_15`
exactly once each. `glsl_name()` exports the first. The renderer
queries each location independently and skips inactive uniforms.

Admission checks the complete module, including unused structures/resources,
helpers, and other entries, before output selection. Parsing is bounded to 96
levels and 100,000 nodes; a module has at most 256 declarations, a structure 64
fields, a function sixteen parameters and 1024 locals. These limits prevent
unbounded syntax expansion. Only the requested entry and reachable helpers and
resources are emitted or reflected.

## Python-like frontend

The [vertex input types](#vertex-input-types) use the same `location` annotation as other inputs.

Enable `shader-python` explicitly on `neocogi-platform` for linked applications or
CPU tools, or on `neocogi-platform-dylib` for a loaded platform. Without it the
parser module is excluded and Python-like input rejects with its original
line/column and an instruction to enable the feature. Backend selection still
enables the S-expression compiler automatically.

```sh
cargo build --profile min-size -p neocogi-platform-dylib --no-default-features \
  --features vulkan,shader-python
```

Frontend selection is deterministic: after ASCII whitespace and semicolon comments,
a leading `(` selects S-expressions; other input selects Python-like syntax. A
source contains one frontend. The Python-like parser produces the shared syntax
nodes directly, retaining byte positions into the original UTF-8 source. It does
not generate S-expression text or use Python, a VM, imports or a third-party parser.
Both parsers and shared semantic checks report the original one-based line/column,
excerpt and caret through the same Rust and COM result APIs.

```python
class Camera:
    transform: mat4

class Surface:
    clip: builtin[vec4, position]
    uv: location[vec2, 0]

camera: uniform[Camera, vertex, 0]
image: texture[fragment, 0]

@vertex
def vs(position: location[vec3, 0], uv: location[vec2, 1]) -> Surface:
    return Surface(camera.transform @ vec4(position, 1.0), uv)

@fragment
def fs(surface: Surface) -> location[vec4, 0]:
    return sample(image, surface.uv)
```

`class` declares a finite value record containing typed fields. `def` declares a
helper; `@vertex` and `@fragment` select entry stages. Parameters require types;
omitted return annotations or `None` mean void. `builtin[T, NAME]` and
`location[T, SLOT, MODE?, SAMPLING?]` apply the same IO rules as the S-expression
attributes. Uniforms use `NAME: uniform[TYPE, STAGE, SLOT]`, and paired textures
use `NAME: texture[STAGE, SLOT]` or `NAME: texture[STAGE, SLOT, COUNT]`.
Graphics annotations are absent from helper
signatures. Record layout, resource bounds and stage restrictions are unchanged.

Value types use the same portable names and `array[T, COUNT]`. Fixed array
constructors are `array[T, COUNT](...)`; `[a, b, c]` infers a fixed array from
identically typed elements. Arrays have value semantics. A
[private result record](#private-result-records) cannot be an array element.
For example, use `[modf(x).whole]`. Both `[modf(x)]` and `[p]` after
`p = modf(x)` fail at the opening bracket, even in unused functions.
A user-defined record with the same fields is an ordinary value.
`True` and `False` are boolean literals. Decimal/exponent literals retain shader
f32/i32 semantics; `u32(1)` and `u32(4294967295)` provide unsigned values. Lowercase
`true`/`false`, structural Python keywords and `array` are reserved spellings.
Strings, imports, arbitrary Python objects, methods, comprehensions, tuples,
chained comparisons, keyword arguments, `for` and conditional expressions are
unsupported. Combine comparisons with `and`; use an `if` statement for selection
requiring conditional execution. `select(a, b, condition)` stays eager.

Expressions use calls, `value.member`, `value[index]`, ordinary infix arithmetic,
bit operations, shifts, comparisons and `and`/`or`/`not`. Precedence follows Python,
including right-associative `**` above unary signs. `**` uses the floating-point
`pow` intrinsic. `@` requires a matrix operand and performs the shared matrix
product; existing shader `*` overloads remain available. Intrinsics retain their
names, with `sample_level` and `inverse_sqrt` accepted as snake-case spellings.
Shader arithmetic does not acquire Python numeric promotion, truthiness or
negative-index wrapping: invalid indexed reads return zero and writes are skipped.

Statements include assignment, typed locals, augmented assignment,
`if`/`elif`/`else`, `while`, `break`, `continue`, `pass` and `return`. Suites require
newlines and consistent space indentation; tabs and semicolon statements reject.
Parentheses/brackets permit multiline expressions. `#` comments may contain
Unicode. LF and CRLF produce identical shader code with or without a final
newline. A carriage return used as a line break must be followed by LF.

Augmented assignments capture index expressions and the old value using
fresh locals. The parser reserves the canonical decimal suffixes of all
handwritten `__shaderN` identifiers before assigning temporary names.
A name with leading zeroes or an overflowing suffix remains an ordinary
identifier. This avoids storing and sorting every word in the module.

A first local assignment declares a value. A later assignment or member/index
write makes its declaration mutable; otherwise it retains immutable SSA/view
optimizations. `name: TYPE = value` provides an explicit type, and `name: TYPE`
starts at typed zero. A colon always requires a type. A value with that name
cannot supply an inferred initializer. Names declared in a branch or loop stay
inside it. Explicit typed declarations may shadow outer locals and parameters.
The initializer reads the current outer value, including earlier writes to
a parameter. A second declaration in the same block is invalid.
Writing an ordinary input creates a private mutable value copy at function
entry, including when an aggregate member is modified. Caller storage stays
unchanged unless the signature explicitly declares a writable parameter.

`out[T]` and `inout[T]` use the same copy rules
as their S-expression equivalents. A helper can be declared after its callers.

```python
@fragment
def fs(p: location[f32, 0]) -> location[vec4, 0]:
    value = p
    previous: f32
    advance(previous, value)
    return vec4(previous, value, 0.0, 1.0)

def advance(old: out[f32], current: inout[f32]):
    old = current
    current = current + 1.0
```

The resolver collects writable positions before processing each function's
lexical scopes. Passing a local to such a position makes its declaration
mutable, even when the call appears in an expression. Passing an ordinary
input uses its private copy. Passing an `out` or `inout` parameter forwards
the helper's existing private storage. Only the return from the enclosing
helper copies it back to its own caller.

Augmented assignment captures every target index and its previous value once,
before evaluating its right operand. Generated local names avoid every identifier
written in the module, including later declarations.

Both frontends enforce 96 syntax-tree levels and 100,000 syntax nodes, including
generated forms. The Python-like lexer additionally caps its token stream at
200,000 entries. Existing source, local, declaration and artifact limits apply.
Compiler construction fixes the target. Parsing and source validation finish
before optimization and emission.
Equivalent Triangle programs are tested for byte-identical WGSL, GLSL and SPIR-V
artifacts, as well as identical reflection. Native and WebGL tests render both
frontends' snapshot, indexing, parameter-copy and control-flow workloads.

The following earlier qualifications used older COM versions. For the
current library and discovery export see [renderer migration results](#renderer-migration-results).

On 2026-11-12, rustc 1.102.0-nightly (`3ef0c22cd`) produced a 459,424-byte
complete Vulkan library with both frontends, rebuilt std and immediate-abort
panics. Its only defined dynamic export was `nc_get_plugin_descriptor_v1`.
The loaded COM compiler accepted both source forms after root/factory release,
and the dynamic min-size Python-like Triangle rendered 60 frames. Exact-location
and retained-diagnostic tests, five output feature graphs, native GLSL/SPIR-V/WGSL
validation, all three native backend suites, seven Python-like pixel workloads,
Chromium WebGL/DOM/audio, Clippy and rustfmt passed. Extracted archives and their
independent nightly/stable COM consumers passed. Logs and the qualified library
are retained locally in `/tmp/neocogi-python-frontend/`, outside Cargo targets.

The historical optional-frontend qualification on the same nightly produced
418,104 bytes with `--features vulkan` and 459,424 bytes with
`--features vulkan,shader-python`. Both are complete normal platform libraries
below 524,288 bytes. The loaded COM probe checks Python rejection in the default
library and acceptance in the opt-in library, independently of the test host's
features. Set `NEOCOGI_TEST_SHADER_PYTHON=1` when qualifying an opt-in library;
the default expectation is disabled. Source-located disabled-feature errors,
ten output/frontend configurations, default and opt-in native examples, browser
execution, dependency graphs and package checks are covered. Evidence is kept
locally in `/tmp/neocogi-optional-python/`.

With COM/IDL `0.2.0-alpha.4`, the same min-size builds produced 418,120 bytes by
default and 459,440 bytes with `shader-python`, still below 524,288 bytes. Their
sole defined dynamic export was `nc_get_plugin_descriptor_v2`, matching that
SDK loader. Both libraries pass the actual loaded COM probe and run Triangle,
Helmet and BrainStem. Native tests, static examples and relocated deployments
pass on Vulkan, GLES3 and WGPU; Chromium DOM/WebGL/audio, generated WGSL
validation and independent nightly/stable consumers of extracted packages pass
as well. Reports and copied deployments are retained locally in
`/tmp/neocogi-com-alpha4/`. These short example runs qualify execution and size;
they are not new performance comparisons.

## Backend artifacts and build features

| Renderer | Fixed output | Renderer feature |
| --- | --- | --- |
| WGPU | Generated UTF-8 WGSL | `wgpu` |
| GLES3/WebGL2 | Generated UTF-8 GLSL ES 3.00 | `glow` / `webgl` |
| Vulkan | SPIR-V 1.0 words, little-endian byte export | `vulkan` |

The compiler, audio and window hosting are built into the SDK, which defaults
to Glow. Its only
shader Cargo feature is the default-off `shader-python` frontend. Renderer
features imply their writers; there are no separate compiler or output flags.
Disabling defaults requires one explicit renderer. Zero or multiple renderers
reject at build time; each compiler instance returns only its configured target. The internal virtual renderer used by unit
tests and `test-support` supplies WGSL fixtures alongside the selected renderer.

[Registered activation](../../crates/platform/src/platform/binding.rs)
binds the exact compiled backend through a private `IPlatformAssembly`.
The drawable requirement and writer target and revision must match the
build. The same backend identity must also supply an independently checked
`IShaderWriterV3` projection. A mismatch rejects the one-shot binding.
A failed profile call propagates its outer status. Successful activation
takes the root once, before exposing it to the runtime.

Direct `PlatformObject::new()` defers this fallible selection until a
service needs it. Neither path needs video initialization to provide
audio or a compiler. Before a window opens, assembly builds a fixed
compiler from the selected writer. Device admission checks that profile
against the actual native family and checks each incoming artifact again.
The extra WGSL test writer cannot select a different device family.

Compilation is CPU work and needs no open window. The SPIR-V writer uses the small
`spirv` opcode/enumeration crate, selected by Vulkan. No Naga frontend, Naga writer,
external compiler process or temporary cross-language round trip is used by the
plugin. WGPU's independent native translation may still depend on Naga.

The historical COM/IDL `0.2.0-alpha.4` qualification for built-in audio/window hosting and
default Glow measured 473,872 bytes for Glow and 515,432 with Python. Vulkan
measured 418,120 and 459,440 bytes. All four libraries fit below 524,288 bytes
and exported the ABI v2 discovery symbol. Loaded COM probes, three example
runs, default and explicit renderer builds, 28 invalid feature selections,
native suites, Chromium and independent nightly/stable archive consumers
passed. The local evidence is in `/tmp/neocogi-builtin-platform/`.

All writers consume the same validated typed IR. Generated shaders return
zero for out-of-range array/vector/matrix/image reads; local writes outside the
index range are skipped. Guards execute before an indexed pointer or texel fetch
is formed. In WGSL the original captured index controls the guard. Inside
the guard, a dynamic subscript also has a legal upper bound so native constant
folding can validate a skipped branch. An out-of-range access never reads or
changes the nearest element.
GL exports reflected block and combined-sampler names; other outputs return
`NC_E_NOINTERFACE` for these getters.

### Projection and helper lowering

All writers share the decomposition of local/uniform member and index paths.
An addressable read checks the complete path and loads its selected leaf; it does
not copy an array or structure merely to select one element. Proven integer
indices omit runtime bounds branches. Dynamic indices evaluate once, including
when an earlier projection is invalid. Indexed stores evaluate the complete
right-hand value once in its source control region, then evaluate dynamic
indices once from root to leaf. Expanded helper statements run immediately
before their captured operand. A generated bounds guard encloses only native
index or pointer formation and the leaf write. A proven invalid store still
evaluates its operands and skips the write. Constant invalid reads return typed
zero. No floating-point algebra is reassociated or folded by this optimization.

Immutable uniform views retain their declaration-time index values. Immutable
locals can share stable storage, while mutable locals and snapshots of mutable
values retain separate owned storage. SPIR-V keeps ordinary immutable scalar and
vector values in SSA; real owned aggregates receive one function allocation at
their declaration. Only an unaddressable computed aggregate requiring dynamic
selection needs temporary storage. Conditional reads, short-circuit expressions
and guarded image loads join their results with SSA Phi instructions.

After whole-module validation, a shared IR pass expands small value-returning
helpers with array/matrix parameters or structures containing them. During an
expanded call, aggregate arguments may borrow caller storage: helpers cannot
write caller locals or resources, and the caller is suspended. Ordinary lets and
returned snapshots keep their value semantics. Scalar arguments still evaluate
eagerly, even when unused; short-circuit operands stay conditional. Expanded
returns terminate remaining callee work, and loop conditions reevaluate after
continue. Fresh typed locals preserve lexical scopes without name collisions.

Expansion shares a limit of eight nested levels and 65,536 units of
additional IR work across the module. Aggregate expansion is optional and
also skips helpers costing more than 512 units. Those calls retain value
semantics. Texture parameters require expansion, including in larger
helpers. Each read becomes a reference to the caller's concrete declaration
and element before selection. Exceeding the shared limits in a required
expansion fails compilation. At most 64 nested
early-return guards may enclose any statement across expanded helpers.
Each guard keeps the suffix in scope for earlier declarations. The compiler
checks this bound before entering a suffix and allocates its rows as needed.
Straight-line statements consume no guards. The optimizer keeps an
ordinary aggregate call when the callee has more return sites than
available guards or directly calls a texture helper.

Introducing mutable temporaries during expansion can make a previously
proven predicate unknown. For entries using derivatives or implicit
sampling the compiler checks the selected generation while the checked
source rows are still available. If proof fails, it drops that generation
and retries once with optional aggregate expansion disabled. Required
texture specialization, store captures and control rewrites still run
with the same limits. A second failure identifies fragment uniformity at
the source entry. A writer independently checks the received generation.

The checker computes the expected active
bindings from the original call graph in callee-first order. Admission
compares those bindings with the selected program before emission.
These limits bound compiler expansion. GPU execution cost depends on the
algorithm.

GLSL has standard `main`. Canonical vertex position `(x,y,z,w)` becomes
`(x,-y,2*z-w,w)` once. Vulkan negates clip Y once. The renderer continues to own
presentation restoration, fragment-height normalization, winding, viewport/scissor,
and target policy. Derivatives retain the existing canonical signed axis.

The complete Vulkan platform bundle exports `nc_get_plugin_descriptor`.
The executable initializes its linked COM host and supplies runtime access to
the provider. Build and qualify this single library with the repository's
`channel = "nightly"`, rebuilt std, `min-size`, and immediate-abort panics:

```sh
cargo build --locked -p neocogi-platform-dylib --no-default-features \
  --features vulkan --profile min-size
stat -c %s target/min-size/libnc_platform.so
NEOCOGI_PLATFORM_DYLIB="$PWD/target/min-size/libnc_platform.so" \
NEOCOGI_TEST_BACKEND=vulkan \
  cargo test --locked -p neocogi-platform --no-default-features --features vulkan,test-support \
  --test compiler_plugin -- --ignored --exact dynamic_platform_plugin_exposes_its_builtin_compiler
NEOCOGI_SHADER_VALIDATORS=1 cargo test --locked -p neocogi-platform \
  --features test-support,glow --test sexp_compiler
```

For a Vulkan provider built with `--features vulkan,shader-python`,
also set `NEOCOGI_TEST_SHADER_PYTHON=1` when running the probe.
Both configurations share an advisory size target of 768 KiB (786,432 bytes).
CI reports the size of each library and warns above the target. The
renderer is the same in both. Python syntax is opt-in.

The dynamic probe loads the actual platform library, queries the built-in
COM factory and checks revision 3, exact
`Snorm8x4` input reflection and code/diagnostic ownership after root release.
Set `NEOCOGI_PRE_DIRECT_DYLIB` to a trusted Vulkan provider from `0736dd9`
and run the ignored `compiler_plugin` test
`pre_direct_platform_is_rejected_before_root_acquisition` to verify rejection
of the previous platform signature. Use the target's `.dll`/`.dylib`
filename on Windows/macOS. Numeric emission uses Display/explicit bits rather
than Debug so min-size formatting cannot erase literals or symbol identity.

The CPU `shader_compile` example accepts
`wgsl|glsl|spirv vertex|fragment ENTRY INPUT OUTPUT`. Native validation tests run
`glslangValidator` and `spirv-val` when available; setting
`NEOCOGI_SHADER_VALIDATORS=1` makes missing validators fail qualification.

## Admission and transfer lifetime

The source limit (`MAX_SHADER_SOURCE_BYTES`) is one MiB. The entry name is at
most 128 UTF-8 bytes. Generated text, including WGSL, may exceed one MiB.
For every target, `entry bytes + selected code bytes` must fit both the caller
cap and the four MiB artifact limit (`MAX_SHADER_ARTIFACT_BYTES`).
SPIR-V code bytes are exactly four times its word count. Inputs and temporary
intermediate representations are not retained code and do not inflate this charge. The bounded GLSL writer checks growth before allocating. This is
not a total compiler scratch/RSS, shader-time or native-device fault guarantee.

Reflection has independent bounds of 16 attribute locations, 64 logical
interstage leaves and one stage's binding counts from the compiler
profile. The admitted GLSL length bounds each GL-only native name.
The checked aggregate covers at most 28 names.
Both emission and import require the canonical name for every stage,
class and slot. This keeps a singleton in one stage from aliasing an
independently compiled array in the other stage.

The device operation gate encloses the complete transaction. Input bytes are
charged before counted-source callbacks. A provider reservation C is admitted
from actual remaining bytes before compile and passed as the compiler cap. Input
allocations are released before their receipt after compile returns. The importer
checks the report status, stage, target, revision and retained program size
before requesting code. It bounds the checked sum of the entry and code
export lengths against both caps before narrowing it. It validates the collection
bounds, stages, directions, qualifiers, unique locations and slots, and GL names,
then shrinks C to actual code payload P.

`ShaderHeader.program_bytes` is the checked sum of decoded row sizes for
the nine selected program tables. It excludes allocator overhead, scratch
and wire conversion buffers. Reports without a retained program return zero.
The importer rejects values above 64 MiB. Devices require a retained
program and reserve those bytes once against the device budget before
admitting the receiving copy. The four MiB artifact ceiling still measures
only the entry and code.

Receiving P is charged before copying. The importer checks the entry bytes
against the requested name and decodes according to the admitted header.
Text must be valid UTF-8. SPIR-V must contain at least five complete
little-endian words and have the correct magic. The importer compares the
header, reflection and retained lengths again. On failure, provider objects
release before their reservations. After releasing temporary exports the
device discards any recording abandoned by a callback before returning.

A shader retains the compilation report and pays `2P + program_bytes`.
Dependent pipelines share that version. The last version owner releases the
report while both provider reservations are still live. A native executable
can keep the receiving charge until GPU completion without keeping the writer
or program alive.

### Linked raster stages

Before native preparation a device specializes stages with
interstage varyings through the two retained compilation reports. The
pipeline assigns physical locations from the vertex outputs. It passes the
matching subset to the fragment writer. Stages without any linkage use
their standalone code. The device holds no registry borrow
during the calls. It checks the report identities and entry points before
and after each specialization, imports code using the stage's original
format and byte limit and retains both stages only after successful import.

A recorded pipeline fixes the device, programs, writer identities, target,
revision and ordered assignments. Blocks can share that pipeline. A
pipeline-local `OnceCell` holds one successful pair across all native target
variants. A failed second stage releases the first candidate and leaves the
slot empty. No draw can use a partially prepared pair. Replaying an accepted
pair requires no more writer calls.

The device collects dropped resource handles after the last stream
callback. It reserves at most the remaining device bytes for the incoming
export. `IShaderCompilation::specialize_result(request, assignments,
captures, max_code_bytes)` takes that current allowance as its final
argument, excluding the entry point. The compiler passes the smaller of
this amount and its original code ceiling to the writer. The caller can
reduce this limit for a single emission without changing the report.

The device budget pays for the actual incoming bytes and an independent receiving
allocation before copying. If a stage matches the standalone bytes, both
temporary charges are released. Otherwise the native pipeline uses the replacement
and keeps its receiving charge through retirement. Both code paths retain
the original entry point and resource bindings.

### Vertex outputs for transform feedback

A GLSL ES or SPIR-V compiler can specialize a retained vertex
entry for capture. A successful specialization proves the shader layout.
Execution also requires the device's [transform feedback capability](GPU_RENDERING.md#transform-feedback).
The recorder uses a capture-only invocation and a separate raster invocation
to preserve vertex order and the full varying budget. The combined variant
remains available to callers specializing a shader directly.
WGSL capture requests return `RENDER_E_UNSUPPORTED`.

```rust
let request = ShaderVariantRequest {
    kind: ShaderVariantKind::CaptureOnly,
    feedback: ComOption::Some(GpuFeedbackMode::Interleaved),
};
let rows = [ShaderVaryingAssignment { location: 16, row: 0, component: 0 }];
let selectors = [GpuFeedbackVarying::Location(16), GpuFeedbackVarying::Position];
let result = vertex.specialize_result(
    request,
    NcCopyFromBufferOffset::new(0, &rows),
    NcCopyFromBufferOffset::new(0, &selectors),
    available_code_bytes,
).into_result()?;
```

Both compiler and writer check the selected outputs and their assignment
map. The selectors are unique and ordered. A location selects a scalar or
vector leaf, including a single matrix column or array element. Position
selects four components. Point size requires an explicit shader output.
An interleaved record has up to 64 components. Separate mode permits up to
four streams with one leaf per stream. Every component occupies four bytes.
For a vec3 at location 16 the example places position at byte 12 and the
next vertex at byte 28. Separate mode would use strides 12 and 16.

`CaptureOnly` has exactly the selected user locations. Its position
built-in remains in canonical clip space. `RasterAndCapture` also admits
the varying rows consumed by the fragment stage. Selecting position in
that variant needs a spare vec4. If all rows are occupied, request the
capture and raster variants separately. Trying to reconstruct canonical
position from adjusted raster coordinates can lose small Z values.

GLSL ES names a captured user output `nc_varying_<location>` and uses
`gl_PointSize` for the explicit diameter. For position, select
`gl_Position` in a capture-only program and `nc_capture_position` in a
combined program. The combined program saves position before adapting
Y and Z for rasterization. The SPIR-V writer emits `TransformFeedback`
and `Xfb`, then decorates each selected output with `XfbBuffer`, `Offset`
and `XfbStride`. A combined program stores canonical position in the
spare location before adapting Y. Neither variant modifies the standalone
artifact or its resource bindings.

## Renderer handoff and diagnostics

Vulkan consumes aligned guarded SPIR-V and the selected source entry. WGPU selects
the sole generated entry for the requested stage from emitted WGSL through its
checked native module and pipeline path. Glow and WebGL consume ES300 with `main`
and reflected native names. UTF-8 alone cannot prove that text is a valid
program in the declared language. Native shader creation, linking and resource
allocation remain fallible. An export failure never falls back to the input.

Shader creation returns the exclusive shader or an owned `RenderError`. The
renderer reads the compilation report before publishing its creation result.
Failure text remains valid after later calls and release of the compiler and resources.
No shader operation reads, clears, or replaces a device-wide diagnostic.

NCIDL identities and exact signatures are derived from the contract by the pinned
COM/IDL toolchain. Rebuild generated consumers and providers together after upgrading it.
The factory interface and source-language replacement intentionally supersede the
previous WGSL/Naga contract without a compatibility parser.

## Historical qualification baseline

On 2026-11-12, Linux x86_64 with rustc 1.102.0-nightly
(`3ef0c22cd`, 2026-11-11) produced a **399,720-byte complete Vulkan platform
library**, below the 524,288-byte limit, using the min-size command above with
rebuilt std and immediate-abort panics. Its sole defined dynamic export was
`nc_get_plugin_descriptor_v1`. The dynamic probe compiled through the queried
factory after releasing both the platform root and factory, and retained code
and diagnostic exports after compiler/report release. The dynamic min-size
BrainStem application rendered three Vulkan frames with this single library.

Fresh qualification also passed the CPU/COM suites, all five compiler-output
feature configurations, GLSL/SPIR-V validators, native WGPU validation of emitted
WGSL, and native tests and Clippy for Glow, Vulkan, and WGPU. Triangle, Damaged
Helmet, and BrainStem ran with each backend through static builds and relocated
dynamic bundles. Real Chromium DOM/WebGL/audio regressions and independent COM
consumers of extracted package archives passed, including nightly and stable
package checks. At the time, CI enforced the direct validators, native WGSL
validation, the complete Vulkan library's COM lifetime and a byte limit.
Other backend and target sizes require their own qualification.

The same day's normal-library packaging qualification retained the 399,720-byte
Vulkan result as `libnc_platform.so`, with the same sole COM discovery export.
All three min-size applications identified Vulkan automatically and rendered
three frames each. Relocated dynamic examples and descriptor/missing-library
regressions passed on Glow, Vulkan, and WGPU. Independently generated COM callers
built and loaded the shim as a nonmember registry-style dependency from extracted
archives on both nightly and stable, retaining code and diagnostics after provider
release. These checks use one shared Cargo target directory; library-example
targets are no longer part of packaging or qualification.

## Performance qualification

`cargo xtask profile-shaders` qualifies the exact production inventory exposed by
`examples/native/src/shaders.rs`: Triangle, the skinned PBR mesh and HDR skybox,
including shared lighting helpers. The applications consume these same sources;
qualification cannot silently substitute a simpler shader. The corpus also
contains twelve aggregate workloads covering nested fields, captured indices,
private snapshots, computed indexing and helpers with branches, nested loops,
early returns, short-circuiting and writable indices.

CI checks GLSL/SPIR-V validity, bounded private storage and palette-capacity
independence. Actual native Vulkan/GLES3/WGPU and Chromium WebGL2 executions check
the corpus pixels through the production COM compiler, pipelines and recording.
WGPU additionally validates generated WGSL for eager derivative arguments and
helper expansion falling back at its depth bound. Existing operator, diagnostic,
reflection, quota and ownership suites remain required.

For hardware qualification, fetch the assets and run, for each backend:

```sh
cargo xtask profile-shaders --backend vulkan --output /tmp/shaders-current \
  --reference /tmp/shaders-previous/candidate --perf --intel-stats
```

By default both glTF viewers wait 8 ms between completed frames.
`--no-frame-cap` skips that delay for every glTF invocation on both sides
of the comparison. The report records `no_frame_cap`. Triangle has no
equivalent delay. Presentation and retries can still limit throughput.

Use `glow` and `wgpu` for the other backends to cover all three encodings. Each
command exports its enabled writers' artifacts, builds the normal single
min-size library, and runs Triangle, Damaged Helmet and BrainStem. The corpus also
enables the internal virtual WGSL renderer; the deployed library has only its
selected renderer's writer. Runs alternate reference/candidate samples after warmup,
uses a fixed pose, requires all requested frames to render, and retains every raw
sample. Timings include process startup, presentation and teardown. Frame pacing
can limit throughput, so separate driver diagnostics check every reported SIMD
variant for zero spills/fills and at most 4096 instructions. Report version 3 stores timing and shader failures in
`failures` before deciding exit status. A requested Intel log needs a complete
record. Each `SIMD… shader:` summary must give unsigned 32-bit width,
instruction count and `spills:fills` values. Incomplete summaries fail with
application, stage, raw log path and line, even alongside valid records. A supplied reference
also enforces a configurable median elapsed-time ratio, default 1.2. See
[the tools guide](../../xtask/README.md) for requirements and report layout.

These workload gates do not establish a performance bound on arbitrary source
programs. Intel diagnostics require an appropriate Mesa driver; other devices
need equivalent native profiler evidence. Reports and copied deployments belong
outside Cargo targets so they survive the required clean builds.

On 2026-11-12, Intel Arc Meteor Lake with Mesa 26.0.8, Linux 7.0.0-42 and
rustc 1.102.0-nightly (`3ef0c22cd`) passed these gates against unoptimized source
`10eba17`. Each value is the median of three alternating 300-frame process runs,
after three-frame warmups, with cached HDR data and animation time 1. Builds and
uncached driver diagnostics ran separately from timing.

| Backend | Triangle FPS, before → after | Helmet FPS, before → after | BrainStem FPS, before → after | Complete library bytes |
| --- | --- | --- | --- | --- |
| Vulkan / SPIR-V | 869.0 → 921.2 | 63.4 → 76.9 | 14.8 → 83.3 | 415,432 |
| GLES3 / GLSL ES3 | 56.9 → 56.0 | 47.5 → 47.8 | 55.0 → 55.4 | 471,872 |
| WGPU / WGSL | 777.4 → 741.2 | 74.2 → 74.2 | 67.1 → 67.7 | 2,351,376 |

All three applications passed the 1.2 elapsed-time ratio gate on every backend.
Every reported native shader variant had zero spills/fills and fewer than 4096
instructions. The Vulkan mesh vertex shader fell from 20,215 instructions,
4181 spills and 298 fills to 319 instructions without spills. Its complete
library and GLES3 both fit below 524,288 bytes in that November sample.
The [current results](#renderer-migration-results) supersede these sizes.
WGPU includes its larger native translation stack. These measurements only
qualify the tested device and driver.

Raw reports, all emitted corpus artifacts, deployments, Intel dumps and per-run
perf counters are retained locally under `/tmp/neocogi-shader-optimization/`
in `qualified-vulkan/`, `qualified-glow/` and `qualified-wgpu/`. The reusable
command regenerates this evidence; these temporary paths are not SDK inputs.

### Renderer migration baseline

The fixtures in [tests/support/baseline](../../crates/platform/tests/support/baseline)
originate at `d3cf102`. The ES and Vulkan vertex snapshots include the
subsequent explicit one-pixel point size for point-list pipelines.
The ES and WGSL fragment snapshots include the full texture view mapping.
The first line is the exact byte
budget including the UTF-8 entry point. The remaining header records the entry,
stage, target, ordered locations, uniforms and samplers using the renderer's
numeric tags and native names. The body preserves every text byte or every
SPIR-V word as eight hexadecimal digits in emission order. Keep LF endings.
Both compiler paths must match this independent reference, including rejection
one byte below the recorded limit. Review intentional output changes alongside
their fixture diffs. Tests never regenerate the reference.

Run `cargo test --locked -p neocogi-platform --no-default-features --features
glow,test-support,shader-python --test sexp_compiler baseline::` and repeat
with Vulkan and WGPU. To compare CPU costs, use the same profile, toolchain
and host and append `-- --ignored --nocapture --test-threads=1`. The timing
probe measures warmed direct and COM compilation with independent result
destruction. These numbers exclude validation by a graphics driver.

For native readback comparison, set `NEOCOGI_SHADER_PIXEL_DIR` to a fresh,
existing directory per build and backend. Run the ignored native library test
`canonical_signed_derivatives_match_window_and_texture_pixels` on Glow with
SDL's offscreen driver or
`independent_texture_frames_preserve_pixels_and_native_surface_configuration`
on Vulkan and WGPU. Each file contains one 8×8 RGBA8 readback in driver order.
Compare directories on the same driver. The portable per-channel tolerances
still apply independently.

Linux x86-64, nightly `0d885462f`, locked min-size builds on 24 December 2026
gave the following single-library sizes. Both builds were below the then-current
524,288-byte Vulkan limit.

| Backend | Without Python | With Python |
|---|---:|---:|
| Vulkan | 460,512 | 503,464 |
| Glow | 519,992 | 562,496 |
| WGPU | 2,405,024 | 2,447,288 |

### Renderer migration results

On 24 December 2026 the same Linux x86-64 GNU host, nightly `0d885462f`,
locked dependencies and `min-size` profile produced these complete libraries.
The baseline is `d3cf102`. Each library exported only
`nc_get_plugin_descriptor`. The loaded probe checked target selection,
frontend availability and isolation of the private interfaces after
loading each library in a fresh process.

| Renderer | Bytes before → after | With Python, bytes before → after |
|---|---:|---:|
| Vulkan | 460,512 → 474,200 | 503,464 → 511,744 |
| Glow | 519,992 → 538,520 | 562,496 → 575,792 |
| WGPU | 2,405,024 → 2,367,392 | 2,447,288 → 2,404,328 |

At the time of that measurement the two Vulkan builds had 50,088
and 12,544 bytes of headroom. See the [loader requirements](NATIVE_LAYOUT.md)
for the workspace's packed relocations.

Generated module source sizes were 1,632,846 bytes for shader, 431,163
for backend and 194,378 for assembly. Comparing the generated interface
implementations with the baseline found no ID or compatibility digest
change among the 37 renderer, five audio and seven Platform interfaces.
The 18 artifact fixtures matched on both Rust and COM paths. All 140
native readbacks across the three families matched byte for byte.

The debug timing probe above used 100 warmups followed by nine batches of
100 compilations. Values are median microseconds per compilation, rounded
to whole microseconds. The S-expression workload is a textured shader and
the Python workload is Triangle. Each row uses the native family's writer.

| Writer | Source | Rust before → after | COM before → after |
|---|---|---:|---:|
| GLSL ES | S-expression | 401 → 436 | 378 → 544 |
| GLSL ES | Python | 577 → 393 | 368 → 521 |
| SPIR-V | S-expression | 382 → 405 | 723 → 584 |
| SPIR-V | Python | 576 → 415 | 644 → 565 |
| WGSL | S-expression | 616 → 373 | 353 → 468 |
| WGSL | Python | 309 → 388 | 329 → 476 |

These samples vary by workload. COM elapsed time increased on GLSL and
WGSL. The new COM path copies the selected tables and validates their
contents before emission. The [allocation sample](#arena-allocation-sample)
measures live storage separately. The timing samples include the full
compiler path and do not isolate the cost of a particular phase.

For frame timing, the reference and candidate ran identical copies of the
three `min-size` dynamic executables, supporting libraries and assets.
Only `libnc_platform.so` changed. Each launch checked the backend and
reported its completed frame count. On this Linux host with Intel Arc
Meteor Lake and Mesa 26.2.4, each pair warmed up for three frames before
three alternating 300-frame runs per build. The viewers used cached
lighting and animation time 1. FPS uses median whole-process elapsed
time including startup, presentation and teardown.

| Backend | Triangle FPS before → after | Helmet FPS before → after | BrainStem FPS before → after |
|---|---:|---:|---:|
| Vulkan | 1,292.3 → 1,308.6 | 87.2 → 86.1 | 94.7 → 94.3 |
| Glow | 58.2 → 57.9 | 51.3 → 51.7 | 57.2 → 57.2 |
| WGPU | 1,119.9 → 1,133.0 | 85.8 → 85.3 | 89.5 → 87.3 |

The largest median elapsed-time ratio was 1.025 for WGPU BrainStem.
All nine comparisons met the 1.2 threshold on this host. This timing
comparison used the staged applications directly. It does not include
new Intel instruction, spill or perf counter measurements.

### Typed program and writer bindings

The [shader namespace](../../crates/platform-contracts/schemas/neocogi/shader)
defines an arena-backed expression and statement tree. The generated Rust
projection is `render::shader::ir`. A binary operation contains an operator
and two `ExprId` values. Repeating a local read creates two expression rows
with the same `LocalId`. Typed indices address only their own table in one
immutable generation. They carry no storage or cross-generation identity.

The program header advertises nine complete tables. Bulk reads start at
offset zero, request the advertised count and require exactly that many rows.
`table_bytes` counts the ABI representations of those rows, excluding the
header. Operand ranges contain direct child IDs and block ranges contain
direct statements. Children precede their parent. Declaration references
may be shared. Each expression or statement occurrence has one structural
parent or belongs to the outer block. The codec validates payload tags.
Ownership, bounds, scoping and type rules also require a program reader.

A synchronous writer borrows the program, receives the remaining code quota
and returns one owned outcome. GLSL link names use a bounded output of at most
eight or 28 records keyed by stage, kind and slot. For example, vertex
texture 13 is `nc_vs_tex_13` and fragment block 0 is `nc_fs_ubo_0`.
Other encodings return zero names.
The COM compiler binds one `IShaderWriterV3` after checking both target
and program revision. It repeats this check before every emission, including
later compilations on the same instance. `IShaderProgramV3`, the writer
profile and the exported `ShaderHeader` all require revision 3. Rebuild
static and dynamic consumers together. The changed generated interface
identities exclude old signatures. A consumer checks the revision, stage
and target before reading code. The first emission uses
`ShaderVariantKind::Standalone` with empty assignment and capture slices.
The writer imports every nonempty table, validates the received generation
and invokes the same CPU emitter as the Rust compiler.

A successful report keeps the immutable selected program, the profiled CPU writer,
the validated reflection and the original output limit. It holds no device,
frontend session or input source. `specialize_result` can therefore emit
another owned result after the compiler is released. Rejected compilations
propagate their original error.

The compiler checks all declarations before selecting active
fragment inputs. A direct read of a structure member keeps that member.
A use of the whole value, including a helper argument, keeps all its members.
The compiler reflects those inputs and the writer repeats the selection
from the checked entry. Zero values fill unread arguments internally.
Built-ins, attributes and color outputs stay independent.

The `Raster` map lists every active fragment input in increasing logical
order. It can select any subset of the vertex outputs, including none.
An empty selection still runs the vertex entry and writes position. The
compiler and writer independently check IDs, row bounds, component widths,
occupancy, scalar families and interpolation modes. Unmatched producer
outputs consume no rows. The two stages use the same assignments.
A standalone vertex report precedes the choice of consumer. When its outputs
would need more than 16 rows, the inspection artifact preserves all logical
IDs. Device preparation must derive the live map before creating any native
pipeline.

WGSL and SPIR-V keep direct locations when all fit. Otherwise the writers
pack wider values first, then increasing IDs within a width, using up to
16 four-component rows. The `ShaderHeader` flags `fragment_position` and
`front_facing` describe built-ins imported by the emitted fragment signature.
They must both be false for a vertex report. A change between reads rejects
the artifact. The [Vulkan interface limits](https://docs.vulkan.org/spec/latest/chapters/interfaces.html#interfaces-iointerfaces-limits)
count the user components plus five for vertex position and point size,
four for fragment position, two for point coordinates and one for facing when declared. The wgpu
30 device grants a variable count. Deduct one output for a point list
and one input for front facing. The tighter stage determines available rows.

For example, 17 smooth floats numbered 0–16 use four vectors and one scalar
in WGSL.
A flat integer at ID 63 needs another row. WGSL calls the original entry
once as an ordinary function and packs or reconstructs fields at the entry
boundary. It zero-initializes unused lanes. SPIR-V uses `Location` and
`Component` decorations. GLSL ES preserves the logical link names
`nc_varying_<id>` and leaves physical allocation to the native linker.
The writers split arrays and matrices recursively, reconstruct entry
arguments and extract result columns.

The GLES and WebGL 2 path checks both stages against the packing guarantee
in [GLSL ES 3.00 chapter 11](https://registry.khronos.org/OpenGL/specs/es/3.0/GLSL_ES_Specification_3.00.pdf#page=130).
Arrays keep consecutive rows. Rectangular matrices reserve an enclosing
square, and `mat2` consumes two complete rows. Flat and smooth rows stay
separate. The fragment grid includes the imported position and facing
built-ins. The advertised component budgets apply before this test.
If only rectangle packing fails, the logical IDs remain available for
native linking. GLSL uses the names above regardless of predicted placement.
A native link failure still aborts preparation before drawing.


Code for a requested variant must keep the same encoding, quota and native
binding names. Each `IShaderVariant` has its own outcome and exports
independently owned bytes. Releasing it cannot invalidate a code export.

A failed writer call or table transfer returns an outer COM error. A
completed writer rejection yields a compilation report with the original
status and a bounded diagnostic. Failure to read a diagnostic preserves
the primary rejection. A successful response requires the expected
encoding, exactly the required number of binding records, and a code
length within the previously assigned budget. The compiler checks the code length during
copy and rechecks status and target before releasing the writer report.
A mismatched target or row count fails the COM call. Inconsistent binding
keys in a complete transfer fail semantic validation in the report.
The exported code, entry point and reflection items retain no writer or
program reference.

The [backend](../../crates/platform-contracts/schemas/neocogi/backend) imports
the renderer and shader types. The [assembly](../../crates/platform-contracts/schemas/neocogi/assembly)
imports the backend and the application-facing Platform and renderer types.
With NCIDL 0.5.0-alpha.1, adding a separate interface to an existing namespace
changes compatibility digests for existing interfaces there. Independent
assembly preserves the deployed digests and keeps input and audio out of
backend-only generation. Native address records require trusted owner-thread
integration. Decoding a record confers no authority to use its addresses.

### Reader admission

`ProgramTables::read` checks the V3 header and advertised storage before any
COM table call. A nonempty table requires one successful, exact-length copy.
The caller owns the returned storage. Both locally built and imported rows
must pass `ProgramView::new` before traversal. Neither the COM producer nor
any conversion buffer is retained by the view.

Wire bytes and decoded rows are each limited to 64 MiB. Conversion scratch
is bounded separately by the largest table's ABI payload. These limits
exclude allocator overhead, validation workspace and emitted code. V3 accepts
at most 100,000 types, 256 original declarations, 64 fields per structure,
28 selected resources,
and 128 entry bytes. Selection remaps up to 56 module resources before
building a stage-local use mask. The lowered local, expression
and statement tables each admit up to 1,048,576 rows subject to the byte
bounds. Operand slots cannot outnumber expressions. The lowered tree depth
limit is 2,048 including the root statement. The source parser and optimizer
retain their existing independent limits.

Functions partition all four function-owned arrays in callee-first order.
Types refer to earlier dependencies and structures preserve declaration order.
Each parent claims a child exactly once during a backwards pass. Checking
layout and operator signatures follows structural admission. An iterative
lexical walk then checks scopes, writes, loop control, return paths and stage
effects. A guarded store reads an immutable capture of its value. Dynamic
subscripts read subsequent captures in order from the base to the leaf.
An out-of-range constant still requires the value capture. Only the write
may be skipped. A malformed snapshot returns `NC_E_INVALID_ARG`, exceeded limits
return `NC_E_OUT_OF_RANGE` and failed reservations return `NC_E_OUT_OF_MEMORY`.
Codec and transport errors propagate unchanged.

The checker constructs generated statement, expression and operand rows
directly in source order for all configurations. Its module includes
unselected declarations, several possible stages, forward helper calls and
stores awaiting capture. Only the selected generation can be admitted as a
writer input. Lexical maps and arithmetic facts are private to checking.
Each scope indexes a sorted list of local IDs by the name stored in its
declaration. A fixed 256-bit set tracks each function’s call, resource and
sample dependencies. Type interning keeps the array lengths of each distinct
element type in a separate sorted list. Array lengths and element identities
jointly determine the type. A new length never changes earlier IDs.
The optimizer reads the checked rows immutably and charges each helper one
unit per expression and statement, four per local and eight per function.
An operand slot is an edge and has no separate charge. Bounds checks use
the shared shader access rules.

### Selection and native emission

The optimizer writes a fresh generation in source order. Each expansion
maps value parameters and locals onto a new consecutive range and
substitutes concrete resources for texture parameters. Selection follows
the surviving calls, visits callees first in sibling declaration order and
closes type dependencies in reverse. It translates each function’s local,
statement, expression and operand ranges to dense IDs, preserving separate
ordinals for generated names. Before dispatch the compiler checks the
selected stage, entry name and original function and resource ordinals
against the request and the source checker’s resource set. The rest of
the checking metadata is released before rewriting,
the source generation before selection and the rewritten rows before emission.

[Platform assembly](../../crates/platform/src/platform/assembly.rs) selects
a typed emitter at construction. The deployed COM compiler takes its expected
encoding from the same fixed platform profile. Binding checks the requested
encoding against that profile and rechecks the writer before every emission.
Test builds can retain a different expected encoding for an additional CPU
writer. The standalone Rust compiler remains
`Send + Sync`. It borrows the checked program directly. Both paths can compile
without opening a device. Renderer-specific code lives in
[the backends](../../crates/platform/src/gpu/backends).
The previous recursive representation and the comparison writers were
retired after byte comparisons across both frontends and all three encodings.
Exact fixtures remain the regression oracle.

The frontend derives portable reflection from the checked program. Before
publication it checks the writer's encoding, nonempty code and remaining
quota. SPIR-V must have at least five words and its magic number. ES300 needs exactly one valid ASCII identifier per uniform or
expanded texture slot. Stage, binding kind and slot must agree with
portable reflection and determine the complete symbol. Block names use
`nc_vs_ubo_N` and `nc_fs_ubo_N`, and paired sampler names use
`nc_vs_tex_N` and `nc_fs_tex_N` with the decimal slot in place of `N`.
Extra rows, duplicate names, repeated bindings, nonzero padding or missing
names reject the entire artifact. Other formats must return no names.

The Python resolver and the SPIR-V declaration cache use hash maps only for
lookup. Syntax order determines generated parameter copies, and ordered
traversal determines result IDs. No output or diagnostic depends on the
iteration order of either map.

The Vulkan writer indexes the retained bodies by dense function ID.
Result ID reservations use the original function count and symbol ordinals, including gaps left by
pruning. The writer borrows each expression occurrence by ID. It evaluates
projection indices in root-to-leaf order and retains the evaluated values
when binding an immutable uniform alias. Whole snapshots stay in SSA. A
dynamic subscript into a captured matrix or array requires addressable
storage for the original aggregate. This CPU path requires no device.

The shared text traversal owns lexical order, alias snapshots, bounds
guards and bounded output. Each dialect supplies its own type spelling,
conversions, builtins and entry declarations. Glow and WebGL share one
ES300 emitter. WGSL collects runtime and shift helpers by semantic type,
even when the retained type IDs appear in a different order. Tests can
exercise that emitter without linking a native WGPU device.

For the workspace min-size Platform dynamic library, LLVM's machine
outliner factors repeated instruction sequences during final fat LTO.
On `x86_64-unknown-linux-gnu`, the same package override opts just this
cdylib into packed ELF relative relocations. The vtables and shader
tables contain many local references. RELR encodes their locations in
bitmaps, preserving all exports and code. The min-size deployment requires
a linker supporting `-z pack-relative-relocs` and glibc 2.36 or later.
Check for `DT_RELR` and the `GLIBC_ABI_DT_RELR` version dependency before
shipping. Use the regular release profile for older glibc deployments.
The workspace sets neither flag for normal builds or static applications.
After toolchain changes, check both min-size Vulkan builds against the
advisory 768 KiB target, including the optional `shader-python` frontend.

### Arena allocation sample

Run the opt-in native observer outside the sandbox with the test process
restricted to its two probes.

```sh
cargo test --locked -p neocogi-platform --features test-support,shader-python \
  --lib render::compiler::measurement:: -- --ignored --nocapture --test-threads=1
```

The x86-64 Linux debug test on 24 December 2026 used a fragment entry
with 512 successive calls to a small helper. The observer counts live
requested heap layouts on one thread. Peaks include simultaneous input
and output generations. They exclude input text, allocator internals,
stack, startup, reflection and backend emission. These are sample costs,
not limits or a comparison to another allocator.

| Phase | Live bytes at end | Peak bytes |
|---|---:|---:|
| Parse and check | 101,264 | 369,936 |
| Rewrite | 101,264 | 218,984 |
| Freeze | 81,032 | 182,352 |
| Direct validation | 81,032 | 110,886 |
| COM import | 161,902 | 221,532 |
| Imported validation with owner retained | 161,902 | 191,756 |

The wire and decoded tables each totalled 80,558 bytes. The largest
conversion buffer was 61,680 bytes. Releasing both generations returned
the live count to zero. A second probe rejects one typed reservation in
each of construction and import, checks the allocation errors and verifies
that a fresh import can still read the original owner.
