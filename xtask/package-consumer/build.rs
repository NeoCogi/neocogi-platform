//! Independent source generation and an explicit compile-time staging destination.
use neocogi_platform_contracts::build::{Module, build, sources};

/// Every build input comes from a declared dependency or this consumer's own files.
fn main() {
    // Generate local renderer and platform bindings with a canonical audio import.
    sources(&[
        (Module::Renderer, "package_projection::gpu_contracts"),
        (Module::Shader, "package_projection::shader_ir"),
        (Module::Backend, "package_projection::renderer_backend"),
        (Module::Assembly, "package_projection::assembly"),
        (Module::Platform, "package_projection::platform_contracts"),
    ])
    .and_then(build)
    .expect("generate independent callers with canonical audio");
    // Each disposable consumer owns a fresh output root and its staging receipts.
    // Reusing a Cargo cache must not reuse another extraction's exclusive owner.
    let staged = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo manifest")).join("staged");
    use neocogi_platform_contracts::build::layout::{CargoLayout, FileSlot, Resource, stage_file_slots, stage_resources};
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let resources = [Resource {
        source: manifest.join("asset.txt"),
        destination: "asset.txt".into(),
    }];
    let tracked = stage_resources(&manifest, &staged, &resources).unwrap();
    // Even across calls, an installed snapshot cannot supply another managed file.
    let layout = CargoLayout {
        profile: None,
        destination: Some(staged.clone()),
    };
    let copy = FileSlot {
        source: Some(staged.join("asset.txt")),
        destination: "copy.txt".into(),
    };
    assert!(
        stage_file_slots(&manifest, &layout, &[copy])
            .unwrap_err()
            .to_string()
            .contains("another staged output")
    );
    for path in tracked.inputs.into_iter().chain(tracked.outputs) {
        println!("cargo::rerun-if-changed={}", path.display());
    }
    println!("cargo::rustc-env=NEOCOGI_NATIVE_OUTPUT_DIR={}", staged.display());
}
