//! Embed only the profile name used in preparation hints. No deployment writes.
fn main() {
    println!("cargo::rerun-if-env-changed=NEOCOGI_CARGO_PROFILE_DIR");
    println!("cargo::rerun-if-changed=build.rs");
    let anchor = std::path::PathBuf::from(std::env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let layout = neocogi_platform_contracts::build::layout::cargo_layout(&anchor, std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(Into::into), None)
        .expect("resolve native profile");
    let name = layout
        .profile
        .as_deref()
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .unwrap_or("");
    let profile = if name == "debug" { "dev" } else { name };
    println!("cargo::rustc-env=NEOCOGI_PLUGIN_BUILD_PROFILE={profile}");
}
