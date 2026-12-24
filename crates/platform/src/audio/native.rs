//! SDL callback ownership. Only SDL's required device lock crosses the application/audio-thread boundary.
use super::*;
use sdl2::audio::{AudioCallback, AudioDevice, AudioSpecDesired};
use std::collections::VecDeque;

/// Preallocated callback-owned PCM; no Rust allocation, COM or application call occurs in a callback.
struct Pcm {
    /// Interleaved complete frames with a fixed logical capacity.
    samples: VecDeque<f32>,
    /// Immutable application-side layout and queue limit.
    config: AudioConfig,
    /// Newest capture frames discarded on capacity exhaustion.
    dropped: u64,
    /// Output frames replaced by silence on queue starvation.
    silent: u64,
}
impl Pcm {
    /// Reserve all callback storage before opening/starting the native device.
    fn new(config: AudioConfig) -> Result<Self, AudioError> {
        let mut samples = VecDeque::new();
        samples
            .try_reserve_exact(config.capacity_frames as usize * config.channels.count() as usize)
            .map_err(|error| AudioError::new(AUDIO_E_LIMIT, error.to_string()))?;
        Ok(Self { samples, config, dropped: 0, silent: 0 })
    }
    /// Count whole retained frames; all producers and consumers preserve channel alignment.
    fn frames(&self) -> usize {
        self.samples.len() / self.config.channels.count() as usize
    }
    /// Render available frames and initialize every remaining native output sample to silence.
    fn playback(&mut self, output: &mut [f32]) {
        let available = self.samples.len().min(output.len());
        for sample in &mut output[..available] {
            *sample = self.samples.pop_front().expect("counted PCM sample");
        }
        output[available..].fill(0.);
        self.silent = self
            .silent
            .saturating_add(((output.len() - available) / self.config.channels.count() as usize) as u64);
    }
    /// Retain complete normalized frames only; excess newest frames are dropped without reallocating.
    fn capture(&mut self, input: &[f32]) {
        let channels = self.config.channels.count() as usize;
        let available = (self.config.capacity_frames as usize - self.frames()).min(input.len() / channels);
        self.samples.extend(
            input[..available * channels]
                .iter()
                .map(|sample| if sample.is_finite() { sample.clamp(-1., 1.) } else { 0. }),
        );
        self.dropped = self.dropped.saturating_add((input.len() / channels - available) as u64);
    }
}

/// Playback callback owns its queue; the application borrows it only while SDL stops callback access.
struct Output(Pcm);
impl AudioCallback for Output {
    type Channel = f32;
    fn callback(&mut self, output: &mut [f32]) {
        self.0.playback(output);
    }
}
/// The capture callback copies samples into the bounded queue before SDL reuses its input buffer.
struct Input(Pcm);
impl AudioCallback for Input {
    type Channel = f32;
    fn callback(&mut self, input: &mut [f32]) {
        self.0.capture(input);
    }
}

/// A typed native device owns both its callback and SDL audio-subsystem guard.
struct Native<C: AudioCallback> {
    /// Taken exactly once by explicit close, cancellation, or final owner destruction.
    device: Option<AudioDevice<C>>,
    /// Stable PCM request, retained for metadata after close.
    config: AudioConfig,
    /// Application-side lifecycle, with synchronous native start/pause.
    state: AudioState,
    /// Final counters retained after native device destruction.
    counters: (u64, u64),
}

impl<C: AudioCallback> Native<C> {
    /// Assume ownership before inspecting the negotiated format. A failed
    /// admission follows the same ordered shutdown as an untaken request.
    fn new(device: AudioDevice<C>, config: AudioConfig) -> Result<Self, AudioError> {
        let native = Self {
            device: Some(device),
            config,
            state: AudioState::Paused,
            counters: (0, 0),
        };
        let obtained = native.device.as_ref().expect("just opened").spec();
        check_spec(config, obtained)?;
        Ok(native)
    }

    /// Close the device while its SDL audio subsystem guard is still live.
    /// In sdl2 0.38 ordinary field destruction drops the guard first, which can
    /// shut down the last device before its ID is closed. The consuming API
    /// closes the ID first and returns the callback after the audio thread stops.
    fn close_device(&mut self) -> Option<C> {
        self.device.take().map(AudioDevice::close_and_get_callback)
    }
}

