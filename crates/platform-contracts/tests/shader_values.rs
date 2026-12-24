//! Transport coverage for the selected shader arena. The codec must accept every
//! well-formed payload before a reader checks ownership and program semantics.
use neocogi_com_sdk::{
    com_object, ComArc, ComInlineValue, ComResult, ComValue, NcOutputBuffer, NcOutputWriter, NcStatus, NC_E_INVALID_ARG, NC_E_INVALID_TAG, decode_inline,
    encode_inline,
};
use neocogi_platform_contracts::render::{
    shader::ir::*,
    backend::abi::{DrawableRequest, NativeHandlePair, ViewRequirement},
};

/// A strict table producer used only for ABI tests. All storage stays live
/// until the last program reference drops, including during conversion.
#[derive(Clone, Default)]
#[com_object(persist = false, interfaces(IShaderProgramV1))]
struct Tables {
    /// Interned types in dependency order for the worked shader.
    types: Vec<ProgramTypeInfo>,
    /// Member and parameter-style binding payloads.
    fields: Vec<ProgramField>,
    /// Stage-local resource metadata.
    resources: Vec<ProgramResource>,
    /// Entry signature and table ownership.
    functions: Vec<ProgramFunction>,
    /// Declarations shared by expression occurrences.
    locals: Vec<ProgramLocal>,
    /// Statement occurrences.
    statements: Vec<ProgramStatement>,
    /// Expression occurrences.
    expressions: Vec<ProgramExpression>,
    /// Ordered direct children of variable-arity operations.
    operands: Vec<ExprId>,
    /// Original UTF-8 entry.
    strings: Vec<u8>,
}

impl Tables {
    /// Compute the wire storage independently of the decoded Rust type sizes.
    fn describe(&self) -> ProgramHeader {
        fn bytes<T: ComValue>(rows: &[T]) -> u64 {
            (rows.len() * size_of::<T::AbiRepr>()) as u64
        }
        ProgramHeader {
            revision: 1,
            stage: GpuShaderStage::Fragment,
            entry: FunctionId { index: 0 },
            entry_name: StringSpan {
                first: 0,
                count: self.strings.len() as u32,
            },
            original_function_count: self.functions.len() as u32,
            type_count: self.types.len() as u32,
            field_count: self.fields.len() as u32,
            resource_count: self.resources.len() as u32,
            function_count: self.functions.len() as u32,
            local_count: self.locals.len() as u32,
            statement_count: self.statements.len() as u32,
            expression_count: self.expressions.len() as u32,
            operand_count: self.operands.len() as u32,
            string_bytes: self.strings.len() as u32,
            table_bytes: bytes(&self.types)
                + bytes(&self.fields)
                + bytes(&self.resources)
                + bytes(&self.functions)
                + bytes(&self.locals)
                + bytes(&self.statements)
                + bytes(&self.expressions)
                + bytes(&self.operands)
                + bytes(&self.strings),
        }
    }

    /// Compare every caller-owned row after releasing the producing interface.
    fn round_trip(self) {
        let program: ComArc<IShaderProgramV1Abi> = ComArc::new(self.clone());
        let header = program.header().into_result().unwrap();
        assert_eq!(header, self.describe());
        macro_rules! read {
            ($method:ident,$count:ident) => {{
                let mut out = NcOutputBuffer::new();
                let count = header.$count as usize;
                program.$method(out.output(0, count)).into_result().unwrap();
                assert_eq!(out.len(), count);
                out.into_vec()
            }};
        }
        let types = read!(types, type_count);
        let fields = read!(fields, field_count);
        let resources = read!(resources, resource_count);
        let functions = read!(functions, function_count);
        let locals = read!(locals, local_count);
        let statements = read!(statements, statement_count);
        let expressions = read!(expressions, expression_count);
        let operands = read!(operands, operand_count);
        let strings = read!(strings, string_bytes);
        drop(program);
        assert_eq!(types, self.types);
        assert_eq!(fields, self.fields);
        assert_eq!(resources, self.resources);
        assert_eq!(functions, self.functions);
        assert_eq!(locals, self.locals);
        assert_eq!(statements, self.statements);
        assert_eq!(expressions, self.expressions);
        assert_eq!(operands, self.operands);
        assert_eq!(strings, self.strings);
    }
}

