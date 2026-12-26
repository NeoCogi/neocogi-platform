//! Real minimal compiler builds: no test-support feature may enable another output.
use neocogi_platform::render::abi::*;
use neocogi_com_sdk::{ComResult, com_object, ComArc, NcCopyFromBufferOffset, NcStatus, NcBytes, INcStringAbi, INcBytesAbi, ComBytesExt, NC_OK, NC_E_INVALID_ARG};
use neocogi_platform::{
    render::compiler::CompilerObject,
    render::abi::GpuShaderStage,
    render::shader::{self, PreparedShader, ShaderCode, ShaderTarget},
};
use neocogi_com_sdk::ComStringExt;

/// Portable layout with one selected uniform and one unused declaration.
const SOURCE: &str = r#"(module
  (struct U (value vec4))
  (uniform u U vertex 0)
  (uniform unused U vertex 1)
  (vertex vs ((p vec2 (location 0))) (returns vec4 (builtin position))
    (return (+ (vec4 p 0.0 1.0) (. u value)))))"#;

/// Renderer features alone determine availability, including the builtin compiler without a renderer.
fn supported(target: ShaderTarget) -> bool {
    [
        (ShaderTarget::Wgsl, cfg!(any(feature = "wgpu", feature = "test-support"))),
        (ShaderTarget::SpirV, cfg!(feature = "vulkan")),
        (ShaderTarget::GlslEs300, cfg!(any(feature = "glow", feature = "webgl"))),
    ]
    .into_iter()
    .any(|(format, enabled)| target == format && enabled)
}

/// Invokes the real generated ABI on a compiler with immutable renderer configuration.
fn compile(target: ShaderTarget) -> ComArc<IShaderCompilationAbi> {
    compile_source(target, SOURCE)
}

/// Compiles real source so wire encoding checks exercise the generated backend-code getter.
fn compile_source(target: ShaderTarget, source: &str) -> ComArc<IShaderCompilationAbi> {
    let root: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
    root.compile_result(
        ShaderCompileRequest {
            stage: GpuShaderStage::Vertex,
            max_output_bytes: 4194304,
        },
        NcCopyFromBufferOffset::new(0, source.as_bytes()),
        NcCopyFromBufferOffset::new(0, b"vs"),
    )
    .into_result()
    .unwrap()
}

/// The linked host and compiler agree on one physical profile even with virtual WGSL enabled.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn linked_drawable_and_shader_target_agree() {
    use neocogi_platform::platform::{PlatformObject, window};
    use neocogi_platform_contracts::render::backend::abi::{DrawableRequest, ViewRequirement};
    let _runtime = neocogi_com_host::initialize_runtime();
    let root = PlatformObject::new();
    let (drawable, target) = if cfg!(feature = "glow") {
        (DrawableRequest::Gles3 { depth_bits: 24 }, ShaderTarget::GlslEs300)
    } else if cfg!(feature = "vulkan") {
        (DrawableRequest::VulkanWindow, ShaderTarget::SpirV)
    } else {
        let view_requirement = if cfg!(target_os = "macos") {
            ViewRequirement::Metal
        } else {
            ViewRequirement::Ordinary
        };
        (DrawableRequest::NativeWindow { view_requirement }, ShaderTarget::Wgsl)
    };
    assert_eq!(window::requirements(&root).unwrap(), drawable);
    let factory: ComArc<ShaderCompilerFactoryAbi> = ComArc::new(root);
    let compiler = factory.create(target).into_result().unwrap();
    let result = compiler
        .compile(
            ShaderCompileRequest {
                stage: GpuShaderStage::Vertex,
                max_output_bytes: 4194304,
            },
            NcCopyFromBufferOffset::new(0, SOURCE.as_bytes()),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    assert_eq!(result.header().into_result().unwrap().target, target);
}

