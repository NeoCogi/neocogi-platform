//! Direct SPIR-V 1.0 emission for Vulkan. No other shader compiler is linked.
use super::writer::{Context, Field};
use crate::render::{compiler::CompileError, semantics::*};
use neocogi_platform_contracts::render::shader::{access, ast::ProgramView, ir::*};
use ProgramExprKind as E;
use ProgramStatement as S;
use neocogi_platform_contracts::render::{abi::GpuShaderStage, shader::ShaderQualifier};
use spirv::{Op, StorageClass as Storage, Decoration as Dec, BuiltIn as Io, GlslStd450Op as Glsl};
use std::collections::HashMap;

/// Encodes a complete instruction with a bounded, compile-time-selected opcode.
fn instruction(out: &mut Vec<u32>, op: Op, args: &[u32]) {
    out.push((((args.len() + 1) as u32) << 16) | op as u32);
    out.extend_from_slice(args);
}
/// SPIR-V strings are null-terminated UTF-8 padded into little-endian words.
fn string(value: &str) -> Vec<u32> {
    let mut bytes = value.as_bytes().to_vec();
    bytes.push(0);
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
    bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}
/// Native storage has distinct uniform and sampled-image contracts; no sentinel IDs are used.
#[derive(Clone, Copy)]
enum NativeResource {
    /// Descriptor points to a block wrapper containing the source uniform structure.
    Uniform { variable: u32 },
    /// Independently decorated image and sampler descriptors form one admitted source texture.
    Texture {
        /// Decorated descriptor variable for the physical image.
        image: u32,
        /// Independent sampler variable for this pair.
        sampler: u32,
        /// OpTypeImage matching the loaded resource.
        image_type: u32,
        /// OpTypeSampledImage matching the scalar and dimension.
        sampled_type: u32,
    },
}
/// Bounds facts compose across nested paths without forming an invalid pointer.
#[derive(Clone, Copy)]
enum Guard {
    /// Every component is statically in bounds.
    Always,
    /// A constant component is out of bounds; index expressions still evaluate.
    Never,
    /// One scalar boolean result dominates the eventual read or write.
    Dynamic(u32),
}
/// Native projection retains both pointer indices and SSA extraction information.
#[derive(Clone)]
struct Projection {
    /// Integer SSA value consumed by a native access chain or dynamic vector extraction.
    index: u32,
    /// Literal member/index, when legal for OpCompositeExtract.
    constant: Option<u32>,
    /// Value type after this projection, needed when walking SSA composites.
    ty: Ty,
}
/// Resolved declaration origin; storage classes never use sentinel pointer IDs.
#[derive(Clone, Copy)]
enum Origin {
    /// Immutable scalar/vector or a structure without address-requiring members.
    Value(u32),
    /// Eager snapshot. Keep its original type through any alias or projection.
    Capture(u32, TypeId),
    /// Uniform or function storage; access chains are delayed until guards succeed.
    Pointer { variable: u32, storage: Storage },
}
/// Captured read-only path; immutable uniform aliases retain evaluated indices, not a palette copy.
#[derive(Clone)]
struct Access {
    /// Original value or declaration, preserving its native storage class.
    origin: Origin,
    /// All projections, including captured indices of a uniform alias.
    projections: Vec<Projection>,
    /// Conjunction of bounds checks for the complete leaf selection.
    guard: Guard,
    /// Contents cannot change during this invocation; immutable aliases may share this path.
    stable: bool,
}
/// A local is bound once at its lexical declaration; mutable bindings own one function variable.
#[derive(Clone)]
enum LocalValue {
    /// Not yet declared in the current lexical traversal; validation excludes reads in this state.
    Undeclared,
    /// An SSA value, owned local storage, or an immutable captured uniform path.
    Bound(Access),
}
/// All declaration caches share the SPIR-V result ID namespace. A
/// discriminated key prevents collisions between unrelated instructions
/// while allowing one lookup table. Emission order alone assigns IDs.
/// No declaration order ever comes from hash iteration.
#[derive(Eq, PartialEq, Hash)]
enum Declaration {
    /// Concrete value type.
    Type(Ty),
    /// Storage class and already emitted pointee type.
    Pointer(u32, u32),
    /// Exact scalar bits and their semantic type.
    Constant(Ty, u32),
    /// Typed null, distinct from a scalar literal zero.
    Zero(Ty),
    /// Ordered return and parameter type IDs.
    Function(Vec<u32>),
}

