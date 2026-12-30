//! The same vertex shader comparisons and RGBA readback run on every backend.
//! Each of five draws writes eight pixels, one per format, in wire order.
use super::*;
use neocogi_com_sdk::ComOption::{None as Empty, Some as Stream};
use std::fmt::Write;

/// Source bytes followed by the expected shader values, independently
/// specified so the test never runs a host decoder to derive its answer.
/// Narrow inputs use the prefix. Packed fields occupy one complete word.
fn sample(format: GpuVertexFormat) -> (Vec<u8>, [&'static str; 4]) {
    use GpuVertexFormat as F;
    match format {
        F::Uint8 | F::Uint8x2 | F::Uint8x4 => (vec![193, 255, 7, 128], ["193u", "255u", "7u", "128u"]),
        F::Sint8 | F::Sint8x2 | F::Sint8x4 => (vec![128, 127, 255, 11], ["-128", "127", "-1", "11"]),
        F::Unorm8 | F::Unorm8x2 | F::Unorm8x4 => (vec![193, 255, 7, 128], ["(/ 193.0 255.0)", "1.0", "(/ 7.0 255.0)", "(/ 128.0 255.0)"]),
        F::Snorm8 | F::Snorm8x2 | F::Snorm8x4 => (vec![128, 127, 255, 11], ["-1.0", "1.0", "(/ -1.0 127.0)", "(/ 11.0 127.0)"]),
        F::Uint16 | F::Uint16x2 | F::Uint16x4 => (
            [32789u16, 65535, 17, 340].into_iter().flat_map(u16::to_le_bytes).collect(),
            ["32789u", "65535u", "17u", "340u"],
        ),
        F::Sint16 | F::Sint16x2 | F::Sint16x4 => (
            [i16::MIN, i16::MAX, -753, 268].into_iter().flat_map(i16::to_le_bytes).collect(),
            ["-32768", "32767", "-753", "268"],
        ),
        F::Unorm16 | F::Unorm16x2 | F::Unorm16x4 => (
            [32789u16, 65535, 17, 340].into_iter().flat_map(u16::to_le_bytes).collect(),
            ["(/ 32789.0 65535.0)", "1.0", "(/ 17.0 65535.0)", "(/ 340.0 65535.0)"],
        ),
        F::Snorm16 | F::Snorm16x2 | F::Snorm16x4 => (
            [i16::MIN, i16::MAX, -753, 268].into_iter().flat_map(i16::to_le_bytes).collect(),
            ["-1.0", "1.0", "(/ -753.0 32767.0)", "(/ 268.0 32767.0)"],
        ),
        F::Float16 | F::Float16x2 | F::Float16x4 => (
            [0xbe00u16, 0x4080, 0x3400, 0xb800].into_iter().flat_map(u16::to_le_bytes).collect(),
            ["-1.5", "2.25", "0.25", "-0.5"],
        ),
        F::Float32 | F::Float32x2 | F::Float32x3 | F::Float32x4 => (
            [-13.25f32, 0.375, -0.0625, 742.5].into_iter().flat_map(f32::to_le_bytes).collect(),
            ["-13.25", "0.375", "-0.0625", "742.5"],
        ),
        F::Uint32 | F::Uint32x2 | F::Uint32x3 | F::Uint32x4 => (
            [0x8000_0001u32, u32::MAX, 17, 4097].into_iter().flat_map(u32::to_le_bytes).collect(),
            ["2147483649u", "4294967295u", "17u", "4097u"],
        ),
        F::Sint32 | F::Sint32x2 | F::Sint32x3 | F::Sint32x4 => (
            [i32::MIN, i32::MAX, -65539, 368].into_iter().flat_map(i32::to_le_bytes).collect(),
            ["-2147483648", "2147483647", "-65539", "368"],
        ),
        F::Unorm10_10_10_2 => (
            (19u32 | (471 << 10) | (1011 << 20) | (2 << 30)).to_le_bytes().to_vec(),
            ["(/ 19.0 1023.0)", "(/ 471.0 1023.0)", "(/ 1011.0 1023.0)", "(/ 2.0 3.0)"],
        ),
        _ => unreachable!("test covers every admitted vertex encoding"),
    }
}

/// Build one maximum-stride record and the shader that checks every
/// fetched lane. Fields end on four-byte boundaries, exercising byte and
/// half-word offsets. The last byte of column zero is byte 251.
fn row(y: usize, formats: &[GpuVertexFormat; 8]) -> (Vec<u8>, PipelineDesc, String) {
    let mut desc = PipelineDesc::default();
    desc.state.primitive.topology = GpuPrimitiveTopology::Points;
    desc.vertex_buffers.push(GpuVertexBufferLayout {
        slot: 7,
        stride: 252,
        step: GpuStepMode::Vertex,
    });
    // Four bytes of unrelated prefix force the native binding base to matter.
    let mut bytes = vec![0xa5; 4 + 252];
    let mut inputs = String::new();
    let mut checks = String::new();
    for (x, &format) in formats.iter().enumerate() {
        let info = format.info().unwrap();
        let (source, expected) = sample(format);
        let end = 252 - x * 32;
        let offset = end - info.bytes as usize;
        bytes[4 + offset..4 + end].copy_from_slice(&source[..info.bytes as usize]);
        let location = x as u32 + 8;
        desc.attributes.push(GpuVertexAttribute::stream(location, 7, offset as u32, format));
        write!(inputs, " (v{x} {} (location {location}))", format.shader_name().unwrap()).unwrap();
        checks.push_str(" (vec4");
        for (lane, (component, reference)) in ['x', 'y', 'z', 'w'].into_iter().zip(expected).enumerate() {
            if lane >= usize::from(info.components) {
                checks.push_str(" 1.0");
                continue;
            }
            let value = if info.components == 1 {
                format!("v{x}")
            } else {
                format!("(. v{x} {component})")
            };
            // Compare before any framebuffer quantization, especially for
            // integers that would lose low bits on conversion to f32.
            if info.scalar == ShaderScalar::Float32 {
                write!(checks, " (select 0.0 1.0 (< (abs (- {value} {reference})) 0.00001))").unwrap();
            } else {
                write!(checks, " (select 0.0 1.0 (== {value} {reference}))").unwrap();
            }
        }
        checks.push(')');
    }
    let center = 0.875 - y as f32 * 0.25;
    let code = format!(
        "(module
        (struct Out (p vec4 (builtin position)) (color vec4 (location 0)))
        (vertex vs ((i u32 (builtin instance_index)) {inputs}) (returns Out)
          (let results ((array vec4 8) {checks}))
          (return (Out (vec4 (- (* (f32 i) 0.25) 0.875) {center} 0.5 1.0) (index results i))))
        (fragment fs ((color vec4 (location 0))) (returns vec4 (location 0)) (return color)))"
    );
    (bytes, desc, code)
}