/// No disabled output can succeed, including WGSL in SPIR-V-only and GLSL-only builds.
#[test]
fn compiled_formats_match_renderer_backends() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300] {
        if !supported(target) {
            assert!(matches!(CompilerObject::new(target), Err(shader::SHADER_E_TARGET_UNAVAILABLE)));
            continue;
        }
        let report = compile(target);
        assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
        let header = report.header().into_result().unwrap();
        assert_eq!(header.stage, GpuShaderStage::Vertex);
        assert_eq!(header.target, target);
        assert_eq!(header.revision, neocogi_platform_contracts::render::shader::ast::PROGRAM_REVISION);
        let entry_len = report.entry_point().into_result().unwrap().byte_len().unwrap();
        let code_len = report.code().into_result().unwrap().len().unwrap();
        let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304).unwrap();
        assert_eq!(prepared.byte_len() as u64, entry_len + code_len);
        let snapshot = prepared.copy().unwrap();
        assert_eq!(snapshot.uniforms.len(), 1, "unused bindings are not selected reflection");
        assert_eq!(snapshot.uniforms[0].slot, 0);
        assert_eq!(snapshot.uniforms[0].byte_len, 16);
        assert_eq!(snapshot.byte_len(), prepared.byte_len());
        assert_eq!(snapshot.code.target(), target);
        match snapshot.code {
            ShaderCode::Wgsl(text) => assert!(text.contains("@vertex")),
            ShaderCode::SpirV(words) => assert_eq!(words[0], 0x07230203),
            ShaderCode::GlslEs300(text) => assert!(text.contains(snapshot.uniforms[0].gl_block.as_deref().unwrap())),
        }
        assert_eq!(snapshot.uniforms[0].gl_block.is_some(), target == ShaderTarget::GlslEs300);
    }
}

/// Identical target-free requests on distinct instances retain each renderer's format after errors.
#[test]
fn repeated_requests_cannot_change_a_compilers_configured_output() {
    let compilers: Vec<_> = [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300]
        .into_iter()
        .filter(|target| supported(*target))
        .map(|target| {
            let compiler: ComArc<ShaderCompilerAbi> = ComArc::new(CompilerObject::new(target).unwrap());
            (target, compiler)
        })
        .collect();
    for _ in 0..3 {
        for (target, compiler) in &compilers {
            for (source, cap, status) in [
                ("invalid WGSL", 4194304, NC_E_INVALID_ARG),
                (SOURCE, 1, neocogi_com_sdk::NC_E_OUT_OF_RANGE),
                (SOURCE, 4194304, NC_OK),
            ] {
                let report = compiler
                    .compile_result(
                        ShaderCompileRequest {
                            stage: GpuShaderStage::Vertex,
                            max_output_bytes: cap,
                        },
                        NcCopyFromBufferOffset::new(0, source.as_bytes()),
                        NcCopyFromBufferOffset::new(0, b"vs"),
                    )
                    .into_result()
                    .unwrap();
                assert_eq!(report.status().into_result().unwrap(), status.code());
                if status == NC_OK {
                    let header = report.header().into_result().unwrap();
                    assert_eq!(header.stage, GpuShaderStage::Vertex);
                    assert_eq!(header.target, *target);
                    let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, *target, b"vs", cap as usize).unwrap();
                    assert_eq!(prepared.copy().unwrap().code.target(), *target);
                } else {
                    assert_eq!(report.header().into_result().err(), Some(status));
                }
            }
        }
    }
}

/// A real report with a controlled backend-code getter exercises import without any fallback.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderCompilation))]
struct ReportProbe {
    /// Actual successful report retains one independently owned code object.
    inner: ComArc<IShaderCompilationAbi>,
    /// Optional replacement for the collection, leaving code and header intact.
    images: Option<ComArc<IShaderSampledTexturesAbi>>,
    /// Independently owned backend bytes or a deliberate getter failure.
    code: Result<ComArc<INcBytesAbi>, NcStatus>,
}
impl IShaderCompilation for ReportProbe {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.inner.status()
    }
    fn diagnostic(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.inner.diagnostic()
    }
    fn specialize_result(
        &self,
        request: ShaderVariantRequest,
        assignments: NcCopyFromBufferOffset<'_, ShaderVaryingAssignment>,
        captures: NcCopyFromBufferOffset<'_, GpuFeedbackVarying>,
        max_code_bytes: u64,
    ) -> ComResult<ComArc<IShaderVariantAbi>, NcStatus> {
        self.inner.specialize_result(request, assignments, captures, max_code_bytes)
    }
    fn header(&self) -> ComResult<ShaderHeader, NcStatus> {
        self.inner.header()
    }
    fn entry_point(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.inner.entry_point()
    }
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        self.code.clone().into()
    }
    fn inputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        self.inner.inputs()
    }
    fn outputs(&self) -> ComResult<ComArc<IShaderLocationsAbi>, NcStatus> {
        self.inner.outputs()
    }
    fn uniforms(&self) -> ComResult<ComArc<IShaderUniformsAbi>, NcStatus> {
        self.inner.uniforms()
    }
    fn sampled_textures(&self) -> ComResult<ComArc<IShaderSampledTexturesAbi>, NcStatus> {
        match &self.images {
            Some(images) => ComResult::Ok(images.clone()),
            None => self.inner.sampled_textures(),
        }
    }
}

