//! Transport coverage for the selected shader arena. The codec must accept every
//! well-formed payload before a reader checks ownership and program semantics.
use neocogi_com_sdk::{
    com_object, ComArc, ComInlineValue, ComResult, ComValue, NcOutputBuffer, NcOutputWriter, NcStatus, NC_E_INVALID_ARG, NC_E_INVALID_TAG, decode_inline,
    encode_inline,
};
use neocogi_platform_contracts::render::{
    shader::{
        ir::*,
        ast::{Math, ProgramTables, ProgramView, PROGRAM_REVISION},
    },
    backend::abi::{DrawableRequest, NativeHandlePair, ViewRequirement},
};

/// Failure modes injected at the method boundary, with valid typed storage.
#[derive(Default, Clone, Copy, PartialEq)]
enum Fault {
    /// All tables fully initialized.
    #[default]
    None,
    /// Report more input than this revision permits before any read.
    Overflow,
    /// Last generation before exact vertex input encodings.
    OldRevision,
    /// Report an incorrect ABI size.
    Size,
    /// Return success after initializing only a prefix.
    Short,
    /// Distinct outer transport failure.
    Transport,
}

/// A strict table producer used only for ABI tests. All storage stays live
/// until the last program reference drops, including during conversion.
#[derive(Clone, Default)]
#[com_object(persist = false, interfaces(IShaderProgramV3))]
struct Tables {
    /// The initialized rows whose encoded values will cross the boundary.
    rows: ProgramTables,
    /// Optional producer nonconformance.
    fault: Fault,
}
impl std::ops::Deref for Tables {
    type Target = ProgramTables;
    fn deref(&self) -> &ProgramTables {
        &self.rows
    }
}

