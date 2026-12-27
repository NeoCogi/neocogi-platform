//! Shared native-test input: a procedural sampled triangle using the public graphics vocabulary.
use neocogi_com_sdk::{ComBox, ComArc, ComRef, NcCopyFromBufferOffset};
use neocogi_platform::gpu::{
    abi::*,
    source::{Bytes, PipelineDesc},
};

/// Record one full-root sampled contribution. The caller keeps its domain controller alive.
pub fn block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, root: Rect, size: Size, pixels: &[u8]) -> ComBox<IRenderViewBlockAbi> {
    block_initial(gpu, resources, root, size, Some(pixels))
}

/// Records the same real public shader/image path with explicitly optional initial contents.
pub fn block_initial(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    size: Size,
    pixels: Option<&[u8]>,
) -> ComBox<IRenderViewBlockAbi> {
    block_fragment(gpu, resources, root, size, pixels, "(sample image (. v uv))")
}

/// Builds the same real resource path with an explicit fragment result.
fn block_fragment(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    size: Size,
    pixels: Option<&[u8]>,
    expression: &str,
) -> ComBox<IRenderViewBlockAbi> {
    let texture = gpu
        .create_texture(
            resources.as_com_ref(),
            GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
            neocogi_com_sdk::ComOption::Some(
                Bytes::source(pixels.map_or_else(|| vec![0; (size.width * size.height * 4) as usize], |pixels| pixels.to_vec())).as_com_ref(),
            ),
        )
        .into_result()
        .unwrap();
    record_fragment(
        gpu,
        resources,
        root,
        texture.as_com_ref(),
        &[Default::default()],
        Default::default(),
        expression,
    )
}

/// Sample an existing texture through actual shader/pipeline and COM recording calls.
pub fn buffer_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    texture: ComRef<'_, IGpuTextureAbi>,
) -> ComBox<IRenderViewBlockAbi> {
    record_fragment(
        gpu,
        resources,
        root,
        texture,
        &[Default::default()],
        Default::default(),
        "(sample image (. v uv))",
    )
}

