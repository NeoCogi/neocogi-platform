//! Generates renderer/audio/platform contracts.
#[path = "build_support/schema.rs"]
mod schema;
use schema::{Module, build, sources};

/// Generate this package's namespaces from its declared build dependency.
fn main() {
    let local = [Module::Renderer, Module::Audio, Module::Platform].map(|module| (module, module.rust_path()));
    sources(&local).and_then(build).expect("generate renderer/audio/platform bindings");
}
