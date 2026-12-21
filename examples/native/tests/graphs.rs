//! Actual selected consumer graphs and invalid selection diagnostics, with no nested build.
#![cfg(not(target_arch = "wasm32"))]
use std::{collections::HashSet, fs, path::Path, process::Command};

/// Published shim artifacts come from one normal cdylib target, without library-example targets.
#[test]
fn cargo_declares_one_normal_platform_library() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["metadata", "--no-deps", "--offline", "--locked", "--format-version=1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let shim = metadata["packages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|package| package["name"] == "neocogi-platform-dylib")
        .unwrap();
    let targets = shim["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["name"], "nc_platform");
    assert_eq!(targets[0]["kind"], serde_json::json!(["cdylib"]));
    assert_eq!(targets[0]["crate_types"], serde_json::json!(["cdylib"]));
}

/// Neither Platform provider embeds the application host or the separate codecs.
#[test]
fn platform_providers_do_not_link_the_com_host_or_codecs() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "-p",
            "neocogi-platform",
            "-p",
            "neocogi-platform-dylib",
            "--all-features",
            "--target",
            "all",
            "--edges",
            "normal,build",
            "--prefix",
            "none",
            "--format",
            "{p}",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let tree = String::from_utf8(output.stdout).unwrap();
    for package in ["neocogi-com-host", "neocogi-com-serialization", "nc-serialization"] {
        assert!(!tree.lines().any(|line| line.split_whitespace().next() == Some(package)), "{tree}");
    }
}

/// Resolve one isolated consumer, explicitly selecting normal and/or build dependency edges.
fn graph(features: &[&str], edges: &str) -> HashSet<String> {
    let directory = tempfile::tempdir().unwrap();
    fs::create_dir(directory.path().join("src")).unwrap();
    fs::write(directory.path().join("src/lib.rs"), "").unwrap();
    let package = Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = serde_json::to_string(package.to_str().unwrap()).unwrap();
    let features = serde_json::to_string(features).unwrap();
    let manifest = format!(
        "[workspace]\n[package]\nname='example-graph'\nversion='0.0.0'\nedition='2024'\n[dependencies]\nneocogi-platform-examples={{path={path},default-features=false,features={features}}}\n"
    );
    fs::write(directory.path().join("Cargo.toml"), manifest).unwrap();
    fs::copy(package.join("../../Cargo.lock"), directory.path().join("Cargo.lock")).unwrap();
    let output = Command::new(env!("CARGO"))
        .current_dir(directory.path())
        // This isolated caller lives outside the checkout's nightly Cargo configuration.
        .args(["tree", "-Zbindeps", "--offline", "--edges", edges, "--prefix", "none", "--format", "{p}"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(|line| line.split_whitespace().next().unwrap().to_owned())
        .collect()
}

/// Dynamic executables contain no ordinary provider/backend dependency or linked fallback.
#[test]
fn static_and_dynamic_graphs_keep_provider_implementation_ownership_distinct() {
    let dynamic = graph(&["dynamic"], "normal");
    for forbidden in [
        "neocogi-platform",
        "nc-serialization",
        "neocogi-com-serialization",
        "naga",
        "sdl2",
        "glow",
        "wgpu",
        "ash",
    ] {
        assert!(!dynamic.contains(forbidden), "{dynamic:?}");
    }
    assert!(dynamic.contains("neocogi-platform-contracts"));
    assert!(dynamic.contains("neocogi-example-plugins"));
    assert!(dynamic.contains("neocogi-com-host"));
    for backend in ["glow", "vulkan", "wgpu"] {
        let linked = graph(&["static", backend], "normal");
        assert!(linked.contains("neocogi-platform"));
        assert!(linked.contains("neocogi-platform-contracts"));
        assert!(linked.contains("neocogi-com-host"));
        assert_eq!(linked.contains("naga"), backend == "wgpu");
        assert!(linked.contains("sdl2"));
        assert!(!linked.contains("neocogi-example-plugins"));
    }
}

/// Dynamic compilation must keep renderer features out of host-side build helpers too.
#[test]
fn dynamic_build_helpers_do_not_compile_shader_or_native_backend_implementations() {
    let selected = graph(&["dynamic"], "normal,build");
    for forbidden in ["neocogi-platform", "naga", "sdl2", "glow", "wgpu", "ash"] {
        assert!(!selected.contains(forbidden), "dynamic enabled {forbidden}: {selected:?}");
    }
    assert!(selected.contains("neocogi-idl"), "schema generation remains available");
    assert!(selected.contains("nc-serialization"), "the loader needs the standalone serialization artifact");
}

/// Selecting Python source in a dynamic application does not link a provider implementation.
#[test]
fn dynamic_python_source_keeps_the_compiler_in_platform() {
    let graph = graph(&["dynamic", "shader-python"], "normal,build");
    for forbidden in ["neocogi-platform", "naga", "sdl2", "glow", "wgpu", "ash"] {
        assert!(!graph.contains(forbidden), "dynamic Python source linked {forbidden}: {graph:?}");
    }
    assert!(graph.contains("neocogi-platform-contracts"));
}

/// Selection errors must precede implementation expansion, including every invalid subset.
#[test]
fn invalid_assembly_and_backend_subsets_report_only_selection_diagnostics() {
    let temporary = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs");
    let features = ["static", "dynamic", "glow", "vulkan", "wgpu"];
    for mask in 0u32..32 {
        if (mask & 3 == 1 && (mask >> 2).count_ones() == 1) || mask == 2 {
            continue;
        }
        let mut compiler = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
        compiler
            .args(["--edition=2024", "--crate-type=rlib", "--emit=metadata", "--crate-name=selection_probe"])
            .arg(&source)
            .arg("--out-dir")
            .arg(temporary.path());
        for (bit, feature) in features.iter().enumerate() {
            if mask & (1 << bit) != 0 {
                compiler.arg("--cfg").arg(format!("feature=\"{feature}\""));
            }
        }
        let result = compiler.output().unwrap();
        let diagnostic = String::from_utf8(result.stderr).unwrap();
        assert!(!result.status.success(), "{mask:05b}");
        assert!(
            diagnostic.contains("select exactly") || diagnostic.contains("mutually exclusive"),
            "{diagnostic}"
        );
        assert!(!diagnostic.contains("error["), "{mask:05b}: {diagnostic}");
    }
}