/// Recording owns immutable snapshots independently of how the caller created its texture.
fn record_fragment(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    texture: ComRef<'_, IGpuTextureAbi>,
    selections: &[GpuTextureView],
    sampling: GpuSamplerDesc,
    expression: &str,
) -> ComBox<IRenderViewBlockAbi> {
    let desc = gpu.texture_info(texture).into_result().unwrap();
    let (suffix, sample) = match desc.format.info().unwrap().class {
        GpuTextureClass::Depth | GpuTextureClass::DepthStencil => {
            if matches!(sampling.compare, neocogi_com_sdk::ComOption::Some(_)) {
                ("_shadow", GpuSampleType::Shadow)
            } else {
                ("_depth", GpuSampleType::Depth)
            }
        }
        GpuTextureClass::Uint => ("_u32", GpuSampleType::Uint),
        GpuTextureClass::Sint => ("_i32", GpuSampleType::Sint),
        _ => ("", GpuSampleType::Float),
    };
    let word = match desc.dimension {
        GpuTextureDimension::D3 => "texture_3d",
        GpuTextureDimension::Cube => "texture_cube",
        GpuTextureDimension::D2Array => "texture_2d_array",
        _ => "texture",
    };
    let second = if selections.len() == 2 { "(texture other fragment 1)" } else { "" };
    let source = r#"(module
  (texture image fragment 0) OTHER
  (fn origin ((m mat2)) (returns ivec2) (return (ivec2 (index m 0))))
  (struct V (p vec4 (builtin position)) (uv vec2 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index))) (returns V)
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (V (vec4 (index p i) 0.0 1.0) (+ (* (index p i) (vec2 0.5 (- 0.5))) (vec2 0.5)))))
  (fragment fs ((v V)) (returns vec4 (location 0)) (return REPLACEMENT)))"#
        .replace("OTHER", second)
        .replace("(texture ", &format!("({word}{suffix} "))
        .replace("REPLACEMENT", expression);
    let code = Bytes::source(source.into_bytes());
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let desc = PipelineDesc {
        bindings: (0..selections.len() as u32)
            .map(|slot| GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot,
                kind: GpuBindingKind::SampledTexture(GpuSampledType { sample, dimension: desc.dimension }),
            })
            .collect(),
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let sampler = gpu.create_sampler(resources.as_com_ref(), sampling).into_result().unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    for (slot, &selection) in selections.iter().enumerate() {
        gpu.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            slot as u32,
            texture,
            selection,
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
    }
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Exact fetch or a controlled sample through the same native pixel test.
pub struct LoadCase {
    /// Scenario retained in pixel diagnostics.
    name: &'static str,
    /// Expected RGBA bytes before an opaque window overrides alpha.
    expected: [u8; 4],
    /// Operation and input that produced those bytes.
    operation: Read,
}
/// The filter cases use distinct min and mag filters at a known
/// distance from the nearest texel center. The selected level is zero.
enum Read {
    /// S-expression integer-vector coordinate.
    Fetch(&'static str),
    /// Implicit or explicit LOD with an independently clamped sampler.
    Filter(GpuSamplerDesc, &'static str),
    /// Nontrivial transfer encoding and a non-four-byte-aligned mip
    /// position for the single and dual channel formats. The last
    /// value is the quantized red expected on draws zero and two.
    Color(GpuTextureFormat, Option<ComBox<IGpuTextureAbi>>, u8),
    /// A complete pitched stack at a nonzero mip. The final draw
    /// rebases the shader-visible interval to that level.
    Stack(GpuTextureDimension, Option<ComBox<IGpuTextureAbi>>),
    /// Check raw and comparison reads after replacing depth and stencil.
    Depth(GpuTextureDesc, Option<ComBox<IGpuTextureAbi>>),
    /// Patch a partial compressed block in a mip with a short final row.
    Compressed(GpuTextureDesc, Option<ComBox<IGpuTextureAbi>>),
    /// Read a signed or unsigned texture without conversion to float.
    Integer(GpuTextureFormat),
    /// Three distinguishable NPOT levels including one pitched patch.
    Mip(GpuMipmapFilter, &'static str),
    /// Swizzled read of the two-level tail. The test must distinguish
    /// a zero returned by the guard from a swizzled zero texel.
    Selected(GpuMipmapFilter, &'static str),
    /// Test rasterization against a known destination on every native path.
    Raster {
        /// State for the second draw.
        state: GpuRasterizationState,
        /// Index of the first vertex of the test line, or a triangle for zero.
        start: u32,
        /// A valid request outside the available device features.
        reject: bool,
    },
    /// Restore a different blend constant before the second draw.
    Blend {
        /// Requested state on the second draw.
        state: GpuBlendState,
        /// Unsupported factor combinations must reject at pipeline creation.
        reject: bool,
    },
    /// Read two distinct subranges of one texture in the same shader.
    Pair,
}
impl LoadCase {
    /// Repeat encoded color probes on one live texture across three draws.
    /// Only the current block is retained while checking the sampled pixel.
    pub fn draws(&self) -> usize {
        if matches!(self.operation, Read::Color(..) | Read::Compressed(..) | Read::Stack(..) | Read::Depth(..)) {
            return 3;
        }
        1
    }

    /// Guarded failures must give exact zeros. Color rounding may
    /// change an in-range result by one UNORM step.
    pub fn assert_pixel(&self, actual: &[u8], opaque: bool) {
        let mut expected = self.expected;
        let tolerance = u8::from(expected != [0; 4]);
        if opaque {
            expected[3] = 255;
        }
        assert_eq!(actual.len(), 4);
        assert!(
            actual.iter().zip(expected).all(|(&a, b)| a.abs_diff(b) <= tolerance),
            "{} opaque={opaque}: {actual:?}, expected {expected:?}",
            self.name
        );
    }
}
/// Signed and unsigned boundaries plus explicit minification and
/// magnification with the same non-mipmapped checkerboard.
pub fn load_cases(_gpu: &mut IRenderDeviceWrapper) -> Vec<LoadCase> {
    let mut cases = [
        ("signed origin", "(ivec2 0)", false),
        ("expanded origin", "(origin (mat2 (vec2 0.0) (vec2 1.0)))", false),
        ("unsigned origin", "(uvec2 0u)", false),
        ("negative x", "(ivec2 (- 1) 0)", true),
        ("negative y", "(ivec2 0 (- 1))", true),
        ("upper x", "(ivec2 1 0)", true),
        ("upper y", "(ivec2 0 1)", true),
        ("maximum signed", "(ivec2 2147483647 0)", true),
        ("maximum unsigned", "(uvec2 4294967295u 0u)", true),
    ]
    .into_iter()
    .map(|(name, coordinate, outside)| LoadCase {
        name,
        operation: Read::Fetch(coordinate),
        expected: if outside { [0; 4] } else { [191, 63, 127, 255] },
    })
    .collect::<Vec<_>>();
    for (name, expression) in [
        ("projected 2D", "(sample-proj image (vec3 1.5 0.5 2.0))"),
        ("projected explicit", "(sample-proj-level image (vec4 0.5 1.5 0.1 2.0) 0.0)"),
        (
            "projected gradient offset",
            "(sample-proj-grad-offset image (vec3 1.5 1.5 2.0) (vec2 0.0) (vec2 0.0) (ivec2 -1 0))",
        ),
        ("implicit offset", "(sample-offset image (vec2 0.25) (ivec2 1 0))"),
        ("level offset", "(sample-level-offset image (vec2 0.25) 0.0 (ivec2 0 1))"),
        ("gradient offset", "(sample-grad-offset image (vec2 0.75) (vec2 0.0) (vec2 0.0) (ivec2 -1 0))"),
        ("bias offset", "(sample-bias-offset image (vec2 0.25) -1.0 (ivec2 1 0))"),
        ("negative origin", "(load-offset image (ivec2 -6 0) (ivec2 7 0))"),
        ("unsigned beyond end", "(load-offset image (uvec2 9u 0u) 0 (ivec2 -8 0))"),
    ] {
        cases.push(LoadCase {
            name,
            operation: Read::Filter(Default::default(), expression),
            expected: [255; 4],
        });
    }
    for (format, name, expected) in [
        (GpuTextureFormat::Rgb8Unorm, "Rgb8Unorm", [128, 64, 191, 255]),
        (GpuTextureFormat::Rgb8Srgb, "Rgb8Srgb", [128, 64, 191, 255]),
        (GpuTextureFormat::Rgb8Snorm, "Rgb8Snorm", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb16Float, "Rgb16Float", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb32Float, "Rgb32Float", [128, 64, 191, 255]),
        (GpuTextureFormat::R8Unorm, "R8Unorm", [128, 0, 0, 255]),
        (GpuTextureFormat::Rg8Unorm, "Rg8Unorm", [128, 64, 0, 255]),
        (GpuTextureFormat::R8Snorm, "R8Snorm", [128, 0, 0, 255]),
        (GpuTextureFormat::Rg8Snorm, "Rg8Snorm", [128, 64, 0, 255]),
        (GpuTextureFormat::Rgba8Snorm, "Rgba8Snorm", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R16Float, "R16Float", [128, 0, 0, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg16Float, "Rg16Float", [128, 64, 0, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba16Float, "Rgba16Float", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R32Float, "R32Float", [128, 0, 0, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg32Float, "Rg32Float", [128, 64, 0, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba32Float, "Rgba32Float", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb565Unorm, "Rgb565Unorm", [132, 65, 189, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba4Unorm, "Rgba4Unorm", [136, 68, 187, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb5A1Unorm, "Rgb5A1Unorm", [132, 66, 189, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb10A2Unorm, "Rgb10A2Unorm", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R11G11B10Float, "R11G11B10Float", [128, 64, 191, 255]),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb9E5Float, "Rgb9E5Float", [128, 64, 191, 255]),
    ] {
        // ES requires these formats, Vulkan must probe each encoding
        // and wgpu exposes no matching packed 16-bit color storage.
        if matches!(
            format,
            GpuTextureFormat::Rgb565Unorm | GpuTextureFormat::Rgba4Unorm | GpuTextureFormat::Rgb5A1Unorm
        ) {
            let caps = _gpu.capabilities().into_result().unwrap();
            let row = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
            let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuBufferUpdate::Dynamic);
            assert_eq!(caps.texture_support(desc, 1).into_result(), Ok(row.sampled));
            assert_eq!(row.linear_filter, row.sampled);
            if cfg!(feature = "wgpu") {
                assert_eq!(row.sampled, GpuSupport::Unsupported);
            }
            if cfg!(any(feature = "glow", feature = "webgl")) {
                assert_eq!(row.sampled, GpuSupport::Native, "missing ES format {format:?}");
            }
            if row.sampled == GpuSupport::Unsupported {
                continue;
            }
        }
        cases.push(LoadCase {
            name,
            operation: Read::Color(format, None, expected[0]),
            expected,
        });
    }
    for (format, name) in [
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb10A2Uint, "Rgb10A2Uint"),
        (GpuTextureFormat::R8Sint, "R8Sint"),
        (GpuTextureFormat::R8Uint, "R8Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R16Sint, "R16Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R16Uint, "R16Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R32Sint, "R32Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::R32Uint, "R32Uint"),
        (GpuTextureFormat::Rg8Sint, "Rg8Sint"),
        (GpuTextureFormat::Rg8Uint, "Rg8Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg16Sint, "Rg16Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg16Uint, "Rg16Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg32Sint, "Rg32Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rg32Uint, "Rg32Uint"),
        (GpuTextureFormat::Rgb8Sint, "Rgb8Sint"),
        (GpuTextureFormat::Rgb8Uint, "Rgb8Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb16Sint, "Rgb16Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb16Uint, "Rgb16Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb32Sint, "Rgb32Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgb32Uint, "Rgb32Uint"),
        (GpuTextureFormat::Rgba8Sint, "Rgba8Sint"),
        (GpuTextureFormat::Rgba8Uint, "Rgba8Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba16Sint, "Rgba16Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba16Uint, "Rgba16Uint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba32Sint, "Rgba32Sint"),
        #[cfg(target_endian = "little")]
        (GpuTextureFormat::Rgba32Uint, "Rgba32Uint"),
    ] {
        cases.push(LoadCase {
            name,
            operation: Read::Integer(format),
            expected: [255; 4],
        });
    }
    for (format, name) in [
        (GpuTextureFormat::EacR11Unorm, "EacR11Unorm"),
        (GpuTextureFormat::EacR11Snorm, "EacR11Snorm"),
        (GpuTextureFormat::EacRg11Unorm, "EacRg11Unorm"),
        (GpuTextureFormat::EacRg11Snorm, "EacRg11Snorm"),
        (GpuTextureFormat::Etc2Rgb8Unorm, "Etc2Rgb8Unorm"),
        (GpuTextureFormat::Etc2Rgb8Srgb, "Etc2Rgb8Srgb"),
        (GpuTextureFormat::Etc2Rgb8A1Unorm, "Etc2Rgb8A1Unorm"),
        (GpuTextureFormat::Etc2Rgb8A1Srgb, "Etc2Rgb8A1Srgb"),
        (GpuTextureFormat::Etc2Rgba8Unorm, "Etc2Rgba8Unorm"),
        (GpuTextureFormat::Etc2Rgba8Srgb, "Etc2Rgba8Srgb"),
    ] {
        let caps = _gpu.capabilities().into_result().unwrap();
        let row = caps.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
        let desc = GpuTextureDesc {
            mip_count: 4,
            ..GpuTextureDesc::sampled_2d(Size { width: 12, height: 8 }, format, GpuBufferUpdate::Dynamic)
        };
        assert_eq!(caps.texture_support(desc, 1).into_result(), Ok(row.sampled));
        assert_eq!(row.linear_filter, row.sampled);
        if cfg!(feature = "glow") {
            assert_eq!(row.sampled, GpuSupport::Native);
        }
        if row.sampled == GpuSupport::Native {
            cases.push(LoadCase {
                name,
                operation: Read::Compressed(desc, None),
                expected: [0; 4],
            });
        }
        if format == GpuTextureFormat::Etc2Rgb8Unorm {
            for (name, dimension, depth_or_layers, height) in [
                ("compressed array", GpuTextureDimension::D2Array, 3, 8),
                ("compressed cube", GpuTextureDimension::Cube, 6, 12),
            ] {
                let desc = GpuTextureDesc {
                    dimension,
                    depth_or_layers,
                    height,
                    ..desc
                };
                let sampled = caps.format(format, dimension, 1).into_result().unwrap().sampled;
                assert_eq!(caps.texture_support(desc, 1).into_result(), Ok(sampled));
                if sampled == GpuSupport::Native {
                    cases.push(LoadCase {
                        name,
                        operation: Read::Compressed(desc, None),
                        expected: [0; 4],
                    });
                }
            }
        }
    }
    for (min_filter, mag_filter) in [(GpuFilter::Nearest, GpuFilter::Linear), (GpuFilter::Linear, GpuFilter::Nearest)] {
        let plain = GpuSamplerDesc {
            min_filter,
            mag_filter,
            ..Default::default()
        };
        // At the center of any of the eight pixels along each axis,
        // 16 * uv is an integer. Repeat preserves the desired fractional
        // position while the gradient covers four texels per pixel.
        let repeat = GpuSamplerDesc {
            address_u: GpuAddressMode::Repeat,
            address_v: GpuAddressMode::Repeat,
            ..plain
        };
        for (name, sampler, expression, chosen) in [
            ("implicit minification", repeat, "(sample image (+ (vec2 0.375) (* (. v uv) 16.0)))", min_filter),
            ("implicit magnification", plain, "(sample image (vec2 0.375))", mag_filter),
            (
                "nearest mip",
                GpuSamplerDesc {
                    mipmap_filter: GpuMipmapFilter::Nearest,
                    ..repeat
                },
                "(sample image (+ (vec2 0.375) (* (. v uv) 16.0)))",
                min_filter,
            ),
            (
                "linear mip",
                GpuSamplerDesc {
                    mipmap_filter: GpuMipmapFilter::Linear,
                    ..repeat
                },
                "(sample image (+ (vec2 0.375) (* (. v uv) 16.0)))",
                min_filter,
            ),
            ("minify", plain, "(sample-level image (vec2 0.375) (+ 2.0 (. (. v uv) x)))", min_filter),
            ("magnify", plain, "(sample-level image (vec2 0.375) (- (. (. v uv) x) 3.0))", mag_filter),
            (
                "force minification",
                GpuSamplerDesc { min_lod: 2., ..plain },
                "(sample-level image (vec2 0.375) (- 2.0))",
                min_filter,
            ),
            (
                "force magnification",
                GpuSamplerDesc { max_lod: -1., ..plain },
                "(sample-level image (vec2 0.375) 2.0)",
                mag_filter,
            ),
        ] {
            // (0.375,0.375) gives bilinear weights 1/4 and 3/4
            // on each axis. Only the two off-diagonal texels are white.
            let v = if chosen == GpuFilter::Linear { 96 } else { 0 };
            cases.push(LoadCase {
                name,
                operation: Read::Filter(sampler, expression),
                expected: [v, v, v, 255],
            });
        }
    }
    for (name, filter, lod, expected) in [
        ("disabled mip filter", GpuMipmapFilter::None, "2.0", [255, 0, 0, 255]),
        ("second level", GpuMipmapFilter::Nearest, "1.0", [0, 255, 0, 255]),
        ("final level", GpuMipmapFilter::Nearest, "2.0", [0, 0, 255, 255]),
        ("bounded final level", GpuMipmapFilter::Nearest, "8.0", [0, 0, 255, 255]),
        ("linear mip blend", GpuMipmapFilter::Linear, "1.5", [0, 128, 128, 255]),
    ] {
        cases.push(LoadCase {
            name,
            operation: Read::Mip(filter, lod),
            expected,
        });
    }
    cases.push(LoadCase {
        name: "two views of one image",
        operation: Read::Pair,
        expected: [0, 128, 128, 255],
    });
    for (name, filter, expression, expected) in [
        (
            "signed dynamic level",
            GpuMipmapFilter::Nearest,
            "(load image (ivec2 0) (i32 (+ 1.0 (. (. v uv) x))))",
            [255, 0, 0, 255],
        ),
        (
            "offset level one",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 -1) 1 (ivec2 1))",
            [255, 0, 0, 255],
        ),
        (
            "offset start outside",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 0) (ivec2 -1 0))",
            [0; 4],
        ),
        (
            "offset end outside",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 1 0) 0u (ivec2 1 0))",
            [0; 4],
        ),
        (
            "offset negative level",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 -1) -1 (ivec2 1))",
            [0; 4],
        ),
        (
            "offset signed overflow",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 2147483647) (ivec2 7))",
            [0; 4],
        ),
        (
            "offset signed underflow",
            GpuMipmapFilter::Nearest,
            "(load-offset image (ivec2 -2147483648) (ivec2 -8))",
            [0; 4],
        ),
        (
            "offset unsigned overflow",
            GpuMipmapFilter::Nearest,
            "(load-offset image (uvec2 4294967295u) (ivec2 1))",
            [0; 4],
        ),
        ("unsigned level", GpuMipmapFilter::Nearest, "(load image (uvec2 0u) 0u)", [0, 0, 255, 255]),
        ("unavailable mip", GpuMipmapFilter::None, "(load image (ivec2 0) 1)", [0; 4]),
        ("negative level", GpuMipmapFilter::Nearest, "(load image (ivec2 0) -1)", [0; 4]),
        ("unsigned maximum", GpuMipmapFilter::Nearest, "(load image (ivec2 0) 4294967295u)", [0; 4]),
        ("outside selected level", GpuMipmapFilter::Nearest, "(load image (ivec2 1 0) 1)", [0; 4]),
        (
            "selected sizes",
            GpuMipmapFilter::Nearest,
            "(vec4 (vec2 (dimensions image 0)) (vec2 (dimensions image 1u)))",
            [255; 4],
        ),
        (
            "unavailable size",
            GpuMipmapFilter::None,
            "(vec4 (vec2 (dimensions image 1)) (vec2 (dimensions image -1)))",
            [0; 4],
        ),
        // Across an eight-pixel viewport 4 * uv advances by half of
        // the selected two-texel width, giving one texel per pixel.
        (
            "biased sample",
            GpuMipmapFilter::Nearest,
            "(sample-bias image (* (. v uv) 4.0) 1.0)",
            [255, 0, 0, 255],
        ),
        (
            "negative bias",
            GpuMipmapFilter::Nearest,
            "(sample-bias image (* (. v uv) 8.0) -1.0)",
            [0, 0, 255, 255],
        ),
        (
            "bias clamped before selection",
            GpuMipmapFilter::Nearest,
            "(sample-bias image (. v uv) 12.0)",
            [0, 0, 255, 255],
        ),
        (
            "explicit x gradient",
            GpuMipmapFilter::Nearest,
            "(sample-grad image (vec2 0.5) (vec2 1.0 0.0) (vec2 0.0))",
            [255, 0, 0, 255],
        ),
        (
            "explicit y gradient",
            GpuMipmapFilter::Nearest,
            "(sample-grad image (vec2 0.5) (vec2 0.0) (vec2 -1.0 0.0))",
            [255, 0, 0, 255],
        ),
        ("swizzled sample", GpuMipmapFilter::None, "(sample image (vec2 0.5))", [0, 0, 255, 255]),
        (
            "swizzled explicit",
            GpuMipmapFilter::Nearest,
            "(sample-level image (vec2 0.5) 1.0)",
            [255, 0, 0, 255],
        ),
    ] {
        cases.push(LoadCase {
            name,
            operation: Read::Selected(filter, expression),
            expected,
        });
    }
    for (dimension, name) in [
        (GpuTextureDimension::D3, "volume depth and offset"),
        (GpuTextureDimension::D2Array, "array layers and rounding"),
        (GpuTextureDimension::Cube, "cube face order and orientation"),
    ] {
        cases.push(LoadCase {
            name,
            expected: [255; 4],
            operation: Read::Stack(dimension, None),
        });
    }
    #[cfg(target_endian = "little")]
    {
        use GpuTextureFormat as F;
        use GpuTextureDimension as D;
        let caps = _gpu.capabilities().into_result().unwrap();
        for (format, dimension, depth_or_layers, name) in [
            (F::Depth16Unorm, D::D2, 1, "Depth16Unorm"),
            (F::Depth24Unorm, D::D2, 1, "Depth24Unorm"),
            (F::Depth32Float, D::D2, 1, "Depth32Float"),
            (F::Depth24Stencil8, D::D2, 1, "Depth24Stencil8"),
            (F::Depth32FloatStencil8, D::D2, 1, "Depth32FloatStencil8"),
            (F::Depth16Unorm, D::D2Array, 3, "array shadow"),
            (F::Depth16Unorm, D::Cube, 6, "cube shadow"),
        ] {
            let desc = GpuTextureDesc {
                dimension,
                depth_or_layers,
                mip_count: 2,
                ..GpuTextureDesc::sampled_2d(Size { width: 3, height: 3 }, format, GpuBufferUpdate::Dynamic)
            };
            let row = caps.format(format, dimension, 1).into_result().unwrap();
            assert_eq!(caps.texture_support(desc, 1).into_result(), Ok(row.sampled), "{name}");
            if std::env::var_os("NEOCOGI_REPORT_GPU").is_some() {
                eprintln!("Depth sampling {name}: {:?}", row.sampled);
            }
            assert_eq!(row.comparison, row.sampled);
            assert_eq!(row.linear_filter, GpuSupport::Unsupported);
            if cfg!(feature = "webgl") {
                assert_eq!(
                    row.sampled,
                    if format == F::Depth32FloatStencil8 {
                        GpuSupport::Unsupported
                    } else {
                        GpuSupport::Native
                    },
                    "{name}"
                );
            } else if cfg!(feature = "glow") {
                assert_eq!(row.sampled, GpuSupport::Native, "{name}");
            }
            if row.sampled == GpuSupport::Native {
                cases.push(LoadCase {
                    name,
                    operation: Read::Depth(desc, None),
                    expected: [0; 4],
                });
            }
        }
    }
    {
        use GpuBlendFactor as F;
        let report = _gpu.capabilities().into_result().unwrap();
        let limits = report.limits().into_result().unwrap();
        eprintln!("Line widths in pixels: {}..={}", limits.min_line_width, limits.max_line_width);
        assert!(limits.min_line_width > 0. && limits.min_line_width <= 1. && limits.max_line_width >= 1.);
        assert_eq!(
            report.feature(GpuFeature::LineWidth).into_result().unwrap() == GpuSupport::Native,
            limits.max_line_width > 1.
        );
        assert_eq!(
            report.feature(GpuFeature::RasterizerDiscard).into_result(),
            Ok(if cfg!(feature = "wgpu") { GpuSupport::Emulated } else { GpuSupport::Native })
        );
        let dither = report.feature(GpuFeature::Dither).into_result().unwrap();
        assert_eq!(
            dither,
            if cfg!(any(feature = "glow", feature = "webgl")) {
                GpuSupport::Native
            } else {
                GpuSupport::Unsupported
            }
        );
        let both = GpuRasterizationState {
            cull: GpuCullMode::FrontAndBack,
            ..Default::default()
        };
        let discard = GpuRasterizationState { discard: true, ..Default::default() };
        let back = GpuRasterizationState {
            cull: GpuCullMode::Back,
            ..Default::default()
        };
        let wide = GpuRasterizationState { line_width: 4., ..both };
        let wide_supported = limits.max_line_width >= 4.;
        for (name, state, start, reject, visible) in [
            ("discard triangle", discard, 0, false, false),
            ("cull both", both, 0, false, false),
            ("ccw winding", back, 0, false, true),
            ("cw winding", GpuRasterizationState { front_face: GpuFrontFace::Cw, ..back }, 0, false, false),
            (
                "dither",
                GpuRasterizationState { dither: true, ..Default::default() },
                0,
                dither == GpuSupport::Unsupported,
                true,
            ),
            ("cull both keeps lines", both, 3, false, true),
            ("discard line", discard, 3, false, false),
            ("unit width misses pixel", both, 5, false, false),
            ("wide line covers pixel", wide, 5, !wide_supported, true),
        ] {
            cases.push(LoadCase {
                name,
                operation: Read::Raster { state, start, reject },
                expected: if visible && !reject { [0, 255, 0, 255] } else { [255; 4] },
            });
        }
        assert_eq!(report.feature(GpuFeature::BlendConstant).into_result(), Ok(GpuSupport::Native));
        let mixed = report.feature(GpuFeature::MixedConstantRgbFactors).into_result().unwrap();
        assert_eq!(
            mixed,
            if cfg!(any(feature = "glow", feature = "vulkan")) {
                GpuSupport::Native
            } else {
                GpuSupport::Unsupported
            }
        );
        // Opaque white is the destination. The final color is white with
        // half alpha before blending. A masked-out channel stays white.
        let mut push = |name, src, dst, alpha, constant, mask, expected| {
            let rgb = GpuBlendEquation::Add { src, dst };
            let a = GpuBlendEquation::Add { src: alpha, dst: F::Zero };
            let state = GpuBlendState {
                constant,
                color_write: mask,
                ..GpuBlendState::equations(rgb, a)
            };
            cases.push(LoadCase {
                name,
                expected,
                operation: Read::Blend { state, reject: false },
            });
        };
        let rgba = [0.125, 0.5, 0.75, 0.25];
        push("constant RGB", F::ConstantColor, F::Zero, F::ConstantAlpha, rgba, 15, [32, 128, 191, 32]);
        push(
            "inverse RGB",
            F::Zero,
            F::OneMinusConstantColor,
            F::OneMinusConstantAlpha,
            rgba,
            15,
            [223, 128, 64, 96],
        );
        push("replicated alpha", F::ConstantAlpha, F::Zero, F::ConstantColor, rgba, 15, [64, 64, 64, 32]);
        push(
            "inverse alpha",
            F::Zero,
            F::OneMinusConstantAlpha,
            F::OneMinusConstantColor,
            rgba,
            15,
            [191, 191, 191, 96],
        );
        push("clamp and mask", F::ConstantColor, F::Zero, F::One, [-1., 0., 2., 0.], 13, [0, 255, 255, 128]);
        push("source saturation", F::SrcAlphaSaturate, F::Zero, F::SrcAlphaSaturate, rgba, 15, [0, 0, 0, 128]);
        push("destination saturation", F::Zero, F::SrcAlphaSaturate, F::One, rgba, 15, [0, 0, 0, 128]);
        for (name, src, dst, expected) in [
            ("independent RGB and alpha factors", F::ConstantColor, F::ConstantAlpha, [96, 191, 255, 128]),
            (
                "alpha and inverse RGB factors",
                F::ConstantAlpha,
                F::OneMinusConstantColor,
                [255, 191, 128, 128],
            ),
        ] {
            let state = GpuBlendState {
                constant: rgba,
                ..GpuBlendState::equations(GpuBlendEquation::Add { src, dst }, GpuBlendEquation::Add { src: F::One, dst: F::Zero })
            };
            let reject = mixed == GpuSupport::Unsupported;
            cases.push(LoadCase {
                name,
                expected: if reject { [255; 4] } else { expected },
                operation: Read::Blend { state, reject },
            });
        }
    }
    cases
}

