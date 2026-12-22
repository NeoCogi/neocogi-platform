//! Actual browser audio acceptance. The repository runner supplies fake microphone/permission devices.
use super::*;
use crate::render::platform::PlatformAbi;
use js_sys::{Function, Promise};
use neocogi_com_sdk::{ComStringExt, NcOutputBuffer};
use wasm_bindgen::{JsCast, JsValue, prelude::wasm_bindgen};
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen(inline_js = "
let mediaResolve;
export function denyMedia() {
  const old = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  navigator.mediaDevices.getUserMedia = () => Promise.reject(new DOMException('synthetic audio permission denied', 'NotAllowedError'));
  return old;
}
export function restoreMedia(old) { navigator.mediaDevices.getUserMedia = old; }
export function gateMedia() {
  const old = navigator.mediaDevices.getUserMedia.bind(navigator.mediaDevices);
  const pending = new Promise(resolve => { mediaResolve = resolve; });
  navigator.mediaDevices.getUserMedia = () => pending;
  return old;
}
export async function releaseMedia(old) {
  navigator.mediaDevices.getUserMedia = old;
  const stream = await old({audio:true,video:false});
  const resolve = mediaResolve; mediaResolve = undefined; resolve(stream);
  return stream;
}
export function probeWorklet(mode) {
  const descriptor = Object.getOwnPropertyDescriptor(AudioContext.prototype, 'audioWorklet');
  const add = Worklet.prototype.addModule;
  const create = URL.createObjectURL;
  const revoke = URL.revokeObjectURL;
  const Node = globalThis.AudioWorkletNode;
  let url, created = 0, revoked = 0, nodes = 0, finishModule;
  globalThis.AudioWorkletNode = new Proxy(Node, {
    construct(target, argumentsList, newTarget) {
      nodes++;
      return Reflect.construct(target, argumentsList, newTarget);
    }
  });
  URL.createObjectURL = function (blob) {
    url = create.call(this, blob);
    created++;
    return url;
  };
  URL.revokeObjectURL = function (address) {
    if (url === address) revoked++;
    return revoke.call(this, address);
  };
  const failure = () => new Error('injected worklet ' + mode);
  if (mode === 'getter') {
    Object.defineProperty(AudioContext.prototype, 'audioWorklet', {configurable: true, get() { throw failure(); }});
  } else if (mode !== 'observe') {
    Worklet.prototype.addModule = function () {
      if (mode === 'throw') throw failure();
      if (mode === 'reject') return Promise.reject(failure());
      return new Promise((resolve, reject) => {
        finishModule = mode === 'resolve-late' ? resolve : () => reject(failure());
      });
    };
  }
  return {
    created() { return created; },
    revoked() { return revoked; },
    nodes() { return nodes; },
    pending() { return finishModule !== undefined; },
    async revokedFetch() {
      try { await fetch(url); return false; } catch { return true; }
    },
    settle() {
      if (finishModule) finishModule();
      finishModule = undefined;
    },
    restore() {
      this.settle();
      if (descriptor) Object.defineProperty(AudioContext.prototype, 'audioWorklet', descriptor);
      else delete AudioContext.prototype.audioWorklet;
      Worklet.prototype.addModule = add;
      globalThis.AudioWorkletNode = Node;
      URL.createObjectURL = create;
      URL.revokeObjectURL = revoke;
    }
  };
}
// Save own descriptors so inherited methods and throwing getters are restored exactly.
export function missingApi(name, mode) {
  const devices = navigator.mediaDevices;
  let calls = 0;
  const saved = [];
  function replace(object, key, descriptor) {
    saved.push([object, key, Object.getOwnPropertyDescriptor(object, key)]);
    Object.defineProperty(object, key, {configurable: true, ...descriptor});
  }
  replace(devices, 'getUserMedia', {value() { calls++; return Promise.reject(new Error('unexpected permission')); }});
  const owner = name === 'mediaDevices' ? navigator : name === 'getUserMedia' ? devices : globalThis;
  replace(owner, name, mode === 'throw' ? {get() {throw new Error('missing API');}} :
    {value: mode === 'null' ? null : mode === 'object' ? {} : undefined});
  return () => {
    for (const [object, key, descriptor] of saved.reverse()) {
      if (descriptor) Object.defineProperty(object, key, descriptor);
      else delete object[key];
    }
    return calls;
  };
}
export function probeControl() {
  const devices = navigator.mediaDevices;
  const getMedia = devices.getUserMedia;
  const Node = globalThis.AudioWorkletNode;
  const resume = AudioContext.prototype.resume;
  const suspend = AudioContext.prototype.suspend;
  const close = AudioContext.prototype.close;
  let track, node, context, settle, badPort = false, closeAttempts = 0;
  devices.getUserMedia = async function (...args) {
    const stream = await getMedia.apply(this, args);
    [track] = stream.getAudioTracks();
    return stream;
  };
  globalThis.AudioWorkletNode = new Proxy(Node, {
    construct(target, args, newTarget) {
      node = Reflect.construct(target, args, newTarget);
      context = args[0];
      if (badPort) Object.defineProperty(node, 'port', {get() { throw new Error('injected port getter'); }});
      return node;
    }
  });
  AudioContext.prototype.close = function () {
    if (this === context) closeAttempts++;
    return close.call(this);
  };
  return {
    hold(method) {
      AudioContext.prototype[method] = function () {
        return new Promise((resolve, reject) => {
          settle = fail => fail ? reject(new Error('injected audio ' + method)) : resolve();
        });
      };
    },
    finish(fail) {
      if (!settle) throw new Error('no pending control');
      const finish = settle; settle = undefined; finish(fail);
    },
    connected() { return !!node; },
    failPort() { badPort = true; },
    failDuringSend() {
      node.port.postMessage = () => this.processorFailure();
    },
    failSend(release) {
      const port = node.port;
      // Seed one complete stereo frame without starting the microphone.
      if (release) port.onmessage(new MessageEvent('message', {data: [12, 0, [new Float32Array(2), 0]]}));
      port.postMessage = () => {throw new Error('injected send failure');};
    },
    processorFailure() { node.onprocessorerror.call(node, new Event('processorerror')); },
    trackState() { return track.readyState; },
    closeAttempts() { return closeAttempts; },
    restore() {
      if (settle) this.finish(false);
      devices.getUserMedia = getMedia;
      globalThis.AudioWorkletNode = Node;
      AudioContext.prototype.resume = resume;
      AudioContext.prototype.suspend = suspend;
      AudioContext.prototype.close = close;
    }
  };
}
")]
extern "C" {
    /// Owns the injected module failure and the browser's actual URL observations.
    type WorkletProbe;
    #[wasm_bindgen(js_name = probeWorklet)]
    fn probe_worklet(mode: &str) -> WorkletProbe;
    #[wasm_bindgen(method)]
    fn created(this: &WorkletProbe) -> u32;
    #[wasm_bindgen(method)]
    fn revoked(this: &WorkletProbe) -> u32;
    /// Observe even attempted construction when a late mock completion did not load a real module.
    #[wasm_bindgen(method)]
    fn nodes(this: &WorkletProbe) -> u32;
    #[wasm_bindgen(method)]
    fn pending(this: &WorkletProbe) -> bool;
    #[wasm_bindgen(method, js_name = revokedFetch)]
    fn revoked_fetch(this: &WorkletProbe) -> Promise;
    #[wasm_bindgen(method)]
    fn settle(this: &WorkletProbe);
    #[wasm_bindgen(method)]
    fn restore(this: &WorkletProbe);
    /// Replace permission with an explicit rejection, retaining the exact callable for restoration.
    #[wasm_bindgen(js_name = denyMedia)]
    fn deny_media() -> Function;
    /// Restore the browser API after one isolated permission regression.
    #[wasm_bindgen(js_name = restoreMedia)]
    fn restore_media(previous: &Function);
    /// Hold permission unresolved so cancellation can precede an eventual successful grant.
    #[wasm_bindgen(js_name = gateMedia)]
    fn gate_media() -> Function;
    /// Complete held permission using the browser's real fake-device implementation.
    #[wasm_bindgen(js_name = releaseMedia)]
    fn release_media(previous: &Function) -> Promise;
    /// Install one missing prerequisite and return the restore function and permission counter.
    #[wasm_bindgen(js_name = missingApi)]
    fn missing_api(name: &str, mode: &str) -> Function;
    /// Records real graph/track cleanup while settling one intercepted browser control.
    type ControlProbe;
    #[wasm_bindgen(js_name = probeControl)]
    fn probe_control() -> ControlProbe;
    #[wasm_bindgen(method)]
    fn hold(this: &ControlProbe, method: &str);
    #[wasm_bindgen(method)]
    fn finish(this: &ControlProbe, fail: bool);
    #[wasm_bindgen(method)]
    fn connected(this: &ControlProbe) -> bool;
    #[wasm_bindgen(method, js_name = failPort)]
    fn fail_port(this: &ControlProbe);
    #[wasm_bindgen(method, js_name = failDuringSend)]
    fn fail_during_send(this: &ControlProbe);
    #[wasm_bindgen(method, js_name = failSend)]
    fn fail_send(this: &ControlProbe, release: bool);
    #[wasm_bindgen(method, js_name = processorFailure)]
    fn processor_failure(this: &ControlProbe);
    #[wasm_bindgen(method, js_name = trackState)]
    fn track_state(this: &ControlProbe) -> String;
    #[wasm_bindgen(method, js_name = closeAttempts)]
    fn close_attempts(this: &ControlProbe) -> u32;
    #[wasm_bindgen(method, js_name = restore)]
    fn restore_control(this: &ControlProbe);
}

/// Restores patched browser functions even if an assertion returns a failure.
struct ScopedWorkletProbe(WorkletProbe);

impl Drop for ScopedWorkletProbe {
    fn drop(&mut self) {
        self.0.restore();
    }
}

/// Scope patched APIs to one graph and restore them even on a failed assertion.
struct ScopedControlProbe(ControlProbe);
impl Drop for ScopedControlProbe {
    fn drop(&mut self) {
        self.0.restore_control();
    }
}

/// Yield to actual browser message/promise delivery between bounded acceptance polls.
pub(super) async fn tick() -> Result<(), JsValue> {
    let promise = Promise::new(&mut |resolve, _| {
        web_sys::window()
            .expect("browser fixture")
            .set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, 10)
            .expect("timer");
    });
    JsFuture::from(promise).await?;
    Ok(())
}
/// Map status failures to diagnostic strings the browser runner's FAIL element can preserve.
fn status(status: NcStatus) -> JsValue {
    JsValue::from_str(&status.to_string())
}
/// An assertion remains a rejected JS promise rather than an opaque Wasm abort.
fn ensure(condition: bool, message: &str) -> Result<(), JsValue> {
    if condition { Ok(()) } else { Err(JsValue::from_str(message)) }
}