/// Reject partial table reads even when a caller offers a valid shorter buffer.
fn copy<T: ComInlineValue>(mut dest: NcOutputWriter<'_, T>, rows: &[T]) -> ComResult<(), NcStatus> {
    if dest.offset() != 0 || dest.capacity() != rows.len() {
        return ComResult::Err(NC_E_INVALID_ARG);
    }
    dest.extend_from_slice(rows).into()
}

impl IShaderProgramV1 for Tables {
    fn header(&self) -> ComResult<ProgramHeader, NcStatus> {
        ComResult::Ok(self.describe())
    }
    fn types(&self, out: NcOutputWriter<'_, ProgramTypeInfo>) -> ComResult<(), NcStatus> {
        copy(out, &self.types)
    }
    fn fields(&self, out: NcOutputWriter<'_, ProgramField>) -> ComResult<(), NcStatus> {
        copy(out, &self.fields)
    }
    fn resources(&self, out: NcOutputWriter<'_, ProgramResource>) -> ComResult<(), NcStatus> {
        copy(out, &self.resources)
    }
    fn functions(&self, out: NcOutputWriter<'_, ProgramFunction>) -> ComResult<(), NcStatus> {
        copy(out, &self.functions)
    }
    fn locals(&self, out: NcOutputWriter<'_, ProgramLocal>) -> ComResult<(), NcStatus> {
        copy(out, &self.locals)
    }
    fn statements(&self, out: NcOutputWriter<'_, ProgramStatement>) -> ComResult<(), NcStatus> {
        copy(out, &self.statements)
    }
    fn expressions(&self, out: NcOutputWriter<'_, ProgramExpression>) -> ComResult<(), NcStatus> {
        copy(out, &self.expressions)
    }
    fn operands(&self, out: NcOutputWriter<'_, ExprId>) -> ComResult<(), NcStatus> {
        copy(out, &self.operands)
    }
    fn strings(&self, out: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        copy(out, &self.strings)
    }
}

/// A fragment entry computing vec4(a + b * 2.0). The constructor's single
/// argument points to the addition, whose right child is the multiplication.
#[test]
fn worked_expression() {
    let id = |index| ExprId { index };
    let ty = |index| TypeId { index };
    let body = StatementSpan { first: StmtId { index: 0 }, count: 1 };
    let args = OperandSpan { first: 0, count: 1 };
    let binding = |location| ProgramBinding::Location {
        location,
        qualifier: ShaderQualifier::PerspectiveCenter,
    };
    use ProgramExprKind::*;
    let float = |kind, r: Option<u8>| ProgramExpression {
        kind,
        type_id: ty(0),
        runtime_operand: r.into(),
    };
    let rows = Tables {
        types: vec![
            ProgramTypeInfo {
                kind: ProgramType::Scalar(ProgramScalar::Float),
                alignment: 4,
                byte_len: 4,
            },
            ProgramTypeInfo {
                kind: ProgramType::Vector { scalar: ProgramScalar::Float, lanes: 4 },
                alignment: 16,
                byte_len: 16,
            },
        ],
        functions: vec![ProgramFunction {
            symbol_ordinal: 0,
            locals: LocalSpan { first: LocalId { index: 0 }, count: 2 },
            parameter_count: 2,
            result_type: ty(1),
            result_binding: Some(binding(0)).into(),
            expressions: ExprSpan { first: id(0), count: 6 },
            operands: args,
            statements: body,
            body,
        }],
        locals: [0, 1]
            .map(|i| ProgramLocal {
                type_id: ty(0),
                mutable: false,
                binding: Some(binding(i)).into(),
                symbol_ordinal: i,
            })
            .into(),
        expressions: vec![
            float(Local(LocalId { index: 0 }), None),
            float(Local(LocalId { index: 1 }), None),
            float(Literal(ProgramLiteral::Float(2.0_f32.to_bits())), None),
            float(
                Binary {
                    op: ProgramBinary::Multiply,
                    left: id(1),
                    right: id(2),
                },
                Some(0),
            ),
            float(
                Binary {
                    op: ProgramBinary::Add,
                    left: id(0),
                    right: id(3),
                },
                Some(0),
            ),
            ProgramExpression {
                type_id: ty(1),
                kind: Construct(args),
                runtime_operand: None.into(),
            },
        ],
        statements: vec![ProgramStatement::Return(Some(id(5)).into())],
        operands: vec![id(4)],
        strings: b"shade".to_vec(),
        ..Default::default()
    };
    rows.round_trip();
}

