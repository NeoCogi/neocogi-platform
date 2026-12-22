//! Real SDL dummy and disk devices and generated COM calls; no display, GPU or physical microphone is used.
#![cfg(not(target_arch = "wasm32"))]
use neocogi_com_sdk::{ComResult, ComBox, ComStringExt, NcCopyFromBufferOffset, NcOutputBuffer, NC_E_INVALID_ARG, NC_E_NOINTERFACE};
use neocogi_platform::audio::*;
use std::time::{Duration, Instant};

/// Encode fixture PCM through the same declared representation an application would supply.
fn pcm(config: AudioConfig, frames: usize, value: f32) -> Vec<u8> {
    let bytes = config.format.sample_bytes().unwrap();
    let sample = config.format.encode(value).unwrap();
    sample[..bytes].repeat(frames * config.channels.count() as usize)
}

/// The output variant is the only place where starvation accounting exists.
fn silent(info: AudioInfo) -> u64 {
    let AudioQueueInfo::Playback { silent_frames, .. } = info.queue else {
        panic!("expected playback metadata")
    };
    silent_frames
}
/// Capture-overrun accounting cannot be accidentally read from an output snapshot.
fn dropped(info: AudioInfo) -> u64 {
    let AudioQueueInfo::Capture { dropped_frames, .. } = info.queue else {
        panic!("expected capture metadata")
    };
    dropped_frames
}

/// Native requests complete synchronously; a wrong direction must preserve their untaken stream.
fn playback(config: AudioConfig) -> ComBox<IAudioPlaybackAbi> {
    let mut request = open(AudioDirection::Playback, config).unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
    assert_eq!(request.take_capture().into_result().err().unwrap(), NC_E_NOINTERFACE);
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
    let stream = request.take_playback().into_result().unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Taken);
    assert_eq!(request.take_playback().into_result().err().unwrap(), AUDIO_E_STATE);
    request.cancel().into_result().unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Taken);
    assert_eq!(stream.query_ref::<IAudioCaptureAbi>().err().unwrap(), NC_E_NOINTERFACE);
    stream
}

/// SDL's dummy driver reports a stale device ID if the last audio subsystem
/// guard shuts down before the device closes. Keep only the root initialized
/// so that a later SDL_Quit cannot erase the diagnostic before inspection.
fn check_device_teardown(config: AudioConfig) {
    let _sdl = sdl2::init().unwrap();
    let mut stream = playback(config);
    sdl2::clear_error();
    stream.close().into_result().unwrap();
    assert_eq!(sdl2::get_error(), "", "explicit playback close");
    let stream = playback(config);
    sdl2::clear_error();
    drop(stream);
    assert_eq!(sdl2::get_error(), "", "last playback owner dropped");
    let mut request = open(AudioDirection::Capture, config).unwrap();
    assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Ready);
    sdl2::clear_error();
    request.cancel().into_result().unwrap();
    assert_eq!(sdl2::get_error(), "", "untaken capture cancelled");
}