/// Wait for one construction transaction without mutating its ownership on pending/error phases.
async fn ready(request: &mut IAudioOpenRequestWrapper) -> Result<(), JsValue> {
    for _ in 0..2000 {
        match request.poll().into_result().map_err(status)? {
            AudioOpenState::Ready => return Ok(()),
            AudioOpenState::Failed(code) => {
                return Err(JsValue::from_str(&format!(
                    "audio open {code}: {}",
                    request.message().into_result().map_err(status)?.to_string().map_err(status)?
                )));
            }
            AudioOpenState::Pending => tick().await?,
            _ => return Err("audio request unexpectedly terminal".into()),
        }
    }
    Err("audio open timed out".into())
}

/// Calls the generated request API and checks URL ownership on every module exit.
async fn worklet_module_cleanup(platform: &ComArc<PlatformAbi>, config: AudioConfig) -> Result<(), JsValue> {
    for mode in ["getter", "throw", "reject"] {
        let probe = ScopedWorkletProbe(probe_worklet(mode));
        let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().map_err(status)?;
        let Err(failure) = ready(&mut request).await else {
            return Err("module failure must reject the audio open".into());
        };
        ensure(
            failure.as_string().is_some_and(|s| s.contains(&format!("injected worklet {mode}"))),
            "module failure lost its diagnostic",
        )?;
        let expected = u32::from(mode != "getter");
        ensure(probe.0.created() == expected && probe.0.revoked() == expected, "module failure left a live URL")?;
    }
    for (mode, cancel) in [("resolve-late", true), ("reject-late", false)] {
        let probe = ScopedWorkletProbe(probe_worklet(mode));
        let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().map_err(status)?;
        for _ in 0..2000 {
            if probe.0.pending() {
                break;
            }
            tick().await?;
        }
        ensure(probe.0.pending() && probe.0.created() == 1, "worklet load never entered the pending gate")?;
        let retained = if cancel {
            request.cancel().into_result().map_err(status)?;
            ensure(
                request.poll().into_result().map_err(status)? == AudioOpenState::Cancelled,
                "cancel failed to retire the request",
            )?;
            Some(request)
        } else {
            drop(request);
            None
        };
        ensure(probe.0.revoked() == 1, "pending retirement did not revoke the URL")?;
        let unavailable = JsFuture::from(probe.0.revoked_fetch()).await?.as_bool().unwrap_or(false);
        ensure(unavailable, "a new fetch could still read the revoked worklet module")?;
        probe.0.settle();
        tick().await?;
        ensure(probe.0.revoked() == 1, "late module completion revoked the URL twice")?;
        ensure(probe.0.nodes() == 0, "late module completion constructed an audio node")?;
        if let Some(mut request) = retained {
            ensure(
                request.poll().into_result().map_err(status)? == AudioOpenState::Cancelled,
                "late success reopened the request",
            )?;
        }
    }
    Ok(())
}

