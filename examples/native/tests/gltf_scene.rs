//! Exercise the actual staged scene plugin without a native display.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "support/assembly.rs"]
mod assembly;
#[path = "support/binary.rs"]
mod binary;
use neocogi_platform_examples::{Source, Application, Files};
#[path = "../src/launch.rs"]
mod launch;
#[path = "support/mesh_attributes.rs"]
mod mesh_attributes;
#[path = "../../viewer/implementation/src/scene.rs"]
mod scene;
#[path = "support/scene_uris.rs"]
mod scene_uris;
#[path = "support/snapshot.rs"]
mod snapshot;
#[path = "support/triangle_asset.rs"]
mod triangle_asset;

use neocogi_com_sdk::{ComStringExt, NC_E_INVALID_ARG, NcCopyFromBufferOffset, PluginOrigin, guid_from_qualified_name};
use std::path::Path;

/// Rejecting root records any window request made before argument validation.
#[neocogi_com_sdk::com_object(persist = false, interfaces(Platform))]
struct WindowProbe {
    /// Shared result observable after COM drops its temporary root.
    calls: std::rc::Rc<std::cell::Cell<usize>>,
}

use neocogi_platform_contracts::render::{abi::*, platform::*};
use neocogi_com_sdk::{ComArc, ComBox, ComResult, NcStatus};
impl Platform for WindowProbe {
    /// Audio is unrelated to viewer presentation.
    fn audio_capabilities(&self) -> ComResult<ComArc<IAudioCapabilitiesAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    /// Audio is unrelated to viewer presentation.
    fn open_audio(&self, _: AudioDirection, _: AudioConfig) -> ComResult<ComBox<IAudioOpenRequestAbi>, NcStatus> {
        ComResult::Err(NC_E_INVALID_ARG)
    }
    /// A valid path would attempt a window and fail through this probe.
    fn create_window_result(&self, _: NcCopyFromBufferOffset<'_, u8>, _: Size, _: RenderBudget) -> ComResult<ComBox<IWindowCreationResultAbi>, NcStatus> {
        self.calls.set(self.calls.get() + 1);
        ComResult::Err(NC_E_INVALID_ARG)
    }
}

/// The loader uses the application's COM registry in both Platform assemblies.
/// Invalid wire arguments never reach filesystem import.
#[test]
fn staged_loader_rejects_malformed_paths() {
    let mut host = assembly::staged();
    let loader = host.files(Files::Load(Source::Gltf)).unwrap();
    let info = host.runtime().plugin_info(guid_from_qualified_name("neocogi.examples.gltf")).unwrap().unwrap();
    let path = assembly::plugins::root().join("lib").join(neocogi_platform_examples::gltf_filename());
    assert_eq!(info.origin, PluginOrigin::Dynamic { path });
    for (offset, bytes) in [(1, &b"path"[..]), (0, b""), (0, b"a\0b"), (0, b"\xff")] {
        assert_eq!(
            loader.load(NcCopyFromBufferOffset::new(offset, bytes)).into_result().err(),
            Some(NC_E_INVALID_ARG)
        );
    }
}

/// File failures own separate diagnostics, available after another load and root release.
#[test]
fn rejected_imports_preserve_per_load_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    let mut host = assembly::staged();
    let loader = host.files(Files::Load(Source::Gltf)).unwrap();
    let reports = ["first.glb", "second.glb"].map(|file| {
        let path = dir.path().join(file);
        let result = loader
            .load(NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()))
            .into_result()
            .unwrap();
        (file, result)
    });
    drop(loader);
    for (file, report) in reports {
        let scene: Option<neocogi_com_sdk::ComArc<neocogi_scene_contracts::abi::ISceneAbi>> = report.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let diagnostic = report.diagnostic().into_result().unwrap();
        drop(report);
        assert!(
            diagnostic
                .to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES)
                .unwrap()
                .contains(file)
        );
    }
}