/// One sparse slot per draw with a nonzero page offset. A point at each
/// pixel center selects one attribute's RGBA lane comparisons.
pub(crate) fn block(gpu: &mut IRenderDeviceWrapper, surface: &ComArc<IRenderSurfaceAbi>) -> ComBox<IRenderViewBlockAbi> {
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let mut view = gpu
        .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.clear_color(view.as_com_mut(), 0).into_result().unwrap();
    for (y, formats) in GpuVertexFormat::ALL.as_chunks::<8>().0.iter().enumerate() {
        let (bytes, desc, code) = row(y, formats);
        let buffer = gpu
            .create_buffer(
                GpuBufferDesc {
                    byte_len: bytes.len() as u64,
                    usage: GpuBufferUsage::VERTEX,
                    memory: GpuMemory::Device,
                },
                Stream(Bytes::source(bytes).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let page = gpu.current_buffer_page(buffer.as_com_ref()).into_result().unwrap();
        let mut spans = [GpuVertexStreamInfo::EMPTY; MAX_VERTEX_STREAMS];
        spans[7] = GpuVertexStreamInfo { offset: 4, stride: 252, element_count: 1 };
        let mesh = gpu
            .create_geometry(
                desc.state.primitive,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Empty,
                Stream(page.as_com_ref()),
                spans,
                NcCopyFromBufferOffset::new(0, &[GpuDrawRange { first: 0, count: 1 }]),
            )
            .into_result()
            .unwrap();
        let input = Bytes::source(code.into_bytes());
        let vs = gpu
            .create_shader(GpuShaderStage::Vertex, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
            .unwrap();
        let fs = gpu
            .create_shader(GpuShaderStage::Fragment, input.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
            .unwrap();
        let pipeline = gpu
            .create_pipeline(surface.as_com_ref(), desc.source().unwrap().as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        gpu.draw_geometry(view.as_com_mut(), mesh.as_com_ref(), 0, 8).into_result().unwrap();
    }
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    owner
}

/// A failed lane is black in its own channel. A missing point stays
/// transparent. Unused rows guard against misplaced or oversized points.
pub(crate) fn assert_pixels(pixels: &[u8]) {
    assert_eq!(pixels.len(), 8 * 8 * 4);
    for (i, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
        if let Some(format) = GpuVertexFormat::ALL.get(i) {
            assert_eq!(*pixel, [255; 4], "vertex input {}", format.shader_name().unwrap());
        } else {
            assert_eq!(*pixel, [0; 4], "unexpected point at ({}, {})", i % 8, i / 8);
        }
    }
}

/// Keep the shared fixture's shader, reflection, sparse slots and COM
/// descriptors checked even when native pixel tests are unavailable.
#[test]
fn all_formats_record_into_five_sparse_draws() {
    use crate::render::{compiler::CompilerObject, shader::ShaderTarget};
    let mut gpu = crate::gpu::testing::device(ComArc::new(CompilerObject::new(ShaderTarget::Wgsl).unwrap()));
    let resources = gpu.framebuffer().unwrap();
    let owner = block(&mut gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    assert_eq!(snapshot.draws().count(), 5);
    for draw in snapshot.draws() {
        assert_eq!(draw.vertex_buffers.len(), 1);
        assert_eq!((draw.vertex_buffers[0].slot, draw.vertex_buffers[0].offset), (7, 4));
    }
}