/// Deliberately independent rows exercise the full codec vocabulary, including
/// inactive optional payloads. These rows do not constitute an executable shader.
#[test]
fn every_variant_crosses_the_generated_method_buffers() {
    use ProgramExprKind::*;
    use ProgramStatement::*;
    let mut rows = Tables::default();
    let local = LocalId { index: 5 };
    let base = ExprId { index: 4 };
    let child = ExprId { index: 9 };
    let args = OperandSpan { first: 3, count: 2 };
    let block = StatementSpan { first: StmtId { index: 7 }, count: 3 };
    let type_id = TypeId { index: 1 };
    let mut kinds = vec![
        Literal(ProgramLiteral::Float((-0.0_f32).to_bits())),
        Literal(ProgramLiteral::Sint(i32::MIN)),
        Literal(ProgramLiteral::Uint(u32::MAX)),
        Literal(ProgramLiteral::Bool(true)),
        Local(local),
        Resource(ResourceId { index: 1 }),
        Field { base, member: MemberIndex { index: 2 } },
        Swizzle { base, lanes: [2, 1, 3, 0], count: 3 },
        Index { base, index: child, count: 7 },
        Construct(args),
        Call { function: FunctionId { index: 3 }, args },
    ];
    for op in [ProgramUnary::Negate, ProgramUnary::Not, ProgramUnary::Complement] {
        kinds.push(Unary { op, operand: base });
    }
    for op in [
        ProgramBinary::Add,
        ProgramBinary::Subtract,
        ProgramBinary::Multiply,
        ProgramBinary::Divide,
        ProgramBinary::Remainder,
        ProgramBinary::Equal,
        ProgramBinary::NotEqual,
        ProgramBinary::Less,
        ProgramBinary::LessEqual,
        ProgramBinary::Greater,
        ProgramBinary::GreaterEqual,
        ProgramBinary::And,
        ProgramBinary::Or,
        ProgramBinary::BitAnd,
        ProgramBinary::BitOr,
        ProgramBinary::Xor,
        ProgramBinary::ShiftLeft,
        ProgramBinary::ShiftRight,
    ] {
        kinds.push(Binary { op, left: base, right: child });
    }
    for op in [
        ProgramBuiltin::Abs,
        ProgramBuiltin::Min,
        ProgramBuiltin::Max,
        ProgramBuiltin::Clamp,
        ProgramBuiltin::Floor,
        ProgramBuiltin::Ceil,
        ProgramBuiltin::Fract,
        ProgramBuiltin::Round,
        ProgramBuiltin::Trunc,
        ProgramBuiltin::Sqrt,
        ProgramBuiltin::InverseSqrt,
        ProgramBuiltin::Sin,
        ProgramBuiltin::Cos,
        ProgramBuiltin::Tan,
        ProgramBuiltin::Asin,
        ProgramBuiltin::Acos,
        ProgramBuiltin::Atan,
        ProgramBuiltin::Atan2,
        ProgramBuiltin::Exp,
        ProgramBuiltin::Exp2,
        ProgramBuiltin::Log,
        ProgramBuiltin::Log2,
        ProgramBuiltin::Pow,
        ProgramBuiltin::Dot,
        ProgramBuiltin::Cross,
        ProgramBuiltin::Normalize,
        ProgramBuiltin::Length,
        ProgramBuiltin::Distance,
        ProgramBuiltin::Reflect,
        ProgramBuiltin::Mix,
        ProgramBuiltin::Select,
        ProgramBuiltin::Dpdx,
        ProgramBuiltin::Dpdy,
        ProgramBuiltin::Fwidth,
        ProgramBuiltin::Sample,
        ProgramBuiltin::SampleLevel,
        ProgramBuiltin::Load,
        ProgramBuiltin::Dimensions,
        ProgramBuiltin::All,
        ProgramBuiltin::Any,
    ] {
        kinds.push(Builtin { op, args });
    }
    rows.expressions = kinds
        .into_iter()
        .map(|kind| ProgramExpression {
            kind,
            type_id,
            runtime_operand: Some(1).into(),
        })
        .collect();
    rows.statements = vec![
        Let { local, initializer: None.into() },
        Let { local, initializer: Some(child).into() },
        Borrow { local, source: base },
        Capture { local, value: child },
        Store { destination: base, value: child },
        If {
            condition: child,
            then_block: block,
            else_block: StatementSpan { first: StmtId { index: 0 }, count: 0 },
        },
        Return(None.into()),
        Return(Some(child).into()),
        While { condition: base, body: block },
        Break,
        Continue,
    ];
    rows.types = [
        ProgramType::Scalar(ProgramScalar::Float),
        ProgramType::Scalar(ProgramScalar::Sint),
        ProgramType::Scalar(ProgramScalar::Uint),
        ProgramType::Scalar(ProgramScalar::Bool),
        ProgramType::Vector { scalar: ProgramScalar::Float, lanes: 3 },
        ProgramType::Matrix { columns: 2, rows: 3, column_stride: 16 },
        ProgramType::Array {
            element_type: type_id,
            count: 3,
            stride: 16,
        },
        ProgramType::Struct {
            fields: FieldSpan { first: 1, count: 4 },
            symbol_ordinal: 12,
        },
        ProgramType::Void,
        ProgramType::Texture,
    ]
    .map(|kind| ProgramTypeInfo { kind, alignment: 4, byte_len: 4 })
    .into();
    rows.fields = [
        ProgramBuiltinIo::Position,
        ProgramBuiltinIo::VertexIndex,
        ProgramBuiltinIo::InstanceIndex,
        ProgramBuiltinIo::FrontFacing,
    ]
    .map(|io| ProgramField {
        type_id,
        binding: Some(ProgramBinding::Builtin(io)).into(),
        byte_offset: 8,
    })
    .into();
    rows.resources.push(ProgramResource {
        type_id,
        stage: GpuShaderStage::Vertex,
        slot: 3,
        byte_len: 96,
        symbol_ordinal: 4,
    });
    rows.round_trip();
}

