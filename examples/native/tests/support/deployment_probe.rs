//! Test-only executable exercising both plugins without constructing a GPU.
/// Report ordinary startup failures distinctly from SDK validation failures.
#[cfg(not(target_arch = "wasm32"))]
fn startup<T>(result: Result<T, neocogi_platform_examples::sdk::render::abi::RenderError>) -> T {
    result.unwrap_or_else(|error| {
        eprintln!("{error}");
        std::process::exit(24);
    })
}

/// Acquires the selected Platform with its built-in shader compiler.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use neocogi_platform_examples::{Application, Assembly, Backend, parse_backend};
    /// Optional capability exercised after compiler admission. The legacy valid argument
    /// is an explicit request for the ordinary startup check.
    enum Probe {
        /// Print usage without loading plugins.
        Help,
        /// Only exercise default startup and plugin registration.
        Startup,
        /// Verify playback and capture.
        Audio,
        /// Verify the shared serialization service.
        Serialization,
    }
    let mut backend = None;
    let mut mode = None;
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        match option.as_str() {
            "--backend" => startup(parse_backend(&mut backend, &mut args)),
            "--help" if mode.is_none() => mode = Some(Probe::Help),
            "--audio" if mode.is_none() => mode = Some(Probe::Audio),
            "--serialization" if mode.is_none() => mode = Some(Probe::Serialization),
            "valid" if mode.is_none() => mode = Some(Probe::Startup),
            _ => startup(Err(neocogi_com_sdk::NC_E_INVALID_ARG.into())),
        }
    }
    if matches!(mode, Some(Probe::Help)) {
        println!("deployment_probe [--backend NAME] [--audio|--serialization]");
        return;
    }
    let mut assembly = startup(Assembly::installed());
    let platform = startup(assembly.platform(backend.map(Backend::name), Application::Standalone));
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
            let header = report.header().into_result().unwrap();
            assert_eq!(header.stage, GpuShaderStage::Vertex);
            assert_eq!(header.target, target);
            supported += 1;
        }
        assert!(supported >= 1);
    }
    if matches!(mode, Some(Probe::Audio)) {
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
        println!("Dynamic audio playback and capture acquired without a window.");
    }
    let runtime = assembly.runtime();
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
    let directory = assembly.directory();
    for (plugin, filename) in [
        (name, neocogi_example_plugins::library_filename()),
        ("nc.serialization", &neocogi_platform_examples::serialization_filename()),
    ] {
        let info = runtime.plugin_info(neocogi_com_sdk::guid_from_qualified_name(plugin)).unwrap().unwrap();
        assert_eq!(info.origin, neocogi_com_sdk::PluginOrigin::Dynamic { path: directory.join(filename) });
    }
    if matches!(mode, Some(Probe::Serialization)) {
        serialization_round_trips(runtime);
    }
    assert!(
        runtime
            .plugin_info(neocogi_com_sdk::guid_from_qualified_name("neocogi.shader.compiler"))
            .unwrap()
            .is_none()
    );
    println!("Dynamic platform root acquired from {name}.");
}

/// Codec owners retain their own implementation after the plugin root is released.
#[cfg(not(target_arch = "wasm32"))]
fn serialization_round_trips(runtime: neocogi_com_sdk::RuntimeHandle) {
    use neocogi_com_sdk::serialization::{Format, ISerializationPluginAbi, Limits};
    use neocogi_example_plugins::sdk::render::abi::{RenderSurfaceDesc, Size};

    let plugin = runtime.find_plugin(neocogi_com_sdk::guid_from_qualified_name("nc.serialization")).unwrap();
    let root = plugin.acquire_root::<ISerializationPluginAbi>().unwrap();
    let binary = root.default_format().into_result().unwrap();
    let json = root.format(neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"json")).into_result().unwrap();
    drop(root);
    let value = RenderSurfaceDesc::Image(Size { width: 320, height: 180 });
    for (codec, prefix) in [(binary, b"NCB\x01".as_slice()), (json, b"{".as_slice())] {
        let format = Format::new(codec, Limits::default());
        let bytes = format.serialize(&value).unwrap();
        assert!(bytes.starts_with(prefix), "unexpected serialization format");
        assert_eq!(format.deserialize::<RenderSurfaceDesc>(&bytes).unwrap(), value);
    }
    println!("Dynamic NCB and JSON round trips passed.");
}
/// This deployment fixture has no browser entry behavior.
#[cfg(target_arch = "wasm32")]
fn main() {}