/// Dropping every CPU mesh and image leaves each viewer's pose independently usable.
#[test]
#[ignore = "requires cargo xtask fetch-gltf-examples"]
fn animated_palettes_survive_scene_release() {
    let asset = Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/BrainStem.glb");
    let scene = scene::Scene::load(&asset).unwrap();
    let joints = scene.primitives[0].joints;
    let duration = scene.animation.duration().into_result().unwrap();
    let mut moving = scene.sampler().unwrap();
    let mut rest = scene.sampler().unwrap();
    drop(scene);
    let palette = |pose: &mut scene::Sampler| pose.palette(0, joints).unwrap().map(|m| m.to_cols_array()).collect::<Vec<_>>();
    let initial = palette(&mut moving);
    assert_eq!(initial.len(), 18);
    moving.sample(duration * 0.37).unwrap();
    assert_ne!(palette(&mut moving), initial);
    assert_eq!(palette(&mut rest), initial);
}

/// The actual viewer plugin consumes a borrowed scene once. Its operation
/// diagnostic survives root release and a rejected attempt to rerun it.
#[test]
#[cfg_attr(feature = "dynamic", ignore = "requires a prepared Platform")]
fn viewer_session_outlives_source_and_reports_a_single_run() {
    use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
    let mut host = assembly::staged();
    let platform = host.platform(assembly::backend().as_deref(), Application::Viewer(Source::Gltf)).unwrap();
    let viewer = host.viewer().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join(format!("{}.hdr", "x".repeat(18_000)));
    let cause = std::fs::read(&missing).unwrap_err();
    let asset = triangle_asset::write_triangle(dir.path(), None, None, |_, _, _| {});
    let source = launch::load_scene(&host.loader(Source::Gltf).unwrap(), &asset).unwrap();
    let mut session = viewer.prepare(source.as_com_ref()).into_result().unwrap();
    drop(source);
    drop(viewer);
    let run = |session: &mut neocogi_com_sdk::ComBox<neocogi_viewer_contracts::abi::IViewerSessionAbi>| {
        session
            .run(
                platform.as_com_ref(),
                NcCopyFromBufferOffset::new(0, b"Viewer test"),
                NcCopyFromBufferOffset::new(0, missing.to_str().unwrap().as_bytes()),
                ViewerOptions {
                    frames: 1,
                    playback: Playback::Live,
                    exposure: 1.,
                    skybox: false,
                    no_frame_cap: false,
                },
            )
            .into_result()
    };
    assert_eq!(run(&mut session), Err(neocogi_com_sdk::NC_E_LOAD_FAILED));
    assert_eq!(run(&mut session), Err(NC_E_INVALID_ARG));
    let error = session.diagnostic().into_result().unwrap();
    drop(session);
    let message = error.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap();
    assert_eq!(message.len(), neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES);
    assert!(message.starts_with(&format!("read HDR: {cause}")), "{message}");
}