/// Exercise tag failures with initialized ABI storage and open raw wrappers.
#[test]
fn invalid_tags_and_partial_requests() {
    let mut wire = encode_inline(&ProgramExprKind::Local(LocalId { index: 0 })).unwrap();
    wire.tag = 255;
    // SAFETY: the encoder initialized the payload. Only the raw integer tag changed.
    assert_eq!(unsafe { decode_inline::<ProgramExprKind>(&wire) }, Err(NC_E_INVALID_TAG));
    let bad = ProgramExprKind::Unary {
        op: ProgramUnary::from_raw(255),
        operand: ExprId { index: 1 },
    };
    assert_eq!(encode_inline(&bad).err(), Some(NC_E_INVALID_TAG));
    let tables = Tables {
        operands: vec![ExprId { index: 2 }],
        ..Default::default()
    };

    let program: ComArc<IShaderProgramV1Abi> = ComArc::new(tables);
    let mut out = NcOutputBuffer::new();
    for (offset, capacity) in [(1, 1), (0, 0), (0, 2)] {
        assert_eq!(program.operands(out.output(offset, capacity)).into_result(), Err(NC_E_INVALID_ARG));
        assert!(out.as_slice().is_empty());
    }
}

/// Native handle records are data only. Never dereference test addresses.
#[test]
fn native_pairs_and_requirements_preserve_tags() {
    fn roundtrip<T: ComInlineValue + PartialEq + std::fmt::Debug>(value: T) {
        let wire = encode_inline(&value).unwrap();
        // SAFETY: the unmodified inline representation came directly from this encoder.
        assert_eq!(unsafe { decode_inline::<T>(&wire) }.unwrap(), value);
    }
    for request in [
        DrawableRequest::Gles3 { depth_bits: 24 },
        DrawableRequest::VulkanWindow,
        DrawableRequest::WebGl2,
        DrawableRequest::NativeWindow { view_requirement: ViewRequirement::Metal },
        DrawableRequest::NativeWindow {
            view_requirement: ViewRequirement::Ordinary,
        },
    ] {
        roundtrip(request);
    }
    for pair in [
        NativeHandlePair::Xlib {
            display: 1,
            screen: 2,
            window: 3,
            visual_id: 4,
        },
        NativeHandlePair::Wayland { display: 7, surface: 9 },
        NativeHandlePair::Win32 { hwnd: 5, instance: 0 },
        NativeHandlePair::AppKit { view: 4 },
        NativeHandlePair::Android { window: 5 },
        NativeHandlePair::UiKit { view: 2, controller: 0 },
        NativeHandlePair::WinRt { window: 7 },
    ] {
        roundtrip(pair);
    }
}