/// API snapshots are advisory. Every open must recheck prerequisites before permission.
async fn unavailable_apis(platform: &ComArc<PlatformAbi>, config: AudioConfig) -> Result<(), JsValue> {
    let original = platform.audio_capabilities().into_result().map_err(status)?;
    for name in ["AudioContext", "AudioWorkletNode", "mediaDevices", "getUserMedia"] {
        for mode in ["undefined", "null", "object", "throw"] {
            let restore = missing_api(name, mode);
            let result = async {
                let snapshot = platform.audio_capabilities().into_result().map_err(status)?;
                let info = snapshot.info().into_result().map_err(status)?;
                let playback = matches!(name, "mediaDevices" | "getUserMedia");
                ensure(
                    matches!(info.playback, AudioSupport::Available { .. }) == playback,
                    "wrong playback availability",
                )?;
                ensure(info.capture == AudioSupport::Unavailable, "missing API advertised capture")?;
                let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
                ensure(ready(&mut request).await.is_err(), "missing prerequisite allowed capture")?;
                ensure(
                    request.poll().into_result().map_err(status)? == AudioOpenState::Failed(AUDIO_E_BACKEND.code()),
                    "wrong prerequisite failure",
                )?;
                Ok::<_, JsValue>(snapshot)
            }
            .await;
            let calls = restore.call0(&JsValue::NULL)?;
            ensure(calls.as_f64() == Some(0.), "unsupported capture requested permission")?;
            ensure(
                result?.info().into_result().map_err(status)?.capture == AudioSupport::Unavailable,
                "snapshot changed after restoration",
            )?;
        }
    }
    ensure(
        matches!(original.info().into_result().map_err(status)?.capture, AudioSupport::Available { .. }),
        "snapshot lost capture",
    )
}