/// One logical module with globally unique IDs and ordered SPIR-V sections.
struct Writer<'a> {
    /// Interstage decorations apply only to user varyings. Attribute and
    /// color attachment indices are independent location domains.
    #[cfg(feature = "extended-rendering")]
    layout: crate::render::compiler::variant::Layout,
    /// Validated module borrowed for this one compilation.
    m: &'a Context<'a>,
    /// First absolute local in the current function. Native arrays are dense.
    base: u32,
    /// A failed projection reservation invalidates the whole artifact.
    allocation_failed: bool,
    /// Next globally unique SPIR-V result ID.
    next: u32,
    /// Interned declarations in the shared result namespace.
    ids: HashMap<Declaration, u32>,
    /// Types, constants, and globals in dependency order.
    declarations: Vec<u32>,
    /// Decorations precede declarations in final logical module order.
    annotations: Vec<u32>,
    /// Complete helper and wrapper definitions, ordered callee before caller.
    functions: Vec<u32>,
    /// Native input/output variable IDs listed in the selected entry declaration.
    entry: Vec<u32>,
    /// Explicit native uniform or image/sampler storage by expanded binding index.
    resources: Vec<NativeResource>,
    /// Stable native function IDs permit forward signature resolution.
    function_ids: Vec<u32>,
    /// Selected execution stage determines legal native IO decorations.
    stage: GpuShaderStage,
    /// Private nine-vector block. Zero means the selected stage needs none.
    #[cfg(feature = "extended-rendering")]
    metadata: u32,
    /// Additional native image and combined sampler types. A module
    /// may mix several classes at the same declaration length.
    #[cfg(feature = "extended-rendering")]
    images: Vec<(crate::render::abi::GpuSampledType, u32, u32)>,
    /// Native ordinary sampler type ID.
    sampler: u32,
    /// Imported GLSL.std.450 instruction set ID.
    ext: u32,
    /// Maximum selected binary bytes, excluding the already charged entry name.
    limit: usize,
}
/// Per-function instructions and prologue variables remain separate until assembly.
struct Body {
    /// Function-storage declarations inserted into the entry block prologue.
    variables: Vec<u32>,
    /// Basic blocks and executable instructions, excluding the prologue.
    code: Vec<u32>,
    /// Resolved local values and storage; immutable values need no store/load round trip.
    locals: Vec<LocalValue>,
    /// Pointee types mirror the local pointer table for zero initialization.
    local_types: Vec<Ty>,
    /// A terminator has closed the current block; a label opens the next one.
    closed: bool,
    /// Last emitted label, used to join guarded values with SSA Phi instructions.
    label: u32,
    /// Enclosing merge/continue labels, used by typed loop-control statements.
    loops: Vec<(u32, u32)>,
}
impl Body {
    /// A terminator closes one basic block; opening a label restores instruction admission.
    fn op(&mut self, op: Op, args: &[u32]) {
        instruction(&mut self.code, op, args);
        if matches!(
            op,
            Op::Return | Op::ReturnValue | Op::Branch | Op::BranchConditional | Op::Unreachable | Op::Kill
        ) {
            self.closed = true;
        } else if op == Op::Label {
            self.closed = false;
            self.label = args[0];
        }
    }
}
/// Emits one entry without retaining another target or relying on runtime external tools.
pub(crate) fn emit(
    view: ProgramView<'_>,
    limit: usize,
    layout: crate::render::compiler::variant::Layout,
) -> Result<crate::render::compiler::Emission, CompileError> {
    let code = neocogi_platform_contracts::render::shader::ShaderCode::SpirV(encode(view, limit, layout)?);
    let names = Vec::new();
    Ok(crate::render::compiler::Emission { code, names })
}
/// Encode only after the selected arena has passed structural and semantic checks.
fn encode(view: ProgramView<'_>, limit: usize, _layout: crate::render::compiler::variant::Layout) -> Result<Vec<u32>, CompileError> {
    let m = &Context::new(view)?;
    let index = view.header().entry.index as usize;
    let mut w = Writer {
        #[cfg(feature = "extended-rendering")]
        layout: _layout,
        m,
        base: 0,
        allocation_failed: false,
        next: 1,
        ids: HashMap::new(),
        declarations: Vec::new(),
        annotations: Vec::new(),
        functions: Vec::new(),
        entry: Vec::new(),
        resources: Vec::new(),
        function_ids: Vec::new(),
        stage: view.header().stage,
        #[cfg(feature = "extended-rendering")]
        metadata: 0,
        #[cfg(feature = "extended-rendering")]
        images: Vec::new(),
        sampler: 0,
        ext: 0,
        limit,
    };
    w.module(index)
}
impl Writer<'_> {
    /// IDs are bounded by the frontend's node count and emitted payload cap.
    fn id(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        id
    }
    /// Emits a typed result into an existing basic block.
    fn value(&mut self, b: &mut Body, op: Op, ty: &Ty, args: &[u32]) -> u32 {
        let ty = self.ty(ty);
        self.raw_value(b, op, ty, args)
    }
    /// Native image/sampler values have types outside the source language value set.
    fn raw_value(&mut self, b: &mut Body, op: Op, ty: u32, args: &[u32]) -> u32 {
        let id = self.id();
        let mut operands = vec![ty, id];
        operands.extend_from_slice(args);
        b.op(op, &operands);
        id
    }
    /// Deduplicates every finite value type; member layout comes from frontend reflection.
    fn ty(&mut self, t: &Ty) -> u32 {
        let key = Declaration::Type(t.clone());
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let (op, args) = match t {
            Ty::Void => (Op::TypeVoid, vec![]),
            Ty::Texture(..) => unreachable!("image types use native resource declarations"),
            Ty::Scalar(Scalar::Bool) => (Op::TypeBool, vec![]),
            Ty::Scalar(Scalar::Float) => (Op::TypeFloat, vec![32]),
            Ty::Scalar(s) => (Op::TypeInt, vec![32, u32::from(*s == Scalar::Sint)]),
            Ty::Vector(s, n) => (Op::TypeVector, vec![self.ty(&Ty::Scalar(*s)), u32::from(*n)]),
            Ty::Matrix(c, r) => (Op::TypeMatrix, vec![self.ty(&Ty::Vector(Scalar::Float, *r)), u32::from(*c)]),
            Ty::Array(base, n) => (Op::TypeArray, vec![self.ty(base), self.constant(&Ty::Scalar(Scalar::Uint), *n)]),
            Ty::Struct(i) => (Op::TypeStruct, self.m.members(*i).iter().map(|f| self.ty(self.m.ty(f.type_id))).collect()),
        };
        let id = self.id();
        let mut operands = vec![id];
        operands.extend(args);
        instruction(&mut self.declarations, op, &operands);
        self.ids.insert(key, id);
        match t {
            Ty::Array(base, _) => {
                self.decorate(id, Dec::ArrayStride, &[self.m.stride(base)]);
            }
            Ty::Struct(i) => {
                for (j, field) in self.m.members(*i).iter().enumerate() {
                    let offset = field.byte_offset;
                    self.member(id, j as u32, Dec::Offset, &[offset]);
                    if let Some(stride) = self.matrix_stride(field.type_id) {
                        self.member(id, j as u32, Dec::ColMajor, &[]);
                        self.member(id, j as u32, Dec::MatrixStride, &[stride]);
                    }
                }
            }
            _ => {}
        }
        id
    }
    /// Arrays of matrices carry their matrix layout on the containing structure member.
    fn matrix_stride(&self, ty: TypeId) -> Option<u32> {
        match self.m.rows.kind(ty) {
            ProgramType::Matrix { column_stride, .. } => Some(column_stride),
            ProgramType::Array { element_type, .. } => self.matrix_stride(element_type),
            _ => None,
        }
    }
    /// Pointer types are deduplicated by storage class and exact pointee ID.
    fn pointer(&mut self, storage: Storage, ty: u32) -> u32 {
        let key = Declaration::Pointer(storage as u32, ty);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.id();
        instruction(&mut self.declarations, Op::TypePointer, &[id, storage as u32, ty]);
        self.ids.insert(key, id);
        id
    }
    /// Scalar constants preserve bits; booleans use their dedicated instructions.
    fn constant(&mut self, t: &Ty, bits: u32) -> u32 {
        let key = Declaration::Constant(t.clone(), bits);
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let ty = self.ty(t);
        let id = self.id();
        if *t == Ty::Scalar(Scalar::Bool) {
            instruction(&mut self.declarations, if bits == 0 { Op::ConstantFalse } else { Op::ConstantTrue }, &[ty, id]);
        } else {
            instruction(&mut self.declarations, Op::Constant, &[ty, id, bits]);
        }
        self.ids.insert(key, id);
        id
    }
    /// Null composite constants initialize private state and out-of-range reads without expansion.
    fn zero(&mut self, t: &Ty) -> u32 {
        let key = Declaration::Zero(t.clone());
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let ty = self.ty(t);
        let id = self.id();
        instruction(&mut self.declarations, Op::ConstantNull, &[ty, id]);
        self.ids.insert(key, id);
        id
    }
    /// Adds a decoration to the annotation section, before all declarations.
    fn decorate(&mut self, id: u32, d: Dec, args: &[u32]) {
        let mut a = vec![id, d as u32];
        a.extend_from_slice(args);
        instruction(&mut self.annotations, Op::Decorate, &a);
    }
    /// Adds a structure-member decoration using authoritative frontend offsets.
    fn member(&mut self, id: u32, index: u32, d: Dec, args: &[u32]) {
        let mut a = vec![id, index, d as u32];
        a.extend_from_slice(args);
        instruction(&mut self.annotations, Op::MemberDecorate, &a);
    }
    /// Global variable creation has an explicit typed storage class.
    fn global(&mut self, t: u32, storage: Storage) -> u32 {
        let p = self.pointer(storage, t);
        let id = self.id();
        instruction(&mut self.declarations, Op::Variable, &[p, id, storage as u32]);
        id
    }
    /// Function scratch variables are inserted in the first block before executable instructions.
    fn variable(&mut self, b: &mut Body, t: &Ty) -> u32 {
        let ty = self.ty(t);
        let p = self.pointer(Storage::Function, ty);
        let id = self.id();
        instruction(&mut b.variables, Op::Variable, &[p, id, Storage::Function as u32]);
        id
    }
    /// A paired descriptor uses the same component type for loads,
    /// implicit samples and explicit level operations. Keep the default
    /// 2D float declaration first, preserving compact module ordering.
    fn image_type(&mut self, sampled: crate::render::abi::GpuSampledType) -> u32 {
        use crate::render::abi::GpuTextureDimension as D;
        let component = self.ty(&Ty::Scalar(super::writer::sample_scalar(sampled)));
        let (dim, array) = match sampled.dimension {
            D::D3 => (spirv::Dim::Dim3D, 0),
            D::Cube => (spirv::Dim::DimCube, 0),
            D::D2Array => (spirv::Dim::Dim2D, 1),
            _ => (spirv::Dim::Dim2D, 0),
        };
        let depth = u32::from(sampled.sample == crate::render::abi::GpuSampleType::Shadow);
        let image = self.id();
        instruction(
            &mut self.declarations,
            Op::TypeImage,
            &[image, component, dim as u32, depth, array, 0, 1, spirv::ImageFormat::Unknown as u32],
        );
        image
    }
    /// A combined type is unique for each image type.
    fn sampled_image_type(&mut self, image: u32) -> u32 {
        let combined = self.id();
        instruction(&mut self.declarations, Op::TypeSampledImage, &[combined, image]);
        combined
    }

    /// Assembles Vulkan resources and a selected entry, preserving SPIR-V logical section order.
    fn module(&mut self, index: usize) -> Result<Vec<u32>, CompileError> {
        self.ext = self.id();
        let mut imports = vec![self.ext];
        imports.extend(string("GLSL.std.450"));
        let float_image = self.image_type(crate::render::abi::GpuSampledType::FLOAT_2D);
        self.sampler = self.id();
        instruction(&mut self.declarations, Op::TypeSampler, &[self.sampler]);
        let float_sampled = self.sampled_image_type(float_image);
        for r in self.m.bindings() {
            let group = if r.stage == GpuShaderStage::Vertex { 0 } else { 2 };
            let pair = if let ProgramType::Texture { sampled: _sampled, .. } = self.m.rows.kind(r.type_id) {
                // A raw depth read has the same OpTypeImage as a floating
                // color read. Avoid duplicate non-aggregate types.
                #[cfg(feature = "extended-rendering")]
                let _sampled = if _sampled.sample == crate::render::abi::GpuSampleType::Depth {
                    crate::render::abi::GpuSampledType {
                        sample: crate::render::abi::GpuSampleType::Float,
                        .._sampled
                    }
                } else {
                    _sampled
                };
                let (image_type, sampled_type) = (float_image, float_sampled);
                #[cfg(feature = "extended-rendering")]
                let (image_type, sampled_type) = if _sampled == crate::render::abi::GpuSampledType::FLOAT_2D {
                    (image_type, sampled_type)
                } else if let Some(&(_, image, combined)) = self.images.iter().find(|e| e.0 == _sampled) {
                    (image, combined)
                } else {
                    let image = self.image_type(_sampled);
                    let combined = self.sampled_image_type(image);
                    self.images.push((_sampled, image, combined));
                    (image, combined)
                };
                let image = self.global(image_type, Storage::UniformConstant);
                let sampler = self.global(self.sampler, Storage::UniformConstant);
                self.decorate(image, Dec::DescriptorSet, &[group]);
                self.decorate(image, Dec::Binding, &[r.slot * 2]);
                self.decorate(sampler, Dec::DescriptorSet, &[group]);
                self.decorate(sampler, Dec::Binding, &[r.slot * 2 + 1]);
                NativeResource::Texture { image, sampler, image_type, sampled_type }
            } else {
                let ty = self.ty(self.m.ty(r.type_id));
                let wrapper = self.id();
                instruction(&mut self.declarations, Op::TypeStruct, &[wrapper, ty]);
                self.decorate(wrapper, Dec::Block, &[]);
                self.member(wrapper, 0, Dec::Offset, &[0]);
                let variable = self.global(wrapper, Storage::Uniform);
                self.decorate(variable, Dec::DescriptorSet, &[group + 1]);
                self.decorate(variable, Dec::Binding, &[r.slot]);
                NativeResource::Uniform { variable }
            };
            self.resources.push(pair);
        }
        #[cfg(feature = "extended-rendering")]
        if self.m.has_textures() || self.m.view.reads_builtin(ProgramBuiltinIo::DepthRange) {
            let block = self.id();
            let uint = self.ty(&Ty::Vector(Scalar::Uint, 4));
            let float = self.ty(&Ty::Vector(Scalar::Float, 4));
            instruction(
                &mut self.declarations,
                Op::TypeStruct,
                &[block, uint, uint, uint, uint, uint, uint, uint, uint, float],
            );
            self.decorate(block, Dec::Block, &[]);
            for row in 0..9 {
                self.member(block, row, Dec::Offset, &[16 * row]);
            }
            self.metadata = self.global(block, Storage::Uniform);
            let group = if self.stage == GpuShaderStage::Vertex { 1 } else { 3 };
            self.decorate(self.metadata, Dec::DescriptorSet, &[group]);
            self.decorate(self.metadata, Dec::Binding, &[crate::gpu::resource::metadata::SLOT]);
        }
        // Keep the ID interval reserved for inactive helpers, even though
        // their bodies have been pruned. IDs remain keyed by source ordinal.
        let start = self.next;
        self.next = start.checked_add(self.m.view.header().original_function_count).ok_or(CompileError::Limit)?;
        self.function_ids = self.m.rows.functions.iter().map(|f| start + f.symbol_ordinal).collect();
        for i in 0..self.m.rows.functions.len() {
            self.function(i);
            self.check_limit(0)?;
        }
        let wrapper = self.wrapper(index);
        let model = if self.stage == GpuShaderStage::Vertex {
            spirv::ExecutionModel::Vertex
        } else {
            spirv::ExecutionModel::Fragment
        };
        let mut entry = vec![model as u32, wrapper];
        entry.extend(string(self.m.view.entry_name()));
        entry.extend_from_slice(&self.entry);
        self.check_limit(0)?;
        let mut output = vec![0x07230203, 0x00010000, 0, self.next, 0];
        instruction(&mut output, Op::Capability, &[spirv::Capability::Shader as u32]);
        instruction(&mut output, Op::Capability, &[spirv::Capability::ImageQuery as u32]);
        #[cfg(feature = "extended-rendering")]
        if self.layout.capture.is_some() {
            instruction(&mut output, Op::Capability, &[spirv::Capability::TransformFeedback as u32]);
        }
        instruction(&mut output, Op::ExtInstImport, &imports);
        instruction(
            &mut output,
            Op::MemoryModel,
            &[spirv::AddressingModel::Logical as u32, spirv::MemoryModel::GLSL450 as u32],
        );
        instruction(&mut output, Op::EntryPoint, &entry);
        #[cfg(feature = "extended-rendering")]
        if self.layout.capture.is_some() {
            instruction(&mut output, Op::ExecutionMode, &[wrapper, spirv::ExecutionMode::Xfb as u32]);
        }
        if self.stage == GpuShaderStage::Fragment {
            instruction(&mut output, Op::ExecutionMode, &[wrapper, spirv::ExecutionMode::OriginUpperLeft as u32]);
            #[cfg(feature = "extended-rendering")]
            if self.m.view.writes_builtin(ProgramBuiltinIo::FragDepth) {
                instruction(&mut output, Op::ExecutionMode, &[wrapper, spirv::ExecutionMode::DepthReplacing as u32]);
            }
        }
        output.extend_from_slice(&self.annotations);
        output.extend_from_slice(&self.declarations);
        output.extend_from_slice(&self.functions);
        if output.len() > self.limit / 4 {
            return Err(CompileError::Limit);
        }
        Ok(output)
    }
    /// Bounds scratch sections before final concatenation; final exact bytes are checked again.
    fn check_limit(&self, extra: usize) -> Result<(), CompileError> {
        if self.allocation_failed {
            return Err(CompileError::Allocation);
        }
        if self.annotations.len() + self.declarations.len() + self.functions.len() + extra > self.limit / 4 {
            Err(CompileError::Limit)
        } else {
            Ok(())
        }
    }
    /// Function types are nonaggregate SPIR-V types and must be deduplicated too.
    fn function_type(&mut self, signature: &[u32]) -> u32 {
        let key = Declaration::Function(signature.to_vec());
        if let Some(&id) = self.ids.get(&key) {
            return id;
        }
        let id = self.id();
        let mut args = vec![id];
        args.extend_from_slice(signature);
        instruction(&mut self.declarations, Op::TypeFunction, &args);
        self.ids.insert(key, id);
        id
    }

    /// Encodes an ordinary function; only its wrapper is exposed as a SPIR-V entry.
    fn function(&mut self, index: usize) {
        let f = self.m.rows.functions[index];
        self.base = f.locals.first.index;
        let locals = self.m.rows.declarations(f.locals);
        let result = self.ty(self.m.ty(f.result_type));
        let parameters = locals[..f.parameter_count as usize]
            .iter()
            .map(|p| self.ty(self.m.ty(p.type_id)))
            .collect::<Vec<_>>();
        let mut signature = vec![result];
        signature.extend_from_slice(&parameters);
        let function_type = self.function_type(&signature);
        let mut prefix = Vec::new();
        instruction(&mut prefix, Op::Function, &[result, self.function_ids[index], 0, function_type]);
        let mut values = Vec::new();
        for ty in parameters {
            let id = self.id();
            instruction(&mut prefix, Op::FunctionParameter, &[ty, id]);
            values.push(id);
        }
        let label = self.id();
        instruction(&mut prefix, Op::Label, &[label]);
        let mut b = Body {
            variables: Vec::new(),
            code: Vec::new(),
            locals: Vec::new(),
            local_types: Vec::new(),
            closed: false,
            label,
            loops: Vec::new(),
        };
        b.locals.resize(locals.len(), LocalValue::Undeclared);
        b.local_types = locals.iter().map(|l| self.m.ty(l.type_id).clone()).collect();
        for (i, local) in locals.iter().enumerate() {
            if local.mutable {
                let variable = self.variable(&mut b, self.m.ty(local.type_id));
                b.locals[i] = LocalValue::Bound(Access {
                    origin: Origin::Pointer { variable, storage: Storage::Function },
                    projections: Vec::new(),
                    guard: Guard::Always,
                    stable: false,
                });
            }
        }
        for (i, value) in values.into_iter().enumerate() {
            b.locals[i] = LocalValue::Bound(self.owned_value(&mut b, self.m.ty(locals[i].type_id), value));
        }
        self.statements(&mut b, f.body);
        if !b.closed {
            b.op(Op::Return, &[]);
        }
        prefix.extend(b.variables);
        prefix.extend(b.code);
        instruction(&mut prefix, Op::FunctionEnd, &[]);
        self.functions.extend(prefix);
    }
    /// Structured control flow emits no instructions after a terminator in a block.
    fn statements(&mut self, b: &mut Body, statements: StatementSpan) {
        for &statement in self.m.rows.block(statements) {
            if b.closed {
                break;
            }
            match statement {
                S::Borrow { local, source: expression } => {
                    let i = (local.index - self.base) as usize;
                    let path = if let Some(path) = self.access(b, expression) {
                        path
                    } else {
                        let value = self.expr(b, expression);
                        self.owned_value(b, self.m.result(expression), value)
                    };
                    b.locals[i] = LocalValue::Bound(path);
                }
                S::Let { local, initializer } => {
                    let i = (local.index - self.base) as usize;
                    let value = Option::<ExprId>::from(initializer);
                    let ty = b.local_types[i].clone();
                    if matches!(b.locals[i], LocalValue::Undeclared) {
                        let expression = value.expect("immutable declarations have an initializer");
                        if let Some(path) = self.access(b, expression) {
                            // Uniform memory cannot change during an invocation. Keep the
                            // captured path, including index snapshots, instead of copying it.
                            if path.stable {
                                b.locals[i] = LocalValue::Bound(path);
                                continue;
                            }
                            let value = self.read_access(b, &path, &ty);
                            b.locals[i] = LocalValue::Bound(self.owned_value(b, &ty, value));
                        } else {
                            let value = self.expr(b, expression);
                            b.locals[i] = LocalValue::Bound(self.owned_value(b, &ty, value));
                        }
                    } else {
                        let value = if let Some(e) = value { self.expr(b, e) } else { self.zero(&ty) };
                        let LocalValue::Bound(path) = b.locals[i].clone() else { unreachable!() };
                        let pointer = self.access_pointer(b, &path, &ty);
                        b.op(Op::Store, &[pointer, value]);
                    }
                }
                S::Capture { local, value: expression } => {
                    let i = (local.index - self.base) as usize;
                    let value = self.expr(b, expression);
                    // A whole RHS can stay in SSA. Defer addressable storage
                    // until a reader actually projects a dynamic subscript.
                    b.locals[i] = LocalValue::Bound(Access {
                        origin: Origin::Capture(value, self.m.rows.expression(expression).type_id),
                        projections: Vec::new(),
                        guard: Guard::Always,
                        stable: true,
                    });
                }
                S::Store { destination: target, value } => {
                    let value = self.expr(b, value);
                    let Some(path) = self.access(b, target) else {
                        debug_assert!(self.allocation_failed);
                        return;
                    };
                    let merge = match path.guard {
                        Guard::Never => continue,
                        Guard::Always => None,
                        Guard::Dynamic(condition) => Some(self.begin_guard(b, condition)),
                    };
                    let pointer = self.access_pointer(b, &path, self.m.result(target));
                    b.op(Op::Store, &[pointer, value]);
                    if let Some(merge) = merge {
                        b.op(Op::Branch, &[merge]);
                        b.op(Op::Label, &[merge]);
                    }
                }
                S::Call { function, args } => {
                    // OpFunctionCall requires a result ID even for OpTypeVoid.
                    self.call(b, &Ty::Void, function, args);
                }
                S::Discard => b.op(Op::Kill, &[]),
                S::Return(v) => {
                    let value = Option::<ExprId>::from(v);
                    if let Some(e) = value {
                        let value = self.expr(b, e);
                        b.op(Op::ReturnValue, &[value]);
                    } else {
                        b.op(Op::Return, &[]);
                    }
                }
                S::If {
                    condition,
                    then_block: yes,
                    else_block: no,
                } => {
                    let c = self.expr(b, condition);
                    let y = self.id();
                    let n = self.id();
                    let merge = self.id();
                    b.op(Op::SelectionMerge, &[merge, 0]);
                    b.op(Op::BranchConditional, &[c, y, n]);
                    b.op(Op::Label, &[y]);
                    self.statements(b, yes);
                    let yr = b.closed;
                    if !b.closed {
                        b.op(Op::Branch, &[merge]);
                    }
                    b.op(Op::Label, &[n]);
                    self.statements(b, no);
                    let nr = b.closed;
                    if !b.closed {
                        b.op(Op::Branch, &[merge]);
                    }
                    b.op(Op::Label, &[merge]);
                    if yr && nr {
                        b.op(Op::Unreachable, &[]);
                    }
                }
                S::While { condition, body } => {
                    let header = self.id();
                    let check = self.id();
                    let body_label = self.id();
                    let continuing = self.id();
                    let merge = self.id();
                    b.op(Op::Branch, &[header]);
                    b.op(Op::Label, &[header]);
                    b.op(Op::LoopMerge, &[merge, continuing, 0]);
                    b.op(Op::Branch, &[check]);
                    b.op(Op::Label, &[check]);
                    let cond = self.expr(b, condition);
                    b.op(Op::BranchConditional, &[cond, body_label, merge]);
                    b.op(Op::Label, &[body_label]);
                    b.loops.push((merge, continuing));
                    self.statements(b, body);
                    b.loops.pop();
                    if !b.closed {
                        b.op(Op::Branch, &[continuing]);
                    }
                    b.op(Op::Label, &[continuing]);
                    b.op(Op::Branch, &[header]);
                    b.op(Op::Label, &[merge]);
                }
                S::Break => b.op(Op::Branch, &[b.loops.last().unwrap().0]),
                S::Continue => b.op(Op::Branch, &[b.loops.last().unwrap().1]),
            }
        }
    }
    /// Starts a single-arm selection and returns its merge label.
    fn begin_guard(&mut self, b: &mut Body, condition: u32) -> u32 {
        let yes = self.id();
        let merge = self.id();
        b.op(Op::SelectionMerge, &[merge, 0]);
        b.op(Op::BranchConditional, &[condition, yes, merge]);
        b.op(Op::Label, &[yes]);
        merge
    }
    /// Preserve immutable SSA values; aggregates requiring dynamic addressing own
    /// one storage allocation initialized at their declaration, never once per read.
    fn owned_value(&mut self, b: &mut Body, ty: &Ty, value: u32) -> Access {
        fn storage(m: &Context<'_>, ty: &Ty) -> bool {
            match ty {
                Ty::Array(..) | Ty::Matrix(..) => true,
                Ty::Struct(i) => m.members(*i).iter().any(|f| storage(m, m.ty(f.type_id))),
                _ => false,
            }
        }
        let origin = if storage(self.m, ty) {
            let variable = self.variable(b, ty);
            b.op(Op::Store, &[variable, value]);
            Origin::Pointer { variable, storage: Storage::Function }
        } else {
            Origin::Value(value)
        };
        Access {
            origin,
            projections: Vec::new(),
            guard: Guard::Always,
            stable: true,
        }
    }
    /// Combine proven bounds without emitting redundant constant comparisons.
    fn and_guard(&mut self, b: &mut Body, a: Guard, c: Guard) -> Guard {
        match (a, c) {
            (Guard::Never, _) | (_, Guard::Never) => Guard::Never,
            (Guard::Always, guard) | (guard, Guard::Always) => guard,
            (Guard::Dynamic(a), Guard::Dynamic(c)) => Guard::Dynamic(self.value(b, Op::LogicalAnd, &Ty::Scalar(Scalar::Bool), &[a, c])),
        }
    }
    /// Indices evaluate once; unsigned comparisons also reject signed negatives.
    fn index_guard(&mut self, b: &mut Body, index: ExprId, count: u32) -> (u32, Guard) {
        let value = self.expr(b, index);
        if let Some(index) = access::constant_index(self.m.rows, index) {
            return (value, if index < count { Guard::Always } else { Guard::Never });
        }
        let unsigned = if *self.m.result(index) == Ty::Scalar(Scalar::Uint) {
            value
        } else {
            self.value(b, Op::Bitcast, &Ty::Scalar(Scalar::Uint), &[value])
        };
        let size = self.constant(&Ty::Scalar(Scalar::Uint), count);
        (
            value,
            Guard::Dynamic(self.value(b, Op::ULessThan, &Ty::Scalar(Scalar::Bool), &[unsigned, size])),
        )
    }
    /// Capture the complete projection chain before a branch. No pointer or
    /// aggregate load is formed while bounds can still be invalid.
    fn access(&mut self, b: &mut Body, expression: ExprId) -> Option<Access> {
        let (root, steps) = match access::steps(self.m.view, expression) {
            Ok(path) => path?,
            Err(_) => {
                self.allocation_failed = true;
                return None;
            }
        };
        let mut result = match root {
            access::Root::Local(i) => match b.locals[(i.index - self.base) as usize].clone() {
                LocalValue::Bound(value) => value,
                LocalValue::Undeclared => unreachable!("validated declaration dominates every use"),
            },
            access::Root::Uniform(id) => {
                let i = id.index as usize;
                let NativeResource::Uniform { variable } = self.resources[self.m.binding_index(id)] else {
                    unreachable!()
                };
                Access {
                    origin: Origin::Pointer { variable, storage: Storage::Uniform },
                    projections: vec![Projection {
                        index: self.constant(&Ty::Scalar(Scalar::Uint), 0),
                        constant: Some(0),
                        ty: self.m.ty(self.m.rows.resources[i].type_id).clone(),
                    }],
                    guard: Guard::Always,
                    stable: true,
                }
            }
        };
        for step in steps {
            let projection = match step {
                access::Step::Member { index, ty } => Projection {
                    index: self.constant(&Ty::Scalar(Scalar::Uint), index),
                    constant: Some(index),
                    ty: self.m.ty(ty).clone(),
                },
                access::Step::Index { value, count, ty } => {
                    let constant = access::constant_index(self.m.rows, value);
                    if constant.is_none()
                        && let Origin::Capture(id, root) = result.origin
                    {
                        // Spill the original aggregate, keeping any preceding
                        // member indices relative to that same root. A vector
                        // remains directly addressable by VectorExtractDynamic.
                        result.origin = self.owned_value(b, self.m.ty(root), id).origin;
                    }
                    let (index, guard) = self.index_guard(b, value, count);
                    result.guard = self.and_guard(b, result.guard, guard);
                    Projection {
                        index,
                        constant,
                        ty: self.m.ty(ty).clone(),
                    }
                }
            };
            result.projections.push(projection);
        }
        Some(result)
    }
    /// Materialize only a proven-safe leaf pointer, retaining Uniform/Function storage.
    fn access_pointer(&mut self, b: &mut Body, path: &Access, ty: &Ty) -> u32 {
        let Origin::Pointer { variable, storage } = path.origin else {
            unreachable!("SSA values are not writable")
        };
        if path.projections.is_empty() {
            return variable;
        }
        let ty = self.ty(ty);
        let pointer = self.pointer(storage, ty);
        let mut operands = vec![variable];
        operands.extend(path.projections.iter().map(|step| step.index));
        self.raw_value(b, Op::AccessChain, pointer, &operands)
    }
    /// Load one leaf, or extract it directly from an immutable SSA parameter/value.
    fn access_value(&mut self, b: &mut Body, path: &Access, ty: &Ty) -> u32 {
        match path.origin {
            Origin::Pointer { .. } => {
                let pointer = self.access_pointer(b, path, ty);
                self.value(b, Op::Load, ty, &[pointer])
            }
            Origin::Value(mut value) | Origin::Capture(mut value, _) => {
                for step in &path.projections {
                    value = if let Some(index) = step.constant {
                        self.value(b, Op::CompositeExtract, &step.ty, &[value, index])
                    } else {
                        self.value(b, Op::VectorExtractDynamic, &step.ty, &[value, step.index])
                    };
                }
                value
            }
        }
    }
    /// A failed nested index contributes zero without loading/copying its parent.
    /// Phi values avoid a function variable and a store/load pair for each check.
    fn read_access(&mut self, b: &mut Body, path: &Access, ty: &Ty) -> u32 {
        match path.guard {
            Guard::Always => self.access_value(b, path, ty),
            Guard::Never => self.zero(ty),
            Guard::Dynamic(condition) => {
                let zero = self.zero(ty);
                let before = b.label;
                let merge = self.begin_guard(b, condition);
                let value = self.access_value(b, path, ty);
                let after = b.label;
                b.op(Op::Branch, &[merge]);
                b.op(Op::Label, &[merge]);
                self.value(b, Op::Phi, ty, &[value, after, zero, before])
            }
        }
    }
    /// Typed expression translation shares constructor and operator rules with text writers.
    fn expr(&mut self, b: &mut Body, e: ExprId) -> u32 {
        let ty = self.m.result(e);
        if let Some(path) = self.access(b, e) {
            return self.read_access(b, &path, ty);
        }
        match self.m.rows.expression(e).kind {
            E::Literal(l) => self.constant(
                ty,
                match &l {
                    ProgramLiteral::Float(v) => *v,
                    ProgramLiteral::Sint(v) => *v as u32,
                    ProgramLiteral::Uint(v) => *v,
                    ProgramLiteral::Bool(v) => u32::from(*v),
                },
            ),
            E::Local(_) => unreachable!("locals use the shared access path"),
            E::Resource(i) => match self.resources[self.m.binding_index(i)] {
                NativeResource::Texture { image, image_type, .. } => self.raw_value(b, Op::Load, image_type, &[image]),
                NativeResource::Uniform { .. } => unreachable!("uniforms use the shared access path"),
            },
            E::Field { base, member } => {
                let value = self.expr(b, base);
                self.value(b, Op::CompositeExtract, ty, &[value, member.index])
            }
            E::Swizzle { base, lanes, count } => {
                let lanes = &lanes[..count as usize];
                let value = self.expr(b, base);
                if lanes.len() == 1 {
                    self.value(b, Op::CompositeExtract, ty, &[value, u32::from(lanes[0])])
                } else {
                    let mut args = vec![value, value];
                    args.extend(lanes.iter().map(|i| u32::from(*i)));
                    self.value(b, Op::VectorShuffle, ty, &args)
                }
            }
            E::Index { base, index, count } => {
                // Computed rvalues have no declaration to address. Constant projections
                // extract directly; only dynamic array/matrix rvalues need one spill.
                let value = self.expr(b, base);
                let (index_value, guard) = self.index_guard(b, index, count);
                if matches!(guard, Guard::Never) {
                    return self.zero(ty);
                }
                if let Some(index) = access::constant_index(self.m.rows, index) {
                    return self.value(b, Op::CompositeExtract, ty, &[value, index]);
                }
                let mut path = self.owned_value(b, self.m.result(base), value);
                path.projections.push(Projection {
                    index: index_value,
                    constant: None,
                    ty: ty.clone(),
                });
                path.guard = guard;
                self.read_access(b, &path, ty)
            }
            E::Unary { op, operand: a } => {
                let op = Unary::from_tag(op);
                let a = self.expr(b, a);
                self.value(
                    b,
                    match op {
                        Unary::Not => Op::LogicalNot,
                        Unary::Complement => Op::Not,
                        Unary::Negate => {
                            if ty.scalar() == Some(Scalar::Float) {
                                Op::FNegate
                            } else {
                                Op::SNegate
                            }
                        }
                    },
                    ty,
                    &[a],
                )
            }
            E::Binary { op, left, right } if matches!(op, ProgramBinary::And | ProgramBinary::Or) => {
                let first = self.expr(b, left);
                let condition = if op == ProgramBinary::And {
                    first
                } else {
                    self.value(b, Op::LogicalNot, ty, &[first])
                };
                let before = b.label;
                let merge = self.begin_guard(b, condition);
                let second = self.expr(b, right);
                let after = b.label;
                b.op(Op::Branch, &[merge]);
                b.op(Op::Label, &[merge]);
                self.value(b, Op::Phi, ty, &[second, after, first, before])
            }
            E::Binary { op, left: a, right: c } => {
                let left = self.expr(b, a);
                let right = self.expr(b, c);
                self.binary(b, Binary::from_tag(op), ty, (self.m.result(a), left), (self.m.result(c), right))
            }
            E::Construct(args) => self.construct(b, ty, self.m.rows.arguments(args)),
            E::Call { function, args } => self.call(b, ty, function, args),
            E::Builtin { op, args } => self.intrinsic(b, Builtin::from_tag(op), ty, self.m.rows.arguments(args)),
        }
    }
    /// Emit a single invocation after all of its argument instructions.
    fn call(&mut self, b: &mut Body, ty: &Ty, function: FunctionId, args: OperandSpan) -> u32 {
        let mut operands = vec![self.function_ids[function.index as usize]];
        for &a in self.m.rows.arguments(args) {
            operands.push(self.expr(b, a));
        }
        self.value(b, Op::FunctionCall, ty, &operands)
    }

    /// Scalar conversions and component packing emit exact SPIR-V constructor shapes.
    fn construct(&mut self, b: &mut Body, t: &Ty, args: &[ExprId]) -> u32 {
        if matches!(t, Ty::Scalar(_)) || (args.len() == 1 && self.m.result(args[0]).lanes() == t.lanes() && matches!(t, Ty::Vector(..))) {
            let value = self.expr(b, args[0]);
            let from = self.m.result(args[0]).scalar().unwrap();
            let to = t.scalar().unwrap();
            if from == to {
                return value;
            }
            let op = match (from, to) {
                (Scalar::Float, Scalar::Uint) => Op::ConvertFToU,
                (Scalar::Float, Scalar::Sint) => Op::ConvertFToS,
                (Scalar::Uint, Scalar::Float) => Op::ConvertUToF,
                (Scalar::Sint, Scalar::Float) => Op::ConvertSToF,
                _ => Op::Bitcast,
            };
            return self.value(b, op, t, &[value]);
        }
        let mut values = Vec::new();
        for &arg in args {
            let value = self.expr(b, arg);
            if matches!(t, Ty::Vector(..)) && self.m.result(arg).lanes() > 1 {
                for lane in 0..self.m.result(arg).lanes() {
                    values.push(self.value(
                        b,
                        Op::CompositeExtract,
                        &Ty::Scalar(self.m.result(arg).scalar().unwrap()),
                        &[value, u32::from(lane)],
                    ));
                }
            } else {
                values.push(value);
            }
        }
        if let Ty::Vector(_, n) = t
            && values.len() == 1
        {
            values.resize(*n as usize, values[0]);
        }
        self.value(b, Op::CompositeConstruct, t, &values)
    }
    /// Broadcasts scalars only for the scalar/vector arithmetic admitted by the frontend.
    fn splat(&mut self, b: &mut Body, value: u32, ty: &Ty) -> u32 {
        self.value(b, Op::CompositeConstruct, ty, &vec![value; ty.lanes() as usize])
    }
    /// Replaces zero and minus one divisors before the signed remainder instruction.
    /// Every dividend has zero remainder with divisor one, including the signed minimum.
    fn remainder_divisor(&mut self, b: &mut Body, ty: &Ty, divisor: u32) -> u32 {
        let [zero, negative_one, one] = [0, u32::MAX, 1].map(|bits| {
            let value = self.constant(&Ty::Scalar(Scalar::Sint), bits);
            if ty.lanes() == 1 { value } else { self.splat(b, value, ty) }
        });
        let boolean = ty.boolean();
        let zero = self.value(b, Op::IEqual, &boolean, &[divisor, zero]);
        let negative_one = self.value(b, Op::IEqual, &boolean, &[divisor, negative_one]);
        let replace = self.value(b, Op::LogicalOr, &boolean, &[zero, negative_one]);
        self.value(b, Op::Select, ty, &[replace, one, divisor])
    }
    /// Matrix addition/subtraction and scaling are lowered by columns; native products stay native.
    fn binary(&mut self, b: &mut Body, op: Binary, result: &Ty, left: (&Ty, u32), right: (&Ty, u32)) -> u32 {
        let (at, mut a) = left;
        let (ct, mut c) = right;
        use Binary::*;
        use Scalar::*;
        if let Ty::Matrix(cols, rows) = result {
            if op == Multiply {
                if matches!(at, Ty::Scalar(_)) {
                    return self.value(b, Op::MatrixTimesScalar, result, &[c, a]);
                }
                if matches!(ct, Ty::Scalar(_)) {
                    return self.value(b, Op::MatrixTimesScalar, result, &[a, c]);
                }
                return self.value(b, Op::MatrixTimesMatrix, result, &[a, c]);
            }
            let col = Ty::Vector(Float, *rows);
            let mut columns = Vec::new();
            for i in 0..*cols {
                let av = self.value(b, Op::CompositeExtract, &col, &[a, u32::from(i)]);
                let cv = if matches!(ct, Ty::Matrix(..)) {
                    self.value(b, Op::CompositeExtract, &col, &[c, u32::from(i)])
                } else {
                    self.splat(b, c, &col)
                };
                columns.push(self.binary(b, op, &col, (&col, av), (&col, cv)));
            }
            return self.value(b, Op::CompositeConstruct, result, &columns);
        }
        if op == Multiply && matches!(at, Ty::Matrix(..)) {
            return self.value(b, Op::MatrixTimesVector, result, &[a, c]);
        }
        if op == Multiply && matches!(ct, Ty::Matrix(..)) {
            return self.value(b, Op::VectorTimesMatrix, result, &[a, c]);
        }
        if at.lanes() != ct.lanes() {
            if at.lanes() == 1 {
                a = self.splat(b, a, ct);
            } else {
                c = self.splat(b, c, at);
            }
        }
        if matches!(op, ShiftLeft | ShiftRight) {
            let mask = self.constant(&Ty::Scalar(Uint), SHIFT_COUNT_MASK);
            let mask = if ct.lanes() == 1 { mask } else { self.splat(b, mask, ct) };
            c = self.value(b, Op::BitwiseAnd, ct, &[c, mask]);
        }
        let family = at.scalar().unwrap();
        let opcode = match op {
            Add => {
                if family == Float {
                    Op::FAdd
                } else {
                    Op::IAdd
                }
            }
            Subtract => {
                if family == Float {
                    Op::FSub
                } else {
                    Op::ISub
                }
            }
            Multiply => {
                if family == Float {
                    Op::FMul
                } else {
                    Op::IMul
                }
            }
            Divide => match family {
                Float => Op::FDiv,
                Sint => Op::SDiv,
                _ => Op::UDiv,
            },
            Remainder => match family {
                Sint => {
                    c = self.remainder_divisor(b, result, c);
                    Op::SRem
                }
                Uint => Op::UMod,
                Float | Bool => unreachable!(),
            },
            Equal => match family {
                Float => Op::FOrdEqual,
                Bool => Op::LogicalEqual,
                _ => Op::IEqual,
            },
            NotEqual => match family {
                Float => Op::FUnordNotEqual,
                Bool => Op::LogicalNotEqual,
                _ => Op::INotEqual,
            },
            Less => match family {
                Float => Op::FOrdLessThan,
                Sint => Op::SLessThan,
                _ => Op::ULessThan,
            },
            LessEqual => match family {
                Float => Op::FOrdLessThanEqual,
                Sint => Op::SLessThanEqual,
                _ => Op::ULessThanEqual,
            },
            Greater => match family {
                Float => Op::FOrdGreaterThan,
                Sint => Op::SGreaterThan,
                _ => Op::UGreaterThan,
            },
            GreaterEqual => match family {
                Float => Op::FOrdGreaterThanEqual,
                Sint => Op::SGreaterThanEqual,
                _ => Op::UGreaterThanEqual,
            },
            And => Op::LogicalAnd,
            Or => Op::LogicalOr,
            BitAnd => Op::BitwiseAnd,
            BitOr => Op::BitwiseOr,
            Xor => Op::BitwiseXor,
            ShiftLeft => Op::ShiftLeftLogical,
            ShiftRight => {
                if family == Sint {
                    Op::ShiftRightArithmetic
                } else {
                    Op::ShiftRightLogical
                }
            }
        };
        self.value(b, opcode, result, &[a, c])
    }
    /// Index into one of the two four-vector tables. The slot is a
    /// validated constant even when the level operand is dynamic.
    #[cfg(feature = "extended-rendering")]
    fn texture_word(&mut self, b: &mut Body, index: usize, swizzle: bool) -> u32 {
        let uint = Ty::Scalar(Scalar::Uint);
        let slot = self.m.bindings()[index].slot;
        let row = self.constant(&uint, slot / 4 + 4 * u32::from(swizzle));
        let lane = self.constant(&uint, slot % 4);
        let scalar = self.ty(&uint);
        let pointer = self.pointer(Storage::Uniform, scalar);
        let address = self.raw_value(b, Op::AccessChain, pointer, &[self.metadata, row, lane]);
        self.value(b, Op::Load, &uint, &[address])
    }

    /// Select only legal native lanes, including on the unchosen side
    /// of OpSelect when a selector requests a constant zero or one.
    #[cfg(feature = "extended-rendering")]
    fn channels(&mut self, b: &mut Body, index: usize, read: u32, t: &Ty) -> u32 {
        let word = self.texture_word(b, index, true);
        let uint = Ty::Scalar(Scalar::Uint);
        let scalar = t.scalar().expect("color vector");
        let component = Ty::Scalar(scalar);
        let boolean = Ty::Scalar(Scalar::Bool);
        let three = self.constant(&uint, 3);
        let seven = self.constant(&uint, 7);
        let five = self.constant(&uint, 5);
        let zero = self.zero(&component);
        let one = self.constant(&component, if scalar == Scalar::Float { 1f32.to_bits() } else { 1 });
        let lanes: [u32; 4] = std::array::from_fn(|i| {
            let shift = self.constant(&uint, 3 * i as u32);
            let bits = self.value(b, Op::ShiftRightLogical, &uint, &[word, shift]);
            let code = self.value(b, Op::BitwiseAnd, &uint, &[bits, seven]);
            let lane = self.value(b, Op::BitwiseAnd, &uint, &[code, three]);
            let v = self.value(b, Op::VectorExtractDynamic, &component, &[read, lane]);
            let constant = self.value(b, Op::UGreaterThan, &boolean, &[code, three]);
            let high = self.value(b, Op::IEqual, &boolean, &[code, five]);
            let literal = self.value(b, Op::Select, &component, &[high, one, zero]);
            self.value(b, Op::Select, &component, &[constant, literal, v])
        });
        self.value(b, Op::CompositeConstruct, t, &lanes)
    }

    /// Finish a guarded image operation. Invalid input produces a typed
    /// zero directly, bypassing both the native operation and swizzle.
    fn end_image_guard(&mut self, b: &mut Body, t: &Ty, before: u32, merge: u32, read: u32, empty: u32) -> u32 {
        let after = b.label;
        b.op(Op::Branch, &[merge]);
        b.op(Op::Label, &[merge]);
        self.value(b, Op::Phi, t, &[read, after, empty, before])
    }

    /// The wire validator requires an explicit constructor of signed
    /// literals. A normal runtime CompositeConstruct is not a ConstOffset.
    #[cfg(feature = "extended-rendering")]
    fn image_offset(&mut self, id: ExprId, append_layer: bool) -> u32 {
        let E::Construct(args) = self.m.rows.expression(id).kind else {
            unreachable!("validated offset")
        };
        let ty = if append_layer {
            self.ty(&Ty::Vector(Scalar::Sint, 3))
        } else {
            self.ty(self.m.result(id))
        };
        let dst = self.id();
        let mut operands = vec![ty, dst];
        for &id in self.m.rows.arguments(args) {
            let E::Literal(ProgramLiteral::Sint(x)) = self.m.rows.expression(id).kind else {
                unreachable!("validated offset lane")
            };
            operands.push(self.constant(&Ty::Scalar(Scalar::Sint), x as u32));
        }
        // An exact read adds the shift in shader arithmetic. Its third
        // coordinate identifies an array layer and must remain unchanged.
        if append_layer {
            operands.push(self.constant(&Ty::Scalar(Scalar::Sint), 0));
        }
        instruction(&mut self.declarations, Op::ConstantComposite, &operands);
        dst
    }

    /// Compare against [-offset, size - offset) before adding. Native
    /// extents and constant offsets fit comfortably within signed i32.
    /// Reject unsigned high bits that could alias negative coordinates.
    #[cfg(feature = "extended-rendering")]
    fn offset_bounds(&mut self, b: &mut Body, coord: u32, unsigned: bool, dimensions: u32, offset: u32, width: u8) -> (u32, u32) {
        let signed = Ty::Vector(Scalar::Sint, width);
        let bits = Ty::Vector(Scalar::Bool, width);
        let p = if unsigned { self.value(b, Op::Bitcast, &signed, &[coord]) } else { coord };
        let size = self.value(b, Op::Bitcast, &signed, &[dimensions]);
        let lo = self.value(b, Op::SNegate, &signed, &[offset]);
        let hi = self.value(b, Op::ISub, &signed, &[size, offset]);
        let left = self.value(b, Op::SGreaterThanEqual, &bits, &[p, lo]);
        let right = self.value(b, Op::SLessThan, &bits, &[p, hi]);
        let mut valid = self.value(b, Op::LogicalAnd, &bits, &[left, right]);
        if unsigned {
            let zero = self.zero(&signed);
            let positive = self.value(b, Op::SGreaterThanEqual, &bits, &[p, zero]);
            valid = self.value(b, Op::LogicalAnd, &bits, &[valid, positive]);
        }
        (p, valid)
    }

    /// The raw depth component occupies lane zero in a vector result.
    /// Only color operations consume the channel selection table.
    fn color_or_depth(&mut self, b: &mut Body, _index: usize, op: Op, t: &Ty, args: &[u32]) -> u32 {
        #[cfg(feature = "extended-rendering")]
        if t.lanes() == 1 {
            let read = self.value(b, op, &Ty::Vector(Scalar::Float, 4), args);
            return self.value(b, Op::CompositeExtract, t, &[read, 0]);
        }
        let read = self.value(b, op, t, args);
        #[cfg(feature = "extended-rendering")]
        let read = self.channels(b, _index, read, t);
        read
    }

    /// Emits portable intrinsics or their explicit image guards.
    fn intrinsic(&mut self, b: &mut Body, op: Builtin, t: &Ty, args: &[ExprId]) -> u32 {
        use Builtin::*;
        #[cfg(feature = "extended-rendering")]
        let (args, offset) = if let Texture(image) = op
            && image.has_offset()
        {
            let (&constant, rest) = args.split_last().expect("checked offset");
            let append_layer = image == TextureOp::LoadOffset
                && matches!(self.m.result(rest[0]), Ty::Texture(s, _) if s.dimension == crate::render::abi::GpuTextureDimension::D2Array);
            (rest, Some(self.image_offset(constant, append_layer)))
        } else {
            (args, None)
        };
        let mut values = args.iter().map(|&e| self.expr(b, e)).collect::<Vec<_>>();
        if let Texture(op) = op {
            use TextureOp::*;
            let i = match self.m.rows.expression(args[0]).kind {
                E::Resource(i) => self.m.binding_index(i),
                _ => unreachable!(),
            };
            let image = values[0];
            #[cfg(feature = "extended-rendering")]
            let Ty::Texture(kind, _) = *self.m.result(args[0]) else {
                unreachable!("validated image")
            };
            if let Sample {
                lod, projected: _projected, comparison, ..
            } = op
            {
                #[cfg(feature = "extended-rendering")]
                if _projected {
                    // Split a single evaluated position into spatial axes
                    // and Q. Explicit gradients already describe the result.
                    let float = Ty::Scalar(Scalar::Float);
                    let last = u32::from(self.m.result(args[1]).lanes() - 1);
                    let q = self.value(b, Op::CompositeExtract, &float, &[values[1], last]);
                    let width = kind.extent_width();
                    let spatial = Ty::Vector(Scalar::Float, width);
                    let select = [values[1], values[1], 0, 1, 2];
                    let uv = self.value(b, Op::VectorShuffle, &spatial, &select[..2 + usize::from(width)]);
                    let divisor = self.splat(b, q, &spatial);
                    values[1] = self.value(b, Op::FDiv, &spatial, &[uv, divisor]);
                    if comparison {
                        values[2] = self.value(b, Op::FDiv, &float, &[values[2], q]);
                    }
                }
                #[cfg(feature = "extended-rendering")]
                if kind.dimension == crate::render::abi::GpuTextureDimension::D2Array {
                    // Vulkan may round half layers to even. Apply ES rounding
                    // explicitly and let the sampler clamp to available layers.
                    let float = Ty::Scalar(Scalar::Float);
                    let half = self.constant(&float, 0.5f32.to_bits());
                    let layer = self.value(b, Op::CompositeExtract, &float, &[values[1], 2]);
                    let shifted = self.value(b, Op::FAdd, &float, &[layer, half]);
                    let rounded = self.value(b, Op::ExtInst, &float, &[self.ext, Glsl::Floor as u32, shifted]);
                    values[1] = self.value(b, Op::CompositeInsert, self.m.result(args[1]), &[rounded, values[1], 2]);
                }
                let NativeResource::Texture { sampler, sampled_type, .. } = self.resources[i] else {
                    unreachable!("validated texture operation")
                };
                let sampler = self.raw_value(b, Op::Load, self.sampler, &[sampler]);
                let sampled = self.raw_value(b, Op::SampledImage, sampled_type, &[image, sampler]);
                use spirv::ImageOperands as Flags;
                // Dref instructions insert the reference immediately before
                // the image-operands mask. Extra operands follow mask order.
                let mut operands = [sampled, values[1], 0, 0, 0, 0, 0];
                let mask = 2 + usize::from(comparison);
                if comparison {
                    operands[2] = values[2];
                }
                let mut count = mask + 1;
                match lod {
                    TextureLod::Implicit => {}
                    TextureLod::Level => {
                        operands[mask] = Flags::LOD.bits();
                        operands[count] = values[mask];
                        count += 1;
                    }
                    #[cfg(feature = "extended-rendering")]
                    TextureLod::Bias => {
                        let float = Ty::Scalar(Scalar::Float);
                        let lo = self.constant(&float, (-2.0f32).to_bits());
                        let hi = self.constant(&float, 2.0f32.to_bits());
                        operands[mask] = Flags::BIAS.bits();
                        operands[count] = self.value(b, Op::ExtInst, &float, &[self.ext, Glsl::FClamp as u32, values[mask], lo, hi]);
                        count += 1;
                    }
                    #[cfg(feature = "extended-rendering")]
                    TextureLod::Grad => {
                        operands[mask] = Flags::GRAD.bits();
                        operands[count..count + 2].copy_from_slice(&values[mask..mask + 2]);
                        count += 2;
                    }
                    #[cfg(not(feature = "extended-rendering"))]
                    _ => unreachable!("extended sample"),
                }
                #[cfg(feature = "extended-rendering")]
                if let Some(offset) = offset {
                    operands[mask] |= Flags::CONST_OFFSET.bits();
                    operands[count] = offset;
                    count += 1;
                }
                let count = if operands[mask] == 0 { mask } else { count };
                let instruction = match (comparison, matches!(lod, TextureLod::Level | TextureLod::Grad)) {
                    (false, false) => Op::ImageSampleImplicitLod,
                    (false, true) => Op::ImageSampleExplicitLod,
                    (true, false) => Op::ImageSampleDrefImplicitLod,
                    (true, true) => Op::ImageSampleDrefExplicitLod,
                };
                if comparison {
                    return self.value(b, instruction, t, &operands[..count]);
                }
                let read = self.color_or_depth(b, i, instruction, t, &operands[..count]);
                return read;
            }
            #[cfg(not(feature = "extended-rendering"))]
            let level = self.constant(&Ty::Scalar(Scalar::Sint), 0);
            // A signed negative level is out of range under unsigned
            // comparison. Its bits are never used in a native query.
            #[cfg(feature = "extended-rendering")]
            let (level, guard) = {
                let pos = if op == Dimensions { 1 } else { 2 };
                if let Some(&lod) = values.get(pos) {
                    let u = if self.m.result(args[pos]) == &Ty::Scalar(Scalar::Uint) {
                        lod
                    } else {
                        self.value(b, Op::Bitcast, &Ty::Scalar(Scalar::Uint), &[lod])
                    };
                    let count = self.texture_word(b, i, false);
                    let valid = self.value(b, Op::ULessThan, &Ty::Scalar(Scalar::Bool), &[u, count]);
                    (lod, Some((b.label, self.begin_guard(b, valid))))
                } else {
                    (self.constant(&Ty::Scalar(Scalar::Sint), 0), None)
                }
            };
            #[cfg(feature = "extended-rendering")]
            let width = kind.extent_width();
            #[cfg(not(feature = "extended-rendering"))]
            let width = 2;
            let dimensions = self.value(b, Op::ImageQuerySizeLod, &Ty::Vector(Scalar::Uint, width), &[image, level]);
            let result = if op == Dimensions {
                dimensions
            } else {
                let unsigned = *self.m.result(args[1]) == Ty::Vector(Scalar::Uint, width);
                #[cfg(not(feature = "extended-rendering"))]
                let offset: Option<u32> = None;
                let (coordinate, compare) = match offset {
                    #[cfg(feature = "extended-rendering")]
                    Some(shift) => self.offset_bounds(b, values[1], unsigned, dimensions, shift, width),
                    _ => {
                        let coord = if unsigned {
                            values[1]
                        } else {
                            self.value(b, Op::Bitcast, &Ty::Vector(Scalar::Uint, width), &[values[1]])
                        };
                        (values[1], self.value(b, Op::ULessThan, &Ty::Vector(Scalar::Bool, width), &[coord, dimensions]))
                    }
                };
                let valid = self.value(b, Op::All, &Ty::Scalar(Scalar::Bool), &[compare]);
                let empty = self.zero(t);
                let before = b.label;
                let merge = self.begin_guard(b, valid);
                #[cfg(feature = "extended-rendering")]
                let coordinate = if let Some(shift) = offset {
                    self.value(b, Op::IAdd, &Ty::Vector(Scalar::Sint, width), &[coordinate, shift])
                } else {
                    coordinate
                };
                let read = self.color_or_depth(b, i, Op::ImageFetch, t, &[image, coordinate, spirv::ImageOperands::LOD.bits(), level]);
                self.end_image_guard(b, t, before, merge, read, empty)
            };
            #[cfg(feature = "extended-rendering")]
            if let Some((before, merge)) = guard {
                let empty = self.zero(t);
                return self.end_image_guard(b, t, before, merge, result, empty);
            }
            return result;
        }
        #[cfg(feature = "extended-rendering")]
        let op = if op == Mix && self.m.result(args[2]).scalar() == Some(Scalar::Bool) {
            // Boolean mix chooses components without touching unselected bits.
            Select
        } else {
            op
        };
        #[cfg(feature = "extended-rendering")]
        if t.lanes() > 1 && matches!(op, Min | Max | Clamp | Mix) {
            for (value, id) in values.iter_mut().zip(args).skip(1) {
                if self.m.result(*id).lanes() == 1 {
                    *value = self.splat(b, *value, t);
                }
            }
        }
        if op == Select {
            let mut cond = values[2];
            if self.m.result(args[2]).lanes() == 1 && t.lanes() > 1 {
                cond = self.splat(b, cond, &t.boolean());
            }
            return self.value(b, Op::Select, t, &[cond, values[1], values[0]]);
        }
        #[cfg(feature = "extended-rendering")]
        if let Math(math) = op {
            return self.math_instruction(b, math, t, args, values);
        }
        let native = match op {
            Dpdx => Some(Op::DPdx),
            Dpdy => Some(Op::DPdy),
            Fwidth => Some(Op::Fwidth),
            #[cfg(feature = "extended-rendering")]
            Dot if self.m.result(args[0]).lanes() == 1 => Some(Op::FMul),
            Dot => Some(Op::Dot),
            All => Some(Op::All),
            Any => Some(Op::Any),
            _ => None,
        };
        if let Some(native) = native {
            return self.value(b, native, t, &values);
        }
        let family = self.m.result(args[0]).scalar().unwrap();
        let ext = match op {
            Abs => {
                if family == Scalar::Float {
                    Glsl::FAbs
                } else {
                    Glsl::SAbs
                }
            }
            Min => match family {
                Scalar::Float => Glsl::FMin,
                Scalar::Sint => Glsl::SMin,
                _ => Glsl::UMin,
            },
            Max => match family {
                Scalar::Float => Glsl::FMax,
                Scalar::Sint => Glsl::SMax,
                _ => Glsl::UMax,
            },
            Clamp => match family {
                Scalar::Float => Glsl::FClamp,
                Scalar::Sint => Glsl::SClamp,
                _ => Glsl::UClamp,
            },
            #[cfg(feature = "extended-rendering")]
            Modf => Glsl::ModfStruct,
            Floor => Glsl::Floor,
            Ceil => Glsl::Ceil,
            Fract => Glsl::Fract,
            Round => Glsl::RoundEven,
            Trunc => Glsl::Trunc,
            Sqrt => Glsl::Sqrt,
            InverseSqrt => Glsl::InverseSqrt,
            Sin => Glsl::Sin,
            Cos => Glsl::Cos,
            Tan => Glsl::Tan,
            Asin => Glsl::Asin,
            Acos => Glsl::Acos,
            Atan => Glsl::Atan,
            Atan2 => Glsl::Atan2,
            Exp => Glsl::Exp,
            Exp2 => Glsl::Exp2,
            Log => Glsl::Log,
            Log2 => Glsl::Log2,
            Pow => Glsl::Pow,
            Cross => Glsl::Cross,
            #[cfg(feature = "extended-rendering")]
            Normalize if t.lanes() == 1 => Glsl::FSign,
            Normalize => Glsl::Normalize,
            Length => Glsl::Length,
            Distance => Glsl::Distance,
            Reflect => Glsl::Reflect,
            Mix => Glsl::FMix,
            _ => unreachable!(),
        };
        let mut operands = vec![self.ext, ext as u32];
        operands.append(&mut values);
        self.value(b, Op::ExtInst, t, &operands)
    }
    /// Emit a checked extended operation. Evaluate operands once in source
    /// order before expanding scalar edges and matrix column products.
    #[cfg(feature = "extended-rendering")]
    fn math_instruction(
        &mut self,
        b: &mut Body,
        op: neocogi_platform_contracts::render::shader::ast::Math,
        t: &Ty,
        args: &[ExprId],
        mut values: Vec<u32>,
    ) -> u32 {
        use neocogi_platform_contracts::render::shader::ast::Math::*;
        let first = self.m.result(args[0]);
        if matches!(op, Step | Smoothstep) && first.lanes() != t.lanes() {
            for edge in &mut values[..args.len() - 1] {
                *edge = self.splat(b, *edge, t);
            }
        }
        let instruction = match op {
            Mod => {
                if self.m.result(args[1]).lanes() != t.lanes() {
                    values[1] = self.splat(b, values[1], t);
                }
                return self.value(b, Op::FMod, t, &values);
            }
            MatrixCompMult => {
                let Ty::Matrix(columns, rows) = *t else { unreachable!() };
                let column = Ty::Vector(Scalar::Float, rows);
                let mut products = Vec::with_capacity(columns.into());
                for i in 0..u32::from(columns) {
                    let x = self.value(b, Op::CompositeExtract, &column, &[values[0], i]);
                    let y = self.value(b, Op::CompositeExtract, &column, &[values[1], i]);
                    products.push(self.value(b, Op::FMul, &column, &[x, y]));
                }
                return self.value(b, Op::CompositeConstruct, t, &products);
            }
            IsNan => return self.value(b, Op::IsNan, t, &values),
            IsInf => return self.value(b, Op::IsInf, t, &values),
            OuterProduct => return self.value(b, Op::OuterProduct, t, &values),
            Transpose => return self.value(b, Op::Transpose, t, &values),
            FloatBitsToInt | FloatBitsToUint | IntBitsToFloat | UintBitsToFloat => return self.value(b, Op::Bitcast, t, &values),
            Sign if first.scalar() == Some(Scalar::Sint) => Glsl::SSign,
            Sign => Glsl::FSign,
            Smoothstep => Glsl::SmoothStep,
            Inverse => Glsl::MatrixInverse,
            Radians => Glsl::Radians,
            Degrees => Glsl::Degrees,
            Sinh => Glsl::Sinh,
            Cosh => Glsl::Cosh,
            Tanh => Glsl::Tanh,
            Asinh => Glsl::Asinh,
            Acosh => Glsl::Acosh,
            Atanh => Glsl::Atanh,
            RoundEven => Glsl::RoundEven,
            Step => Glsl::Step,
            FaceForward => Glsl::FaceForward,
            Refract => Glsl::Refract,
            Determinant => Glsl::Determinant,
            PackSnorm2x16 => Glsl::PackSnorm2x16,
            PackUnorm2x16 => Glsl::PackUnorm2x16,
            PackHalf2x16 => Glsl::PackHalf2x16,
            UnpackSnorm2x16 => Glsl::UnpackSnorm2x16,
            UnpackUnorm2x16 => Glsl::UnpackUnorm2x16,
            UnpackHalf2x16 => Glsl::UnpackHalf2x16,
        };
        let mut operands = vec![self.ext, instruction as u32];
        operands.append(&mut values);
        self.value(b, Op::ExtInst, t, &operands)
    }
    /// Interface leaves are separate native variables, even when source parameters are structures.
    fn io_variable(&mut self, field: &Field, input: bool) -> u32 {
        let ty = self.ty(&field.ty);
        let variable = self.global(ty, if input { Storage::Input } else { Storage::Output });
        self.entry.push(variable);
        match field.binding.as_ref().unwrap() {
            Binding::Location(value) => {
                #[cfg(feature = "extended-rendering")]
                let location = if (self.stage == GpuShaderStage::Fragment) == input
                    && let Some(fields) = &self.layout.mapped
                {
                    let (_, address) = *fields
                        .iter()
                        .find(|(leaf, _)| leaf.location == value.location)
                        .expect("validated interstage map");
                    if address.component != 0 {
                        self.decorate(variable, Dec::Component, &[u32::from(address.component)]);
                    }
                    address.row
                } else {
                    value.location
                };
                #[cfg(not(feature = "extended-rendering"))]
                let location = value.location;
                self.decorate(variable, Dec::Location, &[location]);
                if (self.stage == GpuShaderStage::Vertex && !input) || (self.stage == GpuShaderStage::Fragment && input) {
                    match value.qualifier {
                        ShaderQualifier::Flat => self.decorate(variable, Dec::Flat, &[]),
                        ShaderQualifier::PerspectiveCentroid => self.decorate(variable, Dec::Centroid, &[]),
                        ShaderQualifier::PerspectiveCenter => {}
                        _ => unreachable!("validated qualifier"),
                    }
                }
            }
            Binding::Builtin(io) => self.decorate(
                variable,
                Dec::BuiltIn,
                &[match io {
                    BuiltinIo::Position => {
                        if input {
                            Io::FragCoord
                        } else {
                            Io::Position
                        }
                    }
                    BuiltinIo::VertexIndex => Io::VertexIndex,
                    BuiltinIo::InstanceIndex => Io::InstanceIndex,
                    BuiltinIo::FrontFacing => Io::FrontFacing,
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::FragDepth => Io::FragDepth,
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::PointSize => Io::PointSize,
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::PointCoord => Io::PointCoord,
                    #[cfg(feature = "extended-rendering")]
                    BuiltinIo::DepthRange => unreachable!("viewport state is a uniform"),
                } as u32],
            ),
        };
        variable
    }
    /// Rebuilds a source parameter from independent native input variables.
    fn input(&mut self, b: &mut Body, field: &Field) -> u32 {
        // Depth range is uniform for the whole draw. It never consumes
        // a user location or an entry interface variable.
        #[cfg(feature = "extended-rendering")]
        if matches!(field.binding, Some(Binding::Builtin(BuiltinIo::DepthRange))) {
            let vector = Ty::Vector(Scalar::Float, 4);
            let ty = self.ty(&vector);
            let pointer = self.pointer(Storage::Uniform, ty);
            let row = self.constant(&Ty::Scalar(Scalar::Uint), 8);
            let address = self.raw_value(b, Op::AccessChain, pointer, &[self.metadata, row]);
            let value = self.value(b, Op::Load, &vector, &[address]);
            return self.value(b, Op::VectorShuffle, &field.ty, &[value, value, 0, 1, 2]);
        }
        #[cfg(feature = "extended-rendering")]
        if let Some(children) = field.split() {
            let values = children.map(|child| self.input(b, &child)).collect::<Vec<_>>();
            return self.value(b, Op::CompositeConstruct, &field.ty, &values);
        }
        if field.binding.is_some() {
            #[cfg(feature = "extended-rendering")]
            if self.stage == GpuShaderStage::Fragment && matches!(&field.binding,Some(Binding::Location(v)) if self.layout.omits(v.location)) {
                return self.zero(&field.ty);
            }
            let pointer = self.io_variable(field, true);
            return self.value(b, Op::Load, &field.ty, &[pointer]);
        }
        let Ty::Struct(i) = field.ty else { unreachable!() };
        let values = self
            .m
            .members(i)
            .iter()
            .map(|f| self.input(b, &self.m.field(f.type_id, f.binding.into())))
            .collect::<Vec<_>>();
        self.value(b, Op::CompositeConstruct, &field.ty, &values)
    }
    /// Store the unadapted value into the selected stream. A combined
    /// invocation uses a spare user output for position so that raster
    /// conversion affects only the real Position built-in.
    #[cfg(feature = "extended-rendering")]
    fn capture_output(&mut self, b: &mut Body, field: &Field, pointer: u32, value: u32) {
        use crate::render::abi::GpuFeedbackVarying as V;
        let Some(capture) = &self.layout.capture else { return };
        let selector = match field.binding.as_ref() {
            Some(Binding::Location(location)) => V::Location(location.location),
            Some(Binding::Builtin(BuiltinIo::Position)) => V::Position,
            Some(Binding::Builtin(BuiltinIo::PointSize)) => V::PointSize,
            _ => return,
        };
        let Some(output) = capture.outputs.iter().find(|o| o.selector == selector).copied() else {
            return;
        };
        let variable = if selector == V::Position
            && let Some(row) = capture.extra_position
        {
            let ty = self.ty(&field.ty);
            let extra = self.global(ty, Storage::Output);
            self.entry.push(extra);
            self.decorate(extra, Dec::Location, &[row]);
            b.op(Op::Store, &[extra, value]);
            extra
        } else {
            pointer
        };
        self.decorate(variable, Dec::XfbBuffer, &[output.buffer]);
        self.decorate(variable, Dec::XfbStride, &[output.stride]);
        self.decorate(variable, Dec::Offset, &[output.offset]);
    }

    /// Extracts source results and applies canonical Vulkan clip-space Y conversion exactly once.
    fn output(&mut self, b: &mut Body, field: &Field, value: u32) {
        #[cfg(feature = "extended-rendering")]
        if let Some(children) = field.split() {
            for (j, child) in children.enumerate() {
                let member = self.value(b, Op::CompositeExtract, &child.ty, &[value, j as u32]);
                self.output(b, &child, member);
            }
            return;
        }
        if field.binding.is_some() {
            #[cfg(feature = "extended-rendering")]
            if self.stage == GpuShaderStage::Vertex && matches!(&field.binding,Some(Binding::Location(v)) if self.layout.omits(v.location)) {
                return;
            }
            let pointer = self.io_variable(field, false);
            #[cfg(feature = "extended-rendering")]
            self.capture_output(b, field, pointer, value);
            #[cfg(feature = "extended-rendering")]
            let raster = !self.layout.capture.as_ref().is_some_and(|capture| capture.only);
            #[cfg(not(feature = "extended-rendering"))]
            let raster = true;
            let value = if raster && matches!(field.binding, Some(Binding::Builtin(BuiltinIo::Position))) {
                let y = self.value(b, Op::CompositeExtract, &Ty::Scalar(Scalar::Float), &[value, 1]);
                let y = self.value(b, Op::FNegate, &Ty::Scalar(Scalar::Float), &[y]);
                self.value(b, Op::CompositeInsert, &field.ty, &[y, value, 1])
            } else {
                value
            };
            b.op(Op::Store, &[pointer, value]);
            return;
        }
        let Ty::Struct(i) = field.ty else {
            return;
        };
        for (j, row) in self.m.members(i).iter().enumerate() {
            let f = &self.m.field(row.type_id, row.binding.into());
            let member = self.value(b, Op::CompositeExtract, &f.ty, &[value, j as u32]);
            self.output(b, f, member);
        }
    }
    /// Vulkan entry functions have no parameters and no return value.
    fn wrapper(&mut self, index: usize) -> u32 {
        let void = self.ty(&Ty::Void);
        let function_type = self.function_type(&[void]);
        let function = self.id();
        let label = self.id();
        let mut prefix = Vec::new();
        instruction(&mut prefix, Op::Function, &[void, function, 0, function_type]);
        instruction(&mut prefix, Op::Label, &[label]);
        let mut b = Body {
            variables: Vec::new(),
            code: Vec::new(),
            locals: Vec::new(),
            local_types: Vec::new(),
            closed: false,
            label,
            loops: Vec::new(),
        };
        let f = self.m.rows.functions[index];
        let mut args = vec![self.function_ids[index]];
        for p in self.m.params(f) {
            args.push(self.input(&mut b, &p));
        }
        let output = self.m.field(f.result_type, f.result_binding.into());
        let result = self.value(&mut b, Op::FunctionCall, &output.ty, &args);
        if !cfg!(feature = "extended-rendering") || output.ty != Ty::Void {
            self.output(&mut b, &output, result);
        }
        // One vertex module can serve multiple primitive pipelines. Vulkan
        // point lists require a defined PointSize even at the default width.
        if self.stage == GpuShaderStage::Vertex && (!cfg!(feature = "extended-rendering") || !self.m.view.writes_builtin(ProgramBuiltinIo::PointSize)) {
            let scalar = Ty::Scalar(Scalar::Float);
            let ty = self.ty(&scalar);
            let point = self.global(ty, Storage::Output);
            self.entry.push(point);
            self.decorate(point, Dec::BuiltIn, &[Io::PointSize as u32]);
            let one = self.constant(&scalar, 1.0f32.to_bits());
            b.op(Op::Store, &[point, one]);
        }
        b.op(Op::Return, &[]);
        prefix.extend(b.variables);
        prefix.extend(b.code);
        instruction(&mut prefix, Op::FunctionEnd, &[]);
        self.functions.extend(prefix);
        function
    }
}
