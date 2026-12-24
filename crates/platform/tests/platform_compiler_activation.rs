//! Platform roots expose built-in COM compilation and audio independent of native video services.
#![cfg(not(target_arch = "wasm32"))]
#[path = "support/isolation.rs"]
mod isolation;
use isolation::assert_no_bootstrap;
use neocogi_platform::render::platform::PlatformAbi;

/// Registering only the platform creates owned roots without adding a compiler plugin to the catalog.
#[test]
fn platform_plugin_exposes_its_builtin_shader_factory() {
    const CHILD: &str = "NEOCOGI_OWNED_COMPILER_ACTIVATION";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform_plugin_exposes_its_builtin_shader_factory", "--nocapture"])
            .env(CHILD, "1")
            .env("SDL_VIDEODRIVER", "deliberately-invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let runtime = neocogi_com_host::initialize_runtime();
    let descriptor = neocogi_platform::platform::plugin_descriptor();
    // SAFETY: All descriptor metadata and code remain statically mapped for process lifetime.
    let plugin = unsafe { runtime.register_plugin_descriptor(descriptor) }.unwrap();
    let first = plugin.acquire_root::<PlatformAbi>().unwrap();
    let second = plugin.acquire_root::<PlatformAbi>().unwrap();
    let factory = first.query::<neocogi_platform::render::abi::ShaderCompilerFactoryAbi>().unwrap();
    let target = if cfg!(feature = "vulkan") {
        neocogi_platform::render::shader::ShaderTarget::SpirV
    } else if cfg!(feature = "wgpu") {
        neocogi_platform::render::shader::ShaderTarget::Wgsl
    } else {
        neocogi_platform::render::shader::ShaderTarget::GlslEs300
    };
    let compiler = factory.create(target).into_result().unwrap();
    assert_no_bootstrap(&first.query().unwrap());
    assert_no_bootstrap(&factory.query().unwrap());
    assert_no_bootstrap(&compiler.query().unwrap());
    drop((first, second, factory));
    let result = compiler
        .compile(
            neocogi_platform::render::abi::ShaderCompileRequest {
                stage: neocogi_platform::render::abi::GpuShaderStage::Vertex,
                max_output_bytes: 4194304,
            },
            neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"(module (vertex vs () (returns vec4 (builtin position)) (return (vec4 0.0 0.0 0.5 1.0))))"),
            neocogi_com_sdk::NcCopyFromBufferOffset::new(0, b"vs"),
        )
        .unwrap();
    drop(compiler);
    assert_no_bootstrap(&result.query().unwrap());
    let header = result.header().into_result().unwrap();
    assert_eq!(header.stage, neocogi_platform::render::abi::GpuShaderStage::Vertex);
    assert_eq!(header.target, target);
    assert!(
        runtime
            .plugin_info(neocogi_com_sdk::guid_from_qualified_name("neocogi.shader.compiler"))
            .unwrap()
            .is_none()
    );
}

/// Platform's generated external audio signatures use the canonical namespace without initializing video.
#[test]
fn platform_audio_imports_preserve_typed_stream_authority() {
    use neocogi_com_sdk::NC_E_NOINTERFACE;
    use neocogi_platform_contracts::audio::*;
    const CHILD: &str = "NEOCOGI_PLATFORM_AUDIO_NAMESPACE";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "platform_audio_imports_preserve_typed_stream_authority", "--nocapture"])
            .env(CHILD, "1")
            .env("SDL_AUDIODRIVER", "dummy")
            .env("SDL_VIDEODRIVER", "deliberately-invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }
    let runtime = neocogi_com_host::initialize_runtime();
    let descriptor = neocogi_platform::platform::plugin_descriptor();
    // SAFETY: Descriptor metadata and provider code stay statically mapped throughout the process.
    let plugin = unsafe { runtime.register_plugin_descriptor(descriptor) }.unwrap();
    let platform = plugin.acquire_root::<PlatformAbi>().unwrap();
    let capabilities = platform.audio_capabilities().into_result().unwrap();
    assert_eq!(capabilities.info().into_result().unwrap().backend, AudioBackend::Sdl);
    assert!(capabilities.supported_pcm_types().unwrap().contains(&PcmType::FixedPoint(16, 8)));
    let config = AudioConfig {
        format: PcmFormat {
            sample_type: PcmType::FixedPoint(16, 8),
            byte_order: PcmByteOrder::LittleEndian,
        },
        ..AudioConfig::stereo()
    };
    let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
    assert_eq!(request.take_capture().into_result().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
    let mut playback = request.take_playback().into_result().unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Taken);
    drop((platform, request, capabilities));
    playback.write_f32(&[0.25, -0.25]).unwrap();
    let info = playback.info().into_result().unwrap();
    assert_eq!(info.config, config);
    assert!(matches!(info.queue, AudioQueueInfo::Playback { queued_frames: 1, .. }));
    playback.close().into_result().unwrap();
}