impl Tables {
    /// Compute the wire storage independently of the decoded Rust type sizes.
    fn describe(&self) -> ProgramHeader {
        fn bytes<T: ComValue>(rows: &[T]) -> u64 {
            (rows.len() * size_of::<T::AbiRepr>()) as u64
        }
        ProgramHeader {
            revision: PROGRAM_REVISION,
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
        let program: ComArc<IShaderProgramV3Abi> = ComArc::new(self.clone());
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

impl IShaderProgramV3 for Tables {
    fn header(&self) -> ComResult<ProgramHeader, NcStatus> {
        let mut header = self.describe();
        match self.fault {
            Fault::Overflow => header.expression_count = u32::MAX,
            Fault::OldRevision => header.revision = 2,
            Fault::Size => header.table_bytes += 1,
            _ => {}
        }
        ComResult::Ok(header)
    }
    fn types(&self, out: NcOutputWriter<'_, ProgramTypeInfo>) -> ComResult<(), NcStatus> {
        if matches!(self.fault, Fault::OldRevision | Fault::Overflow | Fault::Size | Fault::Transport) {
            return ComResult::Err(neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        }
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
        if self.fault == Fault::Short {
            let mut out = out;
            return out.extend_from_slice(&self.expressions[..5]).into();
        }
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
fn worked() -> ProgramTables {
    let id = |index| ExprId { index };
    let ty = |index| TypeId { index };
    let body = StatementSpan { first: StmtId { index: 0 }, count: 1 };
    let args = OperandSpan { first: 0, count: 1 };
    let binding = |location| ProgramBinding::Location {
        location,
        qualifier: ShaderQualifier::PerspectiveCenter,
        vertex_format: None.into(),
    };
    use ProgramExprKind::*;
    let float = |kind, r: Option<u8>| ProgramExpression {
        kind,
        type_id: ty(0),
        runtime_operand: r.into(),
    };
    ProgramTables {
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
    }
}

/// Deliberately independent rows exercise the full codec vocabulary, including
/// inactive optional payloads. These rows do not constitute an executable shader.
#[test]
fn every_variant_crosses_the_generated_method_buffers() {
    use ProgramExprKind::*;
    use ProgramStatement::*;
    let mut rows = ProgramTables::default();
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
        Resource(ResourceId { index: 1, element: 0 }),
        Field { base, member: MemberIndex { index: 2 } },
        Swizzle { base, lanes: [2, 1, 3, 0], count: 3 },
        Index { base, index: child, count: 7 },
        Construct(args),
        ProgramExprKind::Call { function: FunctionId { index: 3 }, args },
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
        ProgramBuiltin::Modf,
        ProgramBuiltin::SampleBias,
        ProgramBuiltin::SampleGrad,
        ProgramBuiltin::SampleOffset,
        ProgramBuiltin::SampleBiasOffset,
        ProgramBuiltin::SampleLevelOffset,
        ProgramBuiltin::SampleGradOffset,
        ProgramBuiltin::LoadOffset,
        ProgramBuiltin::SampleProj,
        ProgramBuiltin::SampleProjLevel,
        ProgramBuiltin::SampleProjBias,
        ProgramBuiltin::SampleProjGrad,
        ProgramBuiltin::SampleProjOffset,
        ProgramBuiltin::SampleProjLevelOffset,
        ProgramBuiltin::SampleProjBiasOffset,
        ProgramBuiltin::SampleProjGradOffset,
        ProgramBuiltin::SampleCompare,
        ProgramBuiltin::SampleCompareLevel,
        ProgramBuiltin::SampleCompareBias,
        ProgramBuiltin::SampleCompareGrad,
        ProgramBuiltin::SampleCompareOffset,
        ProgramBuiltin::SampleCompareLevelOffset,
        ProgramBuiltin::SampleCompareBiasOffset,
        ProgramBuiltin::SampleCompareGradOffset,
        ProgramBuiltin::SampleCompareProj,
        ProgramBuiltin::SampleCompareProjLevel,
        ProgramBuiltin::SampleCompareProjBias,
        ProgramBuiltin::SampleCompareProjGrad,
        ProgramBuiltin::SampleCompareProjOffset,
        ProgramBuiltin::SampleCompareProjLevelOffset,
        ProgramBuiltin::SampleCompareProjBiasOffset,
        ProgramBuiltin::SampleCompareProjGradOffset,
    ]
    .into_iter()
    .chain(Math::ALL.iter().map(|op| op.tag()))
    {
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
        ProgramStatement::Call { function: FunctionId { index: 3 }, args },
        Return(None.into()),
        Return(Some(child).into()),
        While { condition: base, body: block },
        Break,
        Continue,
        Discard,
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
        ProgramType::Texture {
            sampled: neocogi_platform_contracts::render::abi::GpuSampledType::FLOAT_2D,
            count: 1,
        },
    ]
    .map(|kind| ProgramTypeInfo { kind, alignment: 4, byte_len: 4 })
    .into();
    rows.fields = [
        ProgramBuiltinIo::Position,
        ProgramBuiltinIo::VertexIndex,
        ProgramBuiltinIo::InstanceIndex,
        ProgramBuiltinIo::FrontFacing,
        ProgramBuiltinIo::FragDepth,
        ProgramBuiltinIo::PointSize,
        ProgramBuiltinIo::PointCoord,
        ProgramBuiltinIo::DepthRange,
    ]
    .map(|io| ProgramField {
        type_id,
        binding: Some(ProgramBinding::Builtin(io)).into(),
        byte_offset: 8,
    })
    .into();
    rows.fields.extend(GpuVertexFormat::ALL.map(|format| {
        ProgramField {
            type_id,
            binding: Some(ProgramBinding::Location {
                location: 15,
                qualifier: ShaderQualifier::Flat,
                vertex_format: Some(format).into(),
            })
            .into(),
            byte_offset: 0,
        }
    }));
    rows.resources.push(ProgramResource {
        type_id,
        stage: GpuShaderStage::Vertex,
        slot: 3,
        byte_len: 96,
        symbol_ordinal: 4,
    });
    Tables { rows, ..Default::default() }.round_trip();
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
    let mut wire = encode_inline(&ProgramBinding::Location {
        location: 3,
        qualifier: ShaderQualifier::Flat,
        vertex_format: Some(GpuVertexFormat::Uint8x4).into(),
    })
    .unwrap();
    // SAFETY: the encoder initialized Location (case 0) with Some(u8).
    // Only the nested format byte changes, leaving both discriminants intact.
    unsafe {
        let location = &mut wire.payload.case_0;
        location.vertex_format.payload.some = u8::MAX;
        assert_eq!(decode_inline::<ProgramBinding>(&wire), Err(NC_E_INVALID_TAG));
    }
    let tables = Tables {
        rows: ProgramTables {
            operands: vec![ExprId { index: 2 }],
            ..Default::default()
        },
        ..Default::default()
    };

    let program: ComArc<IShaderProgramV3Abi> = ComArc::new(tables);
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

/// Check a table generation directly, independent of any transport behavior.
fn view(rows: &ProgramTables) -> Result<ProgramView<'_>, NcStatus> {
    let count = rows.functions.len() as u32;
    let header = rows.header(GpuShaderStage::Fragment, FunctionId { index: count - 1 }, count)?;
    ProgramView::new(header, rows)
}

/// Both readers see the same six-node tree after the producer drops.
#[test]
fn worked_expression() {
    let rows = worked();
    let direct = view(&rows).unwrap();
    let expected = direct.header();
    let owner = Tables { rows: rows.clone(), ..Default::default() };
    assert_eq!(owner.describe(), expected);
    let arc: ComArc<IShaderProgramV3Abi> = ComArc::new(owner);
    let (header, copy) = ProgramTables::read(&arc).unwrap();
    drop(arc);
    let imported = ProgramView::new(header, &copy).unwrap();
    assert_eq!(imported.entry_name(), "shade");
    assert_eq!(imported.header(), expected);
    assert_eq!(imported.tables().expressions, rows.expressions);
    let entry = imported.function(header.entry).unwrap();
    assert_eq!(copy.block(entry.body), rows.statements);
    assert_eq!(copy.arguments(entry.operands), rows.operands);
    assert_eq!(copy.declarations(entry.locals), rows.locals);
    let storage = header.storage().unwrap();
    assert_eq!(storage.wire_bytes, header.table_bytes);
    assert_eq!(storage.scratch_bytes, (6 * size_of::<<ProgramExpression as ComValue>::AbiRepr>()) as u64);
    println!("worked shader storage {storage:?}");
}

/// Deliberately fail an initial getter for impossible counts. Receiving
/// INVALID_ARG or OUT_OF_RANGE proves the reader stopped at the header.
#[test]
fn advertised_dimensions_precede_allocation_and_exact_table_reads() {
    use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, NC_E_OUT_OF_MEMORY};
    for (fault, status) in [
        (Fault::Overflow, NC_E_OUT_OF_RANGE),
        (Fault::OldRevision, NC_E_INVALID_ARG),
        (Fault::Size, NC_E_INVALID_ARG),
        (Fault::Short, NC_E_INVALID_ARG),
        (Fault::Transport, NC_E_OUT_OF_MEMORY),
    ] {
        let arc: ComArc<IShaderProgramV3Abi> = ComArc::new(Tables { rows: worked(), fault });
        assert_eq!(ProgramTables::read(&arc).unwrap_err(), status);
    }
    let rows = worked();
    let h = view(&rows).unwrap().header();
    // The three independent row ceilings cannot all fit simultaneously.
    let combined = ProgramHeader {
        local_count: 1 << 20,
        expression_count: 1 << 20,
        statement_count: 1 << 20,
        ..h
    };
    assert_eq!(combined.storage().err(), Some(NC_E_OUT_OF_RANGE));
    for header in [
        ProgramHeader {
            stage: GpuShaderStage::from_raw(255),
            ..h
        },
        ProgramHeader { entry: FunctionId { index: 1 }, ..h },
        ProgramHeader { function_count: 0, ..h },
        ProgramHeader { original_function_count: 0, ..h },
        ProgramHeader { revision: 1, ..h },
        ProgramHeader { revision: PROGRAM_REVISION + 1, ..h },
        ProgramHeader { original_function_count: 257, ..h },
        ProgramHeader { string_bytes: 0, ..h },
        ProgramHeader { type_count: u32::MAX, ..h },
    ] {
        assert!(header.storage().is_err());
        assert!(ProgramView::new(header, &rows).is_err());
    }
}

/// Each corruption is applied to a separate accepted generation.
#[track_caller]
fn rejects(original: &ProgramTables, mutate: impl FnOnce(&mut ProgramTables)) {
    let mut rows = original.clone();
    mutate(&mut rows);
    assert!(view(&rows).is_err(), "accepted unexpected generation: {rows:?}");
}

/// Local identities can repeat, but structural child identities cannot.
#[test]
fn tree_and_signature_corruption() {
    use ProgramExprKind::*;
    let mut rows = worked();
    rows.expressions[1].kind = Local(LocalId { index: 0 });
    view(&rows).unwrap();
    rejects(&rows, |t| {
        t.expressions[4].kind = Binary {
            op: ProgramBinary::Add,
            left: ExprId { index: 0 },
            right: ExprId { index: 0 },
        }
    });
    rejects(&rows, |t| {
        t.expressions[3].kind = Binary {
            op: ProgramBinary::Multiply,
            left: ExprId { index: 1 },
            right: ExprId { index: 4 },
        }
    });
    rejects(&rows, |t| t.operands[0].index = 5);
    rejects(&rows, |t| t.operands[0].index = 3);
    rejects(&rows, |t| t.operands[0].index = u32::MAX);
    rejects(&rows, |t| t.expressions[5].kind = Construct(OperandSpan { first: u32::MAX, count: 1 }));
    rejects(&rows, |t| t.expressions[4].runtime_operand = Some(1).into());
    rejects(&rows, |t| t.expressions[2].runtime_operand = Some(0).into());
    rejects(&rows, |t| t.expressions[2].kind = Literal(ProgramLiteral::Float(f32::NAN.to_bits())));
    rejects(&rows, |t| {
        t.expressions[3].kind = Binary {
            op: ProgramBinary::from_raw(255),
            left: ExprId { index: 1 },
            right: ExprId { index: 2 },
        }
    });
    rejects(&rows, |t| t.expressions[1].kind = Local(LocalId { index: 2 }));
    rejects(&rows, |t| t.functions[0].expressions.count -= 1);
    rejects(&rows, |t| t.functions[0].body.count = 0);
    rejects(&rows, |t| t.types[1].byte_len = 15);
    rejects(&rows, |t| t.types[1].alignment = 8);
    rejects(&rows, |t| t.types[0].kind = ProgramType::Scalar(ProgramScalar::from_raw(255)));
    rejects(&rows, |t| t.functions[0].parameter_count = 3);
    rejects(&rows, |t| t.functions[0].symbol_ordinal = 1);
    rejects(&rows, |t| t.locals[1].symbol_ordinal = 0);
    rejects(&rows, |t| t.locals[0].mutable = true);
    rejects(&rows, |t| t.locals[1].binding = t.locals[0].binding);
    rejects(&rows, |t| t.functions[0].result_binding = None.into());
    rejects(&rows, |t| t.strings[0] = 255);
    rejects(&rows, |t| t.strings[0] = b'1');
    rejects(&rows, |t| t.strings.clear());
}

/// Add a conditional declaration before the original return. A child can
/// access its parent's declarations, but its own expire on leaving the block.
#[test]
fn lexical_visibility_is_independent_of_storage_order() {
    use ProgramStatement::*;
    let mut rows = worked();
    rows.types.push(ProgramTypeInfo {
        kind: ProgramType::Scalar(ProgramScalar::Bool),
        alignment: 4,
        byte_len: 4,
    });
    let local = LocalId { index: 2 };
    rows.locals.push(ProgramLocal {
        type_id: TypeId { index: 0 },
        mutable: false,
        binding: None.into(),
        symbol_ordinal: 7,
    });
    rows.expressions.push(ProgramExpression {
        kind: ProgramExprKind::Literal(ProgramLiteral::Bool(true)),
        type_id: TypeId { index: 2 },
        runtime_operand: None.into(),
    });
    rows.expressions.push(rows.expressions[0]);
    let first = |index, count| StatementSpan { first: StmtId { index }, count };
    rows.statements = vec![
        Let {
            local,
            initializer: Some(ExprId { index: 7 }).into(),
        },
        If {
            condition: ExprId { index: 6 },
            then_block: first(0, 1),
            else_block: first(3, 0),
        },
        rows.statements[0],
    ];
    let f = &mut rows.functions[0];
    f.locals.count += 1;
    f.expressions.count += 2;
    f.statements.count = 3;
    f.body = first(1, 2);
    view(&rows).unwrap();
    rejects(&rows, |t| t.expressions[0].kind = ProgramExprKind::Local(local));
    rejects(&rows, |t| t.expressions[7].kind = ProgramExprKind::Local(local));
    rejects(&rows, |t| {
        t.statements[1] = If {
            condition: ExprId { index: 6 },
            then_block: first(0, 1),
            else_block: first(0, 1),
        }
    });
    rejects(&rows, |t| {
        t.statements[1] = If {
            condition: ExprId { index: 6 },
            then_block: first(1, 1),
            else_block: first(3, 0),
        }
    });
    rejects(&rows, |t| {
        t.statements[0] = Capture {
            local: LocalId { index: 0 },
            value: ExprId { index: 7 },
        }
    });
    rejects(&rows, |t| t.functions[0].body = first(0, 3));
    rejects(&rows, |t| t.locals[1].symbol_ordinal = 3);
    // A literal branch is uniform. The uniformity checker accepts it.
    rows.operands.push(ExprId { index: 7 });
    rows.expressions.push(ProgramExpression {
        kind: ProgramExprKind::Builtin {
            op: ProgramBuiltin::Dpdx,
            args: OperandSpan { first: 1, count: 1 },
        },
        ..rows.expressions[7]
    });
    rows.functions[0].operands.count += 1;
    rows.functions[0].expressions.count += 1;
    rows.statements[0] = Let {
        local,
        initializer: Some(ExprId { index: 8 }).into(),
    };
    view(&rows).unwrap();
    rows.statements.remove(1);
    rows.functions[0].body = first(0, 2);
    rows.functions[0].statements.count = 2;
    rows.expressions.remove(6);
    rows.operands[1] = ExprId { index: 6 };
    rows.functions[0].expressions.count -= 1;
    rows.statements[0] = Let {
        local,
        initializer: Some(ExprId { index: 7 }).into(),
    };
    view(&rows).unwrap();
    rows.expressions[7].kind = ProgramExprKind::Builtin {
        op: ProgramBuiltin::Sqrt,
        args: OperandSpan { first: 1, count: 1 },
    };
    assert_eq!(view(&rows).err(), Some(NC_E_INVALID_ARG));
    rows.expressions[7].runtime_operand = Some(0).into();
    view(&rows).unwrap();
}

/// Matrix and array strides, member offsets and exact resource sizes are derived.
/// This fixture projects an array element through a uniform structure.
#[test]
fn member_indices_are_relative_and_layout_is_checked() {
    use ProgramType::*;
    use ProgramExprKind::*;
    let mut t = worked();
    let ty = |index| TypeId { index };
    t.types.extend([
        ProgramTypeInfo {
            kind: Matrix { columns: 3, rows: 4, column_stride: 16 },
            alignment: 16,
            byte_len: 48,
        },
        ProgramTypeInfo {
            kind: Array {
                element_type: ty(1),
                count: 2,
                stride: 16,
            },
            alignment: 16,
            byte_len: 32,
        },
        ProgramTypeInfo {
            kind: Struct {
                fields: FieldSpan { first: 0, count: 2 },
                symbol_ordinal: 2,
            },
            alignment: 16,
            byte_len: 80,
        },
        ProgramTypeInfo {
            kind: Scalar(ProgramScalar::Uint),
            alignment: 4,
            byte_len: 4,
        },
    ]);
    t.fields = [(2, 0), (3, 48)]
        .map(|(id, byte_offset)| ProgramField {
            type_id: ty(id),
            byte_offset,
            binding: None.into(),
        })
        .into();
    t.resources.push(ProgramResource {
        type_id: ty(4),
        stage: GpuShaderStage::Fragment,
        slot: 3,
        byte_len: 80,
        symbol_ordinal: 4,
    });
    let expr = |id, kind| ProgramExpression {
        kind,
        type_id: ty(id),
        runtime_operand: None.into(),
    };
    t.expressions = vec![
        expr(4, Resource(ResourceId { index: 0, element: 0 })),
        expr(
            3,
            Field {
                base: ExprId { index: 0 },
                member: MemberIndex { index: 1 },
            },
        ),
        expr(5, Literal(ProgramLiteral::Uint(1))),
        expr(
            1,
            Index {
                base: ExprId { index: 1 },
                index: ExprId { index: 2 },
                count: 2,
            },
        ),
    ];
    t.statements[0] = ProgramStatement::Return(Some(ExprId { index: 3 }).into());
    t.operands.clear();
    t.functions[0].operands.count = 0;
    t.functions[0].expressions.count = 4;
    let checked = view(&t).unwrap();
    use neocogi_platform_contracts::render::shader::access::{Root, Step, steps};
    let (root, path) = steps(checked, ExprId { index: 3 }).unwrap().unwrap();
    assert_eq!(root, Root::Uniform(ResourceId { index: 0, element: 0 }));
    assert!(matches!(
        path.as_slice(),
        [
            Step::Member { index: 1, ty: TypeId { index: 3 } },
            Step::Index {
                value: ExprId { index: 2 },
                count: 2,
                ty: TypeId { index: 1 }
            },
        ]
    ));
    assert!(steps(checked, ExprId { index: 2 }).unwrap().is_none());
    assert!(steps(checked, ExprId { index: u32::MAX }).unwrap().is_none());
    rejects(&t, |t| {
        t.types[4].kind = Struct {
            fields: FieldSpan { first: 0, count: 2 },
            symbol_ordinal: 250,
        }
    });
    rejects(&t, |t| t.fields[1].byte_offset = 32);
    rejects(&t, |t| t.fields[1].type_id = ty(4));
    rejects(&t, |t| t.types[2].kind = Matrix { columns: 3, rows: 4, column_stride: 12 });
    rejects(&t, |t| {
        t.types[3].kind = Array {
            element_type: ty(1),
            count: 2,
            stride: 12,
        }
    });
    rejects(&t, |t| t.resources[0].stage = GpuShaderStage::Vertex);
    rejects(&t, |t| t.resources[0].byte_len = 64);
    rejects(&t, |t| {
        t.expressions[1].kind = Field {
            base: ExprId { index: 0 },
            member: MemberIndex { index: 2 },
        }
    });
    rejects(&t, |t| {
        t.expressions[3].kind = Index {
            base: ExprId { index: 1 },
            index: ExprId { index: 2 },
            count: 3,
        }
    });
}

/// A callee and entry have absolute, disjoint ranges and unrelated symbol ordinals.
#[test]
fn helper_calls_and_sibling_scopes() {
    use ProgramExprKind::*;
    let mut t = worked();
    let id = |index| ExprId { index };
    let local = |index| LocalId { index };
    let call = |index| Call {
        function: FunctionId { index },
        args: OperandSpan { first: 1, count: 1 },
    };
    // Use the worked tree as an unbound helper, then supply both arguments.
    for l in &mut t.locals {
        l.binding = None.into();
    }
    let mut helper = t.functions[0];
    helper.symbol_ordinal = 1;
    helper.result_binding = None.into();
    let entry = &mut t.functions[0];
    entry.locals = LocalSpan { first: local(2), count: 1 };
    entry.parameter_count = 1;
    entry.expressions = ExprSpan { first: id(6), count: 3 };
    entry.operands = OperandSpan { first: 1, count: 2 };
    entry.statements.first.index = 1;
    entry.body = entry.statements;
    t.functions.insert(0, helper);
    t.locals.push(ProgramLocal {
        binding: Some(ProgramBinding::Location {
            location: 0,
            qualifier: ShaderQualifier::PerspectiveCenter,
            vertex_format: None.into(),
        })
        .into(),
        ..t.locals[0]
    });
    t.expressions.push(ProgramExpression {
        kind: Local(local(2)),
        ..t.expressions[0]
    });
    t.expressions.push(t.expressions[6]);
    t.operands.extend([id(6), id(7)]);
    t.expressions.push(ProgramExpression {
        kind: Call {
            function: FunctionId { index: 0 },
            args: t.functions[1].operands,
        },
        ..t.expressions[5]
    });
    t.statements.push(ProgramStatement::Return(Some(id(8)).into()));
    view(&t).unwrap();
    rejects(&t, |t| t.expressions[6].kind = Local(local(0)));
    rejects(&t, |t| {
        t.expressions[8].kind = Call {
            function: FunctionId { index: 1 },
            args: t.functions[1].operands,
        }
    });
    rejects(&t, |t| t.expressions[8].kind = call(0));
    rejects(&t, |t| t.functions[1].symbol_ordinal = 1);
    rejects(&t, |t| t.functions[1].locals.first = local(1));
    rejects(&t, |t| t.functions[1].expressions.first = id(5));
    rejects(&t, |t| t.functions[1].statements.first.index = 0);
    rejects(&t, |t| t.operands[1] = id(2));
    rejects(&t, |t| t.functions[0].result_binding = t.functions[1].result_binding);
}

/// Deep valid unary chains are read iteratively, with an independent lowered limit.
#[test]
fn depth_limit_does_not_depend_on_the_process_stack() {
    use ProgramExprKind::*;
    let mut t = worked();
    for index in 6..=2049 {
        t.expressions.push(ProgramExpression {
            kind: Unary {
                op: ProgramUnary::Negate,
                operand: ExprId { index: index - 1 },
            },
            ..t.expressions[5]
        });
        t.functions[0].expressions.count += 1;
        t.statements[0] = ProgramStatement::Return(Some(ExprId { index }).into());
        if index == 2048 {
            view(&t).unwrap();
        }
    }
    assert_eq!(view(&t).err(), Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
}

/// Admitted declarations can be reused, and a loop can contain a continue.
/// Changing only mutability or control-flow scope makes the same paths invalid.
#[test]
fn writes_require_a_live_mutable_path() {
    use ProgramStatement::*;
    let mut t = worked();
    let local = LocalId { index: 2 };
    let id = |index| ExprId { index };
    t.locals.push(ProgramLocal {
        mutable: true,
        symbol_ordinal: 2,
        binding: None.into(),
        ..t.locals[0]
    });
    t.types.push(ProgramTypeInfo {
        kind: ProgramType::Scalar(ProgramScalar::Bool),
        alignment: 4,
        byte_len: 4,
    });
    t.expressions.push(ProgramExpression {
        kind: ProgramExprKind::Local(local),
        ..t.expressions[0]
    });
    t.expressions.push(t.expressions[2]);
    t.expressions.push(ProgramExpression {
        kind: ProgramExprKind::Literal(ProgramLiteral::Bool(false)),
        type_id: TypeId { index: 2 },
        runtime_operand: None.into(),
    });
    let block = |index, count| StatementSpan { first: StmtId { index }, count };
    t.statements = vec![
        Store { destination: id(6), value: id(7) },
        Continue,
        Let { local, initializer: None.into() },
        While { condition: id(8), body: block(0, 2) },
        t.statements[0],
    ];
    let f = &mut t.functions[0];
    f.statements = block(0, 5);
    f.body = block(2, 3);
    f.locals.count = 3;
    f.expressions.count = 9;
    view(&t).unwrap();
    rejects(&t, |t| t.expressions[6].kind = ProgramExprKind::Local(LocalId { index: 1 }));
    rejects(&t, |t| t.statements[0] = Store { destination: id(7), value: id(6) });
    rejects(&t, |t| t.locals[2].mutable = false);
    rejects(&t, |t| {
        t.statements[3] = If {
            condition: id(8),
            then_block: block(0, 2),
            else_block: block(0, 0),
        }
    });
    rejects(&t, |t| t.statements[1] = Return(None.into()));
    rejects(&t, |t| t.statements.swap(2, 3));
}

/// A failed guard can suppress the write only after the RHS and dynamic
/// subscripts have been evaluated, in that order.
#[test]
fn guarded_stores_require_ordered_captures() {
    use ProgramStatement::*;
    use ProgramExprKind::*;
    let mut t = worked();
    let id = |index| ExprId { index };
    let local = |index| LocalId { index };
    t.types.push(ProgramTypeInfo {
        kind: ProgramType::Scalar(ProgramScalar::Uint),
        alignment: 4,
        byte_len: 4,
    });
    for (symbol_ordinal, index) in [(2, 1), (3, 0), (4, 2)] {
        t.locals.push(ProgramLocal {
            type_id: TypeId { index },
            mutable: symbol_ordinal == 2,
            binding: None.into(),
            symbol_ordinal,
        });
    }
    for (index, kind) in [
        (1, Local(local(2))),
        (2, Local(local(4))),
        (0, Index { base: id(6), index: id(7), count: 4 }),
        (0, Local(local(3))),
        (0, Local(local(0))),
        (2, Literal(ProgramLiteral::Uint(1))),
    ] {
        t.expressions.push(ProgramExpression {
            type_id: TypeId { index },
            kind,
            runtime_operand: None.into(),
        });
    }
    t.statements = vec![
        Let {
            local: local(2),
            initializer: None.into(),
        },
        Capture { local: local(3), value: id(10) },
        Capture { local: local(4), value: id(11) },
        Store { destination: id(8), value: id(9) },
        t.statements[0],
    ];
    let f = &mut t.functions[0];
    f.locals.count = 5;
    f.expressions.count = 12;
    f.body.count = 5;
    f.statements = f.body;
    view(&t).unwrap();
    rejects(&t, |t| t.statements.swap(1, 2));
    let uncaptured = Let {
        local: local(3),
        initializer: Some(id(10)).into(),
    };
    rejects(&t, |t| t.statements[1] = uncaptured);
    rejects(&t, |t| {
        t.statements[2] = Let {
            local: local(4),
            initializer: Some(id(11)).into(),
        }
    });
    t.expressions[7].kind = Literal(ProgramLiteral::Uint(4));
    view(&t).unwrap();
    rejects(&t, |t| t.statements[1] = uncaptured);
    t.expressions[7].kind = Literal(ProgramLiteral::Uint(3));
    t.statements[1] = uncaptured;
    view(&t).unwrap();
}