/// Both text import paths and aligned binary import reject missing selected code without fallback.
#[test]
fn backend_code_is_acquired_and_getter_failures_propagate() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300] {
        if !supported(target) {
            continue;
        }
        for missing in [false, true] {
            let inner = compile(target);
            let code = if missing { Err(NC_E_INVALID_ARG) } else { inner.code().into_result() };
            let report = ComArc::new(ReportProbe { images: None, inner, code });
            let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304);
            if missing {
                assert!(matches!(prepared, Err(NC_E_INVALID_ARG)));
            } else {
                assert_eq!(prepared.unwrap().copy().unwrap().code.target(), target);
            }
        }
    }
}

/// Reject empty exports and incomplete SPIR-V word sequences before receiving allocation.
#[test]
fn actual_code_lengths_must_fit_the_selected_encoding() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300] {
        if !supported(target) {
            continue;
        }
        let lengths: &[usize] = if target == ShaderTarget::SpirV { &[0, 16, 21] } else { &[0] };
        for &len in lengths {
            let report = ComArc::new(ReportProbe {
                images: None,
                inner: compile(target),
                code: Ok(NcBytes::from_vec(vec![0; len])),
            });
            assert!(matches!(
                PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304),
                Err(NC_E_INVALID_ARG)
            ));
        }
    }
}

/// The backend checks both header fields before acquiring the shader payload.
#[test]
fn a_mismatched_header_rejects_before_the_code_getter_is_called() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300] {
        if !supported(target) {
            continue;
        }
        let report: ComArc<IShaderCompilationAbi> = ComArc::new(ReportProbe {
            images: None,
            inner: compile(target),
            code: Err(neocogi_com_sdk::NC_E_LOAD_FAILED),
        });
        let other = if target == ShaderTarget::Wgsl {
            ShaderTarget::SpirV
        } else {
            ShaderTarget::Wgsl
        };
        assert!(matches!(
            PreparedShader::new(report.clone(), GpuShaderStage::Vertex, other, b"vs", 4194304),
            Err(NC_E_INVALID_ARG)
        ));
        assert!(matches!(
            PreparedShader::new(report.clone(), GpuShaderStage::Fragment, target, b"vs", 4194304),
            Err(NC_E_INVALID_ARG)
        ));
        assert!(matches!(
            PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304),
            Err(neocogi_com_sdk::NC_E_LOAD_FAILED)
        ));
    }
}

/// Byte storage does not imply arbitrary text: both text backends reject invalid UTF-8 before publication.
#[test]
fn text_shader_bytes_require_utf8_without_losing_non_ascii_source() {
    for target in [ShaderTarget::Wgsl, ShaderTarget::GlslEs300] {
        if !supported(target) {
            continue;
        }
        let source = format!("; shader π 🦀\n{SOURCE}");
        let inner = compile_source(target, &source);
        let bytes = inner.code().into_result().unwrap().to_vec().unwrap();
        assert!(std::str::from_utf8(&bytes).is_ok());
        let prepared = PreparedShader::new(inner.clone(), GpuShaderStage::Vertex, target, b"vs", 4194304).unwrap();
        let shader = prepared.copy().unwrap();
        if target == ShaderTarget::Wgsl {
            assert!(shader.code.wgsl().unwrap().contains("@vertex"));
        } else {
            assert!(shader.code.glsl().unwrap().starts_with("#version 300 es"));
        }
        let mut malformed = bytes;
        malformed[0] = 0xff;
        let report = ComArc::new(ReportProbe {
            images: None,
            inner,
            code: Ok(NcBytes::from_vec(malformed)),
        });
        // The header, length and reflection remain legitimate. Only the wire encoding is invalid.
        let prepared = PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304).unwrap();
        assert!(matches!(prepared.copy(), Err(NC_E_INVALID_ARG)));
    }
}