impl<C: AudioCallback> Drop for Native<C> {
    /// Untaken requests and unclosed streams have the same shutdown ordering.
    fn drop(&mut self) {
        drop(self.close_device());
    }
}

/// Playback owner is distinct from capture at both Rust and COM boundaries.
pub(super) struct Playback(Native<Output>);
/// Capture owner retains microphone lifetime without exposing native handles.
pub(super) struct Capture(Native<Input>);

/// SDL enumeration initializes only the audio subsystem; lack of enumeration does not erase codec support.
pub(super) fn capabilities() -> AudioCapabilities {
    let mut capabilities = AudioCapabilities::portable(AudioBackend::Sdl);
    match sdl2::init().and_then(|sdl| sdl.audio()) {
        Ok(audio) => {
            capabilities.playback = AudioSupport::Available {
                devices: audio.num_audio_playback_devices().map_or(AudioDeviceCount::Unknown, AudioDeviceCount::Known),
                access: AudioAccess::System,
            };
            capabilities.capture = AudioSupport::Available {
                devices: audio.num_audio_capture_devices().map_or(AudioDeviceCount::Unknown, AudioDeviceCount::Known),
                access: AudioAccess::System,
            };
        }
        Err(_) => {
            let unavailable = AudioSupport::Available {
                devices: AudioDeviceCount::Failed(AUDIO_E_BACKEND.code()),
                access: AudioAccess::System,
            };
            capabilities.playback = unavailable;
            capabilities.capture = unavailable;
        }
    }
    capabilities
}

/// A validated queue has at least 128 frames. SDL requests a power of two
/// and holds the callback lock for the entire transfer in either direction.
fn callback_frames(capacity: u32) -> u16 {
    (1_u32 << capacity.min(512).ilog2()) as u16
}

/// An alternate quantum is usable if a single callback still fits. The
/// application PCM layout and time base cannot change during negotiation.
fn check_spec(config: AudioConfig, spec: &sdl2::audio::AudioSpec) -> Result<(), AudioError> {
    if spec.samples == 0
        || u32::from(spec.samples) > config.capacity_frames
        || spec.freq != config.sample_rate as i32
        || spec.channels != config.channels.count() as u8
    {
        return Err(AudioError::new(
            AUDIO_E_BACKEND,
            format!(
                "SDL requested {} Hz, {} channels, {} frames (capacity {}), obtained {} Hz, {} channels, {} frames",
                config.sample_rate,
                config.channels.count(),
                callback_frames(config.capacity_frames),
                config.capacity_frames,
                spec.freq,
                spec.channels,
                spec.samples
            ),
        ));
    }
    Ok(())
}

/// Open SDL audio alone: no video subsystem, event pump, native window or graphics API is initialized.
pub(super) fn open(direction: AudioDirection, config: AudioConfig) -> RequestState {
    let result = (|| -> Result<Stream, AudioError> {
        let pcm = Pcm::new(config)?;
        let sdl = sdl2::init().map_err(|error| AudioError::new(AUDIO_E_BACKEND, error))?;
        let audio = sdl.audio().map_err(|error| AudioError::new(AUDIO_E_BACKEND, error))?;
        let desired = AudioSpecDesired {
            freq: Some(config.sample_rate as i32),
            channels: Some(config.channels.count() as u8),
            samples: Some(callback_frames(config.capacity_frames)),
        };
        if direction == AudioDirection::Playback {
            let device = audio
                .open_playback(None, &desired, |_| Output(pcm))
                .map_err(|error| AudioError::new(AUDIO_E_BACKEND, error))?;
            Ok(Stream::Playback(Playback(Native::new(device, config)?)))
        } else {
            let device = audio
                .open_capture(None, &desired, |_| Input(pcm))
                .map_err(|error| AudioError::new(AUDIO_E_BACKEND, error))?;
            Ok(Stream::Capture(Capture(Native::new(device, config)?)))
        }
    })();
    match result {
        Ok(stream) => RequestState::Ready(stream),
        Err(error) => RequestState::Failed(error),
    }
}

