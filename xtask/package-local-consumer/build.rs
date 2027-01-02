//! Generates all shared namespaces without a regular Platform Contracts dependency.
use neocogi_platform_contracts::build::{Module, build, sources};

/// Check the graph before another invocation replaces its file in OUT_DIR.
/// Each tested group is closed under imports and needs no regular Contracts dependency.
fn project(group: &[(Module, &str)]) -> Vec<neocogi_platform_contracts::build::BuildOutput> {
    let outputs = sources(group).and_then(build).expect("generate isolated bindings");
    assert_eq!(outputs.len(), group.len());
    let graph: serde_json::Value = serde_json::from_slice(&std::fs::read(&outputs[0].dependency_graph).unwrap()).unwrap();
    let reached = graph["modules"].as_object().unwrap();
    assert_eq!(reached.len(), group.len());
    for (module, _) in group {
        assert!(reached.contains_key(module.name()));
    }
    outputs
}

/// The emitted path of each namespace belongs exclusively to this consumer.
fn main() {
    let audio = (Module::Audio, "local_projection::sound");
    let renderer = (Module::Renderer, "local_projection::graphics");
    let platform = (Module::Platform, "local_projection::host");
    let shader = (Module::Shader, "local_projection::shader_ir");
    let backend = (Module::Backend, "local_projection::renderer_backend");
    let assembly = (Module::Assembly, "local_projection::assembly");
    let session = (Module::Application, "local_projection::session");
    let audio_only = project(&[audio]);
    let application = project(&[renderer, audio, platform, session]);
    let graphics = project(&[renderer, shader, backend]);
    let request = sources(&[renderer, audio, shader, backend, assembly, platform, session])
        .expect("prepare shared Platform sources")
        .include_root("schemas")
        .module("sample.a_b", "local_projection::first")
        .module("sample_a.b", "local_projection::second");
    let modules = build(request).expect("generate build-only projections");
    for isolated in audio_only.iter().chain(&application).chain(&graphics) {
        let full = modules.iter().find(|module| module.module_name == isolated.module_name).unwrap();
        assert_eq!(full.module_id, isolated.module_id);
        assert_eq!(full.abi_fingerprint, isolated.abi_fingerprint);
    }
    for (name, alias) in [("sample.a_b", "LOCAL_FIRST_IDL"), ("sample_a.b", "LOCAL_SECOND_IDL")] {
        let output = modules.iter().find(|module| module.module_name == name).unwrap();
        println!("cargo::rustc-env={alias}={}", output.include.display());
    }
}