/// Draw white then overwrite with a blended triangle or solid green
/// primitive. The vertical lines lie at x=4.5 and x=3 in an 8x8 target.
/// Only a wide second line covers the sampled pixel center at x=4.5.
fn fixed_state_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    state: GpuPipelineInfo,
    start: Option<u32>,
    reject: bool,
) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(
        br#"(module
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
            (let p ((array vec2 7) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)
                (vec2 0.125 -1.0) (vec2 0.125 1.0) (vec2 -0.25 -1.0) (vec2 -0.25 1.0)))
            (return (vec4 (index p i) 0.0 1.0)))
        (fragment green () (returns vec4 (location 0)) (return (vec4 0.0 1.0 0.0 1.0)))
        (fragment initial () (returns vec4 (location 0)) (return (vec4 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (vec4 1.0 1.0 1.0 0.5))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    let identity = GpuBlendEquation::Add {
        src: GpuBlendFactor::ConstantColor,
        dst: GpuBlendFactor::Zero,
    };
    let seed = GpuBlendState {
        constant: [1.; 4],
        ..GpuBlendState::equations(identity, identity)
    };
    let last = if start.is_some() { b"green".as_slice() } else { b"fs" };
    let seed = GpuPipelineInfo { blend: seed, ..Default::default() };
    for (entry, state, first) in [(b"initial".as_slice(), seed, 0), (last, state, start.unwrap_or(0))] {
        let fs = gpu
            .create_shader(
                resources.as_com_ref(),
                GpuShaderStage::Fragment,
                source.as_com_ref(),
                NcCopyFromBufferOffset::new(0, entry),
            )
            .unwrap();
        let desc = PipelineDesc { state, ..Default::default() }.source().unwrap();
        let pipeline = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result();
        if reject && entry == last {
            assert_eq!(pipeline.err(), Some(RENDER_E_UNSUPPORTED));
            continue;
        }
        let pipeline = pipeline.unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.draw(view.as_com_mut(), if first == 0 { 3 } else { 2 }, 1, first).into_result().unwrap();
    }
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Start at one half, then change the last layer of a short mip.
/// Compare the selected level with two references on opposite sides.
/// For projected reads the first test only passes after dividing by q.
fn depth_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    desc: GpuTextureDesc,
    retained: &mut Option<ComBox<IGpuTextureAbi>>,
    expected: &mut [u8; 4],
    draw: usize,
) -> Result<ComBox<IRenderViewBlockAbi>, neocogi_com_sdk::NcStatus> {
    use GpuTextureDimension as D;
    let info = desc.format.info().unwrap();
    let pixel = |depth| {
        let mut bytes = vec![0; usize::from(info.bytes)];
        let pair = [(depth, 0xa5)];
        let scalar = [depth];
        let value = if info.class == GpuTextureClass::DepthStencil {
            PixelSlice::DepthStencil(&pair)
        } else {
            PixelSlice::F32(&scalar)
        };
        encode_pixels(value, desc.format, &mut bytes).unwrap();
        bytes
    };
    let texture = retained.get_or_insert_with(|| {
        let mut bytes = vec![0; desc.texture_bytes(u64::MAX).unwrap() as usize];
        let start = bytes.len() - usize::from(info.bytes);
        bytes[start..].copy_from_slice(&pixel(0.5));
        let initial = Bytes::source(bytes);
        gpu.create_texture(resources.as_com_ref(), desc, Some(initial.as_com_ref()).into())
            .into_result()
            .unwrap()
    });
    let mut sampling = GpuSamplerDesc {
        mipmap_filter: GpuMipmapFilter::Nearest,
        ..Default::default()
    };
    let mut view = desc.view();
    if draw != 0 {
        let mut bytes = vec![0xff; 4];
        bytes.extend_from_slice(&pixel(if draw == 1 { 0.25 } else { 0.5 }));
        let source = Bytes::source(bytes);
        let pitch = u64::from(info.bytes) + 4;
        gpu.upload_texture(
            texture.as_com_mut(),
            GpuTextureRegion {
                mip: 1,
                x: 0,
                y: 0,
                z: desc.depth_or_layers - 1,
                width: 1,
                height: 1,
                depth: 1,
            },
            GpuImageLayout {
                offset: 4,
                row_bytes: pitch,
                slice_bytes: pitch,
            },
            source.as_com_ref(),
        )
        .into_result()?;
    }
    let expression = if draw == 2 {
        view = GpuTextureView::level(1);
        sampling.compare = Some(GpuCompare::Less).into();
        *expected = [255, 0, 0, 255];
        match desc.dimension {
            D::D2 => "(vec4 (sample-compare-proj-level image (vec3 1.0 1.0 2.0) 0.6 0.0) (sample-compare image (vec2 0.5) 0.7) 0.0 1.0)",
            D::D2Array => "(vec4 (sample-compare image (vec3 0.5 0.5 2.0) 0.3) (sample-compare image (vec3 0.5 0.5 2.0) 0.7) 0.0 1.0)",
            D::Cube => "(vec4 (sample-compare image (vec3 0.0 0.0 -1.0) 0.3) (sample-compare image (vec3 0.0 0.0 -1.0) 0.7) 0.0 1.0)",
            _ => unreachable!(),
        }
    } else {
        *expected = [if draw == 0 { 128 } else { 64 }, 0, 0, 255];
        match desc.dimension {
            D::D2 => "(vec4 (load image (ivec2 0) 1) (load image (ivec2 1) 1) 0.0 1.0)",
            D::D2Array => "(vec4 (load image (ivec3 0 0 2) 1) (load image (ivec3 0 0 3) 1) 0.0 1.0)",
            D::Cube => "(vec4 (sample-level image (vec3 0.0 0.0 -1.0) 1.0) 0.0 0.0 1.0)",
            _ => unreachable!(),
        }
    };
    Ok(record_fragment(gpu, resources, root, texture.as_com_ref(), &[view], sampling, expression))
}

/// The first mip of 12 by 8 is 6 by 4. Replace only its rightmost
/// (partial) block, including a one-byte source prefix. Reuse the same
/// texture for all three uploads to exercise creation and refresh.
fn compressed_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    desc: GpuTextureDesc,
    retained: &mut Option<ComBox<IGpuTextureAbi>>,
    expected: &mut [u8; 4],
    draw: usize,
) -> Result<ComBox<IRenderViewBlockAbi>, neocogi_com_sdk::NcStatus> {
    use GpuTextureFormat as F;
    let format = desc.format;
    let info = format.info().unwrap();
    let texture = retained.get_or_insert_with(|| {
        gpu.create_texture(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
            .into_result()
            .unwrap()
    });
    let mut block = vec![0; usize::from(info.bytes)];
    let high = draw != 1;
    let signed = matches!(format, F::EacR11Snorm | F::EacRg11Snorm);
    let color = if info.components < 3 {
        // EAC selector zero and a negative base saturate at -1.
        // Selector seven and an unsigned maximum saturate at +1.
        // A zero block decodes within one output step of zero.
        for (i, lane) in block.as_chunks_mut::<8>().0.iter_mut().enumerate() {
            if high == (i == 0) {
                if signed {
                    lane[0] = 0x81;
                } else {
                    lane.fill(255);
                }
                lane[1] = 0xf0;
            }
        }
        [if high { 255 } else { 0 }, if !high && info.components == 2 { 255 } else { 0 }, 0, 255]
    } else {
        // Differential mode with zero deltas. A selector of zero adds
        // two to each channel, saturating the one five-bit maximum.
        // The opaque bit also makes this valid punch-through data.
        let (alpha, rgb) = block.split_at_mut(usize::from(info.bytes) - 8);
        if !alpha.is_empty() {
            alpha[0] = 255;
        }
        rgb[usize::from(!high)] = 0xf8;
        rgb[3] = 2;
        let black = if info.srgb { 0 } else { 2 };
        [if high { 255 } else { black }, if high { black } else { 255 }, black, 255]
    };
    let mut bytes = vec![0xcc];
    bytes.extend_from_slice(&block);
    let source = Bytes::source(bytes);
    let width = u64::from(info.bytes);
    gpu.upload_texture(
        texture.as_com_mut(),
        GpuTextureRegion {
            mip: 1,
            x: 4,
            y: 0,
            z: desc.depth_or_layers - 1,
            width: 2,
            height: 4,
            depth: 1,
        },
        GpuImageLayout {
            offset: 1,
            row_bytes: width,
            slice_bytes: width,
        },
        source.as_com_ref(),
    )
    .into_result()?;
    *expected = color;
    let mut views = vec![desc.view()];
    // The third draw binds two different partial-block mip intervals
    // at once. Both must see relative level zero with the correct size.
    let mut read = if desc.dimension != GpuTextureDimension::D2 {
        let lod = if draw == 2 {
            views = vec![GpuTextureView::level(1)];
            0
        } else {
            1
        };
        if desc.dimension == GpuTextureDimension::Cube {
            // Rightmost column, second row on the negative Z face.
            format!("(sample-level image (vec3 -0.8 0.5 -1.0) {lod}.0)")
        } else {
            format!("(load image (ivec3 5 2 2) {lod})")
        }
    } else if draw == 2 {
        views = vec![GpuTextureView::level(1), GpuTextureView::level(2)];
        "(select (vec4 0.0) (load image (ivec2 5 2))
          (&& (all (== (dimensions image) (uvec2 6u 4u))) (all (== (dimensions other) (uvec2 3u 2u)))))"
            .to_owned()
    } else {
        "(load image (ivec2 5 2) 1)".to_owned()
    };
    if signed {
        read = format!("(vec4 (. (- {read}) xy) 0.0 1.0)");
    }
    Ok(record_fragment(
        gpu,
        resources,
        root,
        texture.as_com_ref(),
        &views,
        GpuSamplerDesc {
            mipmap_filter: GpuMipmapFilter::Nearest,
            ..Default::default()
        },
        &read,
    ))
}