/// Forward typed queue access only while the SDL lock grants exclusive callback ownership.
macro_rules! native_controls {
    ($owner:ty, $capture:expr) => {
        impl Driver for $owner {
            fn config(&self) -> AudioConfig {
                self.0.config
            }
            fn info(&mut self) -> Result<AudioInfo, NcStatus> {
                let (queued_frames, dropped_frames, silent_frames) = if let Some(device) = &mut self.0.device {
                    let callback = device.lock();
                    (callback.0.frames() as u32, callback.0.dropped, callback.0.silent)
                } else {
                    (0, self.0.counters.0, self.0.counters.1)
                };
                Ok(AudioInfo {
                    config: self.0.config,
                    state: self.0.state,
                    queue: if $capture {
                        AudioQueueInfo::Capture { queued_frames, dropped_frames }
                    } else {
                        AudioQueueInfo::Playback { queued_frames, silent_frames }
                    },
                })
            }
            fn start(&mut self) -> Result<(), NcStatus> {
                let device = self.0.device.as_ref().ok_or(AUDIO_E_STATE)?;
                device.resume();
                self.0.state = AudioState::Running;
                Ok(())
            }
            fn pause(&mut self) -> Result<(), NcStatus> {
                let device = self.0.device.as_ref().ok_or(AUDIO_E_STATE)?;
                device.pause();
                self.0.state = AudioState::Paused;
                Ok(())
            }
            fn clear(&mut self) -> Result<(), NcStatus> {
                if self.0.state != AudioState::Paused {
                    return Err(AUDIO_E_STATE);
                }
                self.0.device.as_mut().ok_or(AUDIO_E_STATE)?.lock().0.samples.clear();
                Ok(())
            }
            fn close(&mut self) {
                if let Some(callback) = self.0.close_device() {
                    self.0.counters = (callback.0.dropped, callback.0.silent);
                }
                self.0.state = AudioState::Closed;
            }
            fn failure(&self) -> Option<AudioError> {
                None
            }
        }
    };
}
native_controls!(Playback, false);
native_controls!(Capture, true);

