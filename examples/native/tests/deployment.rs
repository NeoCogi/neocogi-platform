//! Actual final libraries, dependency failures and executable-relative relocation.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../gltf/artwork.rs"]
mod artwork;
use artwork::{DOWNLOADS, LICENSES, STAGED_DIR};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

/// Isolated relocated application; no runtime path points back to target or the checkout.
struct Deployment {
    /// Owns copied executables/libraries/assets through all child process outcomes.
    _directory: tempfile::TempDir,
    /// Application directory renamed after copying, so initial paths become invalid.
    root: PathBuf,
    /// Runtime backend selected for this isolated fixture.
    backend: neocogi_example_plugins::Backend,
}
impl Deployment {
    /// Copies Cargo-built final artifacts and all real example executables.
    fn new(assets: bool) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let before = directory.path().join("before");
        fs::create_dir_all(before.join("lib")).unwrap();
        let binaries = [
            env!("CARGO_BIN_EXE_deployment_probe"),
            env!("CARGO_BIN_EXE_triangle"),
            env!("CARGO_BIN_EXE_gltf_damaged_helmet"),
            env!("CARGO_BIN_EXE_gltf_brainstem"),
            env!("CARGO_BIN_EXE_gltf_to_ncb"),
        ];
        for source in binaries {
            fs::copy(source, before.join(Path::new(source).file_name().unwrap())).unwrap();
        }
        let profile = Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR"));
        let requested = std::env::var("NEOCOGI_TEST_BACKEND").ok();
        let backend = neocogi_example_plugins::Backend::parse(requested.as_deref().unwrap_or("glow")).expect("known test backend");
        for filename in [
            neocogi_example_plugins::library_filename(),
            &neocogi_platform_examples::serialization_filename(),
            &neocogi_platform_examples::gltf_filename(),
            &neocogi_platform_examples::viewer_filename(),
            &neocogi_platform_examples::ncb_filename(),
        ] {
            fs::copy(profile.join("lib").join(filename), before.join("lib").join(filename)).unwrap();
        }
        if assets {
            let source = profile.join(STAGED_DIR);
            let destination = before.join(STAGED_DIR);
            fs::create_dir_all(&destination).unwrap();
            for filename in DOWNLOADS.into_iter().chain(LICENSES) {
                fs::copy(source.join(filename), destination.join(filename)).expect("fetch example assets before native deployment acceptance");
            }
            // Reuse only a source-keyed validated cache; the renderer validates it
            // normally. This keeps adapter qualification from repeating CPU baking.
            let cache = Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/Cannon_Exterior.ibl");
            if cache.is_file() {
                fs::copy(cache, destination.join("Cannon_Exterior.ibl")).unwrap();
            }
        }
        let root = directory.path().join("relocated");
        fs::rename(before, &root).unwrap();
        // Unix resolves the running executable through any aliases in the temporary root.
        #[cfg(unix)]
        let root = root.canonicalize().unwrap();
        Self { _directory: directory, root, backend }
    }
    /// Launches directly with a neutral CWD and no Cargo-supplied loader search path.
    fn run(&self, binary: &str, args: &[&str], native: bool) -> Output {
        let mut command = Command::new(self.root.join(format!("{binary}{}", std::env::consts::EXE_SUFFIX)));
        command
            .args(args)
            .current_dir(self._directory.path())
            .env_remove("LD_LIBRARY_PATH")
            .env_remove("DYLD_LIBRARY_PATH")
            .env_remove("DYLD_FALLBACK_LIBRARY_PATH");
        if !native {
            command.env("SDL_VIDEODRIVER", "deliberately-invalid");
            command.env("SDL_AUDIODRIVER", "dummy");
        }
        command.output().unwrap()
    }

    /// Confirms admission failed with the selected path and preparation command before artwork work.
    fn expect_library_admission_error(&self, library: &Path) {
        let binary = Path::new(env!("CARGO_BIN_EXE_deployment_probe"));
        let profile = binary.parent().unwrap().file_name().unwrap().to_str().unwrap();
        let profile = if profile == "debug" { "dev" } else { profile };
        for (binary, code, args) in [
            ("deployment_probe", 24, &["--backend", self.backend.name()][..]),
            ("gltf_damaged_helmet", 1, &["--frames", "1", "--backend", self.backend.name()][..]),
            ("gltf_brainstem", 1, &["--frames", "1", "--backend", self.backend.name()][..]),
        ] {
            let failure = self.run(binary, args, false);
            let error = String::from_utf8_lossy(&failure.stderr);
            assert_eq!(failure.status.code(), Some(code), "{binary}: {error}");
            assert!(error.contains("NC_E_LOAD_FAILED"), "{binary}: {error}");
            assert!(error.contains(&library.display().to_string()), "{binary}: {error}");
            let hint = if library.ends_with(neocogi_example_plugins::library_filename()) {
                format!("cargo xtask stage-platform --backend {} --profile {profile}", self.backend.name())
            } else {
                format!("cargo build --profile {profile} -p neocogi-platform-examples")
            };
            assert!(error.contains(&hint), "{binary}: {error}");
            assert!(!error.contains("Preparing HDR") && !String::from_utf8_lossy(&failure.stdout).contains("Preparing HDR"));
        }
    }
}

