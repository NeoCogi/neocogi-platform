//! An independent Platform feeds a staged viewer while retaining real graphics and file providers.
use super::*;
use neocogi_com_sdk::{ComRef, ComStringExt, NC_E_INVALID_ARG, NC_E_LOAD_FAILED};
use neocogi_platform_examples::{Application, Files, Source};
use std::path::Path;

#[com_object(persist = false, interfaces(Platform))]
/// A fixed real window issued through the normal one-shot creation report.
struct FixturePlatform {
    /// The shared Platform method must transfer this window only once.
    window: Cell<Option<ComBox<IPlatformWindowAbi>>>,
}
impl Platform for FixturePlatform {
    /// The viewer must not require audio services.
    fn audio_capabilities(&self) -> ComResult<ComArc<IAudioCapabilitiesAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    /// Audio is unavailable on this fixture.
    fn open_audio(&self, _: AudioDirection, _: AudioConfig) -> ComResult<ComBox<IAudioOpenRequestAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    /// The host chooses the actual drawable size independently of the request.
    fn create_window_result(&self, _: NcCopyFromBufferOffset<'_, u8>, _: Size) -> ComResult<ComBox<IWindowCreationResultAbi>, NcStatus> {
        ComResult::Ok(window_creation_result(self.window.take().ok_or_else(|| RENDER_E_STATE.into())))
    }
}

/// Run the deployed viewer and keep its diagnostic after releasing the session.
fn run(window: ComBox<IPlatformWindowAbi>, source: Source, asset: &Path) -> Result<u64, (NcStatus, String)> {
    let mut host = assembly::staged();
    let platform: ComArc<PlatformAbi> = ComArc::new(FixturePlatform { window: Cell::new(Some(window)) });
    let scene = launch::load_scene(&host.files(Files::Load(source)).unwrap(), asset).unwrap();
    let mut session = host.viewer().unwrap().prepare(scene.as_com_ref()).into_result().unwrap();
    let hdr = Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/Cannon_Exterior.hdr");
    let result = session
        .run(
            platform.as_com_ref(),
            NcCopyFromBufferOffset::new(0, b"session"),
            NcCopyFromBufferOffset::new(0, hdr.to_str().unwrap().as_bytes()),
            ViewerOptions {
                frames: 1,
                playback: Playback::Fixed(0.),
                exposure: 1.,
                skybox: false,
                no_frame_cap: false,
            },
        )
        .into_result();
    result.map_err(|status| {
        let message = session.diagnostic().into_result().unwrap();
        drop(session);
        (status, message.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap())
    })
}

