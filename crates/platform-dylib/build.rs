//! Limit RELR packing to the opt-in workspace deployment profile.

/// A target linker flag in Cargo's global config would also affect
/// executables and normal release builds. Only this cdylib needs it.
fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if cfg!(nc_pack_relative_relocs) && std::env::var("TARGET").as_deref() == Ok("x86_64-unknown-linux-gnu") {
        println!("cargo:rustc-link-arg-cdylib=-Wl,-z,pack-relative-relocs");
    }
}