/// A fault before transfer belongs to the request even between polls or during cancellation.
async fn untaken_failures(platform: &ComArc<PlatformAbi>, config: AudioConfig) -> Result<(), JsValue> {
    for direction in [AudioDirection::Capture, AudioDirection::Playback] {
        for observe in ["cancel", "take", "poll"] {
            let probe = ScopedControlProbe(probe_control());
            let mut request = platform.open_audio(direction, config).into_result().map_err(status)?;
            if observe != "cancel" {
                ready(&mut request).await?;
            } else {
                for _ in 0..2000 {
                    if probe.0.connected() {
                        break;
                    }
                    tick().await?;
                }
                ensure(probe.0.connected(), "worklet never connected")?;
            }
            probe.0.processor_failure();
            if observe == "cancel" {
                request.cancel().into_result().map_err(status)?;
            } else if observe == "poll" {
                ensure(
                    request.poll().into_result().map_err(status)? == AudioOpenState::Failed(AUDIO_E_BACKEND.code()),
                    "poll returned a stale ready stream",
                )?;
            }
            let failure = if direction == AudioDirection::Capture {
                request.take_capture().into_result().err()
            } else {
                request.take_playback().into_result().err()
            };
            ensure(failure == Some(AUDIO_E_BACKEND), "faulted stream escaped through take")?;
            request.cancel().into_result().map_err(status)?;
            ensure(
                request.poll().into_result().map_err(status)? == AudioOpenState::Failed(AUDIO_E_BACKEND.code()),
                "failed request lost state",
            )?;
            ensure(
                request.message().into_result().map_err(status)?.to_string().map_err(status)? == "audio worklet processing failed",
                "lost request failure",
            )?;
            ensure(probe.0.close_attempts() == 1, "failed request retired twice")?;
        }
    }
    Ok(())
}