#[com_object(persist = false, interfaces(IPlatformWindow),ownership=exclusive)]
/// Replace input only. Every rendering operation belongs to the same real device.
struct InputWindow {
    /// Keeps the original input, clipboard and size services alive.
    real: ComBox<IPlatformWindowAbi>,
    /// Whether to consume the first rejection locally and continue polling.
    recover: bool,
    /// Shared COM callbacks report progress to the test without holding a borrow across delivery.
    polls: Rc<Cell<u32>>,
}
impl IPlatformWindow for InputWindow {
    fn device(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, NcStatus> {
        self.real.device()
    }
    fn host(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderHostAbi>, NcStatus> {
        self.real.host()
    }
    fn encoder(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderEncoderAbi>, NcStatus> {
        self.real.encoder()
    }
    fn targets(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTargetsAbi>, NcStatus> {
        self.real.targets()
    }
    fn transfer(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderTransferAbi>, NcStatus> {
        self.real.transfer()
    }
    fn completion(&mut self) -> ComResult<neocogi_com_sdk::ComMut<'_, IRenderCompletionAbi>, NcStatus> {
        self.real.completion()
    }

    /// Keep the original clipboard service.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        self.real.clipboard()
    }
    /// Report actual physical pixels.
    fn size(&self) -> ComResult<Size, NcStatus> {
        self.real.size()
    }
    /// Preserve text placement.
    fn text_input(&self, area: TextInputArea) -> ComResult<(), NcStatus> {
        self.real.text_input(area)
    }
    /// A malformed Escape must not close the viewer. A subsequent valid key must be accepted.
    fn poll(&self, sink: ComRef<'_, IInputSinkAbi>) -> ComResult<PollStatus, NcStatus> {
        let poll = self.polls.get();
        self.polls.set(poll + 1);
        if poll >= 2 {
            return ComResult::Ok(PollStatus::Idle);
        }
        let key = KeyStroke {
            key: if poll == 0 { KeyCode::Escape } else { KeyCode::Space },
            modifiers: if poll == 0 { 16 } else { 0 },
            action: KeyAction::Pressed { repeat: false },
        };
        match sink.input(UiInput::Key(key), NcCopyFromBufferOffset::new(0, &[])) {
            ComResult::Err(NC_E_INVALID_ARG) if poll == 0 && self.recover => ComResult::Ok(PollStatus::Event),
            ComResult::Err(status) => ComResult::Err(status),
            ComResult::Ok(()) => ComResult::Ok(PollStatus::Event),
        }
    }
}

/// Both propagation and recovery cross the deployed viewer's generated COM boundary.
#[test]
#[ignore = "requires native graphics, staged viewer and pinned HDR"]
fn session_rejects_independent_invalid_escape() {
    #[cfg(feature = "test-support")]
    let _native = tests::NATIVE_SESSION.lock().unwrap();
    let mut host = assembly::staged();
    let platform = host.platform(assembly::backend().as_deref(), Application::Viewer(Source::Gltf)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let asset = triangle_asset::write_triangle(dir.path(), None, None, |_, _, _| {});
    for recover in [false, true] {
        let real = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"input"), Size { width: 64, height: 64 })
            .unwrap();
        let polls = Rc::new(Cell::new(0));
        let window = ComBox::new(InputWindow { real, recover, polls: polls.clone() });
        let result = run(window, Source::Gltf, &asset);
        if recover {
            assert_eq!(result, Ok(1));
            // A suspended or retried frame may poll Idle again.
            assert!(polls.get() >= 3);
        } else {
            let (status, message) = result.unwrap_err();
            assert_eq!(status, NC_E_LOAD_FAILED);
            assert!(message.contains(&NC_E_INVALID_ARG.to_string()), "{message}");
            assert_eq!(polls.get(), 1);
        }
    }
}

#[cfg(all(feature = "test-support", feature = "glow"))]
/// Collect the pixels at the application boundary before the device is released.
struct Capture {
    /// Verifies the borrowed owner is the original native device.
    probe: neocogi_platform_examples::sdk::platform::testing::NativeProbe,
    /// The test consumes the pixels after the viewer returns.
    pixels: Rc<Cell<Vec<u8>>>,
}
#[cfg(all(feature = "test-support", feature = "glow"))]
impl observer::Observe for Capture {
    /// This single full-window view must use the pass's initial depth.
    fn before(&mut self, name: &'static str) -> Result<(), NcStatus> {
        if name == "clear_depth" { Err(RENDER_E_STATE) } else { Ok(()) }
    }
    fn submitted(&mut self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>) {
        self.pixels.set(self.probe.pixels(device).unwrap());
    }
}
/// Render both deployed scene providers at the same fitted size with real lighting.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "requires a native graphics adapter and pinned HDR"]
fn lit_view_is_independent_of_scene_units() {
    let _native = tests::NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    #[cfg(feature = "glow")]
    let mut reference = None;
    for scale in [1.0_f32, 1e-8, 1e16, 1e20, 2e36, 1e-23] {
        let dir = tempfile::tempdir().unwrap();
        let asset = triangle_asset::write_triangle(dir.path(), None, None, |_, doc, bytes| {
            let mut positions = Vec::new();
            floats(&mut positions, [-scale, -scale, 0., scale, -scale, 0., 0., scale, 0.]);
            bytes[..36].copy_from_slice(&positions);
            doc["accessors"][0]["min"] = serde_json::json!([-scale, -scale, 0.]);
            doc["accessors"][0]["max"] = serde_json::json!([scale, scale, 0.]);
            doc["materials"][0]["pbrMetallicRoughness"] = serde_json::json!({"metallicFactor":1.0,"roughnessFactor":0.1});
        });
        let converted = std::process::Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
            .arg(&asset)
            .output()
            .unwrap();
        assert!(converted.status.success(), "{}", String::from_utf8_lossy(&converted.stderr));
        for (provider, path) in [(Source::Gltf, asset.clone()), (Source::Ncb, asset.with_extension("ncb"))] {
            let native = neocogi_platform_examples::sdk::platform::testing::window("lit scale", Size { width: 64, height: 64 }).unwrap();

            #[cfg(feature = "glow")]
            let width = native.window.size().into_result().unwrap().width as usize;
            let window = native.window;
            #[cfg(feature = "glow")]
            let captured = Rc::new(Cell::new(Vec::new()));
            #[cfg(feature = "glow")]
            let window = observer::observe(
                window,
                Capture {
                    probe: native.probe,
                    pixels: captured.clone(),
                },
            );
            assert_eq!(run(window, provider, &path), Ok(1));
            #[cfg(feature = "glow")]
            {
                let pixels = captured.take();
                let baseline = reference.get_or_insert_with(|| pixels.clone());
                compare_lighting(baseline, &pixels, width, scale);
            }
        }
    }
}

/// Compare masks exactly. Interior samples exclude the four-neighbor silhouette boundary.
#[cfg(all(feature = "test-support", feature = "glow"))]
fn compare_lighting(reference: &[u8], pixels: &[u8], width: usize, scale: f32) {
    let (reference, pixels) = (reference.as_chunks::<4>().0, pixels.as_chunks::<4>().0);
    assert_eq!(reference.len(), pixels.len());
    let mut colors = std::collections::BTreeSet::new();
    let mut difference = [0usize; 3];
    let mut interior = 0;
    let mut lit = false;
    for (i, pixel) in pixels.iter().enumerate() {
        assert_eq!(*pixel != pixels[0], reference[i] != reference[0], "coverage {scale:e} at {i}");
        if *pixel == pixels[0] {
            continue;
        }
        colors.insert(*pixel);
        if i < width
            || i + width >= pixels.len()
            || i.is_multiple_of(width)
            || i % width == width - 1
            || [i - 1, i + 1, i - width, i + width].iter().any(|&j| pixels[j] == pixels[0])
        {
            continue;
        }
        interior += 1;
        for c in 0..3 {
            lit |= pixel[c] != 0;
            difference[c] += pixel[c].abs_diff(reference[i][c]) as usize;
        }
    }
    eprintln!(
        "scale {scale:e}: {} colors, {interior} interior pixels, RGB difference sums {difference:?}",
        colors.len()
    );
    assert!(lit && colors.len() >= 50 && difference.iter().all(|d| *d <= interior * 8));
}