/// Each malformed first attempt owns its reason and releases the prepared scene.
#[test]
fn viewer_first_attempt_validation_is_durable() {
    use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
    let mut host = assembly::staged();
    let calls = std::rc::Rc::new(std::cell::Cell::new(0));
    let platform: ComArc<PlatformAbi> = ComArc::new(WindowProbe { calls: calls.clone() });
    let viewer = host.viewer().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let asset = triangle_asset::write_triangle(dir.path(), None, None, |_, _, _| {});
    let source = launch::load_scene(&host.loader(Source::Gltf).unwrap(), &asset).unwrap();
    let defaults = ViewerOptions {
        frames: 0,
        playback: Playback::Live,
        exposure: 1.,
        skybox: false,
        no_frame_cap: false,
    };
    let cases = [
        (1, &b"title"[..], 0, &b"missing.hdr"[..], defaults, "title"),
        (0, &b""[..], 0, &b"missing.hdr"[..], defaults, "title"),
        (0, &b"a\0b"[..], 0, &b"missing.hdr"[..], defaults, "title"),
        (0, &b"\xff"[..], 0, &b"missing.hdr"[..], defaults, "title"),
        (0, &b"Viewer"[..], 1, &b"missing.hdr"[..], defaults, "environment"),
        (0, &b"Viewer"[..], 0, &b""[..], defaults, "environment"),
        (0, &b"Viewer"[..], 0, &b"bad\0hdr"[..], defaults, "environment"),
        (0, &b"Viewer"[..], 0, &b"\xff"[..], defaults, "environment"),
        (0, &b"Viewer"[..], 0, &b"missing.hdr"[..], ViewerOptions { exposure: 0., ..defaults }, "options"),
        (
            0,
            &b"Viewer"[..],
            0,
            &b"missing.hdr"[..],
            ViewerOptions { exposure: f32::NAN, ..defaults },
            "options",
        ),
        (
            0,
            &b"Viewer"[..],
            0,
            &b"missing.hdr"[..],
            ViewerOptions {
                playback: Playback::Fixed(f32::INFINITY),
                ..defaults
            },
            "options",
        ),
        (
            0,
            &b"Viewer"[..],
            0,
            &b"missing.hdr"[..],
            ViewerOptions {
                playback: Playback::Fixed(-1.),
                ..defaults
            },
            "options",
        ),
    ];
    let mut reasons = Vec::new();
    for (title_offset, title, environment_offset, environment, options, field) in cases {
        let mut session = viewer.prepare(source.as_com_ref()).into_result().unwrap();
        assert!(session.diagnostic().into_result().unwrap().to_string().unwrap().is_empty());
        assert_eq!(
            session
                .run(
                    platform.as_com_ref(),
                    NcCopyFromBufferOffset::new(title_offset, title),
                    NcCopyFromBufferOffset::new(environment_offset, environment),
                    options
                )
                .into_result(),
            Err(NC_E_INVALID_ARG)
        );
        let first = session.diagnostic().into_result().unwrap();
        assert_eq!(
            session
                .run(
                    platform.as_com_ref(),
                    NcCopyFromBufferOffset::new(0, b"valid title"),
                    NcCopyFromBufferOffset::new(0, b"missing.hdr"),
                    defaults
                )
                .into_result(),
            Err(NC_E_INVALID_ARG)
        );
        let second = session.diagnostic().into_result().unwrap();
        drop(session);
        reasons.push((first, second, field));
    }
    assert_eq!(calls.get(), 0, "invalid arguments reached Platform");
    drop(source);
    drop(viewer);
    for (first, second, field) in reasons {
        let first = first.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap();
        let second = second.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap();
        assert!(first.contains(field), "{first}");
        assert_eq!(first, second, "a repeat changed the first reason");
    }
}

/// A successful generated COM run keeps an empty first-attempt diagnostic.
#[test]
#[cfg(feature = "glow")]
#[ignore = "requires native SDL GLES and the fetched HDR panorama"]
fn viewer_success_keeps_an_empty_diagnostic_after_release() {
    use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
    let mut host = assembly::staged();
    let platform = host.platform(assembly::backend().as_deref(), Application::Viewer(Source::Gltf)).unwrap();
    let viewer = host.viewer().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let asset = triangle_asset::write_triangle(dir.path(), None, None, |_, _, _| {});
    let source = launch::load_scene(&host.loader(Source::Gltf).unwrap(), &asset).unwrap();
    let mut session = viewer.prepare(source.as_com_ref()).into_result().unwrap();
    drop(source);
    drop(viewer);
    let environment = Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/Cannon_Exterior.hdr");
    assert_eq!(
        session
            .run(
                platform.as_com_ref(),
                NcCopyFromBufferOffset::new(0, b"viewer success"),
                NcCopyFromBufferOffset::new(0, environment.to_str().unwrap().as_bytes()),
                ViewerOptions {
                    frames: 1,
                    exposure: 1.,
                    skybox: false,
                    no_frame_cap: false,
                    playback: Playback::Fixed(0.)
                }
            )
            .into_result(),
        Ok(1)
    );
    assert_eq!(
        session
            .run(
                platform.as_com_ref(),
                NcCopyFromBufferOffset::new(0, b"repeat"),
                NcCopyFromBufferOffset::new(0, b"missing.hdr"),
                ViewerOptions {
                    frames: 1,
                    exposure: 1.,
                    skybox: false,
                    no_frame_cap: false,
                    playback: Playback::Live
                }
            )
            .into_result(),
        Err(NC_E_INVALID_ARG)
    );
    let reason = session.diagnostic().into_result().unwrap();
    drop(session);
    assert!(reason.to_string().unwrap().is_empty());
}