/// Compare in the integer domain, including values that would be
/// rounded through binary32. Inspect missing lanes and the native
/// alpha of expanded RGB through a reversed view.
fn integer_block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, root: Rect, format: GpuTextureFormat) -> ComBox<IRenderViewBlockAbi> {
    let info = format.info().unwrap();
    let desc = GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, format, GpuBufferUpdate::Static);
    let support = gpu
        .capabilities()
        .into_result()
        .unwrap()
        .format(format, desc.dimension, 1)
        .into_result()
        .unwrap();
    assert_eq!(support.linear_filter, GpuSupport::Unsupported);
    assert_eq!(support.sampled, if info.components == 3 { GpuSupport::Emulated } else { GpuSupport::Native });
    let n = usize::from(info.components);
    let mut data = vec![0; info.bytes as usize];
    let signed = info.class == GpuTextureClass::Sint;
    let mut components = [if info.bytes / info.components == 4 { 16777217 } else { 79 }, 17, 49, 3];
    let (ty, suffix) = if signed {
        components[0] = -components[0];
        encode_pixels(PixelSlice::I32(&components[..n]), format, &mut data).unwrap();
        ("ivec4", "")
    } else {
        encode_pixels(PixelSlice::U32(&components.map(|x| x as u32)[..n]), format, &mut data).unwrap();
        ("uvec4", "u")
    };
    components[n..].copy_from_slice(&[0, 0, 0, 1][n..]);
    let [r, g, b, a] = components;
    let expected = format!("({ty} {a}{suffix} {b}{suffix} {g}{suffix} {r}{suffix})");
    let texture = gpu
        .create_texture(resources.as_com_ref(), desc, Some(Bytes::source(data).as_com_ref()).into())
        .into_result()
        .unwrap();
    let mut test = format!("(== (load-offset image (ivec2 -1 0) (ivec2 1 0)) {expected})");
    let sampling = gpu
        .capabilities()
        .into_result()
        .unwrap()
        .feature(GpuFeature::IntegerTextureSampling)
        .into_result()
        .unwrap();
    assert_eq!(
        sampling,
        if cfg!(feature = "wgpu") {
            GpuSupport::Unsupported
        } else {
            GpuSupport::Native
        }
    );
    if sampling == GpuSupport::Native {
        test = format!("(select (bvec4 false) {test} (== (sample-level image (vec2 0.5) 0.0) {expected}))");
    }
    use GpuSwizzle as C;
    let view = GpuTextureView {
        swizzle: [C::A, C::B, C::G, C::R],
        ..desc.view()
    };
    record_fragment(
        gpu,
        resources,
        root,
        texture.as_com_ref(),
        &[view],
        Default::default(),
        &format!("(select (vec4 0.0) (vec4 1.0) {test})"),
    )
}