/// The platform plugin owns playback and capture without requiring a window.
#[test]
fn relocated_audio_uses_platform_library_without_window_or_compiler_plugin() {
    let application = Deployment::new(false);
    let output = application.run("deployment_probe", &["--audio"], false);
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("Dynamic audio playback and capture acquired"));
}

/// The descriptor supplies the deployed backend; optional requests verify it without selecting another file.
#[test]
fn platform_identifies_its_backend_and_rejects_mismatched_requests() {
    use neocogi_example_plugins::Backend;
    let app = Deployment::new(false);
    let executable = app.root.join(format!("deployment_probe{}", std::env::consts::EXE_SUFFIX));
    let original = fs::read(&executable).unwrap();
    let automatic = app.run("deployment_probe", &[], false);
    assert!(automatic.status.success(), "{}", String::from_utf8_lossy(&automatic.stderr));
    assert!(String::from_utf8_lossy(&automatic.stdout).contains(app.backend.plugin_name()));
    for requested in Backend::ALL {
        let output = app.run("deployment_probe", &["--backend", requested.name()], false);
        if requested == app.backend {
            assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
            assert!(String::from_utf8_lossy(&output.stdout).contains(app.backend.plugin_name()));
        } else {
            assert_eq!(output.status.code(), Some(24));
            assert!(String::from_utf8_lossy(&output.stderr).contains("does not identify the requested"));
            for binary in ["gltf_brainstem", "gltf_damaged_helmet"] {
                let mismatch = app.run(binary, &["--backend", requested.name(), "--frames", "1"], false);
                assert_eq!(mismatch.status.code(), Some(1));
                let error = String::from_utf8_lossy(&mismatch.stderr);
                assert!(error.contains("does not identify the requested"), "{error}");
                assert!(!String::from_utf8_lossy(&mismatch.stdout).contains("Preparing HDR"));
            }
        }
        assert_eq!(fs::read(&executable).unwrap(), original);
    }
    let unknown = app.run("deployment_probe", &["--backend", "metal"], false);
    assert_eq!(unknown.status.code(), Some(24));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("Unknown backend"));
}

/// Platform provides compilation without a separate compiler plugin.
#[test]
fn relocated_platform_owns_compilation_and_missing_library_reports_setup() {
    let app = Deployment::new(false);
    let valid = app.run("deployment_probe", &["valid"], false);
    assert!(valid.status.success(), "{}", String::from_utf8_lossy(&valid.stderr));
    assert!(String::from_utf8_lossy(&valid.stdout).contains("Dynamic platform root acquired"));
    let filename = neocogi_example_plugins::library_filename();
    let source = app.root.join("lib").join(filename);
    let held = app.root.join(filename);
    fs::rename(&source, &held).unwrap();
    app.expect_library_admission_error(&source);
    for key in ["--frames", "--time", "--exposure", "--asset", "--environment"] {
        let result = app.run("gltf_brainstem", &[key, "--backend", app.backend.name(), "1"], false);
        let error = String::from_utf8_lossy(&result.stderr);
        assert_eq!(result.status.code(), Some(1));
        assert!(error.contains(key) && !error.contains("stage-platform"), "{error}");
    }
    for (binary, code) in [("triangle", 1), ("deployment_probe", 24)] {
        let result = app.run(binary, &["--backend", "metal"], false);
        assert_eq!(result.status.code(), Some(code));
        assert!(String::from_utf8_lossy(&result.stderr).contains("Unknown backend"));
    }
    // Help skips deployment only after validation, wherever the backend pair appears.
    for (binary, code) in [("gltf_brainstem", 1), ("triangle", 1), ("deployment_probe", 24)] {
        for args in [["--help", "--backend", "glow"], ["--backend", "glow", "--help"]] {
            assert!(app.run(binary, &args, false).status.success());
        }
        for args in [&["--help", "--backend"][..], &["--help", "--backend", "glow", "--backend", "vulkan"]] {
            let output = app.run(binary, args, false);
            assert_eq!(output.status.code(), Some(code), "{binary} {args:?}");
            assert!(String::from_utf8_lossy(&output.stderr).contains("--backend"));
        }
    }
    for (binary, code, mode) in [("triangle", 1, "1"), ("deployment_probe", 24, "--audio")] {
        for args in [["--help", mode], [mode, "--help"]] {
            assert_eq!(app.run(binary, &args, false).status.code(), Some(code), "{binary} {args:?}");
        }
    }
    for binary in ["triangle", "deployment_probe", "gltf_damaged_helmet", "gltf_brainstem", "gltf_to_ncb"] {
        assert!(app.run(binary, &["--help"], false).status.success(), "help needs no provider or artwork");
    }
    // A real scene provider at the Platform path must fail identity checking.
    fs::copy(app.root.join("lib").join(neocogi_platform_examples::gltf_filename()), &source).unwrap();
    let failure = app.run("deployment_probe", &[], false);
    assert_eq!(failure.status.code(), Some(24));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("unrecognized backend descriptor"));
}