/// Compare every material, pixel, vertex and index as well as several poses.
/// The converter and both loaders cross the real dynamic COM interfaces.
#[test]
#[ignore = "requires both pinned model downloads"]
fn ncb_preserves_original_models_and_sampled_animation() {
    let temp = tempfile::tempdir().unwrap();
    let loader = assembly::staged().files(Files::Load(Source::Ncb)).unwrap();
    for model in ["BrainStem", "DamagedHelmet"] {
        let file = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("gltf/assets/{model}.glb"));
        let output = temp.path().join(format!("{model}.ncb"));
        let status = std::process::Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
            .arg(&file)
            .arg(&output)
            .output()
            .unwrap();
        assert!(status.status.success(), "{}", String::from_utf8_lossy(&status.stderr));
        if model == "DamagedHelmet" {
            assert_original_jpegs(&file, &output);
        }
        let source = snapshot::load(Source::Gltf, &file).unwrap();
        let loaded = launch::load_scene(&loader, &output).unwrap();
        snapshot::assert_inventory(&source, &loaded);
        let original = scene::Scene::snapshot(source.as_com_ref()).unwrap();
        drop(source);
        let converted = scene::Scene::snapshot(loaded.as_com_ref()).unwrap();
        drop(loaded);
        assert_eq!(original.bounds(), converted.bounds());
        assert_eq!(original.materials, converted.materials);
        assert_eq!(original.images.len(), converted.images.len());
        for (a, b) in original.images.iter().zip(&converted.images) {
            assert_eq!((a.width, a.height), (b.width, b.height));
            assert!(a.pixels == b.pixels);
        }
        assert_eq!(original.primitives.len(), converted.primitives.len());
        let mut a = original.sampler().unwrap();
        let mut b = converted.sampler().unwrap();
        for (i, (left, right)) in original.primitives.iter().zip(&converted.primitives).enumerate() {
            assert_eq!((left.joints, left.material), (right.joints, right.material));
            assert!(left.vertices == right.vertices && left.indices == right.indices);
            for t in [0., 0.37, 1., 5.5] {
                a.sample(t).unwrap();
                b.sample(t).unwrap();
                let left = a.palette(i, left.joints).unwrap().map(|m| m.to_cols_array());
                let right = b.palette(i, right.joints).unwrap().map(|m| m.to_cols_array());
                assert!(left.eq(right), "mesh {i} at {t}");
            }
        }
    }
}

/// Compare original compressed bytes as well as decoded texels. The pinned
/// GLB contains one JSON chunk and one BIN chunk with five JPEG views.
fn assert_original_jpegs(file: &Path, output: &Path) {
    let glb = std::fs::read(file).unwrap();
    let ncb = std::fs::read(output).unwrap();
    let json_end = 20 + u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    let document: serde_json::Value = serde_json::from_slice(&glb[20..json_end]).unwrap();
    let binary = &glb[json_end + 8..];
    let images = document["images"].as_array().unwrap();
    assert_eq!(images.len(), 5);
    for image in images {
        assert_eq!(image["mimeType"], "image/jpeg");
        let view = &document["bufferViews"][image["bufferView"].as_u64().unwrap() as usize];
        let offset = view["byteOffset"].as_u64().unwrap() as usize;
        let count = view["byteLength"].as_u64().unwrap() as usize;
        let jpeg = &binary[offset..offset + count];
        assert_eq!(ncb.windows(count).filter(|w| *w == jpeg).count(), 1);
    }
}

