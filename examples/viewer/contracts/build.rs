//! Resolve both imported contracts and generate only the native viewer namespace.

/// Imported types retain their original identities and Rust definitions.
fn main() {
    let outputs = neocogi_platform_contracts::build::sources(&[])
        .expect("Platform contract sources")
        .include_root("../../scene-contracts/schemas")
        .include_root("schemas")
        .import("neocogi.scene", "neocogi_scene_contracts::abi")
        .module("neocogi.viewer", "neocogi_viewer_contracts::abi")
        .build()
        .expect("generate viewer contract");
    println!("cargo::rustc-env=VIEWER_BINDINGS={}", outputs[0].include.display());
}