/// A fetch alone retains the pair. Filter probes always use a real sampler.
/// A busy color upload can be retried with the same draw number after
/// retirement. Failed attempts must leave the expected pixel unchanged.
pub fn load_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    case: &mut LoadCase,
    _draw: usize,
) -> Result<ComBox<IRenderViewBlockAbi>, neocogi_com_sdk::NcStatus> {
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    Ok(match case.operation {
        Read::Blend { state, reject } => fixed_state_block(gpu, resources, root, GpuPipelineInfo { blend: state, ..Default::default() }, None, reject),
        Read::Raster { state, start, reject } => {
            let mut info = GpuPipelineInfo {
                rasterization: state,
                ..Default::default()
            };
            if start != 0 {
                info.primitive.topology = GpuPrimitiveTopology::Lines;
            }
            fixed_state_block(gpu, resources, root, info, Some(start), reject)
        }
        Read::Depth(desc, ref mut retained) => return depth_block(gpu, resources, root, desc, retained, &mut case.expected, _draw),
        Read::Stack(dimension, ref mut retained) => return stack_block(gpu, resources, root, dimension, retained, _draw),
        Read::Compressed(desc, ref mut retained) => return compressed_block(gpu, resources, root, desc, retained, &mut case.expected, _draw),
        Read::Integer(format) => integer_block(gpu, resources, root, format),
        Read::Color(format, ref mut retained, red_half) => {
            let info = format.info().unwrap();
            let desc = GpuTextureDesc {
                mip_count: 2,
                ..GpuTextureDesc::sampled_2d(Size { width: 3, height: 3 }, format, GpuBufferUpdate::Dynamic)
            };
            let capabilities = gpu.capabilities().into_result().unwrap();
            let expected = if matches!(
                format,
                GpuTextureFormat::Rgb8Unorm
                    | GpuTextureFormat::Rgb8Srgb
                    | GpuTextureFormat::Rgb8Snorm
                    | GpuTextureFormat::Rgb16Float
                    | GpuTextureFormat::Rgb32Float
            ) {
                GpuSupport::Emulated
            } else {
                GpuSupport::Native
            };
            assert_eq!(capabilities.texture_support(desc, 1).into_result(), Ok(expected), "{format:?}");
            let support = capabilities.format(format, GpuTextureDimension::D2, 1).into_result().unwrap();
            assert_eq!(support.sampled, expected);
            assert_eq!(support.linear_filter, if info.filterable { expected } else { GpuSupport::Unsupported });
            let texture = retained.get_or_insert_with(|| {
                gpu.create_texture(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
                    .into_result()
                    .unwrap()
            });
            let mut pixel = vec![0; info.bytes as usize];
            let signed = matches!(
                format,
                GpuTextureFormat::R8Snorm | GpuTextureFormat::Rg8Snorm | GpuTextureFormat::Rgb8Snorm | GpuTextureFormat::Rgba8Snorm
            );
            let red = if _draw == 1 { 1.0 } else { 0.5 };
            let values = [if signed { -red } else { red }, 0.25, 0.75, 1.0];
            encode_pixels(PixelSlice::F32(&values[..info.components as usize]), format, &mut pixel).unwrap();
            let source = Bytes::source(pixel);
            gpu.upload_texture(
                texture.as_com_mut(),
                GpuTextureRegion {
                    mip: 1,
                    x: 0,
                    y: 0,
                    z: 0,
                    width: 1,
                    height: 1,
                    depth: 1,
                },
                GpuImageLayout::tightly_packed(u64::from(info.bytes), 1).unwrap(),
                source.as_com_ref(),
            )
            .into_result()?;
            case.expected[0] = if _draw == 1 { 255 } else { red_half };
            record_fragment(
                gpu,
                resources,
                root,
                texture.as_com_ref(),
                &[desc.view()],
                GpuSamplerDesc {
                    mipmap_filter: GpuMipmapFilter::Nearest,
                    ..Default::default()
                },
                "(abs (sample-level image (vec2 0.5) 1.0))",
            )
        }
        Read::Fetch(coordinate) => block_fragment(
            gpu,
            resources,
            root,
            Size { width: 1, height: 1 },
            Some(&[191, 63, 127, 255]),
            &format!("(load image {coordinate})"),
        ),
        Read::Mip(..) | Read::Pair | Read::Selected(..) => {
            let desc = GpuTextureDesc {
                mip_count: 3,
                ..GpuTextureDesc::sampled_2d(Size { width: 5, height: 3 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic)
            };
            // The 5x3 base is red, the last 1x1 texel is blue. Upload
            // the intermediate 2x1 level through the public patch path.
            let mut pixels = [255, 0, 0, 255].repeat(15);
            pixels.extend([0; 8]);
            pixels.extend([0, 0, 255, 255]);
            let data = Bytes::source(pixels);
            let mut texture = gpu
                .create_texture(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::Some(data.as_com_ref()))
                .into_result()
                .unwrap();
            let patch = Bytes::source(vec![5, 6, 7, 8, 0, 255, 0, 255, 0, 255, 0, 255]);
            let region = GpuTextureRegion {
                mip: 1,
                x: 0,
                y: 0,
                z: 0,
                width: 2,
                height: 1,
                depth: 1,
            };
            gpu.upload_texture(
                texture.as_com_mut(),
                region,
                GpuImageLayout {
                    offset: 4,
                    row_bytes: 16,
                    slice_bytes: 16,
                },
                patch.as_com_ref(),
            )
            .into_result()
            .unwrap();
            if let Read::Selected(mipmap_filter, expression) = case.operation {
                let view = GpuTextureView {
                    base_mip: 1,
                    mip_count: 2,
                    swizzle: [GpuSwizzle::B, GpuSwizzle::Zero, GpuSwizzle::G, GpuSwizzle::One],
                };
                record_fragment(
                    gpu,
                    resources,
                    root,
                    texture.as_com_ref(),
                    &[view],
                    GpuSamplerDesc { mipmap_filter, ..Default::default() },
                    expression,
                )
            } else if let Read::Mip(mipmap_filter, lod) = case.operation {
                record_fragment(
                    gpu,
                    resources,
                    root,
                    texture.as_com_ref(),
                    &[desc.view()],
                    GpuSamplerDesc { mipmap_filter, ..Default::default() },
                    &format!("(sample-level image (vec2 0.5) {lod})"),
                )
            } else {
                // Level eight clamps to the last selected level (green).
                // A relative fetch at level zero of the other view is blue.
                record_fragment(
                    gpu,
                    resources,
                    root,
                    texture.as_com_ref(),
                    &[GpuTextureView { mip_count: 2, ..Default::default() }, GpuTextureView::level(2)],
                    GpuSamplerDesc {
                        mipmap_filter: GpuMipmapFilter::Nearest,
                        ..Default::default()
                    },
                    "(mix (sample-level image (vec2 0.5) 8.0) (load other (ivec2 0)) 0.5)",
                )
            }
        }
        Read::Filter(sampler, expression) => {
            let checker = Bytes::source(vec![0, 0, 0, 255, 255, 255, 255, 255, 255, 255, 255, 255, 0, 0, 0, 255]);
            let texture = gpu
                .create_texture(
                    resources.as_com_ref(),
                    GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                    neocogi_com_sdk::ComOption::Some(checker.as_com_ref()),
                )
                .into_result()
                .unwrap();
            record_fragment(gpu, resources, root, texture.as_com_ref(), &[Default::default()], sampler, expression)
        }
    })
}

/// Each test supplies a complete 8×8 draw block and an independent pixel check.
/// All graphics backends run the same commands, including WebGL 2.
pub type StorageCase = (ComBox<IRenderViewBlockAbi>, fn(&[u8]));

/// Observe initialized vertex/index storage and same-frame uniform revisions
/// through the actual renderer after their public resource owners are gone.
pub fn storage_cases(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>) -> [StorageCase; 2] {
    [
        (zero_storage_block(gpu, resources), assert_zero_storage_pixels),
        (uniform_update_block(gpu, resources), assert_uniform_update_pixels),
    ]
}

/// Draw eight adjacent columns in a single recording. Each policy is bound
/// just once. A draw must keep the bytes visible at that draw, even if the
/// same buffer changes before the driver sees any commands.
pub(crate) fn uniform_update_block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>) -> ComBox<IRenderViewBlockAbi> {
    use neocogi_com_sdk::{ComOption, NC_E_OUT_OF_RANGE};
    use super::write_buffer;
    let source = Bytes::source(
        br#"(module
        (struct Tint (color vec4))
        (uniform tint Tint fragment 0)
        (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
          (let p ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
          (return (vec4 (index p i) 0.0 1.0)))
        (fragment fs () (returns vec4 (location 0)) (return (. tint color))))"#
            .to_vec(),
    );
    let stage = GpuShaderStage::Fragment;
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage,
            slot: 0,
            kind: GpuBindingKind::Uniform(16),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let initial = Bytes::source([1.0f32, 0., 1., 1.].into_iter().flat_map(f32::to_ne_bytes).collect());
    let mut buffer = |update| {
        gpu.create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::UNIFORM,
                update,
            },
            ComOption::Some(initial.as_com_ref()),
        )
        .into_result()
        .unwrap()
    };
    let mut dynamic = buffer(GpuBufferUpdate::Dynamic);
    let mut streamed = buffer(GpuBufferUpdate::Streamed);
    let mut fixed = buffer(GpuBufferUpdate::Static);
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let column = |gpu: &mut IRenderDeviceWrapper, view: &mut ComBox<IRenderViewAbi>, x| {
        gpu.push_view(view.as_com_mut(), Rect { x, width: 1, ..root }).into_result().unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        gpu.pop(view.as_com_mut()).into_result().unwrap();
    };
    let one = 1.0f32.to_ne_bytes();
    let zero = 0.0f32.to_ne_bytes();

    // Six overlapping edits before the first snapshot must consume just one
    // capture slot. Later draws retain the untouched components and alpha.
    gpu.bind_uniform_buffer(view.as_com_mut(), stage, 0, dynamic.as_com_ref(), 0, 16)
        .into_result()
        .unwrap();
    for value in [zero, one, zero, one, one, zero] {
        write_buffer(gpu, dynamic.as_com_mut(), 8, &value).unwrap();
    }
    column(gpu, &mut view, 0);
    write_buffer(gpu, dynamic.as_com_mut(), 4, &one).unwrap();
    column(gpu, &mut view, 1);
    write_buffer(gpu, dynamic.as_com_mut(), 0, &zero).unwrap();
    write_buffer(gpu, dynamic.as_com_mut(), 8, &one).unwrap();
    assert_eq!(write_buffer(gpu, dynamic.as_com_mut(), 13, &one), Err(NC_E_OUT_OF_RANGE));
    column(gpu, &mut view, 2);
    // The CPU shadow remains writable when all three snapshots are pinned.
    write_buffer(gpu, dynamic.as_com_mut(), 0, &[0; 16]).unwrap();

    // A partial replacement clears both sides of its range, including alpha.
    gpu.bind_uniform_buffer(view.as_com_mut(), stage, 0, streamed.as_com_ref(), 0, 16)
        .into_result()
        .unwrap();
    column(gpu, &mut view, 3);
    write_buffer(gpu, streamed.as_com_mut(), 4, &one).unwrap();
    assert_eq!(write_buffer(gpu, streamed.as_com_mut(), 16, &one), Err(NC_E_OUT_OF_RANGE));
    column(gpu, &mut view, 4);
    write_buffer(gpu, streamed.as_com_mut(), 8, &[one, one].concat()).unwrap();
    column(gpu, &mut view, 5);
    assert_eq!(write_buffer(gpu, streamed.as_com_mut(), 0, &one), Err(RENDER_E_BUSY));
    column(gpu, &mut view, 6);

    gpu.bind_uniform_buffer(view.as_com_mut(), stage, 0, fixed.as_com_ref(), 0, 16)
        .into_result()
        .unwrap();
    assert_eq!(write_buffer(gpu, fixed.as_com_mut(), 0, &zero), Err(RENDER_E_PERMISSION));
    column(gpu, &mut view, 7);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Every row has the same colors regardless of the driver's framebuffer origin.
fn assert_uniform_update_pixels(pixels: &[u8]) {
    let expected = [
        [255, 0, 0, 255],
        [255, 255, 0, 255],
        [0, 255, 255, 255],
        [255, 0, 255, 255],
        [0, 255, 0, 0],
        [0, 0, 255, 255],
        [0, 0, 255, 255],
        [255, 0, 255, 255],
    ];
    assert_eq!(pixels.len(), 8 * 8 * 4);
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        assert_eq!(*pixel, expected[i % 8], "uniform snapshot at ({}, {})", i % 8, i / 8);
    }
}