/// Exercise every outbound transport path, including setup and a transferable write.
async fn transport_failures(platform: &ComArc<PlatformAbi>, config: AudioConfig) -> Result<(), JsValue> {
    {
        let probe = ScopedControlProbe(probe_control());
        probe.0.fail_port();
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
        ensure(ready(&mut request).await.is_err(), "port acquisition unexpectedly succeeded")?;
        ensure(
            request.message().into_result().map_err(status)?.to_string().map_err(status)? == "injected port getter",
            "port failure reason",
        )?;
        ensure(probe.0.track_state() == "ended" && probe.0.close_attempts() == 1, "port failure leaked graph")?;
    }
    for command in ["reset", "release", "stats"] {
        let probe = ScopedControlProbe(probe_control());
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
        ready(&mut request).await?;
        let mut capture = request.take_capture().into_result().map_err(status)?;
        probe.0.fail_send(command == "release");
        let mut bytes = NcOutputBuffer::<u8>::new();
        let failure = match command {
            "reset" => capture.clear().into_result().err(),
            "release" => capture.read(bytes.output(0, 8)).into_result().err(),
            _ => capture.info().into_result().err(),
        };
        ensure(failure == Some(AUDIO_E_BACKEND) && bytes.is_empty(), "failed command committed")?;
        ensure(
            probe.0.track_state() == "ended" && probe.0.close_attempts() == 1,
            "failed command left a live capture",
        )?;
        probe.0.processor_failure();
        ensure(
            capture.failure_message().into_result().map_err(status)?.to_string().map_err(status)? == "injected send failure",
            "send reason changed",
        )?;
        ensure(
            capture.info().into_result().map_err(status)?.state == AudioState::Failed(AUDIO_E_BACKEND.code()),
            "send failure was not terminal",
        )?;
    }
    for synchronous_fault in [false, true] {
        let probe = ScopedControlProbe(probe_control());
        let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().map_err(status)?;
        ready(&mut request).await?;
        let mut playback = request.take_playback().into_result().map_err(status)?;
        let expected = if synchronous_fault {
            probe.0.fail_during_send();
            "audio worklet processing failed"
        } else {
            probe.0.fail_send(false);
            "injected send failure"
        };
        ensure(
            playback.write(NcCopyFromBufferOffset::new(0, &[0; 8])).into_result().err() == Some(AUDIO_E_BACKEND),
            "write exception ignored",
        )?;
        ensure(
            probe.0.close_attempts() == 1 && playback.info().into_result().map_err(status)?.queued_frames() == 0,
            "write charged on failure",
        )?;
        ensure(
            playback.failure_message().into_result().map_err(status)?.to_string().map_err(status)? == expected,
            "wrong first write failure",
        )?;
    }
    Ok(())
}