/// The same invalid TRS rotation must preserve its diagnostic through both
/// file loaders and the converter, including after subsequent successful work.
#[test]
fn invalid_node_transforms_are_owned_file_errors() {
    use neocogi_com_sdk::{ComArc, INcStringAbi};
    use neocogi_scene_contracts::abi::{ISceneAbi, ISceneConverterAbi};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // This accepted quarter turn overflows an unscaled f32 norm. Conversion
    // must preserve the raw components and both loaders must rotate the mesh.
    let rotation = [0., 0., 1e20_f32, 1e20];
    let write = |q: [f32; 4]| {
        triangle_asset::write_triangle(root, None, None, |_, json, bytes| {
            for (out, value) in bytes[..36].chunks_exact_mut(4).zip([0., 0., 0., 1., 0., 0., 0., 1., 0.]) {
                out.copy_from_slice(&f32::to_le_bytes(value));
            }
            json["accessors"][0]["min"] = serde_json::json!([0, 0, 0]);
            json["nodes"][0]["rotation"] = serde_json::json!(q);
        })
    };
    let bad = root.join("invalid.gltf");
    std::fs::rename(write([0.; 4]), &bad).unwrap();
    let good = write(rotation);
    let destination = root.join("scene.ncb");
    let mut host = assembly::staged();
    let gltf = host.files(Files::Convert).unwrap();
    let converter = gltf.query::<ISceneConverterAbi>().unwrap();
    let convert = |source: &Path| -> Option<ComArc<INcStringAbi>> {
        converter
            .convert(
                NcCopyFromBufferOffset::new(0, source.to_str().unwrap().as_bytes()),
                NcCopyFromBufferOffset::new(0, destination.to_str().unwrap().as_bytes()),
            )
            .into_result()
            .unwrap()
            .into()
    };
    let error = convert(&bad).unwrap();
    assert!(!destination.exists());
    assert!(convert(&good).is_none());
    drop(converter);
    assert_eq!(error.to_string().unwrap(), "invalid node transform");

    // Locate the one known XYZW payload in this exact private document.
    // Its shape and schema must still decode after changing the four scalars.
    let mut bytes = std::fs::read(&destination).unwrap();
    let needle: Vec<_> = rotation.into_iter().flat_map(f32::to_le_bytes).collect();
    let mut matches = bytes.windows(needle.len()).enumerate().filter(|(_, value)| *value == needle);
    let (start, _) = matches.next().expect("encoded rotation");
    assert!(matches.next().is_none());
    bytes[start..start + needle.len()].fill(0);
    let invalid = root.join("invalid.ncb");
    std::fs::write(&invalid, bytes).unwrap();
    // Conversion has already registered the serializer for this assembly.
    let ncb = host.loader(Source::Ncb).unwrap();
    for (loader, rejected, valid) in [(gltf, bad, good), (ncb, invalid, destination)] {
        let load = |file: &Path| {
            loader
                .load(NcCopyFromBufferOffset::new(0, file.to_str().unwrap().as_bytes()))
                .into_result()
                .unwrap()
        };
        let failure = load(&rejected);
        let success = load(&valid);
        drop(loader);
        let scene: Option<ComArc<ISceneAbi>> = failure.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let reason = failure.diagnostic().into_result().unwrap();
        drop(failure);
        assert_eq!(reason.to_string().unwrap(), "invalid node transform");
        let scene: Option<ComArc<ISceneAbi>> = success.scene().into_result().unwrap().into();
        let scene = scene.expect("the valid file must produce a scene");
        assert!(success.diagnostic().into_result().unwrap().to_string().unwrap().is_empty());

        // Each call clones a shared owner. The mesh borrows from the surviving scene.
        let another: Option<ComArc<ISceneAbi>> = success.scene().into_result().unwrap().into();
        let another = another.expect("reading the scene twice must preserve the result");
        assert!(scene.as_com_ref().same_object(another.as_com_ref()));
        drop(success);
        drop(another);
        let info = scene.info().into_result().unwrap();
        assert_eq!(info.meshes, 1);
        for (value, expected) in info.center.into_iter().zip([-0.5, 0.5, 0.]) {
            assert!((value - expected).abs() < 1e-5, "{:?}", info.center);
        }
        let pose = scene.animation().into_result().unwrap().create_pose().into_result().unwrap();
        let mut palette = neocogi_com_sdk::NcOutputBuffer::new();
        pose.palette(0, palette.output(0, 1)).into_result().unwrap();
        for (value, expected) in palette.as_slice()[0].columns[0].into_iter().zip([0., 1., 0., 0.]) {
            assert!((value - expected).abs() < 1e-5, "{value} != {expected}");
        }
        let mesh = scene.mesh(0).into_result().unwrap();
        assert_eq!(mesh.info().into_result().unwrap().indices, 3);
    }
}