/// One isolated process owns SDL initialization and tests real producer/consumer callbacks through COM.
#[test]
fn native_playback_capture_and_owned_failures() {
    const CHILD: &str = "NEOCOGI_AUDIO_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "native_playback_capture_and_owned_failures", "--nocapture"])
            .env(CHILD, "1")
            .env("SDL_AUDIODRIVER", "dummy")
            .env("SDL_VIDEODRIVER", "neocogi-no-video-for-audio")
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
    let _runtime = neocogi_com_host::initialize_runtime();
    let config = AudioConfig {
        capacity_frames: 128,
        ..AudioConfig::stereo()
    };
    for capacity_frames in [128, 256, 511, 512, AudioConfig::stereo().capacity_frames] {
        for channels in [AudioChannels::Mono, AudioChannels::Stereo] {
            check_device_teardown(AudioConfig { capacity_frames, channels, ..config });
        }
    }
    let capabilities = neocogi_platform::audio::capabilities().unwrap();
    let info = capabilities.info().into_result().unwrap();
    assert_eq!(info.backend, AudioBackend::Sdl);
    assert!(matches!(info.playback, AudioSupport::Available { access: AudioAccess::System, .. }));
    assert!(matches!(info.capture, AudioSupport::Available { access: AudioAccess::System, .. }));
    assert!(capabilities.supports_config(config).unwrap());
    let types = capabilities.supported_pcm_types().unwrap();
    assert_eq!(types.len(), 90);
    assert!(types.contains(&PcmType::FixedPoint(32, 16)));
    assert!(types.contains(&PcmType::UnsignedInteger(8)));
    assert_eq!(capabilities.supported_channels().unwrap(), [AudioChannels::Mono, AudioChannels::Stereo]);
    assert_eq!(
        capabilities.supported_byte_orders().unwrap(),
        [PcmByteOrder::LittleEndian, PcmByteOrder::BigEndian]
    );
    for format in [
        config.format,
        PcmFormat {
            sample_type: PcmType::UnsignedInteger(8),
            ..config.format
        },
        PcmFormat {
            sample_type: PcmType::SignedInteger(16),
            byte_order: PcmByteOrder::BigEndian,
        },
        PcmFormat {
            sample_type: PcmType::FixedPoint(32, 16),
            ..config.format
        },
    ] {
        let config = AudioConfig { format, ..config };
        let mut output = playback(config);
        assert_eq!(output.info().into_result().unwrap().state, AudioState::Paused);
        let bytes = pcm(config, 128, 0.25);
        output.write_f32(&[0.25; 256]).unwrap();
        assert_eq!(output.info().into_result().unwrap().queued_frames(), 128);
        assert_eq!(
            output.write(NcCopyFromBufferOffset::new(0, &pcm(config, 1, 0.))),
            neocogi_com_sdk::ComResult::Err(AUDIO_E_LIMIT)
        );
        assert_eq!(output.info().into_result().unwrap().queued_frames(), 128);
        assert_eq!(
            output.write(NcCopyFromBufferOffset::new(1, &bytes)),
            neocogi_com_sdk::ComResult::Err(NC_E_INVALID_ARG)
        );
        if matches!(format.sample_type, PcmType::FloatingPoint(_)) {
            let invalid: Vec<_> = [0f32, f32::NAN].iter().flat_map(|sample| sample.to_le_bytes()).collect();
            assert_eq!(
                output.write(NcCopyFromBufferOffset::new(0, &invalid)),
                neocogi_com_sdk::ComResult::Err(NC_E_INVALID_ARG)
            );
            assert_eq!(output.info().into_result().unwrap().queued_frames(), 128);
        }
        output.start().into_result().unwrap();
        output.start().into_result().unwrap();
        assert_eq!(output.clear(), neocogi_com_sdk::ComResult::Err(AUDIO_E_STATE));
        let deadline = Instant::now() + Duration::from_secs(2);
        while silent(output.info().into_result().unwrap()) == 0 {
            assert!(Instant::now() < deadline, "dummy playback callback did not run");
            std::thread::sleep(Duration::from_millis(5));
        }
        output.pause().into_result().unwrap();
        output.pause().into_result().unwrap();
        output.clear().into_result().unwrap();
        assert_eq!(output.info().into_result().unwrap().queued_frames(), 0);
        output.close().into_result().unwrap();
        output.close().into_result().unwrap();
        assert_eq!(output.info().into_result().unwrap().state, AudioState::Closed);
        assert!(silent(output.info().into_result().unwrap()) > 0);
        assert_eq!(
            output.write(NcCopyFromBufferOffset::new(0, &bytes)),
            neocogi_com_sdk::ComResult::Err(AUDIO_E_STATE)
        );
        assert_eq!(output.start(), neocogi_com_sdk::ComResult::Err(AUDIO_E_STATE));
    }
    let mut cancelled = open(AudioDirection::Playback, config).unwrap();
    cancelled.cancel().into_result().unwrap();
    assert_eq!(cancelled.poll().into_result().unwrap(), AudioOpenState::Cancelled);
    assert_eq!(cancelled.take_playback().into_result().err().unwrap(), AUDIO_E_STATE);
    let mut request = open(AudioDirection::Capture, config).unwrap();
    assert_eq!(request.take_playback().into_result().err().unwrap(), NC_E_NOINTERFACE);
    let mut capture = request.take_capture().into_result().unwrap();
    assert_eq!(capture.query_ref::<IAudioPlaybackAbi>().err().unwrap(), NC_E_NOINTERFACE);
    drop(request);
    let mut bytes = NcOutputBuffer::<u8>::new();
    assert_eq!(capture.read(bytes.output(0, 1024)).into_result().unwrap(), 0);
    capture.start().into_result().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while dropped(capture.info().into_result().unwrap()) == 0 {
        assert!(Instant::now() < deadline, "dummy capture callback did not run");
        std::thread::sleep(Duration::from_millis(5));
    }
    capture.pause().into_result().unwrap();
    let queued = capture.info().into_result().unwrap().queued_frames();
    assert_eq!(queued, 128);
    assert_eq!(capture.read(bytes.output(1, 16)), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(capture.read(bytes.output(0, 3)), ComResult::Err(NC_E_INVALID_ARG));
    assert_eq!(capture.info().into_result().unwrap().queued_frames(), queued);
    let frames = capture.read(bytes.output(0, 512)).into_result().unwrap();
    assert_eq!(frames, 64);
    assert_eq!(bytes.as_slice().len(), frames as usize * 8);
    for sample in bytes.as_slice().as_chunks::<4>().0 {
        config.format.decode(sample).unwrap();
    }
    assert_eq!(capture.read_f32(64).unwrap().len(), 128);
    capture.clear().into_result().unwrap();
    assert_eq!(capture.info().into_result().unwrap().queued_frames(), 0);
    capture.close().into_result().unwrap();
    capture.close().into_result().unwrap();
    assert_eq!(capture.info().into_result().unwrap().state, AudioState::Closed);
    assert_eq!(capture.read(bytes.output(0, 8)), ComResult::Err(AUDIO_E_STATE));
    let mut invalid = open(AudioDirection::Capture, AudioConfig { sample_rate: 0, ..config }).unwrap();
    assert_eq!(invalid.poll().into_result().unwrap(), AudioOpenState::Failed(NC_E_INVALID_ARG.code()));
    let text = invalid.message().into_result().unwrap();
    assert_eq!(invalid.take_capture().into_result().err().unwrap(), NC_E_INVALID_ARG);
    for _ in 0..2 {
        invalid.cancel().into_result().unwrap();
        assert_eq!(invalid.poll().into_result().unwrap(), AudioOpenState::Failed(NC_E_INVALID_ARG.code()));
        assert_eq!(invalid.message().into_result().unwrap().to_string().unwrap(), text.to_string().unwrap());
    }
    drop(invalid);
    assert!(text.to_string().unwrap().contains("invalid PCM"));
}

/// Unavailable native drivers report owned per-request text without needing video initialization.
#[test]
fn unavailable_audio_driver_has_owned_diagnostic() {
    const CHILD: &str = "NEOCOGI_AUDIO_FAILURE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "unavailable_audio_driver_has_owned_diagnostic", "--nocapture"])
            .env(CHILD, "1")
            .env("SDL_AUDIODRIVER", "neocogi-unavailable-audio-driver")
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
    let _runtime = neocogi_com_host::initialize_runtime();
    let mut failed = open(AudioDirection::Playback, AudioConfig::stereo()).unwrap();
    let capabilities = neocogi_platform::audio::capabilities().unwrap().info().into_result().unwrap();
    assert!(matches!(capabilities.playback, AudioSupport::Available { devices: AudioDeviceCount::Failed(status), .. } if status == AUDIO_E_BACKEND.code()));
    assert_eq!(failed.poll().into_result().unwrap(), AudioOpenState::Failed(AUDIO_E_BACKEND.code()));
    let text = failed.message().into_result().unwrap();
    drop(failed);
    assert!(text.to_string().unwrap().contains("neocogi-unavailable-audio-driver"));
}

/// Feed known float32 samples through SDL capture and the generated COM read.
/// The child owns the driver environment and the parent bounds device teardown.
#[test]
#[ignore = "requires the SDL disk audio driver"]
fn disk_capture_rounds_unsigned_half_steps_away_from_silence() {
    const CHILD: &str = "NEOCOGI_AUDIO_DISK_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("input.f32");
        let samples: Vec<_> = [-1.0f32, 1.0, -3.0, 3.0].into_iter().flat_map(|n| (n / 256.0).to_ne_bytes()).collect();
        std::fs::write(&input, samples.repeat(4096)).unwrap();
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "disk_capture_rounds_unsigned_half_steps_away_from_silence",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .env("SDL_AUDIODRIVER", "disk")
            .env("SDL_DISKAUDIOFILEIN", input)
            .env_remove("SDL_DISKAUDIODELAY")
            .current_dir(dir.path())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "disk capture exited with {status}");
                assert!(dir.path().join("completed").is_file(), "child did not exercise capture");
                return;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("SDL disk capture timed out");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let _runtime = neocogi_com_host::initialize_runtime();
    let config = AudioConfig {
        channels: AudioChannels::Mono,
        format: PcmFormat {
            sample_type: PcmType::UnsignedInteger(8),
            byte_order: PcmByteOrder::LittleEndian,
        },
        ..AudioConfig::stereo()
    };
    let mut request = open(AudioDirection::Capture, config).unwrap();
    let mut capture = request.take_capture().into_result().unwrap();
    capture.start().into_result().unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while capture.info().into_result().unwrap().queued_frames() < 4 {
        assert!(Instant::now() < deadline, "disk capture callback did not run");
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut out = NcOutputBuffer::<u8>::new();
    assert_eq!(capture.read(out.output(0, 4)).into_result().unwrap(), 4);
    assert_eq!(out.as_slice(), &[127, 129, 126, 130]);
    capture.close().into_result().unwrap();
    std::fs::File::create_new("completed").unwrap();
}
