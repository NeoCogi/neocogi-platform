//! Nested renderer values preserve only active data through generated wrappers and checked wire codecs.
use neocogi_com_sdk::{NC_E_INVALID_TAG, NcOutputBuffer, decode_inline, encode_inline};
use neocogi_platform_contracts::render::{abi::*, source::PipelineDesc};

/// All equation shapes survive copied results and typed bulk binding outputs.
#[test]
fn blend_equations_and_binding_payloads_survive_real_com_calls() {
    let equations = [
        GpuBlendEquation::Add {
            src: GpuBlendFactor::SrcAlpha,
            dst: GpuBlendFactor::OneMinusSrcAlpha,
        },
        GpuBlendEquation::Subtract {
            src: GpuBlendFactor::One,
            dst: GpuBlendFactor::DstColor,
        },
        GpuBlendEquation::ReverseSubtract {
            src: GpuBlendFactor::SrcColor,
            dst: GpuBlendFactor::Zero,
        },
        GpuBlendEquation::Min,
        GpuBlendEquation::Max,
    ];
    let bindings = [
        GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::Uniform(16),
        },
        GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
        },
    ];
    let mut states = vec![GpuBlendState::default(), GpuBlendState::no_color()];
    for color in equations {
        states.extend(equations.map(|alpha| GpuBlendState {
            constant: [0.125, 0.25, 0.75, 1.0],
            color_outputs: 5,
            ..GpuBlendState::equations(color, alpha)
        }));
    }
    assert_eq!(GpuBlendState::default().color_outputs, 1);
    for blend in states {
        let source = PipelineDesc {
            state: GpuPipelineInfo { blend, ..Default::default() },
            bindings: bindings.to_vec(),
            ..Default::default()
        }
        .source()
        .unwrap();
        assert_eq!(source.info().into_result().unwrap().blend, blend);
        let mut output = NcOutputBuffer::new();
        source.bindings(output.output(0, 2)).into_result().unwrap();
        assert_eq!(output.as_slice(), bindings);
    }
}

/// Invalid integer tags never become invalid Rust enums or reach native mappings.
#[test]
fn malformed_blend_and_binding_wire_values_reject() {
    let mut wire = encode_inline(&GpuBlendState::equations(GpuBlendEquation::Min, GpuBlendEquation::Max)).unwrap();
    wire.blend.tag = 255;
    // SAFETY: the encoder initialized this self-contained wire; only its raw integer tag changed.
    assert_eq!(unsafe { decode_inline::<GpuBlendState>(&wire) }, Err(NC_E_INVALID_TAG));
    let mut wire = encode_inline(&GpuBlendEquation::Min).unwrap();
    wire.tag = 255;
    // SAFETY: valid generated storage, with only the unrestricted tag changed.
    assert_eq!(unsafe { decode_inline::<GpuBlendEquation>(&wire) }, Err(NC_E_INVALID_TAG));
    let mut wire = encode_inline(&GpuBindingKind::Uniform(16)).unwrap();
    wire.tag = 255;
    // SAFETY: valid generated storage, with only the unrestricted tag changed.
    assert_eq!(unsafe { decode_inline::<GpuBindingKind>(&wire) }, Err(NC_E_INVALID_TAG));
    for equation in [
        GpuBlendEquation::Add {
            src: GpuBlendFactor::from_raw(255),
            dst: GpuBlendFactor::One,
        },
        GpuBlendEquation::Subtract {
            src: GpuBlendFactor::One,
            dst: GpuBlendFactor::from_raw(255),
        },
        GpuBlendEquation::ReverseSubtract {
            src: GpuBlendFactor::from_raw(255),
            dst: GpuBlendFactor::Zero,
        },
    ] {
        // This is an ordinary open scalar wrapper, not an invalid Rust enum discriminant.
        assert_eq!(encode_inline(&equation).err(), Some(NC_E_INVALID_TAG));
    }
}

/// Binding transport preserves both independent axes. Shape legality
/// for a particular declaration is checked when importing the shader.
#[test]
fn sampled_binding_transports_dimension_and_sample_class() {
    let mut ordered = std::collections::BTreeSet::new();
    let mut hashed = std::collections::HashSet::new();
    for dimension in [
        GpuTextureDimension::D2,
        GpuTextureDimension::D3,
        GpuTextureDimension::Cube,
        GpuTextureDimension::D2Array,
    ] {
        for sample in [
            GpuSampleType::Float,
            GpuSampleType::Sint,
            GpuSampleType::Uint,
            GpuSampleType::Depth,
            GpuSampleType::Shadow,
        ] {
            let ty = GpuSampledType { dimension, sample };
            assert!(ordered.insert(ty) && hashed.insert(ty));
            let kind = GpuBindingKind::SampledTexture(ty);
            let wire = encode_inline(&kind).unwrap();
            // SAFETY: the matching codec produced the complete owned inline payload above.
            assert_eq!(unsafe { decode_inline::<GpuBindingKind>(&wire) }, Ok(kind));
        }
    }
    assert_eq!(ordered.len(), 20);
    assert!(hashed.contains(&GpuSampledType::FLOAT_2D));
    for ty in [
        GpuSampledType {
            sample: GpuSampleType(255),
            ..GpuSampledType::FLOAT_2D
        },
        GpuSampledType {
            dimension: GpuTextureDimension(255),
            ..GpuSampledType::FLOAT_2D
        },
    ] {
        assert_eq!(encode_inline(&GpuBindingKind::SampledTexture(ty)).err(), Some(NC_E_INVALID_TAG));
    }
}