impl Playback {
    /// Admission precedes one bounded callback borrow; no partial PCM is committed on overflow.
    pub(super) fn write(&mut self, samples: &[f32]) -> Result<(), NcStatus> {
        let mut callback = self.0.device.as_mut().ok_or(AUDIO_E_STATE)?.lock();
        let frames = samples.len() / self.0.config.channels.count() as usize;
        if callback.0.frames() + frames > self.0.config.capacity_frames as usize {
            return Err(AUDIO_E_LIMIT);
        }
        callback.0.samples.extend(samples);
        Ok(())
    }
}
impl Capture {
    /// The validated writer admits a complete prefix before any callback-owned frame is consumed.
    pub(super) fn read(&mut self, output: &mut [f32]) -> Result<u32, NcStatus> {
        let mut callback = self.0.device.as_mut().ok_or(AUDIO_E_STATE)?.lock();
        let channels = self.0.config.channels.count() as usize;
        let frames = callback.0.frames().min(output.len() / channels);
        for sample in &mut output[..frames * channels] {
            *sample = callback.0.samples.pop_front().expect("counted capture frame");
        }
        Ok(frames as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// The first transfer fits even when no producer or consumer can run
    /// during the callback. A genuinely empty/full queue still counts loss.
    #[test]
    fn one_callback_fits_each_queue() {
        for (capacity_frames, count) in [(128, 128), (256, 256), (511, 256), (512, 512), (AudioConfig::stereo().capacity_frames, 512)] {
            assert_eq!(callback_frames(capacity_frames), count);
            for channels in [AudioChannels::Mono, AudioChannels::Stereo] {
                let config = AudioConfig {
                    capacity_frames,
                    channels,
                    ..AudioConfig::stereo()
                };
                let mut output = Output(Pcm::new(config).unwrap());
                let mut input = Input(Pcm::new(config).unwrap());
                let capacity = capacity_frames as usize * channels.count() as usize;
                output.0.samples.resize(capacity, 0.25);
                let mut samples = vec![f32::NAN; usize::from(count) * channels.count() as usize];
                output.callback(&mut samples);
                input.callback(&mut samples);
                assert!(samples.iter().all(|s| *s == 0.25));
                assert!(input.0.samples.iter().eq(&samples));
                assert_eq!(output.0.frames(), capacity_frames as usize - usize::from(count));
                assert_eq!(input.0.frames(), usize::from(count));
                assert_eq!((output.0.silent, input.0.dropped), (0, 0));
                output.0.samples.clear();
                input.0.samples.resize(capacity, 1.);
                input.callback(&mut samples);
                output.callback(&mut samples);
                assert_eq!((output.0.silent, input.0.dropped), (u64::from(count), u64::from(count)));
                assert!(samples.iter().all(|s| *s == 0.));
            }
        }
    }

    /// Open an actual device with a larger callback than a second request
    /// admits. Reopening immediately checks that rejection closed the ID.
    #[test]
    #[ignore = "requires SDL dummy audio support"]
    fn negotiated_callback_admission_and_shutdown() {
        use std::time::{Duration, Instant};
        const CHILD: &str = "NEOCOGI_AUDIO_NEGOTIATION_CHILD";
        if std::env::var_os(CHILD).is_none() {
            // SDL chooses a process-wide driver. Never change the other tests' environment.
            let dir = tempfile::tempdir().unwrap();
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "audio::native::tests::negotiated_callback_admission_and_shutdown",
                    "--include-ignored",
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .env("SDL_AUDIODRIVER", "dummy")
                .env("SDL_VIDEODRIVER", "neocogi-no-video-for-audio")
                .current_dir(dir.path())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "callback negotiation exited with {status}");
                    assert!(dir.path().join("completed").is_file(), "child did not finish negotiation");
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("SDL callback negotiation timed out");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        let sdl = sdl2::init().unwrap();
        let config = AudioConfig {
            capacity_frames: 511,
            ..AudioConfig::stereo()
        };
        let desired = AudioSpecDesired {
            freq: Some(48000),
            channels: Some(2),
            samples: Some(256),
        };
        let open_device = || {
            sdl.audio()
                .unwrap()
                .open_playback(None, &desired, |_| Output(Pcm::new(config).unwrap()))
                .unwrap()
        };
        let device = open_device();
        assert_eq!(device.subsystem().current_audio_driver(), "dummy");
        let spec = *device.spec();
        assert_eq!(spec.samples, 256);
        check_spec(config, &sdl2::audio::AudioSpec { samples: 128, ..spec }).unwrap();
        for bad in [
            sdl2::audio::AudioSpec { samples: 0, ..spec },
            sdl2::audio::AudioSpec { samples: 512, ..spec },
            sdl2::audio::AudioSpec { freq: 44100, ..spec },
            sdl2::audio::AudioSpec { channels: 1, ..spec },
        ] {
            assert_eq!(check_spec(config, &bad).unwrap_err().status, AUDIO_E_BACKEND);
        }
        sdl2::clear_error();
        let error = Native::new(device, AudioConfig { capacity_frames: 128, ..config }).err().unwrap();
        assert_eq!(error.status, AUDIO_E_BACKEND);
        assert!(error.message.contains("128") && error.message.contains("256"));
        assert_eq!(sdl2::get_error(), "");
        drop(Native::new(open_device(), config).unwrap());
        drop(sdl);
        std::fs::File::create_new("completed").unwrap();
    }

    /// Callbacks preserve channel ordering, initialize starvation output, drop newest overflow and allocate once.
    #[test]
    fn bounded_pcm_callbacks() {
        let mut pcm = Pcm::new(AudioConfig {
            capacity_frames: 128,
            ..AudioConfig::stereo()
        })
        .unwrap();
        let capacity = pcm.samples.capacity();
        pcm.samples.extend([1., -1., 0.5, -0.5]);
        let mut output = [f32::NAN; 6];
        pcm.playback(&mut output);
        assert_eq!(output, [1., -1., 0.5, -0.5, 0., 0.]);
        assert_eq!(pcm.silent, 1);
        pcm.capture(&[2., f32::NAN]);
        pcm.capture(&[0.25; 256]);
        assert_eq!(pcm.frames(), 128);
        assert_eq!(pcm.dropped, 1);
        assert_eq!(pcm.samples[0], 1.);
        assert_eq!(pcm.samples[1], 0.);
        assert_eq!(pcm.samples.capacity(), capacity);
    }
}