/// Both codecs run across the native ABI. Removing the serialization library must
/// fail before opening a window or processing assets, even with Platform present.
#[test]
fn relocated_serialization_requires_its_own_dynamic_provider() {
    let app = Deployment::new(false);
    let output = app.run("deployment_probe", &["--serialization"], false);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Dynamic NCB and JSON round trips passed"));
    let source = app.root.join("lib").join(neocogi_platform_examples::serialization_filename());
    fs::remove_file(&source).unwrap();
    app.expect_library_admission_error(&source);

    // A valid library at the wrong path still has the wrong descriptor.
    fs::copy(app.root.join("lib").join(neocogi_example_plugins::library_filename()), &source).unwrap();
    let failure = app.run("deployment_probe", &[], false);
    assert_eq!(failure.status.code(), Some(24));
    assert!(String::from_utf8_lossy(&failure.stderr).contains("Expected the nc.serialization plugin"));
}

/// Viewers need the executable-relative scene plugin before importing any file.
/// Help and the unrelated platform probe remain usable without it.
#[test]
fn relocated_scene_loader_is_required_only_by_the_viewers() {
    let app = Deployment::new(false);
    let path = app.root.join("lib").join(neocogi_platform_examples::gltf_filename());
    let missing = app.root.join("not-present.gltf");
    let args = ["--asset", missing.to_str().unwrap(), "--frames", "1"];
    let failure = app.run("gltf_brainstem", &args, false);
    let diagnostic = String::from_utf8_lossy(&failure.stderr);
    assert_eq!(failure.status.code(), Some(1), "{diagnostic}");
    assert!(diagnostic.contains("not-present.gltf"), "{diagnostic}");
    fs::remove_file(&path).unwrap();
    for viewer in ["gltf_brainstem", "gltf_damaged_helmet"] {
        assert!(app.run(viewer, &["--help"], false).status.success());
        let failure = app.run(viewer, &args, false);
        let diagnostic = String::from_utf8_lossy(&failure.stderr);
        assert_eq!(failure.status.code(), Some(1), "{diagnostic}");
        assert!(
            diagnostic.contains("NC_E_LOAD_FAILED") && diagnostic.contains(&path.display().to_string()),
            "{diagnostic}"
        );
        assert!(!diagnostic.contains("not-present.gltf"));
    }
    assert!(app.run("deployment_probe", &[], false).status.success());
    fs::write(&path, b"invalid scene plugin").unwrap();
    let failure = app.run("gltf_brainstem", &args, false);
    let diagnostic = String::from_utf8_lossy(&failure.stderr);
    assert!(
        !failure.status.success() && diagnostic.contains("fatal neocogi-com-sdk plugin load failure:"),
        "{diagnostic}"
    );
}

/// Mode-zero regular files yield the same owned startup error as absent files under an unprivileged account.
#[cfg(unix)]
#[test]
fn relocated_unreadable_library_returns_owned_error() {
    use std::{io::ErrorKind, os::unix::fs::PermissionsExt};

    let app = Deployment::new(false);
    let source = app.root.join("lib").join(neocogi_example_plugins::library_filename());
    let original = fs::metadata(&source).unwrap().permissions();
    fs::set_permissions(&source, fs::Permissions::from_mode(0o000)).unwrap();
    assert!(source.is_file());
    match fs::File::open(&source) {
        Err(error) => assert_eq!(error.kind(), ErrorKind::PermissionDenied),
        Ok(_) => {
            eprintln!("Unreadable-provider case requires an account subject to mode-bit read permission");
            return;
        }
    }
    app.expect_library_admission_error(&source);
    fs::set_permissions(&source, original).unwrap();
    let valid = app.run("deployment_probe", &["--backend", app.backend.name()], false);
    assert!(valid.status.success(), "{}", String::from_utf8_lossy(&valid.stderr));
    assert!(String::from_utf8_lossy(&valid.stdout).contains("Dynamic platform root acquired"));
}