/// Oversized URI diagnostics must preserve their cause through the bounded
/// read at both application entry points, even after the provider is released.
#[test]
fn file_errors_keep_the_operation_and_cause_before_the_path() {
    use std::process::Command;
    for len in [18_000, 16] {
        let directory = tempfile::tempdir().unwrap();
        let leaf = "x".repeat(len);
        let cause = std::fs::read(directory.path().join(&leaf)).unwrap_err().to_string();
        let path = triangle_asset::write_triangle(directory.path(), None, None, |_, doc, _| {
            doc["images"] = serde_json::json!([{"uri":leaf}]);
        });
        let loader = assembly::staged().files(Files::Convert).unwrap();
        let converter = loader.query::<neocogi_scene_contracts::abi::ISceneConverterAbi>().unwrap();
        let output = path.with_extension("ncb");
        let reason: Option<neocogi_com_sdk::ComArc<neocogi_com_sdk::INcStringAbi>> = converter
            .convert(
                NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()),
                NcCopyFromBufferOffset::new(0, output.to_str().unwrap().as_bytes()),
            )
            .into_result()
            .unwrap()
            .into();
        drop(converter);
        let report = loader
            .load(NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()))
            .into_result()
            .unwrap();
        drop(loader);
        let diagnostic = report.diagnostic().into_result().unwrap();
        drop(report);
        let message = diagnostic.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap();
        assert!(message.starts_with(&format!("read image: {cause}")), "{message}");
        assert_eq!(
            reason.unwrap().to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap(),
            message
        );
        if len > 16 {
            assert_eq!(message.len(), neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES);
        }
        let mut commands = vec![Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))];
        if cfg!(feature = "static") || std::env::var_os("NEOCOGI_TEST_BACKEND").is_some() {
            let mut viewer = Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_brainstem")));
            viewer.args(["--frames", "1", "--asset"]);
            commands.push(viewer);
        }
        for mut command in commands {
            let output = command.arg(&path).output().unwrap();
            assert_eq!(output.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&output.stderr).contains(&message));
            assert!(!path.with_extension("ncb").exists());
        }
    }
}