/// One block exercises direct vertices, streamed U16 and all three index widths on the same instance-only pipeline.
/// The left half preserves initially zero vertices and degenerate indices.
/// The right half draws updated red vertices and a second blue instance.
pub fn zero_storage_block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>) -> ComBox<IRenderViewBlockAbi> {
    let source = Bytes::source(
        br#"(module
  (struct V (p vec4 (builtin position)) (color vec4 (location 0)))
  (vertex vs ((i u32 (builtin vertex_index)) (color vec4 (location 0))) (returns V)
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (V (vec4 (index p (% i 3u)) 0.5 1.0) color)))
  (fragment fs ((color vec4 (location 0))) (returns vec4 (location 0)) (return color)))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let desc = PipelineDesc {
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 0,
            stride: 16,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float32, 4, GpuVertexConversion::Float)],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut vertices = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 16 * 65536,
                // A uniform-capable allocation must also work as a vertex stream.
                usage: GpuBufferUsage::VERTEX | GpuBufferUsage::UNIFORM,
                update: GpuBufferUpdate::Streamed,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    use neocogi_com_sdk::ComOption::{None as Empty, Some as Stream};
    let ranges = [GpuDrawRange { first: 0, count: 3 }];
    let mut streams = [GpuVertexStreamInfo::EMPTY; 16];
    streams[0] = GpuVertexStreamInfo {
        offset: 0,
        stride: 16,
        element_count: 65536,
    };
    let direct = gpu
        .create_geometry(
            resources.as_com_ref(),
            Default::default(),
            Stream(vertices.as_com_ref()),
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            streams,
            NcCopyFromBufferOffset::new(0, &ranges),
        )
        .into_result()
        .unwrap();
    // Keep the odd U16 count for native alignment. Only the middle triangle
    // becomes visible. Ignoring first or using a four-byte stride reads zeros.
    let middle = [GpuDrawRange { first: 3, count: 3 }];
    let mut indexed = gpu
        .create_indexed_geometry_u16(
            resources.as_com_ref(),
            Default::default(),
            Stream(vertices.as_com_ref()),
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            streams,
            NcCopyFromBufferOffset::new(0, &middle),
            GpuBufferUpdate::Streamed,
            NcCopyFromBufferOffset::new(0, &[0; 9]),
        )
        .into_result()
        .unwrap();
    // Sparse instance slot and nonzero bases exercise both offset units.
    // Fetch the second complete triangle from the index slice. Starting at
    // zero would instead produce a degenerate primitive.
    let instance_slot = gpu.capabilities().into_result().unwrap().limits().into_result().unwrap().streams - 1;
    let instance_desc = PipelineDesc {
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: instance_slot,
            stride: 16,
            step: GpuStepMode::Instance { divisor: 1 },
        }],
        attributes: vec![GpuVertexAttribute::stream(
            0,
            instance_slot,
            0,
            GpuVertexFormat::Float32,
            4,
            GpuVertexConversion::Float,
        )],
        ..Default::default()
    }
    .source()
    .unwrap();
    let instanced = gpu
        .create_pipeline(resources.as_com_ref(), instance_desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let colors = Bytes::source(
        [0.0f32, 0., 0., 0., 1., 0., 0., 1., 0., 0., 1., 1.]
            .into_iter()
            .flat_map(f32::to_le_bytes)
            .collect(),
    );
    let instances = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 48,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            neocogi_com_sdk::ComOption::Some(colors.as_com_ref()),
        )
        .into_result()
        .unwrap();
    // Both 255 and 65535 select position zero via i % 3. Treating either
    // as a restart marker loses a row band. All draws must be solid blue.
    // Include a degenerate prefix as its own range. This keeps a nonzero
    // physical first even on drivers that reassemble every triangle list.
    let bands = [GpuDrawRange { first: 0, count: 3 }, middle[0]];
    macro_rules! instance_mesh {
        ($method:ident, $first:expr) => {
            gpu.$method(
                resources.as_com_ref(),
                Default::default(),
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                [GpuVertexStreamInfo::EMPTY; 16],
                NcCopyFromBufferOffset::new(0, &bands),
                GpuBufferUpdate::Static,
                NcCopyFromBufferOffset::new(0, &[0, 0, 0, $first, 1, 2]),
            )
            .into_result()
            .unwrap()
        };
    }
    let wide = instance_mesh!(create_indexed_geometry_u32, 0);
    let narrow = instance_mesh!(create_indexed_geometry_u16, u16::MAX);
    let byte = instance_mesh!(create_indexed_geometry_u8, u8::MAX);
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), direct.as_com_ref(), 0, 1).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 2, y: 0, width: 2, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), indexed.as_com_ref(), 0, 1).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    // Record zero remains transparent. The triangle requires a real
    // attribute fetch at 65535, not merely a numerically correct vertex ID.
    let mut red = vec![0u8; 16 * 65536];
    for i in [65535, 1, 2] {
        red[i * 16..i * 16 + 4].copy_from_slice(&1f32.to_le_bytes());
        red[i * 16 + 12..i * 16 + 16].copy_from_slice(&1f32.to_le_bytes());
    }
    crate::gpu::testing::write_buffer(gpu, vertices.as_com_mut(), 0, &red).unwrap();
    gpu.update_indices_u16(indexed.as_com_mut(), NcCopyFromBufferOffset::new(3, &[65535, 1, 2]))
        .into_result()
        .unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 4, y: 0, width: 2, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), indexed.as_com_ref(), 0, 1).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), instanced.as_com_ref()).into_result().unwrap();
    gpu.bind_instance_buffer(
        view.as_com_mut(),
        instance_slot,
        instances.as_com_ref(),
        GpuVertexStreamInfo { offset: 16, stride: 16, element_count: 2 },
    )
    .into_result()
    .unwrap();
    for (y, height, mesh) in [(0, 2, &narrow), (2, 3, &wide), (5, 3, &byte)] {
        gpu.push_view(view.as_com_mut(), Rect { x: 6, y, width: 2, height }).into_result().unwrap();
        gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 1, 2).into_result().unwrap();
        gpu.pop(view.as_com_mut()).into_result().unwrap();
    }
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Exact native RGBA rows prove zero initialization and A/B capture, including the degenerate zero index draw.
pub fn assert_zero_storage_pixels(pixels: &[u8]) {
    assert_eq!(pixels.len(), 8 * 8 * 4);
    for row in pixels.as_chunks::<32>().0 {
        for (x, pixel) in row.as_chunks::<4>().0.iter().enumerate() {
            assert_eq!(
                *pixel,
                if x < 2 {
                    [0; 4]
                } else if x < 4 {
                    [0, 255, 0, 255]
                } else if x < 6 {
                    [255, 0, 0, 255]
                } else {
                    [0, 0, 255, 255]
                },
                "column {x}"
            );
        }
    }
}

/// Draw one clipped row per topology with a shared vertex module. The final
/// strip only becomes a full triangle after the restart splits a short tail.
/// Red carries flat ID 63. Green sums all seventeen scalar varyings. Blue
/// verifies the endpoints were reconstructed in logical location order.
/// A standalone vertex stage also declares seventeen unused vec3 values.
/// The raster link must drop them before asking the GPU for a pipeline.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
pub(crate) fn primitive_block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, first_provoking: bool) -> ComBox<IRenderViewBlockAbi> {
    use GpuPrimitiveTopology as T;
    let source = Bytes::source(
        br#"(module
    (struct Out (p vec4 (builtin position)) (id u32 (location 63))
        (basis (array mat3 2) (location 24))
        (v0 f32 (location 0)) (v1 f32 (location 1)) (v2 f32 (location 2)) (v3 f32 (location 3)) (v4 f32 (location 4))
        (v5 f32 (location 5)) (v6 f32 (location 6)) (v7 f32 (location 7)) (v8 f32 (location 8)) (v9 f32 (location 9))
        (v10 f32 (location 10)) (v11 f32 (location 11)) (v12 f32 (location 12)) (v13 f32 (location 13))
        (v14 f32 (location 14)) (v15 f32 (location 15)) (v16 f32 (location 16)) (unused (array vec3 17) (location 40)))
    (fn pos ((i u32)) (returns vec4)
      (let p ((array vec2 14)
        (vec2 -0.875 0.875)
        (vec2 -1.0 0.625) (vec2 1.0 0.625)
        (vec2 -1.0 0.375) (vec2 1.0 0.375)
        (vec2 -1.0 0.125) (vec2 1.0 0.125)
        (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)
        (vec2 -1.0 1.0) (vec2 1.0 1.0) (vec2 -1.0 -1.0) (vec2 1.0 -1.0)))
      (return (vec4 (index p i) 0.5 1.0)))
    (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position)) (return (pos i)))
    (vertex vsflat ((i u32 (builtin vertex_index))) (returns Out)
      (let m (mat3 (vec3 0.125) (vec3 0.25) (vec3 0.5)))
      (let n (mat3 (vec3 0.125) (vec3 0.25) (vec3 1.0)))
      (return (Out (pos i) i ((array mat3 2) m n) 0.0 1.0 2.0 3.0 4.0 5.0 6.0 7.0 8.0 9.0 10.0 11.0 12.0 13.0 14.0 15.0 16.0
            ((array vec3 17)
                (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0)
                (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0)
                (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0) (vec3 1.0)))))
    (fn consume ((alpha f32)) (returns void) (if (< alpha 0.5) (then (discard))))
    (fn mask ((alpha f32)) (returns vec4)
        (call consume alpha)
        (return (vec4 1.0 0.0 0.0 1.0)))
    (fn doomed () (returns vec4) (discard))
    (fragment kill_all () (returns vec4 (location 0)) (return (doomed)))
    (fragment coverage ((p vec4 (builtin position))) (returns vec4 (location 0))
        (return (mask (* 0.5 (. p x)))))
    (fragment no_color ((v f32 (location 1)) (dead f32 (location 0))) (returns void) (call consume v))
    (fragment fsflat ((v Out)) (returns vec4 (location 0))
      (let total (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (+ (. v v0) (. v v1)) (. v v2)) (. v v3)) (. v v4)) (. v v5)) (. v v6)) (. v v7)) (. v v8)) (. v v9)) (. v v10)) (. v v11)) (. v v12)) (. v v13)) (. v v14)) (. v v15)) (. v v16)))
      (return (vec4 (/ (f32 (. v id)) 16.0) (* (/ total 136.0) (. (index (index (. v basis) 1) 2) y)) (/ (- (. v v16) (. v v0)) 16.0) 1.0)))
    )"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let control = Bytes::source(crate::render::shader::testing::STRUCTURED_FRAGMENT.as_bytes().to_vec());
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            control.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let math = Bytes::source(crate::render::shader::testing::MATH_FRAGMENT.as_bytes().to_vec());
    let math_fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            math.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let outputs = Bytes::source(crate::render::shader::testing::OUTPUT_FRAGMENT.as_bytes().to_vec());
    let output_fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            outputs.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let flat_vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vsflat"),
        )
        .unwrap();
    let flat_fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fsflat"),
        )
        .unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    for (y, (topology, first, count)) in [
        (T::Points, 0, 1),
        (T::Lines, 1, 2),
        (T::LineStrip, 3, 2),
        (T::LineLoop, 5, 2),
        (T::Triangles, 7, 3),
        (T::TriangleStrip, 10, 4),
        (T::TriangleFan, 7, 3),
        (T::TriangleStrip, 0, 7),
    ]
    .into_iter()
    .enumerate()
    {
        let primitive = GpuPrimitiveState { topology, restart: y == 7 };
        let desc = PipelineDesc {
            state: GpuPipelineInfo { primitive, ..Default::default() },
            ..Default::default()
        }
        .source()
        .unwrap();
        if topology == T::Lines && first_provoking {
            let flat_lines = gpu
                .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), flat_vs.as_com_ref(), flat_fs.as_com_ref())
                .into_result();
            assert_eq!(flat_lines.err(), Some(RENDER_E_UNSUPPORTED));
        }
        let (vs, fs) = if y >= 4 || (topology == T::Lines && !first_provoking) {
            (&flat_vs, &flat_fs)
        } else if matches!(topology, T::Points | T::Lines) {
            // The vertex shader has flat and smooth outputs. The constant
            // fragment shader needs none of them, even on directed lines.
            (&flat_vs, &fs)
        } else if topology == T::LineStrip {
            (&vs, &math_fs)
        } else if topology == T::LineLoop {
            (&vs, &output_fs)
        } else {
            (&vs, &fs)
        };
        let pipeline = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.push_clip(view.as_com_mut(), Rect { x: 0, y: y as i32, width: 8, height: 1 })
            .into_result()
            .unwrap();
        if primitive.restart {
            use neocogi_com_sdk::ComOption::None as Empty;
            macro_rules! strip {
                ($method:ident,$marker:expr) => {
                    gpu.$method(
                        resources.as_com_ref(),
                        primitive,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        Empty,
                        [GpuVertexStreamInfo::EMPTY; 16],
                        NcCopyFromBufferOffset::new(0, &[GpuDrawRange { first, count }]),
                        GpuBufferUpdate::Static,
                        NcCopyFromBufferOffset::new(0, &[7, 7, $marker, 7, 8, 9, $marker]),
                    )
                    .into_result()
                    .unwrap()
                };
            }
            let strips = [
                strip!(create_indexed_geometry_u16, u16::MAX),
                strip!(create_indexed_geometry_u32, u32::MAX),
                strip!(create_indexed_geometry_u8, u8::MAX),
            ];
            for (mesh, x, width) in [(&strips[0], 0, 2), (&strips[1], 2, 3), (&strips[2], 5, 3)] {
                gpu.push_clip(view.as_com_mut(), Rect { x, y: 7, width, height: 1 }).into_result().unwrap();
                gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 1).into_result().unwrap();
                gpu.pop(view.as_com_mut()).into_result().unwrap();
            }
        } else {
            gpu.draw(view.as_com_mut(), count, 1, first).into_result().unwrap();
        }
        gpu.pop(view.as_com_mut()).into_result().unwrap();
    }
    fetch_points(gpu, resources, &mut view);
    all_bindings(gpu, resources, &mut view);
    array_bindings(gpu, resources, &mut view);
    depth_range(gpu, resources, &mut view);

    // Exercise an output-free fragment stage after the known color pattern.
    // The unused input forces projection and the WGSL entry wrapper.
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"no_color"),
        )
        .unwrap();
    for color_write in [1, 0] {
        let desc = PipelineDesc {
            state: GpuPipelineInfo {
                blend: GpuBlendState { color_write, ..GpuBlendState::no_color() },
                ..Default::default()
            },
            ..Default::default()
        }
        .source()
        .unwrap();
        let pipeline = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), flat_vs.as_com_ref(), fs.as_com_ref())
            .into_result();
        if color_write != 0 {
            assert_eq!(pipeline.err(), Some(neocogi_com_sdk::NC_E_INVALID_ARG));
            continue;
        }
        let pipeline = pipeline.unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 7).into_result().unwrap();
    }

    // Pixel centers give alpha 0.25 and 0.75. A discard reached through
    // both kinds of call must preserve the first white pixel.
    let coverage = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"coverage"),
        )
        .unwrap();
    let desc = PipelineDesc::default().source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), coverage.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.push_clip(view.as_com_mut(), Rect { x: 0, y: 2, width: 2, height: 1 })
        .into_result()
        .unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 7).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();

    // The non-void helper must compile even through wgpu's GLSL backend.
    // Every invocation terminates before its caller can modify the pattern.
    let kill = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            source.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"kill_all"),
        )
        .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), kill.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 7).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    block
}