/// The SDK still terminates the subprocess when a readable file is an invalid native library.
#[test]
fn relocated_readable_corrupt_library_fails_in_sdk_validation() {
    for filename in [
        neocogi_example_plugins::library_filename(),
        &neocogi_platform_examples::serialization_filename(),
    ] {
        let app = Deployment::new(false);
        let source = app.root.join("lib").join(filename);
        fs::write(&source, b"invalid library").unwrap();
        let failure = app.run("deployment_probe", &["--backend", app.backend.name()], false);
        let error = String::from_utf8_lossy(&failure.stderr);
        assert!(!failure.status.success() && failure.status.code() != Some(24), "{error}");
        assert!(error.contains("fatal neocogi-com-sdk plugin load failure:"), "{error}");
        assert!(error.contains(&source.display().to_string()), "{error}");
    }
}

/// The same public render loop draws models through the one loaded platform library.
#[test]
#[ignore = "requires fetched glTF/HDR assets and a native display/driver; GL permits SDL offscreen"]
fn relocated_dynamic_examples_render_triangle_helmet_and_animated_brainstem() {
    let app = Deployment::new(true);
    for args in [["0", "--backend", app.backend.name()], ["--backend", app.backend.name(), "0"]] {
        let output = app.run("triangle", &args, true);
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("Rendered 0 platform frames."));
    }
    for (binary, args) in [
        ("triangle", vec!["3"]),
        ("gltf_damaged_helmet", vec!["--frames", "3"]),
        ("gltf_brainstem", vec!["--frames", "3", "--time", "1"]),
    ] {
        let output = app.run(binary, &args, true);
        assert!(
            output.status.success(),
            "{binary}: {}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("Rendered 3"), "{binary}");
    }
}

/// Help and Platform-only applications need no viewer. A missing viewer is
/// diagnosed before trying to open a model, even from another working directory.
#[test]
fn relocated_viewer_is_separate_from_scene_import() {
    let app = Deployment::new(false);
    let path = app.root.join("lib").join(neocogi_platform_examples::viewer_filename());
    fs::remove_file(&path).unwrap();
    assert!(app.run("deployment_probe", &[], false).status.success());
    for viewer in ["gltf_damaged_helmet", "gltf_brainstem"] {
        assert!(app.run(viewer, &["--help"], false).status.success());
        let failure = app.run(viewer, &["--asset", "missing.glb"], false);
        assert_eq!(failure.status.code(), Some(1));
        let message = String::from_utf8_lossy(&failure.stderr);
        assert!(
            message.contains("NC_E_LOAD_FAILED") && message.contains(&path.display().to_string()),
            "{message}"
        );
    }
}

/// The converter requires no presentation stack. Playback then needs neither
/// the original file nor its importer and resolves the default --ncb location.
#[test]
#[ignore = "requires fetched BrainStem, HDR and a native display or offscreen Glow"]
fn relocated_ncb_uses_only_the_selected_importer() {
    let app = Deployment::new(true);
    let lib = app.root.join("lib");
    let viewer = lib.join(neocogi_platform_examples::viewer_filename());
    let platform = lib.join(neocogi_example_plugins::library_filename());
    for path in [&viewer, &platform] {
        fs::rename(path, path.with_extension("disabled")).unwrap();
    }
    let source = app.root.join(STAGED_DIR).join(artwork::BRAINSTEM);
    let output = app.run("gltf_to_ncb", &[source.to_str().unwrap()], false);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    for path in [&viewer, &platform] {
        fs::rename(path.with_extension("disabled"), path).unwrap();
    }
    assert!(app.root.join(STAGED_DIR).join(artwork::CONVERSIONS[0]).is_file());
    fs::remove_file(source).unwrap();
    fs::remove_file(lib.join(neocogi_platform_examples::gltf_filename())).unwrap();
    let output = app.run("gltf_brainstem", &["--ncb", "--frames", "3", "--time", "1"], true);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("Rendered 3"));
    let plugin = lib.join(neocogi_platform_examples::ncb_filename());
    fs::remove_file(&plugin).unwrap();
    let output = app.run("gltf_brainstem", &["--ncb", "--frames", "1"], false);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains(&plugin.display().to_string()));
}