/// A conforming archive error fits the reader. A foreign string one byte
/// over the limit still fails import even with a conforming producer nearby.
#[test]
fn archive_errors_and_foreign_strings_obey_the_copy_limit() {
    use neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES;
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("x".repeat(18_000));
    let cause = std::fs::read(&missing).unwrap_err();
    let loader = assembly::staged().files(Files::Load(Source::Ncb)).unwrap();
    let message = launch::load_scene(&loader, &missing).err().unwrap();
    assert_eq!(message.len(), MAX_DIAGNOSTIC_BYTES);
    assert!(message.starts_with(&format!("read NCB: {cause}")), "{message}");
    let foreign = neocogi_com_sdk::NcString::from_utf8_str(&"x".repeat(MAX_DIAGNOSTIC_BYTES + 1));
    assert_eq!(foreign.to_string_bounded(MAX_DIAGNOSTIC_BYTES), Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
}

/// Run the same provider calls out of process in both unwind and abort builds.
/// A dependency panic, signal or silent short read must fail the parent.
#[test]
fn checked_source_child() {
    use neocogi_com_sdk::{ComArc, INcStringAbi, NcOutputBuffer};
    use neocogi_scene_contracts::abi::{ISceneConverterAbi, ISceneAbi};
    use serde_json::json;
    const CHILD: &str = "NEOCOGI_SOURCE_CHILD";
    let Ok(case) = std::env::var(CHILD) else {
        for case in [
            "image",
            "mime",
            "both",
            "empty",
            "uri",
            "position",
            "node",
            "property",
            "74",
            "73",
            "72",
            "image-end",
            "valid",
        ] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "checked_source_child", "--nocapture"])
                .env(CHILD, case)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{case} {:?} {}{}",
                output.status,
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            assert!(String::from_utf8_lossy(&output.stdout).contains("checked source complete"));
        }
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let write = |case: &str, last: u8| {
        triangle_asset::write_triangle(root, None, None, |_, doc, bytes| {
            bytes.truncate(72);
            bytes.extend([0, 1, last]);
            doc["bufferViews"][2]["byteLength"] = json!(3);
            doc["accessors"][2]["componentType"] = json!(5121);
            match case {
                "image" => doc["images"] = json!([{}]),
                "mime" => doc["images"] = json!([{"bufferView":1}]),
                "both" => doc["images"] = json!([{"bufferView":1,"mimeType":"image/png","uri":"extra.png"}]),
                "empty" => doc["images"] = json!([{"uri":""}]),
                "uri" => doc["buffers"][0]["uri"] = json!("%FF.bin"),
                "position" => doc["meshes"][0]["primitives"][0]["attributes"]["POSITION"] = json!(3),
                "node" | "property" => {
                    let (node, path) = if case == "node" { (1, "translation") } else { (0, "bad") };
                    doc["animations"] = json!([{"channels":[{"sampler":0,"target":{"node":node,"path":path}}],"samplers":[{"input":2,"output":0}]}]);
                }
                "image-end" => {
                    doc["bufferViews"]
                        .as_array_mut()
                        .unwrap()
                        .push(json!({"buffer":0,"byteOffset":72,"byteLength":4}));
                    doc["images"] = json!([{"bufferView":3,"mimeType":"image/png"}]);
                }
                "valid" | "74" | "73" | "72" => (),
                _ => panic!("unexpected case"),
            }
        })
    };
    let path = write(&case, 2);
    let external = root.join("mesh.bin");
    if let Ok(length) = case.parse::<u64>() {
        assert_eq!(std::fs::metadata(&external).unwrap().len(), 75);
        std::fs::OpenOptions::new().write(true).open(&external).unwrap().set_len(length).unwrap();
    } else if case == "image-end" {
        // The file has a 76th byte but the buffer declaration does not.
        use std::io::Write;
        std::fs::OpenOptions::new().append(true).open(external).unwrap().write_all(&[0]).unwrap();
    }
    let destination = root.join("scene.ncb");
    let mut host = assembly::staged();
    let loader = host.files(Files::Convert).unwrap();
    let converter = loader.query::<ISceneConverterAbi>().unwrap();
    let load = || {
        loader
            .load(NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()))
            .into_result()
            .unwrap()
    };
    let convert = || -> Option<ComArc<INcStringAbi>> {
        converter
            .convert(
                NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()),
                NcCopyFromBufferOffset::new(0, destination.to_str().unwrap().as_bytes()),
            )
            .into_result()
            .unwrap()
            .into()
    };
    let failures = if case != "valid" {
        let report = load();
        let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let reason = report.diagnostic().into_result().unwrap();
        drop(report);
        let first = convert().unwrap();
        assert!(!destination.exists());
        std::fs::write(&destination, b"prior").unwrap();
        let second = convert().unwrap();
        assert_eq!(std::fs::read(&destination).unwrap(), b"prior");
        Some([reason, first, second])
    } else {
        None
    };
    for last in [2, 0] {
        write("valid", last);
        let scene = launch::load_scene(&loader, &path).unwrap();
        let mesh = scene.mesh(0).into_result().unwrap();
        let mut indices = NcOutputBuffer::<u32>::new();
        mesh.indices(indices.output(0, 3)).into_result().unwrap();
        assert_eq!(indices.as_slice(), [0, 1, u32::from(last)]);
    }
    let output = root.join("control.ncb");
    let result: Option<ComArc<INcStringAbi>> = converter
        .convert(
            NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()),
            NcCopyFromBufferOffset::new(0, output.to_str().unwrap().as_bytes()),
        )
        .into_result()
        .unwrap()
        .into();
    assert!(result.is_none() && output.is_file());
    drop((converter, loader));
    if let Some(reasons) = failures {
        let reasons = reasons.map(|s| s.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES).unwrap());
        let prefix = match case.as_str() {
            "position" => "mesh 0 primitive 0: invalid POSITION",
            "node" | "property" => "animation 0 channel 0:",
            "uri" => "buffer 0: invalid buffer URI",
            "74" | "73" | "72" => "buffer 0: expected 75 bytes",
            _ => "image 0:",
        };
        assert!(reasons[0].starts_with(prefix), "{}", reasons[0]);
        assert_eq!(reasons[0], reasons[1]);
        assert_eq!(reasons[0], reasons[2]);
    }
    println!("checked source complete");
}