/// Python is independently optional: a real COM compiler admits it only after explicit opt-in.
#[test]
fn python_frontend_matches_its_explicit_cargo_feature() {
    let source = "@vertex\ndef vs() -> builtin[vec4, position]:\n    return vec4(0.0, 0.0, 0.5, 1.0)\n";
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300]
        .into_iter()
        .filter(|target| supported(*target))
    {
        let report = compile_source(target, source);
        if cfg!(feature = "shader-python") {
            assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
            PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304)
                .unwrap()
                .copy()
                .unwrap();
        } else {
            assert_eq!(report.status().into_result().unwrap(), NC_E_INVALID_ARG.code());
            assert_eq!(report.code().into_result().unwrap_err(), NC_E_INVALID_ARG);
            let text = report.diagnostic().into_result().unwrap().to_string().unwrap();
            assert!(
                text.starts_with("1:1:") && text.contains("disabled") && text.contains("shader-python") && text.contains('^'),
                "{text}"
            );
        }
        assert_eq!(compile(target).status().into_result().unwrap(), NC_OK.code(), "S-expressions remain available");
    }
}

/// Both text encodings share the same artifact ceiling. Use initialized exports
/// so these boundaries are independent of compiler optimizations and spelling.
#[test]
fn text_artifact_limit_includes_the_entry() {
    use neocogi_com_sdk::NC_E_OUT_OF_RANGE;
    for target in [ShaderTarget::Wgsl, ShaderTarget::GlslEs300] {
        if !supported(target) {
            continue;
        }
        let stage = GpuShaderStage::Vertex;
        let entry = b"vs";
        let cap = shader::MAX_SHADER_ARTIFACT_BYTES;
        let report = |payload: usize| -> ComArc<IShaderCompilationAbi> {
            ComArc::new(ReportProbe {
                images: None,
                inner: compile(target),
                code: Ok(NcBytes::from_vec(vec![b' '; payload - entry.len()])),
            })
        };
        for payload in [
            shader::MAX_SHADER_SOURCE_BYTES + entry.len(),
            shader::MAX_SHADER_SOURCE_BYTES + entry.len() + 1,
            cap,
        ] {
            let export = report(payload);
            assert!(matches!(
                PreparedShader::new(export.clone(), stage, target, entry, payload - 1),
                Err(NC_E_OUT_OF_RANGE)
            ));
            let prepared = PreparedShader::new(export, stage, target, entry, payload).unwrap();
            assert_eq!(prepared.copy().unwrap().byte_len(), payload);
        }
        assert!(matches!(
            PreparedShader::new(report(cap + 1), stage, target, entry, cap + 1),
            Err(NC_E_OUT_OF_RANGE)
        ));
    }
}