/// Check exact coverage at pixel centers in the canonical top-left orientation.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
pub(crate) fn assert_primitive_pixels(pixels: &[u8], first_provoking: bool) {
    assert_eq!(pixels.len(), 256);
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        // Flat values encode the last logical vertex index. The strip on
        // row five crosses its diagonal at one pixel center, where either
        // adjacent triangle can cover it under the native fill convention.
        let expected = match i {
            1..=2 => [32, 255, 255, 255],
            3..=4 => [48, 255, 255, 255],
            5 => [64, 255, 255, 255],
            6 => [128, 255, 255, 255],
            7 => [0, 255, 0, 255],
            17 => [255, 0, 0, 255],
            22 => [32, 64, 128, 255],
            23 => [64, 128, 64, 255],
            24..=25 => [64, 191, 96, 255],
            8..=15 if !first_provoking => [32, 255, 255, 255],
            40..=41 => [191, 255, 255, 255],
            42 if pixel[0] == 191 => [191, 255, 255, 255],
            42..=47 => [207, 255, 255, 255],
            32..=39 | 48..=63 => [143, 255, 255, 255],
            _ => [255; 4],
        };
        assert_eq!(*pixel, expected, "primitive pixel ({},{})", i % 8, i / 8);
    }
}

/// Draw five points from three records. A second pipeline changes both
/// constant attributes and overwrites only the sixth pixel of the stretch.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
fn fetch_points(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, view: &mut ComBox<IRenderViewAbi>) {
    use neocogi_com_sdk::ComOption::{None as Empty, Some as Stream};
    let code = Bytes::source(
        br#"(module
      (struct Out (p vec4 (builtin position)) (id i32 (location 0)))
      (vertex vs ((i u32 (builtin instance_index)) (y vec4 (location 0)) (red u32 (location 1)) (dx f32 (location 2)) (bias u32 (location 3))
         (small i32 (location 4)) (word i32 (location 5)) (k i32 (location 6))) (returns Out)
        (return (Out (vec4 (+ dx (* (f32 i) 0.25)) (. y x) (. y z) (. y w)) (+ (i32 (+ red bias)) (+ small (+ word k))))))
      (fragment fs ((id i32 (location 0))) (returns vec4 (location 0)) (return (vec4 (/ (f32 (+ id 16)) 16.0) 1.0 1.0 1.0))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let primitive = GpuPrimitiveState {
        topology: GpuPrimitiveTopology::Points,
        restart: false,
    };
    // An unaligned half, signed byte -1, three uint records, padding and
    // a direct signed word -11. The signed flat varying stays negative.
    let mut values = vec![99, 0, 0x3b, 255, 1, 2, 3, 0];
    values.extend_from_slice(&(-11i32).to_le_bytes());
    let data = Bytes::source(values);
    let buffer = gpu
        .create_buffer(
            resources.as_com_ref(),
            GpuBufferDesc {
                byte_len: 12,
                usage: GpuBufferUsage::VERTEX,
                update: GpuBufferUpdate::Static,
            },
            Stream(data.as_com_ref()),
        )
        .into_result()
        .unwrap();
    let mut spans = [GpuVertexStreamInfo::EMPTY; 16];
    spans[0] = GpuVertexStreamInfo { offset: 1, stride: 3, element_count: 1 };
    spans[2] = GpuVertexStreamInfo { offset: 8, stride: 4, element_count: 1 };
    let mesh = gpu
        .create_geometry(
            resources.as_com_ref(),
            primitive,
            Stream(buffer.as_com_ref()),
            Empty,
            Stream(buffer.as_com_ref()),
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            Empty,
            spans,
            NcCopyFromBufferOffset::new(0, &[GpuDrawRange { first: 0, count: 1 }]),
        )
        .into_result()
        .unwrap();
    let slot = 1;
    gpu.bind_instance_buffer(
        view.as_com_mut(),
        slot,
        buffer.as_com_ref(),
        GpuVertexStreamInfo { offset: 4, stride: 1, element_count: 3 },
    )
    .into_result()
    .unwrap();
    for (dx, bias, count) in [(-0.625, 1, 5), (0.625, 7, 1)] {
        let desc = PipelineDesc {
            state: GpuPipelineInfo { primitive, ..Default::default() },
            vertex_buffers: vec![
                GpuVertexBufferLayout {
                    slot: 0,
                    stride: 3,
                    step: GpuStepMode::Vertex,
                },
                GpuVertexBufferLayout {
                    slot,
                    stride: 1,
                    step: GpuStepMode::Instance { divisor: 2 },
                },
                GpuVertexBufferLayout {
                    slot: 2,
                    stride: 4,
                    step: GpuStepMode::Vertex,
                },
            ],
            attributes: vec![
                GpuVertexAttribute::stream(4, 0, 2, GpuVertexFormat::Sint8, 1, GpuVertexConversion::Integer),
                GpuVertexAttribute::stream(5, 2, 0, GpuVertexFormat::Sint32, 1, GpuVertexConversion::Integer),
                GpuVertexAttribute {
                    location: 6,
                    source: GpuVertexSource::ConstantSint([-4, 0, 0, 0]),
                },
                GpuVertexAttribute::stream(0, 0, 0, GpuVertexFormat::Float16, 1, GpuVertexConversion::Float),
                GpuVertexAttribute::stream(1, slot, 0, GpuVertexFormat::Uint8, 1, GpuVertexConversion::Integer),
                GpuVertexAttribute {
                    location: 2,
                    source: GpuVertexSource::ConstantFloat([dx, 0., 0., 0.]),
                },
                GpuVertexAttribute {
                    location: 3,
                    source: GpuVertexSource::ConstantUint([bias, 0, 0, 0]),
                },
            ],
            ..Default::default()
        }
        .source()
        .unwrap();
        let pipeline = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, count).into_result().unwrap();
    }
}

/// Fill the full granted layout. Each stage samples its own color and
/// consumes a distinct uniform component. If the fragment base aliases
/// the vertex range or a descriptor is missing the resulting pixel differs.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
fn all_bindings(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, view: &mut ComBox<IRenderViewAbi>) {
    use neocogi_com_sdk::ComOption;
    let limits = gpu.capabilities().into_result().unwrap().limits().into_result().unwrap();
    let textures = limits.textures_per_stage;
    let uniforms = limits.uniform_blocks_per_stage;
    assert!((8..=16).contains(&textures));
    assert!((11..=12).contains(&uniforms));
    assert_eq!(limits.total_bindings, 2 * (textures + uniforms));
    eprintln!("granted bindings per stage: {textures} textures and {uniforms} public blocks");
    let code = Bytes::source(crate::render::shader::testing::binding_source(textures, uniforms).into_bytes());
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Fragment,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"fs"),
        )
        .unwrap();
    let sampler = gpu.create_sampler(resources.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    let mut bindings = Vec::new();
    let mut images = Vec::new();
    let mut buffers = Vec::new();
    for (stage, pixel, tint) in [
        (GpuShaderStage::Vertex, [0, 0, 64, 0], [0.0f32, 0.0, 0.25, 0.0]),
        (GpuShaderStage::Fragment, [0, 0, 128, 0], [0.0, 0.0, 0.0, 1.0]),
    ] {
        let image = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                ComOption::Some(Bytes::source(pixel.to_vec()).as_com_ref()),
            )
            .into_result()
            .unwrap();
        // The same slot in the two stages maps blue to different
        // channels. Shared or transposed metadata changes the pixel.
        let mut selection = GpuTextureView::default();
        selection.swizzle.swap(2, if stage == GpuShaderStage::Vertex { 0 } else { 1 });
        for slot in 0..textures {
            gpu.bind_texture(view.as_com_mut(), stage, slot, image.as_com_ref(), selection, sampler.as_com_ref())
                .into_result()
                .unwrap();
            bindings.push(GpuShaderBinding {
                stage,
                slot,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            });
        }
        images.push(image);
        let bytes = tint.into_iter().flat_map(f32::to_ne_bytes).collect::<Vec<_>>();
        let buffer = super::bind_uniform(gpu, resources.as_com_ref(), view, stage, 0, &bytes).unwrap();
        for slot in 0..uniforms {
            let size = if slot == 3 {
                // A mat2 uses two padded columns. A dense read would
                // leak the nonzero padding into the expected color.
                let columns = [tint[0], tint[1], -7.0, -7.0, tint[2], tint[3], -7.0, -7.0];
                let bytes = columns.into_iter().flat_map(f32::to_ne_bytes).collect::<Vec<_>>();
                buffers.push(super::bind_uniform(gpu, resources.as_com_ref(), view, stage, slot, &bytes).unwrap());
                32
            } else {
                gpu.bind_uniform_buffer(view.as_com_mut(), stage, slot, buffer.as_com_ref(), 0, 16)
                    .into_result()
                    .unwrap();
                16
            };
            bindings.push(GpuShaderBinding {
                stage,
                slot,
                kind: GpuBindingKind::Uniform(size),
            });
        }
        buffers.push(buffer);
    }
    let desc = PipelineDesc { bindings, ..Default::default() }.source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.push_clip(view.as_com_mut(), Rect { x: 7, y: 2, width: 1, height: 1 })
        .into_result()
        .unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
}

