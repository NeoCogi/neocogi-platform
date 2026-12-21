//! Test-only executable: standalone platform acquisition without constructing a GPU.
/// Loads the single selected platform library with no external compiler registration.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let launch = neocogi_platform_examples::LaunchArguments::parse(std::env::args().skip(1)).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(24);
    });
    let platform = neocogi_platform_examples::acquire_platform(launch.backend.as_deref()).unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(24);
    });
    // The compiler is a COM capability of this same platform root and requires no second library.
    {
        use neocogi_example_plugins::sdk::render::abi::*;
        let factory = platform.query::<ShaderCompilerFactoryAbi>().unwrap();
        let mut supported = 0;
        for target in [ShaderTarget::Wgsl, ShaderTarget::GlslEs300, ShaderTarget::SpirV] {
            let compiler = match factory.create(target) {
                neocogi_com_sdk::ComResult::Ok(compiler) => compiler,
                neocogi_com_sdk::ComResult::Err(status) if status == neocogi_example_plugins::sdk::render::shader::SHADER_E_TARGET_UNAVAILABLE => continue,
                neocogi_com_sdk::ComResult::Err(status) => panic!("compiler creation failed: {status}"),
            };
            let report = compiler
                .compile(
                    ShaderCompileRequest {
                        stage: GpuShaderStage::Vertex,
                        max_output_bytes: 4194304,
                    },
                    neocogi_com_sdk::NcCopyFromBufferOffset::new(
                        0,
                        b"(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0))))",
                    ),
                    neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
                )
                .unwrap();
            assert_eq!(report.target().into_result().unwrap(), target);
            supported += 1;
        }
        assert!(supported >= 1);
    }
    if launch.arguments == ["--audio"] {
        use neocogi_example_plugins::sdk::audio::{AudioConfig, AudioDirection, AudioOpenState};
        use neocogi_com_sdk::{NcCopyFromBufferOffset, NcOutputBuffer};
        let capabilities = platform.audio_capabilities().into_result().unwrap();
        let config = AudioConfig {
            capacity_frames: 128,
            ..AudioConfig::stereo()
        };
        assert!(capabilities.supports_config(config).unwrap());
        let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().unwrap();
        assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
        let mut playback = request.take_playback().into_result().unwrap();
        drop(request);
        playback.write(NcCopyFromBufferOffset::new(0, &[0; 16])).into_result().unwrap();
        assert_eq!(playback.info().into_result().unwrap().queued_frames(), 2);
        playback.start().into_result().unwrap();
        playback.pause().into_result().unwrap();
        playback.close().into_result().unwrap();
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().unwrap();
        let mut capture = request.take_capture().into_result().unwrap();
        drop(request);
        drop(platform);
        let mut output = NcOutputBuffer::<u8>::new();
        assert_eq!(capture.read(output.output(0, 16)).into_result().unwrap(), 0);
        capture.start().into_result().unwrap();
        capture.pause().into_result().unwrap();
        capture.close().into_result().unwrap();
        println!("Dynamic audio playback and capture acquired without a window or external plugin.");
    }
    let runtime = neocogi_com_host::initialize_runtime();
    let loaded: Vec<_> = neocogi_example_plugins::Backend::ALL
        .into_iter()
        .filter(|backend| {
            runtime
                .plugin_info(neocogi_com_sdk::guid_from_qualified_name(backend.plugin_name()))
                .unwrap()
                .is_some()
        })
        .collect();
    assert_eq!(loaded.len(), 1, "exactly one requested backend is activated");
    let name = loaded[0].plugin_name();
    assert!(
        runtime
            .plugin_info(neocogi_com_sdk::guid_from_qualified_name("neocogi.shader.compiler"))
            .unwrap()
            .is_none()
    );
    println!("Dynamic platform root acquired through its single shared library: {name}.");
}
/// This deployment fixture has no browser entry behavior.
#[cfg(target_arch = "wasm32")]
fn main() {}