/// Require physical capture cleanup before any subsequent call into the stream.
async fn control_failure_cleanup(platform: &ComArc<PlatformAbi>, config: AudioConfig) -> Result<(), JsValue> {
    for method in ["resume", "suspend"] {
        let probe = ScopedControlProbe(probe_control());
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
        ready(&mut request).await?;
        let mut capture = request.take_capture().into_result().map_err(status)?;
        if method == "suspend" {
            capture.start().into_result().map_err(status)?;
            phase(&mut capture, AudioState::Running).await?;
        }
        probe.0.hold(method);
        if method == "resume" {
            capture.start().into_result().map_err(status)?;
        } else {
            capture.pause().into_result().map_err(status)?;
        }
        ensure(probe.0.track_state() == "live", "fake microphone must be live before control rejection")?;
        probe.0.finish(true);
        tick().await?;
        ensure(probe.0.track_state() == "ended", "rejected audio control left microphone live until polling")?;
        probe.0.processor_failure();
        let cause = capture.failure_message().into_result().map_err(status)?.to_string().map_err(status)?;
        ensure(cause == format!("injected audio {method}"), "read-only audio diagnostic lost the first failure")?;
        ensure(
            capture.info().into_result().map_err(status)?.state == AudioState::Failed(AUDIO_E_BACKEND.code()),
            "control did not enter Failed",
        )?;
        capture.close().into_result().map_err(status)?;
        ensure(probe.0.close_attempts() == 1, "competing failure or close retired the same graph twice")?;
    }

    for settle_as_failure in [false, true] {
        let probe = ScopedControlProbe(probe_control());
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
        ready(&mut request).await?;
        let mut capture = request.take_capture().into_result().map_err(status)?;
        probe.0.hold("resume");
        capture.start().into_result().map_err(status)?;
        probe.0.processor_failure();
        probe.0.finish(settle_as_failure);
        tick().await?;
        let cause = capture.failure_message().into_result().map_err(status)?.to_string().map_err(status)?;
        ensure(
            cause == "audio worklet processing failed",
            &format!("late control displaced the processor failure: {cause:?}"),
        )?;
        ensure(
            capture.info().into_result().map_err(status)?.state == AudioState::Failed(AUDIO_E_BACKEND.code()),
            "late control reopened capture",
        )?;
        ensure(
            probe.0.track_state() == "ended" && probe.0.close_attempts() == 1,
            "processor failure retained the capture graph",
        )?;
    }

    for close in [true, false] {
        let probe = ScopedControlProbe(probe_control());
        let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
        ready(&mut request).await?;
        let mut capture = request.take_capture().into_result().map_err(status)?;
        probe.0.hold("resume");
        capture.start().into_result().map_err(status)?;
        let retained = if close {
            capture.close().into_result().map_err(status)?;
            Some(capture)
        } else {
            drop(capture);
            None
        };
        ensure(probe.0.track_state() == "ended", "retiring pending capture left the track live")?;
        probe.0.finish(!close);
        tick().await?;
        if let Some(mut capture) = retained {
            ensure(
                capture.info().into_result().map_err(status)?.state == AudioState::Closed,
                "late completion reopened closed capture",
            )?;
            ensure(
                capture.failure_message().into_result().map_err(status)?.to_string().map_err(status)?.is_empty(),
                "close acquired a late failure",
            )?;
        }
        ensure(probe.0.close_attempts() == 1, "late completion attempted to close the retired graph")?;
    }

    let probe = ScopedControlProbe(probe_control());
    let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().map_err(status)?;
    ready(&mut request).await?;
    let mut playback = request.take_playback().into_result().map_err(status)?;
    probe.0.hold("resume");
    playback.start().into_result().map_err(status)?;
    probe.0.finish(true);
    tick().await?;
    ensure(probe.0.close_attempts() == 1, "playback context survived rejected control until polling")?;
    let cause = playback.failure_message().into_result().map_err(status)?.to_string().map_err(status)?;
    ensure(cause == "injected audio resume", "playback lost the failure diagnostic")
}

