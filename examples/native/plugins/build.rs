//! Embed only the profile name used in preparation hints. No deployment writes.
fn main() {
    println!("cargo::rerun-if-env-changed=NEOCOGI_CARGO_PROFILE_DIR");
    println!("cargo::rerun-if-changed=build.rs");
    let anchor = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let explicit = std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(std::path::PathBuf::from);
    if let Some(path) = &explicit {
        assert!(path.is_absolute() && path.is_dir(), "expected an existing absolute Cargo profile");
    }
    let name = explicit
        .as_deref()
        .or_else(|| anchor.ancestors().find(|path| path.join(".cargo-lock").is_file()))
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("");
    let profile = if name == "debug" { "dev" } else { name };
    println!("cargo::rustc-env=NEOCOGI_PLUGIN_BUILD_PROFILE={profile}");
}
