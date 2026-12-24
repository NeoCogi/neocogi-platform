//! Generates all shared Platform contracts.
#[path = "build_support/schema.rs"]
mod schema;
use schema::{MODULES, build, sources};

/// Generate this package's namespaces from its declared build dependency.
fn main() {
    let local = MODULES.map(|module| (module, module.rust_path()));
    sources(&local).and_then(build).expect("generate all shared Platform bindings");
}
