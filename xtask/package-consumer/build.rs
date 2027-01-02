//! Independent source generation without deployment side effects.
use neocogi_platform_contracts::build::{Module, build, sources};

/// Every build input comes from a declared dependency or this consumer's own files.
fn main() {
    // Generate local renderer and platform bindings with a canonical audio import.
    sources(&[
        (Module::Renderer, "package_projection::gpu_contracts"),
        (Module::Shader, "package_projection::shader_ir"),
        (Module::Backend, "package_projection::renderer_backend"),
        (Module::Application, "package_projection::session"),
        (Module::Assembly, "package_projection::assembly"),
        (Module::Platform, "package_projection::platform_contracts"),
    ])
    .and_then(build)
    .expect("generate independent callers with canonical audio");
}