/// The compiler has gone away before the first request. Two nonadjacent
/// outputs exercise leaf order and the gap between their physical rows.
#[test]
fn raster_variants_own_code_and_validate_the_entire_map() {
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    const STAGE: &str = r#"(module
      (struct U (value vec4))
      (uniform u U vertex 0)
      (struct Surface (clip vec4 (builtin position)) (uv vec2 (location 0)) (tint vec4 (location 3)))
      (vertex vs ((p vec2 (location 0))) (returns Surface)
        (return (Surface (vec4 p 0.0 1.0) p (. u value)))))"#;
    let raster = ShaderVariantRequest {
        kind: ShaderVariantKind::Raster,
        feedback: ComOption::None,
    };
    let uv = ShaderVaryingAssignment { location: 0, row: 0, component: 0 };
    let tint = ShaderVaryingAssignment { location: 3, row: 3, component: 0 };
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300]
        .into_iter()
        .filter(|&t| supported(t))
    {
        let report = compile_source(target, STAGE);
        assert_eq!(report.status().into_result(), Ok(NC_OK.code()));
        let original = report.code().into_result().unwrap().to_vec().unwrap();
        let link = |request, offset, rows: &[ShaderVaryingAssignment], capture_offset, captures: &[GpuFeedbackVarying]| {
            report
                .specialize_result(
                    request,
                    NcCopyFromBufferOffset::new(offset, rows),
                    NcCopyFromBufferOffset::new(capture_offset, captures),
                    u64::MAX,
                )
                .into_result()
        };
        let rows = [uv, tint];
        let bad_tag = ShaderVariantRequest {
            kind: ShaderVariantKind::from_raw(u8::MAX),
            ..raster
        };
        assert_eq!(link(bad_tag, 0, &rows, 0, &[]).err(), Some(neocogi_com_sdk::NC_E_INVALID_TAG));
        let linked = link(raster, 0, &rows, 0, &[]);
        if !cfg!(feature = "extended-rendering") {
            assert_eq!(linked.err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        let variant = linked.unwrap();
        assert_eq!(variant.status().into_result(), Ok(NC_OK.code()));
        assert_eq!(link(raster, 1, &rows, 0, &[]).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(link(raster, 0, &rows, 1, &[]).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(link(raster, 0, &[uv; 65], 0, &[]).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(link(raster, 0, &rows, 0, &[GpuFeedbackVarying::Position; 65]).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(link(raster, 0, &rows, 0, &[GpuFeedbackVarying::Position]).err(), Some(NC_E_INVALID_ARG));
        assert_eq!(
            link(
                ShaderVariantRequest {
                    feedback: ComOption::Some(GpuFeedbackMode::Separate),
                    ..raster
                },
                0,
                &rows,
                0,
                &[]
            )
            .err(),
            Some(NC_E_INVALID_ARG)
        );
        assert_eq!(
            link(
                ShaderVariantRequest {
                    kind: ShaderVariantKind::Standalone,
                    ..raster
                },
                0,
                &[],
                0,
                &[]
            )
            .err(),
            Some(NC_E_INVALID_ARG)
        );
        let capture = ShaderVariantRequest {
            kind: ShaderVariantKind::RasterAndCapture,
            feedback: ComOption::Some(GpuFeedbackMode::Interleaved),
        };
        let captured = link(capture, 0, &rows, 0, &[GpuFeedbackVarying::Position]);
        if target == ShaderTarget::Wgsl {
            assert_eq!(captured.err(), Some(RENDER_E_UNSUPPORTED));
        } else {
            assert_eq!(captured.unwrap().status().into_result(), Ok(NC_OK.code()));
        }
        // The linked consumer may read either, both or neither. An empty
        // map still emits position and does not suppress the entry call.
        for subset in [&[uv][..], &[tint], &[]] {
            let projected = link(raster, 0, subset, 0, &[]).unwrap();
            assert_eq!(projected.status().into_result(), Ok(NC_OK.code()));
            let bytes = projected.code().into_result().unwrap().to_vec().unwrap();
            assert_ne!(bytes, original);
            if target == ShaderTarget::GlslEs300 {
                let text = std::str::from_utf8(&bytes).unwrap();
                assert!(text.contains("gl_Position"));
                for row in &rows {
                    assert_eq!(text.contains(&format!("nc_varying_{}", row.location)), subset.contains(row));
                }
            }
        }
        for bad in [
            &[ShaderVaryingAssignment { location: 2, ..uv }][..],
            &[uv, uv],
            &[tint, uv],
            &[uv, ShaderVaryingAssignment { row: 64, ..tint }],
            &[uv, ShaderVaryingAssignment { component: 1, ..tint }],
        ] {
            assert_eq!(link(raster, 0, bad, 0, &[]).err(), Some(NC_E_INVALID_ARG));
        }
        let moved = ShaderVaryingAssignment { row: 1, ..tint };
        let relocated = link(raster, 0, &[uv, moved], 0, &[]).unwrap();
        assert_eq!(relocated.status().into_result(), Ok(NC_OK.code()));
        let linked_bytes = relocated.code().into_result().unwrap().to_vec().unwrap();
        // GL links by the original logical name. The other dialects encode
        // the supplied physical row in the actual module.
        assert_eq!(linked_bytes == original, target == ShaderTarget::GlslEs300);
        let overlap = ShaderVaryingAssignment { row: 0, ..tint };
        assert_eq!(link(raster, 0, &[uv, overlap], 0, &[]).err(), Some(NC_E_INVALID_ARG));
        drop(report);
        let payload = variant.code().into_result().unwrap();
        drop(variant);
        assert_eq!(payload.to_vec().unwrap(), original);
    }
}

/// Retained items exercise the same generated collection as a real compiler.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderSampledTextures))]
struct ImageList {
    /// Deliberately inconsistent item for the duration of the import.
    items: Vec<ComArc<IShaderSampledTextureAbi>>,
}
impl IShaderSampledTextures for ImageList {
    fn len(&self) -> ComResult<u32, NcStatus> {
        ComResult::Ok(self.items.len() as u32)
    }
    fn get(&self, index: u32) -> ComResult<ComArc<IShaderSampledTextureAbi>, NcStatus> {
        self.items.get(index as usize).cloned().ok_or(NC_E_INVALID_ARG).into()
    }
}

/// Fault applied to the shared image declaration.
#[derive(Clone, Copy)]
enum ImageFault {
    /// The reported declaration has no reachable operation.
    Empty,
    /// The second observation reports another use.
    ChangedUse,
    /// A required declaration has no members.
    ZeroCount,
    /// The interval wraps at the end of the slot domain.
    Overflow,
    /// The second observation changes the declared length.
    ChangedCount,
    /// The second observation claims a different coordinate rank.
    ChangedDimension,
    /// A cube has directions but no exact load coordinates.
    CubeLoad,
    /// A deleted or unsupported declaration type must fail before use.
    WrongType,
    /// A well-formed identifier owned by a different stage or slot.
    #[cfg(feature = "extended-rendering")]
    Alias(&'static str),
}

/// The same shared COM getter can report a change between two observations.
#[com_object(persist = false, interfaces(neocogi_platform::render::abi::IShaderSampledTexture))]
struct ImageProbe {
    /// Original owner provides the real stage, slot and GLSL name.
    inner: ComArc<IShaderSampledTextureAbi>,
    /// Metadata field to contradict before publication.
    fault: ImageFault,
    /// A shared getter needs to remember the first observation in this fixture.
    seen: std::cell::Cell<bool>,
}
impl IShaderSampledTexture for ImageProbe {
    fn info(&self) -> ComResult<ShaderSampledTextureInfo, NcStatus> {
        let mut info = self.inner.info().into_result().unwrap();
        let again = self.seen.replace(true);
        match self.fault {
            ImageFault::Empty => info.uses_load = false,
            ImageFault::ChangedUse => info.uses_dimensions = again,
            ImageFault::ZeroCount => info.count = 0,
            ImageFault::Overflow => {
                info.slot = 1;
                info.count = u32::MAX;
            }
            ImageFault::ChangedCount => info.count += u32::from(again),
            ImageFault::ChangedDimension if again => info.sampled.dimension = GpuTextureDimension::D3,
            ImageFault::ChangedDimension => {}
            ImageFault::CubeLoad => info.sampled.dimension = GpuTextureDimension::Cube,
            ImageFault::WrongType => info.sampled.sample = GpuSampleType::Shadow,
            #[cfg(feature = "extended-rendering")]
            ImageFault::Alias(_) => {}
        }
        ComResult::Ok(info)
    }
    fn glsl_name(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        #[cfg(feature = "extended-rendering")]
        if let ImageFault::Alias(text) = self.fault {
            return ComResult::Ok(neocogi_com_sdk::NcString::from_string(text.into()));
        }
        self.inner.glsl_name()
    }
}

/// A load-only declaration needs a nonempty and stable use set on every encoding.
#[test]
fn image_operation_reflection_rejects_empty_and_changing_flags() {
    let source = "(module (texture t vertex 0) (vertex vs () (returns vec4 (builtin position)) (return (load t (ivec2 0)))))";
    for target in [ShaderTarget::Wgsl, ShaderTarget::SpirV, ShaderTarget::GlslEs300]
        .into_iter()
        .filter(|&t| supported(t))
    {
        for fault in [
            ImageFault::Empty,
            ImageFault::ChangedUse,
            ImageFault::ZeroCount,
            ImageFault::Overflow,
            ImageFault::ChangedCount,
            ImageFault::ChangedDimension,
            ImageFault::CubeLoad,
            ImageFault::WrongType,
        ] {
            let inner = compile_source(target, source);
            let item = inner.sampled_textures().into_result().unwrap().get(0).into_result().unwrap();
            let report = ComArc::new(ReportProbe {
                images: Some(ComArc::new(ImageList {
                    items: vec![ComArc::new(ImageProbe {
                        inner: item,
                        fault,
                        seen: Default::default(),
                    })],
                })),
                code: inner.code().into_result(),
                inner,
            });
            assert!(matches!(
                PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304),
                Err(NC_E_INVALID_ARG)
            ));
        }
    }
}

/// GL shares uniform names across stages. A legal identifier can still
/// alias an array's first slot, a generated member, or the opposite stage.
#[cfg(feature = "extended-rendering")]
#[test]
fn gl_import_rejects_a_singleton_aliasing_a_paired_array() {
    let target = ShaderTarget::GlslEs300;
    if !supported(target) {
        return;
    }
    let source = "(module (texture singleton vertex 0) (texture images vertex 13 3)
        (vertex vs () (returns vec4 (builtin position))
          (return (+ (load singleton (ivec2 0)) (load (index images 2) (ivec2 0))))))";
    for alias in ["nc_vs_tex_13", "nc_vs_tex_14", "nc_fs_tex_14"] {
        let inner = compile_source(target, source);
        let images = inner.sampled_textures().into_result().unwrap();
        let singleton = images.get(0).into_result().unwrap();
        let array = images.get(1).into_result().unwrap();
        assert_eq!(singleton.info().into_result().unwrap().slot, 0);
        assert_eq!(array.info().into_result().unwrap().count, 3);
        let report = ComArc::new(ReportProbe {
            code: inner.code().into_result(),
            inner,
            images: Some(ComArc::new(ImageList {
                items: vec![
                    ComArc::new(ImageProbe {
                        inner: singleton,
                        fault: ImageFault::Alias(alias),
                        seen: Default::default(),
                    }),
                    array,
                ],
            })),
        });
        assert!(matches!(
            PreparedShader::new(report, GpuShaderStage::Vertex, target, b"vs", 4194304),
            Err(NC_E_INVALID_ARG)
        ));
    }
}

#[cfg(feature = "extended-rendering")]
#[path = "support/compilation.rs"]
mod compilation;

/// Reuse one retained entry for both capture modes and an ordinary raster
/// draw. The second logical location lies beyond the physical row count.
#[cfg(feature = "extended-rendering")]
#[test]
fn capture_specialization_preserves_canonical_position_and_stream_order() {
    use GpuFeedbackVarying::{Location, PointSize, Position};
    use neocogi_com_sdk::ComOption;
    let source = r#"(module
        (struct Surface (clip vec4 (builtin position)) (uv vec2 (location 0))
                        (color vec3 (location 16)) (size f32 (builtin point_size)))
        (vertex vs ((p vec2 (location 0))) (returns Surface)
            (return (Surface (vec4 p 0.0000000037252902984619140625 1.0) p (vec3 p 1.0) 2.0))))"#;
    let uv = ShaderVaryingAssignment { location: 0, row: 0, component: 0 };
    let color = ShaderVaryingAssignment { location: 16, row: 1, component: 0 };
    let wgsl = source
        .replace(" (size f32 (builtin point_size))", "")
        .replace("(vec3 p 1.0) 2.0", "(vec3 p 1.0)");
    for target in compilation::targets() {
        let source = if target == ShaderTarget::Wgsl { &wgsl } else { source };
        let report = compile_source(target, source);
        assert_eq!(
            report.status().into_result(),
            Ok(NC_OK.code()),
            "{target:?} {}",
            report.diagnostic().into_result().unwrap().to_string().unwrap()
        );
        let original = report.code().into_result().unwrap().to_vec().unwrap();
        let emit = |kind, mode, rows: &[ShaderVaryingAssignment], outputs: &[GpuFeedbackVarying]| {
            report
                .specialize_result(
                    ShaderVariantRequest { kind, feedback: mode },
                    NcCopyFromBufferOffset::new(0, rows),
                    NcCopyFromBufferOffset::new(0, outputs),
                    u64::MAX,
                )
                .into_result()
        };
        let only = ShaderVariantKind::CaptureOnly;
        let both = ShaderVariantKind::RasterAndCapture;
        let packed = ComOption::Some(GpuFeedbackMode::Interleaved);
        let separate = ComOption::Some(GpuFeedbackMode::Separate);
        for bad in [
            emit(only, packed, &[], &[]),
            emit(only, packed, &[], &[Position, Position]),
            emit(only, packed, &[uv], &[Position]),
            emit(only, ComOption::None, &[], &[Position]),
            emit(both, packed, &[uv], &[Location(16)]),
            emit(both, packed, &[uv], &[Location(0), Location(0)]),
            emit(only, packed, &[color], &[Location(2)]),
        ] {
            assert_eq!(bad.err(), Some(NC_E_INVALID_ARG));
        }
        if target == ShaderTarget::Wgsl {
            assert_eq!(emit(only, packed, &[], &[Position]).err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        let mut shader = compilation::compile(target, GpuShaderStage::Vertex, source, "vs");
        for (kind, mode, rows, selectors) in [
            (both, packed, &[uv, color][..], &[Location(16), Position, PointSize][..]),
            (only, separate, &[color][..], &[PointSize, Position, Location(16)][..]),
            (only, packed, &[][..], &[Position][..]),
        ] {
            let variant = emit(kind, mode, rows, selectors).unwrap();
            assert_eq!(variant.status().into_result(), Ok(NC_OK.code()));
            let bytes = variant.code().into_result().unwrap().to_vec().unwrap();
            shader.code = match target {
                ShaderTarget::GlslEs300 => {
                    let text = String::from_utf8(bytes).unwrap();
                    assert_eq!(text.contains("nc_varying_0"), kind == both);
                    assert_eq!(text.contains("nc_varying_16"), rows.contains(&color));
                    if kind == both {
                        let save = text.find("nc_capture_position = gl_Position;").unwrap();
                        assert!(save < text.find("gl_Position.y =").unwrap());
                    } else {
                        assert!(!text.contains("nc_capture_position") && !text.contains("gl_Position.z ="));
                    }
                    ShaderCode::GlslEs300(text)
                }
                ShaderTarget::SpirV => {
                    assert!(bytes.as_chunks::<4>().1.is_empty());
                    let words = bytes.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes).collect::<Vec<_>>();
                    #[cfg(feature = "vulkan")]
                    check_capture_decorations(&words, kind == both, selectors.len());
                    ShaderCode::SpirV(words)
                }
                _ => unreachable!(),
            };
            compilation::validate(&shader);
        }
        assert_eq!(report.code().into_result().unwrap().to_vec().unwrap(), original);
    }
}

/// Inspect actual stream decorations after importing the generated binary.
#[cfg(all(feature = "extended-rendering", feature = "vulkan"))]
fn check_capture_decorations(words: &[u32], combined: bool, count: usize) {
    use spirv::{Decoration as D, Op};
    let mut layout = std::collections::BTreeMap::<u32, [Option<u32>; 3]>::new();
    let mut instructions = &words[5..];
    while let Some(&word) = instructions.first() {
        let (op, next) = instructions.split_at((word >> 16) as usize);
        if word & 0xffff == Op::Decorate as u32 {
            for (index, key) in [D::XfbBuffer, D::XfbStride, D::Offset].iter().enumerate() {
                if op[2] == *key as u32 {
                    layout.entry(op[1]).or_default()[index] = Some(op[3]);
                }
            }
        }
        instructions = next;
    }
    let mut records = layout.into_values().map(|r| r.map(Option::unwrap)).collect::<Vec<_>>();
    records.sort_unstable();
    if combined {
        assert_eq!(records, [[0, 32, 0], [0, 32, 12], [0, 32, 28]]);
    } else if count == 3 {
        assert_eq!(records, [[0, 4, 0], [1, 16, 0], [2, 12, 0]]);
    } else {
        assert_eq!(records, [[0, 16, 0]]);
    }
}
