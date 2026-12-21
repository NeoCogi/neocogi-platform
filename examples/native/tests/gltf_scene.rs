//! Exercise the actual staged scene plugin without a native display.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "../gltf/scene.rs"]
mod scene;

use neocogi_com_sdk::{ComStringExt, NC_E_INVALID_ARG, NcCopyFromBufferOffset, PluginOrigin, guid_from_qualified_name};
use std::path::Path;

/// The loader uses the application's COM registry in both Platform assemblies.
/// Invalid wire arguments never reach filesystem import.
#[test]
fn staged_loader_rejects_malformed_paths() {
    let loader = scene::acquire_scene_loader().unwrap();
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
    let loader = scene::acquire_scene_loader().unwrap();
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
