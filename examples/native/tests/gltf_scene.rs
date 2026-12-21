//! Exercise the actual staged scene plugin without a native display.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "../src/launch.rs"]
mod launch;
#[path = "../../viewer/implementation/src/scene.rs"]
mod scene;
#[path = "support/snapshot.rs"]
mod snapshot;

use neocogi_com_sdk::{ComStringExt, NC_E_INVALID_ARG, NcCopyFromBufferOffset, PluginOrigin, guid_from_qualified_name};
use std::path::Path;

/// The loader uses the application's COM registry in both Platform assemblies.
/// Invalid wire arguments never reach filesystem import.
#[test]
fn staged_loader_rejects_malformed_paths() {
    let loader = launch::acquire_scene_loader().unwrap();
    let info = neocogi_com_host::initialize_runtime()
        .plugin_info(guid_from_qualified_name("neocogi.examples.gltf"))
        .unwrap()
        .unwrap();
    let path = Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR"))
        .join("lib")
        .join(neocogi_platform_examples::gltf_filename());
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
    let loader = launch::acquire_scene_loader().unwrap();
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
        assert!(diagnostic.to_string_bounded(16384).unwrap().contains(file));
    }
}

/// Dropping every CPU mesh and image leaves each viewer's pose independently usable.
#[test]
#[ignore = "requires cargo tools fetch-gltf-examples"]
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
#[ignore = "requires fetched BrainStem and a prepared Platform"]
fn viewer_session_outlives_source_and_reports_a_single_run() {
    use neocogi_viewer_contracts::abi::{IViewerAbi, Playback, ViewerOptions};
    #[cfg(feature = "static")]
    let platform = neocogi_platform_examples::acquire_platform(None).unwrap();
    #[cfg(feature = "dynamic")]
    let platform = {
        // Test executables live in Cargo's hashed build directory. Use the same
        // staging root as the scene and viewer fixtures for the Platform borrow.
        let backend = std::env::var("NEOCOGI_TEST_BACKEND").unwrap_or_else(|_| "glow".into());
        let identity = neocogi_example_plugins::Backend::parse(&backend).unwrap().plugin_name();
        launch::acquire::<neocogi_platform_contracts::render::platform::PlatformAbi>(neocogi_example_plugins::library_filename(), identity).unwrap()
    };
    let viewer = launch::acquire::<IViewerAbi>(&neocogi_platform_examples::viewer_filename(), "neocogi.examples.viewer").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.hdr");
    let source = launch::load_scene(&Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/BrainStem.glb")).unwrap();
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
                },
            )
            .into_result()
    };
    assert_eq!(run(&mut session), Err(neocogi_com_sdk::NC_E_LOAD_FAILED));
    assert_eq!(run(&mut session), Err(NC_E_INVALID_ARG));
    let error = session.diagnostic().into_result().unwrap();
    drop(session);
    assert!(error.to_string_bounded(4096).unwrap().contains("missing.hdr"));
}