/// The first and last array elements, an independent texture and a block
/// each supply a channel. The inactive middle image would saturate every
/// channel if the native writer compacted the bindings incorrectly.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
fn array_bindings(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, view: &mut ComBox<IRenderViewAbi>) {
    let first = gpu.capabilities().into_result().unwrap().limits().into_result().unwrap().textures_per_stage - 3;
    let source = crate::render::shader::testing::array_source(first);
    let code = Bytes::source(source.into_bytes());
    let stage = GpuShaderStage::Fragment;
    let vs = gpu
        .create_shader(
            resources.as_com_ref(),
            GpuShaderStage::Vertex,
            code.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    let fs = gpu
        .create_shader(resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let sampler = gpu.create_sampler(resources.as_com_ref(), GpuSamplerDesc::default()).into_result().unwrap();
    let mut bindings = vec![GpuShaderBinding {
        stage,
        slot: 0,
        kind: GpuBindingKind::Uniform(16),
    }];
    let bytes = [0.0f32, 0., 0., 1.].into_iter().flat_map(f32::to_ne_bytes).collect::<Vec<_>>();
    let _uniform = super::bind_uniform(gpu, resources.as_com_ref(), view, stage, 0, &bytes).unwrap();
    let mut images = Vec::new();
    for (slot, pixel) in [(first, [32, 0, 0, 0]), (first + 2, [0, 64, 0, 0]), (0, [0, 0, 128, 0]), (first + 1, [255; 4])] {
        let image = gpu
            .create_texture(
                resources.as_com_ref(),
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(pixel.to_vec()).as_com_ref()),
            )
            .into_result()
            .unwrap();
        gpu.bind_texture(view.as_com_mut(), stage, slot, image.as_com_ref(), Default::default(), sampler.as_com_ref())
            .into_result()
            .unwrap();
        images.push(image);
        bindings.push(GpuShaderBinding {
            stage,
            slot,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        });
    }
    // Even though it has no active native uniform, the middle member is
    // required in the layout. Duplicating another member also leaves a hole.
    for mut invalid in [bindings[..4].to_vec(), bindings.clone()] {
        if invalid.len() == 5 {
            invalid[4] = invalid[1];
        }
        let desc = PipelineDesc { bindings: invalid, ..Default::default() }.source().unwrap();
        assert_eq!(
            gpu.create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
                .into_result()
                .err(),
            Some(neocogi_com_sdk::NC_E_INVALID_ARG)
        );
    }
    let desc = PipelineDesc { bindings, ..Default::default() }.source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.push_clip(view.as_com_mut(), Rect { x: 6, y: 2, width: 1, height: 1 })
        .into_result()
        .unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    gpu.pop(view.as_com_mut()).into_result().unwrap();
}

/// A four-pixel point centered at (4,4). Each half of the sprite
/// independently selects red or green, exposing both axis reversals.
#[cfg(any(
    all(test, any(feature = "glow", feature = "vulkan")),
    all(target_arch = "wasm32", feature = "test-support", feature = "webgl")
))]
pub(crate) fn point_block(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>) -> Option<ComBox<IRenderViewBlockAbi>> {
    let caps = gpu.capabilities().into_result().unwrap();
    let limits = caps.limits().into_result().unwrap();
    let supported = caps.feature(GpuFeature::PointSize).into_result().unwrap();
    assert_eq!(supported == GpuSupport::Native, limits.max_point_size > 1.0);
    eprintln!("Point sizes in pixels: {}..={}", limits.min_point_size, limits.max_point_size);
    if limits.max_point_size < 4.0 || limits.min_point_size > 4.0 {
        return None;
    }
    let code = Bytes::source(
        br#"(module
        (struct V (p vec4 (builtin position)) (d f32 (builtin point_size)))
        (vertex vs () (returns V) (return (V (vec4 0.0 0.0 0.5 1.0) 4.0)))
        (fragment fs ((uv vec2 (builtin point_coord))) (returns vec4 (location 0))
            (return (vec4 (step (vec2 0.5) uv) 1.0 1.0))))"#
            .to_vec(),
    );
    let mut shader = |stage, name: &[u8]| {
        gpu.create_shader(resources.as_com_ref(), stage, code.as_com_ref(), NcCopyFromBufferOffset::new(0, name))
            .unwrap()
    };
    let vs = shader(GpuShaderStage::Vertex, b"vs");
    let fs = shader(GpuShaderStage::Fragment, b"fs");
    let mut desc = PipelineDesc::default();
    let invalid = PipelineDesc::default().source().unwrap();
    assert!(matches!(
        gpu.create_pipeline(resources.as_com_ref(), invalid.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result(),
        Err(neocogi_com_sdk::NC_E_INVALID_ARG)
    ));
    desc.state.primitive.topology = GpuPrimitiveTopology::Points;
    let desc = desc.source().unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), RenderViewRoot { local: root, target: root }, resources.as_com_ref())
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.draw(view.as_com_mut(), 1, 1, 0).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    Some(block)
}

/// Check the four quadrants plus every pixel outside the sprite.
#[cfg(any(
    all(test, any(feature = "glow", feature = "vulkan")),
    all(target_arch = "wasm32", feature = "test-support", feature = "webgl")
))]
pub(crate) fn assert_point_pixels(pixels: &[u8], bottom_up: bool) {
    assert_eq!(pixels.len(), 8 * 8 * 4);
    for (i, &pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        let x = i % 8;
        let y = if bottom_up { 7 - i / 8 } else { i / 8 };
        let expected = if (2..6).contains(&x) && (2..6).contains(&y) {
            [u8::from(x >= 4) * 255, u8::from(y >= 4) * 255, 255, 255]
        } else {
            [0, 0, 0, 255]
        };
        assert_eq!(pixel, expected, "({x},{y}) bottom_up={bottom_up}");
    }
}

/// Both stages consume the viewport range without a texture. A
/// reversed viewport uses the complementary clip depth to produce
/// the same fragment position. A missing range yields a different blue.
#[cfg(any(test, all(target_arch = "wasm32", feature = "test-support")))]
fn depth_range(gpu: &mut IRenderDeviceWrapper, resources: &ComArc<IRenderResourcesAbi>, view: &mut ComBox<IRenderViewAbi>) {
    let reversed = gpu
        .capabilities()
        .into_result()
        .unwrap()
        .feature(GpuFeature::ReversedDepthRange)
        .into_result()
        .unwrap()
        == GpuSupport::Native;
    let source = Bytes::source(
        br#"(module
        (struct V (p vec4 (builtin position)) (lo f32 (location 0)))
        (struct F (p vec4 (builtin position)) (lo f32 (location 0)) (d vec3 (builtin depth_range)))
        (vertex vs ((i u32 (builtin vertex_index)) (r vec3 (builtin depth_range))) (returns V)
            (let pos ((array vec2 3) (vec2 -1.0 -1.0) (vec2 3.0 -1.0) (vec2 -1.0 3.0)))
            (return (V (vec4 (index pos i) (. r x) 1.0) (min (. r x) (. r y)))))
        (fragment fs ((v F)) (returns vec4 (location 0))
            (let r (. v d))
            (return (vec4 (. v lo) (+ (. v lo) (abs (. r z))) (. (. v p) z) 1.0))))"#
            .to_vec(),
    );
    let mut shader = |stage, entry: &[u8]| {
        gpu.create_shader(resources.as_com_ref(), stage, source.as_com_ref(), NcCopyFromBufferOffset::new(0, entry))
            .unwrap()
    };
    let vertex = shader(GpuShaderStage::Vertex, b"vs");
    let fragment = shader(GpuShaderStage::Fragment, b"fs");
    for reverse in [false, true] {
        let (near, far) = if reverse { (0.75, 0.25) } else { (0.25, 0.75) };
        let desc = PipelineDesc {
            state: GpuPipelineInfo {
                depth: GpuDepthState { near, far, ..Default::default() },
                ..Default::default()
            },
            ..Default::default()
        }
        .source()
        .unwrap();
        let result = gpu
            .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vertex.as_com_ref(), fragment.as_com_ref())
            .into_result();
        if reverse && !reversed {
            assert_eq!(result.unwrap_err(), RENDER_E_UNSUPPORTED);
            continue;
        }
        let pipeline = result.unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.push_clip(
            view.as_com_mut(),
            Rect {
                x: i32::from(reverse),
                y: 3,
                width: if reverse { 1 } else { 2 },
                height: 1,
            },
        )
        .into_result()
        .unwrap();
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        gpu.pop(view.as_com_mut()).into_result().unwrap();
    }
}

/// A different face color and a single opaque corner make rotations,
/// flips and slice ordering visible independently of the render target.
/// Draw one changes the colors. Draw two also changes the opaque corner.
fn stack_block(
    gpu: &mut IRenderDeviceWrapper,
    resources: &ComArc<IRenderResourcesAbi>,
    root: Rect,
    dimension: GpuTextureDimension,
    retained: &mut Option<ComBox<IGpuTextureAbi>>,
    draw: usize,
) -> Result<ComBox<IRenderViewBlockAbi>, neocogi_com_sdk::NcStatus> {
    use GpuTextureDimension as D;
    let desc = GpuTextureDesc {
        dimension,
        depth_or_layers: match dimension {
            D::D3 => 4,
            D::D2Array => 3,
            D::Cube => 6,
            _ => unreachable!(),
        },
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 4, height: 4 }, GpuTextureFormat::Rgba8Unorm, GpuBufferUpdate::Dynamic)
    };
    let texture = retained.get_or_insert_with(|| {
        let caps = gpu.capabilities().into_result().unwrap();
        assert_eq!(caps.texture_support(desc, 1).into_result(), Ok(GpuSupport::Native));
        gpu.create_texture(resources.as_com_ref(), desc, neocogi_com_sdk::ComOption::None)
            .into_result()
            .unwrap()
    });
    let depth = if dimension == D::D3 { 2 } else { desc.depth_or_layers };
    let corner = draw;
    let color = |z: usize| {
        let code = (z + 1) ^ if draw == 1 { 7 } else { 0 };
        [code & 1, (code >> 1) & 1, (code >> 2) & 1]
    };
    let mut data = vec![0xee; 3 + 32 * depth as usize];
    for z in 0..depth as usize {
        let [r, g, b] = color(z);
        for i in 0..4 {
            let p = 3 + z * 32 + (i / 2) * 12 + (i % 2) * 4;
            data[p..p + 4].copy_from_slice(&[r, g, b, usize::from(i == corner)].map(|n| n as u8 * 255));
        }
    }
    let source = Bytes::source(data);
    gpu.upload_texture(
        texture.as_com_mut(),
        GpuTextureRegion {
            mip: 1,
            x: 0,
            y: 0,
            z: 0,
            width: 2,
            height: 2,
            depth,
        },
        GpuImageLayout {
            offset: 3,
            row_bytes: 12,
            slice_bytes: 32,
        },
        source.as_com_ref(),
    )
    .into_result()?;
    let (selection, lod) = if draw == 2 { (GpuTextureView::level(1), 0) } else { (desc.view(), 1) };
    let expected = |z| {
        let [r, g, b] = color(z);
        format!("(vec4 {r}.0 {g}.0 {b}.0 1.0)")
    };
    let x = corner % 2;
    let y = corner / 2;
    let u = 0.25 + 0.5 * x as f32;
    let v = 0.25 + 0.5 * y as f32;
    let mut checks = Vec::new();
    if dimension == D::Cube {
        checks.push(format!("(all (== (dimensions image {lod}) (uvec2 2u)))"));
        // Invert the ES face-local basis at a texel center. The first
        // uploaded row has T=0, independent of framebuffer orientation.
        let s = 2.0 * u - 1.0;
        let t = 2.0 * v - 1.0;
        for (z, [a, b, c]) in [[1.0, -t, -s], [-1.0, -t, s], [s, 1.0, t], [s, -1.0, -t], [s, -t, 1.0], [-s, -t, -1.0]]
            .into_iter()
            .enumerate()
        {
            checks.push(format!("(all (== (sample-level image (vec3 {a:?} {b:?} {c:?}) {lod}.0) {}))", expected(z)));
        }
    } else {
        checks.push(format!("(all (== (dimensions image {lod}) (uvec3 2u 2u {depth}u)))"));
        checks.push(format!("(all (== (load image (uvec3 0u 0u {depth}u) {lod}) (vec4 0.0)))"));
        let left = x as i32 - 1;
        if dimension == D::D3 {
            checks.push(format!(
                "(all (== (load-offset image (ivec3 {left} {y} 0) {lod} (ivec3 1 0 1)) {}))",
                expected(1)
            ));
            checks.push(format!("(all (== (sample-level image (vec3 {u} {v} 0.25) {lod}.0) {}))", expected(0)));
        } else {
            checks.push(format!("(all (== (load-offset image (ivec3 {left} {y} 2) {lod} (ivec2 1 0)) {}))", expected(2)));
            for (layer, z) in [(-1.0, 0), (0.5, 1), (1.5, 2), (9.0, 2)] {
                checks.push(format!("(all (== (sample-level image (vec3 {u} {v} {layer:?}) {lod}.0) {}))", expected(z)));
            }
        }
    }
    let condition = checks.into_iter().reduce(|a, b| format!("(&& {a} {b})")).unwrap();
    Ok(record_fragment(
        gpu,
        resources,
        root,
        texture.as_com_ref(),
        &[selection],
        GpuSamplerDesc {
            mipmap_filter: GpuMipmapFilter::Nearest,
            ..Default::default()
        },
        &format!("(select (vec4 0.0) (vec4 1.0) {condition})"),
    ))
}
