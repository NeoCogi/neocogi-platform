//! Generate both sides of the example scene ABI from one NCIDL module.

/// Publish the include path only to this private contracts crate.
fn main() {
    let bindings = neocogi_idl::cargo::SharedSources::new("schemas")
        .module("neocogi.scene", "neocogi_scene_contracts::abi")
        .build()
        .expect("generate example scene interfaces");
    println!("cargo::rustc-env=SCENE_BINDINGS={}", bindings[0].include.display());
}