/// Observe exact control completion through the generated inherited stream wrapper.
async fn phase(stream: &mut IAudioStreamWrapper, target: AudioState) -> Result<(), JsValue> {
    for _ in 0..2000 {
        let info = stream.info().into_result().map_err(status)?;
        if info.state == target {
            return Ok(());
        }
        if let AudioState::Failed(code) = info.state {
            return Err(JsValue::from_str(&format!(
                "audio control {code}: {}",
                stream.failure_message().into_result().map_err(status)?.to_string().map_err(status)?
            )));
        }
        tick().await?;
    }
    Err(JsValue::from_str(&format!("audio phase {target:?} timed out")))
}

/// Exercises browser audio through the platform root acquired from the linked host.
pub async fn run(platform: ComArc<PlatformAbi>) -> Result<(), JsValue> {
    let capabilities = platform.audio_capabilities().into_result().map_err(status)?;
    let info = capabilities.info().into_result().map_err(status)?;
    ensure(info.backend == AudioBackend::WebAudio, "wrong browser audio backend")?;
    ensure(
        matches!(
            info.capture,
            AudioSupport::Available {
                access: AudioAccess::BrowserMicrophone,
                ..
            }
        ),
        "browser capture unavailable",
    )?;
    ensure(
        capabilities.supported_pcm_types().map_err(status)?.contains(&PcmType::FixedPoint(32, 16)),
        "fixed-point capability missing",
    )?;
    let config = AudioConfig {
        capacity_frames: 128,
        ..AudioConfig::stereo()
    };
    ensure(capabilities.supports_config(config).map_err(status)?, "default audio config unsupported")?;
    unavailable_apis(&platform, config).await?;
    worklet_module_cleanup(&platform, config).await?;
    untaken_failures(&platform, config).await?;
    transport_failures(&platform, config).await?;
    control_failure_cleanup(&platform, config).await?;
    let mut request = platform.open_audio(AudioDirection::Playback, config).into_result().map_err(status)?;
    {
        let probe = ScopedWorkletProbe(probe_worklet("observe"));
        ready(&mut request).await?;
        ensure(
            probe.0.created() == 1 && probe.0.revoked() == 1 && probe.0.nodes() == 1,
            "successful audio open did not retire its URL before publishing the node",
        )?;
    }
    ensure(
        request.take_capture().into_result().err() == Some(NC_E_NOINTERFACE),
        "playback request leaked capture authority",
    )?;
    let mut playback = request.take_playback().into_result().map_err(status)?;
    ensure(playback.query_ref::<IAudioCaptureAbi>().is_err(), "playback QI leaked capture")?;
    let pcm = vec![0; 128 * 2 * 4];
    playback.write(NcCopyFromBufferOffset::new(0, &pcm)).into_result().map_err(status)?;
    ensure(
        playback.info().into_result().map_err(status)?.queued_frames() == 128,
        "playback admission lost frames",
    )?;
    ensure(
        playback.write(NcCopyFromBufferOffset::new(0, &[0; 8])) == neocogi_com_sdk::ComResult::Err(AUDIO_E_LIMIT),
        "playback capacity was exceeded",
    )?;
    playback.start().into_result().map_err(status)?;
    phase(&mut playback, AudioState::Running).await?;
    for _ in 0..2000 {
        if playback.info().into_result().map_err(status)?.queued_frames() == 0 {
            break;
        }
        tick().await?;
    }
    ensure(
        playback.info().into_result().map_err(status)?.queued_frames() == 0,
        "audio worklet did not consume PCM",
    )?;
    playback.pause().into_result().map_err(status)?;
    phase(&mut playback, AudioState::Paused).await?;
    playback.clear().into_result().map_err(status)?;
    phase(&mut playback, AudioState::Paused).await?;
    playback.close().into_result().map_err(status)?;
    playback.close().into_result().map_err(status)?;
    ensure(
        playback.info().into_result().map_err(status)?.state == AudioState::Closed,
        "playback close not terminal",
    )?;

    let previous = deny_media();
    let mut denied = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
    let outcome = ready(&mut denied).await;
    restore_media(&previous);
    ensure(outcome.is_err(), "denied microphone permission unexpectedly opened")?;
    let diagnostic = denied.message().into_result().map_err(status)?;
    drop(denied);
    ensure(
        diagnostic.to_string().map_err(status)?.contains("synthetic audio permission denied"),
        "permission failure lost its owned diagnostic",
    )?;

    let previous = gate_media();
    let mut cancelled = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
    tick().await?;
    cancelled.cancel().into_result().map_err(status)?;
    let media = JsFuture::from(release_media(&previous)).await?.dyn_into::<web_sys::MediaStream>()?;
    for _ in 0..2000 {
        let ended = media
            .get_tracks()
            .iter()
            .all(|track| track.unchecked_into::<web_sys::MediaStreamTrack>().ready_state() == web_sys::MediaStreamTrackState::Ended);
        if ended {
            break;
        }
        tick().await?;
    }
    ensure(
        cancelled.poll().into_result().map_err(status)? == AudioOpenState::Cancelled,
        "late permission changed a cancelled request",
    )?;
    ensure(
        media
            .get_tracks()
            .iter()
            .all(|track| track.unchecked_into::<web_sys::MediaStreamTrack>().ready_state() == web_sys::MediaStreamTrackState::Ended),
        "cancelled permission leaked microphone tracks",
    )?;

    let config = AudioConfig {
        format: PcmFormat {
            sample_type: PcmType::SignedInteger(16),
            byte_order: PcmByteOrder::BigEndian,
        },
        channels: AudioChannels::Mono,
        capacity_frames: 256,
        ..config
    };
    let mut request = platform.open_audio(AudioDirection::Capture, config).into_result().map_err(status)?;
    ready(&mut request).await?;
    let mut capture = request.take_capture().into_result().map_err(status)?;
    ensure(capture.query_ref::<IAudioPlaybackAbi>().is_err(), "capture QI leaked output")?;
    capture.start().into_result().map_err(status)?;
    phase(&mut capture, AudioState::Running).await?;
    for _ in 0..2000 {
        if capture.info().into_result().map_err(status)?.queued_frames() != 0 {
            break;
        }
        tick().await?;
    }
    capture.pause().into_result().map_err(status)?;
    phase(&mut capture, AudioState::Paused).await?;
    let info = capture.info().into_result().map_err(status)?;
    ensure(info.queued_frames() > 0 && info.queued_frames() <= 256, "capture did not deliver bounded PCM")?;
    let mut output = NcOutputBuffer::<u8>::new();
    let frames = capture.read(output.output(0, 256)).into_result().map_err(status)?;
    ensure(
        frames > 0 && frames <= 128 && output.len() == frames as usize * 2,
        "capture output prefix/count invalid",
    )?;
    for sample in output.as_slice().as_chunks::<2>().0 {
        config.format.decode(sample).map_err(status)?;
    }
    capture.clear().into_result().map_err(status)?;
    phase(&mut capture, AudioState::Paused).await?;
    ensure(
        capture.info().into_result().map_err(status)?.queued_frames() == 0,
        "capture reset retained old generation",
    )?;
    capture.close().into_result().map_err(status)?;
    capture.close().into_result().map_err(status)?;
    super::browser::verify_drop_cleanup().await?;
    Ok(())
}
