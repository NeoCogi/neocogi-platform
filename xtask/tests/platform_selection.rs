//! Warm-cache acceptance for the actual dynamic example, provider and tools binary.
//! Each layout owns its private Cargo directories through the final child exit.
#![cfg(target_os = "linux")]

use std::{fs, path::Path, process::Command};

/// Retain enough Cargo context to diagnose a rejected build without dumping all JSON.
fn run(command: &mut Command) -> Vec<u8> {
    let output = command.output().unwrap();
    assert!(output.status.success(), "{command:?}: {}", String::from_utf8_lossy(&output.stderr));
    output.stdout
}

/// Run identical cached switches with merged or split build and target directories.
/// The optional explicit target also exercises Cargo's extra target directory level.
fn switches(split: bool) {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("target");
    let build = if split { directory.path().join("intermediates") } else { target.clone() };
    let rustc = run(Command::new("rustc").arg("-vV"));
    let triple = std::str::from_utf8(&rustc)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let profile_dir = |root: &Path| if split { root.join(triple) } else { root.to_path_buf() }.join("debug");
    let profile = profile_dir(&target);
    if split {
        // The explicit profile assertion must name an existing directory.
        fs::create_dir_all(&profile).unwrap();
    }
    let provider = "libnc_platform.so";
    let direct = profile.join(provider);
    let source = profile_dir(&target.join(".neocogi-platform")).join(provider);
    let staged = profile.join("lib").join(provider);
    let command = |program: &str| {
        let mut command = Command::new(program);
        command
            .current_dir(workspace)
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &build)
            .env_remove("NEOCOGI_NATIVE_OUTPUT_DIR")
            .env_remove("NEOCOGI_CARGO_PROFILE_DIR");
        if split {
            command.env("NEOCOGI_CARGO_PROFILE_DIR", &profile);
        }
        command
    };
    let for_target = |mut command: Command| {
        if split {
            command.arg("--target").arg(triple);
        }
        command
    };
    let stage = |backend: &str| {
        let mut tools = command(env!("CARGO_BIN_EXE_xtask"));
        tools.args(["stage-platform", "--offline", "--backend", backend]);
        run(&mut for_target(tools));
        assert!(fs::read(&source).unwrap() == fs::read(&staged).unwrap(), "wrong deployment for {backend}");
    };
    // Always ask the task to deploy the complete inventory, independent of the
    // raw application build's fingerprint and of the Platform-only selector.
    let deploy = |backend: &str| {
        let mut task = command(env!("CARGO_BIN_EXE_xtask"));
        task.args(["build", "--dynamic", "--offline", "--backend", backend]);
        run(&mut for_target(task));
        assert!(fs::read(&source).unwrap() == fs::read(&staged).unwrap(), "wrong deployment for {backend}");
        for provider in ["nc_serialization", "nc_viewer", "nc_gltf", "nc_scene_ncb"] {
            assert!(profile.join(format!("lib/lib{provider}.so")).is_file());
        }
    };
    let app = || {
        let mut cargo = command(env!("CARGO"));
        cargo.args([
            "build",
            "--locked",
            "--offline",
            "-p",
            "neocogi-platform-examples",
            "--no-default-features",
            "--features",
            "dynamic",
            "--bin",
            "deployment_probe",
            "--message-format=json-render-diagnostics",
        ]);
        let output = run(&mut for_target(cargo));
        let record = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| serde_json::from_slice::<serde_json::Value>(line).unwrap())
            .find(|record| record["reason"] == "compiler-artifact" && record["target"]["name"] == "neocogi_example_plugins")
            .expect("loader receipt");
        record["fresh"].as_bool().unwrap()
    };
    let clean = || {
        let mut cargo = command(env!("CARGO"));
        cargo.args(["clean", "--locked", "--offline", "-p", "neocogi-platform-dylib"]);
        run(&mut for_target(cargo));
        assert!(!direct.exists());
        assert!(source.is_file(), "partial Cargo clean reached the private Platform cache");
    };
    // Standalone installation also works before an application has been built.
    if !split {
        assert!(!profile.exists());
        stage("glow");
        assert!(!direct.exists());
        fs::remove_file(&staged).unwrap();
    }
    let codec = profile.join("lib/libnc_serialization.so");
    // The first build can generate inputs that invalidate the next build.
    // Establish a fresh baseline before testing either deployment transition.
    app();
    app();
    assert!(app(), "a raw build with no deployment must settle");
    assert!(!staged.exists() && !codec.exists());
    deploy("glow");
    assert!(!direct.exists() && !profile.join("libnc_platform.d").exists());
    app();
    assert!(app(), "the raw build must settle with all plugins deployed");
    let codec_bytes = fs::read(&codec).unwrap();
    fs::remove_file(&codec).unwrap();
    assert!(app(), "a missing plugin is independent of compilation");
    assert!(!codec.exists());
    deploy("glow");
    assert!(fs::read(&codec).unwrap() == codec_bytes);
    clean();
    app();
    assert!(staged.exists(), "compilation cannot retire a deployment");
    stage("glow");
    // A full dynamic deployment and a standalone switch must agree even when
    // Cargo reuses the requested provider from the other private profile.
    let extended = profile_dir(&target.join(".neocogi-platform/extended-rendering")).join(provider);
    for operation in ["build", "stage-platform"] {
        let mut task = command(env!("CARGO_BIN_EXE_xtask"));
        task.args([operation, "--extended-rendering", "--offline", "--backend", "glow"]);
        if operation == "build" {
            task.arg("--dynamic");
        }
        run(&mut for_target(task));
        assert!(fs::read(&extended).unwrap() == fs::read(&staged).unwrap());
        assert!(!direct.exists());
        stage("glow");
    }
    stage("vulkan");
    assert!(!direct.exists());
    // An independent Cargo invocation must still produce its normal output. Neither
    // task may overwrite or remove it, even when deploying a different backend.
    let mut cargo = command(env!("CARGO"));
    cargo.args([
        "build",
        "--locked",
        "--offline",
        "-p",
        "neocogi-platform-dylib",
        "--lib",
        "--no-default-features",
        "--features",
        "glow",
    ]);
    run(&mut for_target(cargo));
    let original = fs::read(&direct).unwrap();
    let modified = direct.metadata().unwrap().modified().unwrap();
    assert!(original != fs::read(&staged).unwrap(), "direct Glow replaced deployed Vulkan");
    deploy("vulkan");
    assert!(original == fs::read(&direct).unwrap());
    for (index, backend) in ["glow", "glow", "vulkan", "vulkan", "glow"].into_iter().enumerate() {
        let before = staged.metadata().unwrap().modified().unwrap();
        stage(backend);
        if index == 1 || index == 3 {
            assert_eq!(staged.metadata().unwrap().modified().unwrap(), before);
        }
        app();
        assert!(app(), "the unchanged loader must be fresh");
        assert!(fs::read(&source).unwrap() == fs::read(&staged).unwrap());
        assert!(original == fs::read(&direct).unwrap());
        assert_eq!(direct.metadata().unwrap().modified().unwrap(), modified);
        let other = if backend == "glow" { "vulkan" } else { "glow" };
        for expected in [None, Some(backend), Some(other)] {
            let mut probe = Command::new(profile.join("deployment_probe"));
            probe.current_dir(directory.path()).env("SDL_AUDIODRIVER", "dummy").arg("--audio");
            if let Some(name) = expected {
                probe.args(["--backend", name]);
            }
            let output = probe.output().unwrap();
            let error = String::from_utf8_lossy(&output.stderr);
            if expected == Some(other) {
                assert_eq!(output.status.code(), Some(24), "{error}");
                assert!(error.contains("does not identify the requested"), "{error}");
            } else {
                assert!(output.status.success(), "{error}");
                assert!(String::from_utf8_lossy(&output.stdout).contains(&format!("neocogi.platform.{backend}")));
            }
        }
    }
    fs::remove_file(&staged).unwrap();
    app();
    assert!(!staged.exists(), "a bare app build cannot choose or install a backend");
    stage("glow");
    clean();
    app();
    assert!(staged.exists(), "a partial Cargo clean does not withdraw a deployment");
    deploy("glow");
    assert!(!direct.exists());
}

/// Requires the native Linux CI dependencies for both renderer implementations.
#[test]
#[ignore = "builds Glow, Vulkan and the dynamic application in two isolated Cargo layouts"]
fn cached_deployment_and_independent_backend_selection() {
    switches(false);
    switches(true);
}
