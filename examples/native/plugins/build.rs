//! Track removal of a development library. Only cargo xtask stage-platform installs it.
use std::path::PathBuf;
#[path = "src/artifacts.rs"]
pub mod artifacts;

/// Watch one existing path, keeping the missing-provider help workflow cacheable.
fn main() {
    use neocogi_platform_contracts::build::layout::{cargo_layout, observe_library};
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("wasm32") {
        return;
    }
    let anchor = PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    println!("cargo::rerun-if-env-changed=NEOCOGI_CARGO_PROFILE_DIR");
    println!("cargo::rerun-if-env-changed=NEOCOGI_NATIVE_OUTPUT_DIR");
    let layout = cargo_layout(
        &anchor,
        std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(Into::into),
        std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(Into::into),
    )
    .expect("resolve native layout");
    let Some(profile_root) = layout.profile else {
        println!("cargo::rustc-env=NEOCOGI_PLUGIN_BUILD_PROFILE=");
        if layout.destination.is_none() {
            println!("cargo::warning=Set NEOCOGI_CARGO_PROFILE_DIR to the absolute Cargo final profile directory for development library tracking");
        }
        return;
    };
    let directory = profile_root.file_name().and_then(|value| value.to_str()).expect("Cargo profile name");
    let profile = if directory == "debug" { "dev" } else { directory };
    println!("cargo::rustc-env=NEOCOGI_PLUGIN_BUILD_PROFILE={profile}");
    let output = layout.destination.expect("a known profile supplies the default deployment destination");
    // Preserve the logical Cargo profile name in hints, even for an alias.
    let profile_root = profile_root.canonicalize().expect("Cargo profile output");
    let destination = match output.canonicalize() {
        Ok(path) => path,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("resolve deployment root {}: {error}", output.display()),
    };
    if destination == profile_root {
        let system = artifacts::System::from_os(&std::env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS"));
        let input = observe_library(&profile_root, artifacts::library_filename(system)).expect("observe development Platform library");
        println!("cargo::rerun-if-changed={}", input.display());
    }
}
