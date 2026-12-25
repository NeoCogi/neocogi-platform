//! Actual selected consumer graphs and invalid selection diagnostics, with no nested build.
#![cfg(not(target_arch = "wasm32"))]
use std::{collections::HashSet, fs, path::Path, process::Command};

/// Platform is a normal cdylib. The application builds all remaining plugins as artifacts.
#[test]
fn cargo_declares_native_providers_as_shared_libraries() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["metadata", "--no-deps", "--offline", "--locked", "--format-version=1"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let shim = packages.iter().find(|package| package["name"] == "neocogi-platform-dylib").unwrap();
    // The RELR linker configuration is a host build script. Only the
    // deployed target participates in the application's plugin graph.
    let targets = shim["targets"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|target| target["kind"] != serde_json::json!(["custom-build"]))
        .collect::<Vec<_>>();
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["name"], "nc_platform");
    assert_eq!(targets[0]["kind"], serde_json::json!(["cdylib"]));
    assert_eq!(targets[0]["crate_types"], serde_json::json!(["cdylib"]));

    for (package, provider) in [
        ("neocogi-platform-examples", "nc-serialization"),
        ("neocogi-platform-examples", "neocogi-scene-ncb"),
        ("neocogi-platform-examples", "neocogi-gltf-dylib"),
        ("neocogi-platform-examples", "neocogi-viewer-dylib"),
    ] {
        let consumer = packages.iter().find(|p| p["name"] == package).unwrap();
        let artifact = consumer["dependencies"].as_array().unwrap().iter().find(|dep| dep["name"] == provider).unwrap();
        assert!(artifact["kind"].is_null(), "{provider} must use the target profile");
        assert_eq!(artifact["artifact"]["kinds"], serde_json::json!(["cdylib"]));
        assert_eq!(artifact["artifact"]["lib"], false, "no Rust link edge into the viewer");
    }
    for name in [
        "neocogi-viewer",
        "neocogi-viewer-contracts",
        "neocogi-viewer-dylib",
        "neocogi-platform-examples",
        "neocogi-example-plugins",
        "neocogi-example-stage",
        "neocogi-scene-ncb",
        "neocogi-scene-runtime",
        "neocogi-scene-contracts",
        "neocogi-gltf",
        "neocogi-gltf-dylib",
    ] {
        let package = packages.iter().find(|p| p["name"] == name).unwrap();
        assert_eq!(package["publish"], serde_json::json!([]), "{name} must remain private");
        assert!(Path::new(package["manifest_path"].as_str().unwrap()).starts_with(Path::new(metadata["workspace_root"].as_str().unwrap()).join("examples")));
    }
}

/// Cargo's build dependencies default to opt-level 0 and unwinding even in min-size.
/// Inspect the planned compiler settings for the artifacts and their implementations.
#[test]
fn example_plugins_use_the_viewers_min_size_profile() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--offline",
            "--locked",
            "--profile",
            "min-size",
            "--no-default-features",
            "--features",
            "dynamic",
            "--bin",
            "gltf_brainstem",
            "-Zunstable-options",
            "--unit-graph",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let graph: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let units = graph["units"].as_array().unwrap();
    let viewer = &units[graph["roots"][0].as_u64().unwrap() as usize];
    assert_eq!(viewer["profile"]["opt_level"], "z");
    for name in [
        "nc_serialization",
        "neocogi_com_serialization",
        "nc_gltf",
        "neocogi_gltf",
        "gltf",
        "neocogi_viewer",
        "nc_viewer",
        "nc_scene_ncb",
        "neocogi_scene_runtime",
    ] {
        let mut matches = units.iter().filter(|unit| unit["target"]["name"] == name);
        let plugin = matches.next().expect("target plugin unit");
        assert!(matches.next().is_none(), "unexpected second {name} build");
        assert_eq!(plugin["platform"], viewer["platform"], "{name}");
        assert_eq!(plugin["profile"], viewer["profile"], "{name}");
    }
}

/// The Platform and scene providers share the application's host and codec plugins.
#[test]
fn platform_and_scene_providers_do_not_link_the_com_host_or_codecs() {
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
            "-p",
            "neocogi-gltf-dylib",
            "-p",
            "neocogi-viewer-dylib",
            "-p",
            "neocogi-scene-ncb",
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
    let selected = serde_json::to_string(features).unwrap();
    let manifest = format!(
        "[workspace]\n[package]\nname='example-graph'\nversion='0.0.0'\nedition='2024'\n[dependencies]\nneocogi-platform-examples={{path={path},default-features=false,features={selected}}}\n"
    );
    fs::write(directory.path().join("Cargo.toml"), manifest).unwrap();
    fs::copy(package.join("../../Cargo.lock"), directory.path().join("Cargo.lock")).unwrap();
    let mut command = Command::new(env!("CARGO"));
    // This isolated caller lives outside the checkout's nightly Cargo configuration.
    command
        .current_dir(directory.path())
        .args(["tree", "-Zbindeps", "--offline", "--edges", edges, "--prefix", "none", "--format", "{p}"]);
    if edges == "normal" {
        // Cargo tree includes artifact edges. Exclude only verified cdylibs
        // so an independent Rust dependency on an implementation still fails.
        command.args(["--prune", "neocogi-gltf-dylib", "--prune", "neocogi-viewer-dylib"]);
        command.args(["--prune", "nc-serialization", "--prune", "neocogi-scene-ncb"]);
    }
    let output = command.output().unwrap();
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

/// The example importer and its parser dependencies belong only to the plugin.
#[test]
fn scene_loading_is_dynamic_even_with_a_static_platform() {
    for features in [&["dynamic"][..], &["static", "glow"][..]] {
        let linked = graph(features, "normal");
        assert!(linked.contains("neocogi-scene-contracts"));
        assert!(linked.contains("neocogi-viewer-contracts"));
        for implementation in [
            "clap",
            "neocogi-scene-runtime",
            "neocogi-com-serialization",
            "neocogi-viewer",
            "image",
            "neocogi-gltf",
            "gltf",
            "gltf-json",
            "gltf-derive",
        ] {
            assert!(!linked.contains(implementation), "viewer links {implementation}");
        }
        let full = graph(features, "normal,build");
        assert!(full.contains("neocogi-viewer-dylib") && full.contains("neocogi-scene-ncb") && full.contains("nc-serialization"));
        assert!(full.contains("neocogi-gltf-dylib") && full.contains("gltf"));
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

/// Neither the NCB reader nor presentation may link another input provider or backend.
#[test]
fn viewer_and_ncb_reader_have_no_host_gltf_or_graphics_backend() {
    let output = Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "tree",
            "--locked",
            "--offline",
            "-p",
            "neocogi-viewer-dylib",
            "-p",
            "neocogi-scene-ncb",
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
    for package in [
        "neocogi-com-host",
        "neocogi-gltf",
        "gltf",
        "neocogi-platform",
        "sdl2",
        "wgpu",
        "nc-serialization",
    ] {
        assert!(!tree.lines().any(|line| line.split_whitespace().next() == Some(package)), "{tree}");
    }
}
