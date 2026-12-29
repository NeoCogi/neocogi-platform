//! Exercised on each qualified toolchain against the archived v4 provider.
use neocogi_com_sdk::{ComInterface, ComArc, ComBytesExt, ComStringExt, NcCopyFromBufferOffset, NC_OK};

extern crate self as local_projection;

/// Locally generated shader contracts sharing this consumer's renderer types.
#[allow(dead_code)]
mod shader_ir {
    include!(env!("IDL_NEOCOGI_SHADER"));
}

/// The host construction projection joins the local platform and backend types.
#[allow(dead_code)]
mod assembly {
    include!(env!("IDL_NEOCOGI_ASSEMBLY"));
}

/// Local backend selection types also used by the host attachment factory.
#[allow(dead_code)]
mod renderer_backend {
    include!(env!("IDL_NEOCOGI_BACKEND"));
}

/// These modules match the local locators selected by the build script.
#[allow(dead_code, clippy::len_without_is_empty)]
mod graphics {
    include!(env!("IDL_NEOCOGI_RENDERER"));
}

/// The audio projection used across the generated Platform method signature.
#[allow(dead_code, clippy::len_without_is_empty)]
mod sound {
    include!(env!("IDL_NEOCOGI_AUDIO"));
}

/// The Platform v4 root and its cross-namespace service methods.
#[allow(dead_code, clippy::len_without_is_empty)]
mod host {
    include!(env!("IDL_NEOCOGI_PLATFORM"));
}

/// Consumer-owned declarations from `sample.a_b`.
#[allow(dead_code)]
mod first {
    include!(env!("LOCAL_FIRST_IDL"));
}

/// Consumer-owned declarations from `sample_a.b`.
#[allow(dead_code)]
mod second {
    include!(env!("LOCAL_SECOND_IDL"));
}

/// Loads only the trusted library supplied by the archive qualifier, then
/// exercises audio and shader compilation through the locally generated projection.
fn main() {
    assert!(option_env!("IDL_SAMPLE_A_B").is_none());
    assert_eq!(first::MODULE_NAME, "sample.a_b");
    assert_eq!(second::MODULE_NAME, "sample_a.b");
    assert_ne!(first::MODULE_ID, second::MODULE_ID);
    assert_ne!(first::ISampleAbi::INTERFACE_ID.iid, second::ISampleAbi::INTERFACE_ID.iid);
    assert_eq!(first::FirstValue { value: 7 }.value, 7);
    assert_eq!(second::SecondValue { value: 8 }.value, 8);

    let library = std::path::PathBuf::from(std::env::args_os().nth(1).expect("qualified platform library"));
    let runtime = neocogi_com_host::initialize_runtime();
    // SAFETY: The archive qualifier passes the library it built from the inspected shim.
    let plugin = unsafe { runtime.load_plugin_library(library) };
    assert_eq!(plugin.plugin_id(), neocogi_com_sdk::guid_from_qualified_name("neocogi.platform.glow"));
    let platform = plugin.acquire_root::<host::PlatformAbi>().unwrap();
    let audio: ComArc<sound::IAudioCapabilitiesAbi> = platform.audio_capabilities().into_result().unwrap();
    assert_eq!(audio.info().into_result().unwrap().backend, sound::AudioBackend::Sdl);
    let mut supported = neocogi_com_sdk::NcOutputBuffer::<sound::PcmType>::new();
    audio
        .pcm_types(supported.output(0, audio.pcm_type_count().into_result().unwrap() as usize))
        .into_result()
        .unwrap();
    assert!(supported.as_slice().contains(&sound::PcmType::FixedPoint(32, 16)));
    assert!(supported.as_slice().contains(&sound::PcmType::UnsignedInteger(8)));
    drop(audio);

    let factory = platform.query::<graphics::ShaderCompilerFactoryAbi>().unwrap();
    let compiler = factory.create(graphics::ShaderTarget::GlslEs300).into_result().unwrap();
    let source = b"(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.25 0.5 0.75 1.0))))";
    let report = compiler
        .compile_result(
            graphics::ShaderCompileRequest {
                stage: graphics::GpuShaderStage::Vertex,
                max_output_bytes: 4 * 1024 * 1024,
            },
            NcCopyFromBufferOffset::new(0, source),
            NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .into_result()
        .unwrap();
    assert_eq!(report.status().into_result().unwrap(), NC_OK.code());
    let header: graphics::ShaderHeader = report.header().into_result().unwrap();
    assert_eq!(header.stage, graphics::GpuShaderStage::Vertex);
    assert_eq!(header.target, graphics::ShaderTarget::GlslEs300);
    let entry = report.entry_point().into_result().unwrap();
    let code = report.code().into_result().unwrap();
    drop((report, compiler, factory, platform));
    assert_eq!(entry.to_string().unwrap(), "vs");
    let text = String::from_utf8(code.to_vec().unwrap()).unwrap();
    assert!(text.starts_with("#version 300 es") && text.contains("0.25"));
}

/// Compile the local projection's window call without requiring a display.
#[allow(dead_code)]
fn local_window(platform: &ComArc<host::PlatformAbi>, info: graphics::RenderInfo, stream: neocogi_com_sdk::ComRef<'_, graphics::IRenderStreamAbi>) {
    let result: neocogi_com_sdk::ComResult<neocogi_com_sdk::ComBox<host::IWindowCreationResultAbi>, neocogi_com_sdk::NcStatus> = platform.create_window_result(
        NcCopyFromBufferOffset::new(0, b"Preview"),
        graphics::Size { width: 64, height: 64 },
        graphics::RenderBudget {
            resources: 1024,
            live_bytes: 256 << 20,
            linear_backing_bytes: 1 << 30,
            pending_bytes: 8 << 20,
            frame_draws: 16384,
            frame_elements: 1 << 26,
            live_views: 256,
            stack_depth: 64,
            query_count: 0,
            feedback_bytes: 0,
            transfer_bytes: 0,
        },
    );
    let mut window = result.into_result().unwrap().take_window().into_result().unwrap();
    drop(window.encoder().into_result().unwrap());
    let mut device = window.device().into_result().unwrap();
    let _ = device.render_window_result(info, stream);
}