/// Three u8 indices fit a 75-byte declaration. Padding the physical GLB BIN
/// chunk to 76 bytes cannot authorize an accessor through that extra byte.
#[test]
fn binary_padding_stays_outside_authored_views() {
    use serde_json::json;
    let directory = tempfile::tempdir().unwrap();
    let path = triangle_asset::write_triangle(directory.path(), None, None, |_, doc, bytes| {
        bytes.truncate(72);
        bytes.extend([0, 1, 2]);
        doc["bufferViews"][2]["byteLength"] = json!(3);
        doc["accessors"][2]["componentType"] = json!(5121);
    });
    let mut doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["buffers"][0].as_object_mut().unwrap().remove("uri");
    let mut bin = std::fs::read(directory.path().join("mesh.bin")).unwrap();
    bin.push(0);
    let file = path.with_extension("glb");
    let write = |doc: &serde_json::Value| {
        let mut json = serde_json::to_vec(doc).unwrap();
        json.resize(json.len().next_multiple_of(4), b' ');
        let mut glb = b"glTF\x02\0\0\0".to_vec();
        glb.extend(((28 + json.len() + bin.len()) as u32).to_le_bytes());
        for (kind, body) in [(b"JSON", &json), (b"BIN\0", &bin)] {
            glb.extend((body.len() as u32).to_le_bytes());
            glb.extend(kind);
            glb.extend(body);
        }
        std::fs::write(&file, glb).unwrap();
    };
    write(&doc);
    assert_eq!(scene::Scene::load(&file).unwrap().primitives[0].indices, [0, 1, 2]);
    doc["bufferViews"][2]["byteLength"] = json!(4);
    write(&doc);
    assert!(scene::Scene::load(&file).err().unwrap().contains("declared buffer length"));
}