/// An immutable outcome exposing a bounded set of matching linker identifiers.
#[com_object(persist = false, interfaces(IShaderEmission))]
struct Emission {
    /// Empty for targets with no GLSL link names.
    names: Vec<ShaderBindingName>,
}
impl IRenderOutcome for Emission {
    fn status(&self) -> ComResult<i32, NcStatus> {
        ComResult::Ok(0)
    }
    fn message(&self) -> ComResult<ComArc<neocogi_com_sdk::INcStringAbi>, NcStatus> {
        ComResult::Ok(neocogi_com_sdk::NcString::from_utf8_str(""))
    }
}
impl IShaderEmission for Emission {
    fn target(&self) -> ComResult<ShaderTarget, NcStatus> {
        ComResult::Ok(if self.names.is_empty() { ShaderTarget::Wgsl } else { ShaderTarget::GlslEs300 })
    }
    fn code(&self) -> ComResult<ComArc<neocogi_com_sdk::INcBytesAbi>, NcStatus> {
        ComResult::Ok(neocogi_com_sdk::NcBytes::from_vec(b"test".to_vec()))
    }
    fn names(&self, out: NcOutputWriter<'_, ShaderBindingName>) -> ComResult<(), NcStatus> {
        copy(out, &self.names)
    }
}

/// No collection object is needed to keep the copied names alive.
#[test]
fn empty_and_full_link_name_tables_survive_emission_release() {
    for count in [0, 8] {
        let names: Vec<_> = (0..count)
            .map(|i| {
                let mut bytes = [0; 64];
                bytes[..2].copy_from_slice(&[b'n', b'0' + i as u8]);
                ShaderBindingName {
                    stage: GpuShaderStage::Fragment,
                    kind: if i < 4 {
                        ShaderBindingKind::Uniform
                    } else {
                        ShaderBindingKind::SampledTexture
                    },
                    slot: (i % 4) as u32,
                    length: 2,
                    bytes,
                }
            })
            .collect();
        let report: ComArc<IShaderEmissionAbi> = ComArc::new(Emission { names: names.clone() });
        let mut out = NcOutputBuffer::new();
        assert_eq!(report.names(out.output(0, 1)).into_result(), Err(NC_E_INVALID_ARG));
        assert_eq!(report.names(out.output(1, count)).into_result(), Err(NC_E_INVALID_ARG));
        report.names(out.output(0, count)).into_result().unwrap();
        drop(report);
        assert_eq!(out.as_slice(), names);
    }
}
