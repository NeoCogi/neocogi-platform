//! Build the profiler input in private Cargo roots and publish one verified native deployment.
use super::{APPLICATIONS, Backend, Options};
use crate::{
    artwork::{CONVERSIONS, DOWNLOADS, LICENSES, STAGED_DIR},
    assets::{gltf_download_directory, require_gltf_downloads},
    cargo_artifacts::{CargoDirectories, owned_artifact, receipts},
    native::{FileCheck, Kind, ProducedArtifact, SHIM, select, verify_staged},
    workspace::Workspace,
};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// The application package declares more bins than the three qualification workloads.
const EXAMPLES: &str = "neocogi-platform-examples";
/// All producing native artifacts use this repository profile.
pub(super) const PROFILE: &str = "min-size";

/// Checked staging provenance for one requested Cargo target.
#[derive(Debug, Serialize)]
pub(super) struct BuiltArtifact {
    /// Exact package ID from Cargo's compiler-artifact message.
    package_id: String,
    /// Manifest of the producing package, including registry dependencies.
    manifest_path: PathBuf,
    /// Cargo target name and kind, documented independently of file names.
    target: String,
    /// Cargo target roles for the selected receipt.
    kind: Vec<String>,
    /// Full feature set in the actual compiler-artifact message.
    features: BTreeSet<String>,
    /// Source and staged file evidence.
    pub(super) file: FileCheck,
}

/// Provenance of all authored and produced inputs admitted to the candidate.
#[derive(Serialize)]
pub(super) struct Deployment {
    /// Run-owned normal provider, explicitly staged from the selected Cargo receipt.
    pub(super) provider: BuiltArtifact,
    /// Locked serialization cdylib staged alongside the platform by the application build.
    serialization: BuiltArtifact,
    /// Private glTF scene plugin shared by the two model viewers.
    scene: BuiltArtifact,
    /// Format-independent presentation plugin used by both model workloads.
    viewer: BuiltArtifact,
    /// Separately staged reader for converted scenes.
    ncb: BuiltArtifact,
    /// One checked executable per measured workload, keyed by target name.
    applications: BTreeMap<&'static str, BuiltArtifact>,
    /// Required model, HDR and license files plus any authored cache staged before warmup.
    assets: Vec<FileCheck>,
}

/// Completed publication with actual toolchain evidence from the producing Cargo context.
pub(super) struct Prepared {
    /// Stable report-local directory containing the candidate to time.
    pub(super) candidate: PathBuf,
    /// Verbose version information from Cargo's selected Rust compiler.
    pub(super) rustc: String,
    /// Evidence of the specific inputs moved into the candidate.
    pub(super) deployment: Deployment,
}

impl ProducedArtifact {
    /// Match the staged bytes with this run's receipt and bind them to its provenance.
    fn verify(self, draft: &Path, destination: &Path) -> Result<BuiltArtifact> {
        let file = verify_staged(&self.path, draft, destination)?;
        ensure!(file.bytes > 0, "empty native artifact {}", self.path.display());
        Ok(BuiltArtifact {
            package_id: self.receipt.package_id,
            manifest_path: self.receipt.manifest_path,
            target: self.receipt.target.name,
            kind: self.receipt.target.kind,
            features: self.receipt.features,
            file,
        })
    }
}

/// The serialization dependency has no workspace member. Use the locked build's
/// registry receipt and require its file in the run's private intermediate tree.
fn serialization_artifact(bytes: &[u8], build: &Path) -> Result<ProducedArtifact> {
    let mut plugins = receipts(bytes)?
        .into_iter()
        .filter(|receipt| receipt.target.name == "nc_serialization" && receipt.target.kind == [Kind::Provider.cargo_name()]);
    let receipt = plugins.next().context("missing nc_serialization cdylib receipt")?;
    ensure!(plugins.next().is_none(), "multiple nc_serialization cdylib receipts");
    ensure!(
        receipt.package_id.starts_with("registry+") && receipt.package_id.contains("#nc-serialization@") && receipt.features.is_empty(),
        "unexpected serialization provider or features in {}",
        receipt.package_id
    );
    let path = owned_artifact(&Kind::Provider.output(&receipt)?, build)?;
    Ok(ProducedArtifact { receipt, path })
}

/// Preserve both streams through build failures and retain the raw output used for receipt admission.
fn cargo_log(command: &mut Command, logs: &Path, phase: &str) -> Result<PathBuf> {
    let stdout = logs.join(format!("{phase}.stdout"));
    let stderr = logs.join(format!("{phase}.stderr"));
    eprintln!("+ {command:?}");
    let status = command
        .stdout(Stdio::from(fs::File::create(&stdout)?))
        .stderr(Stdio::from(fs::File::create(&stderr)?))
        .status()
        .with_context(|| format!("start {command:?}"))?;
    ensure!(status.success(), "{phase} failed ({status}); see {} and {}", stdout.display(), stderr.display());
    Ok(stdout)
}

/// Record the compiler through Cargo so the caller's rustup, rustc and wrapper selections apply.
fn compiler_version(command: &mut Command, logs: &Path) -> Result<String> {
    // Cargo's information-only --print path forwards extra arguments to the selected compiler.
    // rustc handles -vV before the requested print format, so this never compiles a target.
    let output = cargo_log(command.args(["-Z", "unstable-options", "--print", "target-libdir", "--", "-vV"]), logs, "rustc")?;
    let version = fs::read_to_string(output)?;
    ensure!(
        version.starts_with("rustc ") && version.lines().any(|line| line.starts_with("host: ")),
        "Cargo did not report a Rust compiler version"
    );
    Ok(version.trim_end().to_owned())
}

/// Build every input in one isolated Cargo phase and publish only the fully checked candidate.
pub(super) fn prepare(workspace: &Workspace, options: &Options, output: &Path, logs: &Path) -> Result<Prepared> {
    let authored = gltf_download_directory(workspace.root());
    require_gltf_downloads(&authored)?;
    let shim = workspace.member(SHIM, "crates/platform-dylib/Cargo.toml")?;
    let examples = workspace.member(EXAMPLES, "examples/native/Cargo.toml")?;
    let ncb = workspace.member("neocogi-scene-ncb", "examples/scene-ncb/Cargo.toml")?;
    let viewer = workspace.member("neocogi-viewer-dylib", "examples/viewer/dylib/Cargo.toml")?;
    let gltf = workspace.member("neocogi-gltf-dylib", "examples/gltf/dylib/Cargo.toml")?;
    let artifacts = tempfile::Builder::new()
        .prefix(".cargo-")
        .tempdir_in(output)
        .context("create private Cargo build root")?;
    let directories = CargoDirectories::create(artifacts.path(), "native")?;
    let draft = tempfile::Builder::new()
        .prefix(".candidate-")
        .tempdir_in(output)
        .context("create private draft deployment")?;
    let cargo = |subcommand| directories.command(workspace.cargo_workspace(subcommand));
    let backend_features = options.backend.features(options.shader_python);
    let application_features = if options.shader_python { "dynamic,shader-python" } else { "dynamic" };
    let rustc = compiler_version(
        cargo("rustc").args([
            "--locked",
            "--profile",
            PROFILE,
            "-p",
            SHIM,
            "--no-default-features",
            "--features",
            &backend_features,
            "--lib",
        ]),
        logs,
    )?;
    // The static corpus reads source files and does not consume the candidate.
    cargo_log(
        cargo("test")
            .args(["--locked", "-p", EXAMPLES, "--no-default-features", "--features"])
            .arg(format!("static,{backend_features},test-support"))
            .args(["--test", "shader_corpus"])
            .env_remove("NEOCOGI_CARGO_PROFILE_DIR")
            .env("NEOCOGI_NATIVE_OUTPUT_DIR", artifacts.path().join("corpus-stage"))
            .env("NEOCOGI_SHADER_ARTIFACT_DIR", output.join("corpus"))
            .env("NEOCOGI_SHADER_VALIDATORS", "1"),
        logs,
        "corpus",
    )?;
    let library_output = cargo_log(
        cargo("build")
            .args([
                "--locked",
                "--profile",
                PROFILE,
                "-p",
                SHIM,
                "--no-default-features",
                "--features",
                &backend_features,
                "--lib",
                "--message-format=json",
            ])
            .env_remove("NEOCOGI_NATIVE_OUTPUT_DIR"),
        logs,
        "provider",
    )?;
    let target = directories.target.canonicalize()?;
    let library = select(&fs::read(library_output)?, shim, &backend_features, Kind::Provider, &["nc_platform"], &target)?
        .remove("nc_platform")
        .expect("validated platform receipt");
    // The application build stages its own artifact dependencies only. Keep
    // Platform inside this private deployment and verify it again before publishing.
    neocogi_platform_contracts::build::layout::stage_library(&library.path, draft.path())?;
    let mut build = cargo("build");
    build
        .args([
            "--locked",
            "--profile",
            PROFILE,
            "-p",
            EXAMPLES,
            "--no-default-features",
            "--features",
            application_features,
            "--message-format=json",
        ])
        .env(
            "NEOCOGI_CARGO_PROFILE_DIR",
            library.path.parent().context("library is missing a Cargo profile directory")?,
        )
        .env("NEOCOGI_NATIVE_OUTPUT_DIR", draft.path());
    for name in APPLICATIONS {
        build.args(["--bin", name]);
    }
    let apps_output = cargo_log(&mut build, logs, "applications")?;
    let records = fs::read(apps_output)?;
    let apps = select(&records, examples, application_features, Kind::Application, &APPLICATIONS, &target)?;
    let intermediate = directories.build.canonicalize()?;
    let plugin = |member, name: &str| -> Result<BuiltArtifact> {
        let artifact = select(&records, member, "", Kind::Provider, &[name], &intermediate)?
            .remove(name)
            .expect("validated example plugin receipt");
        let relative = Path::new("lib").join(artifact.path.file_name().context("example plugin filename")?);
        artifact.verify(draft.path(), &relative)
    };
    let scene = plugin(gltf, "nc_gltf")?;
    let viewer = plugin(viewer, "nc_viewer")?;
    let ncb = plugin(ncb, "nc_scene_ncb")?;
    let codec = serialization_artifact(&records, &intermediate)?;
    let codec_relative = Path::new("lib").join(codec.path.file_name().context("serialization filename")?);
    let serialization = codec.verify(draft.path(), &codec_relative)?;
    let library_relative = Path::new("lib").join(library.path.file_name().context("library filename")?);
    let provider = library.verify(draft.path(), &library_relative)?;
    if matches!(options.backend, Backend::Vulkan) {
        ensure!(
            provider.file.bytes < 524_288,
            "complete Vulkan platform exceeds its byte cap: {}",
            provider.file.bytes
        );
    }
    let mut applications = BTreeMap::new();
    for (name, artifact) in apps {
        let relative = PathBuf::from(artifact.path.file_name().context("executable filename")?);
        fs::copy(&artifact.path, draft.path().join(&relative))?;
        applications.insert(name, artifact.verify(draft.path(), &relative)?);
    }
    let mut assets = Vec::new();
    for (name, directory) in DOWNLOADS
        .into_iter()
        .chain(CONVERSIONS.into_iter().filter(|name| authored.join(name).is_file()))
        .map(|name| (name, authored.as_path()))
        .chain(LICENSES.into_iter().map(|name| (name, authored.parent().expect("glTF source location"))))
    {
        assets.push(verify_staged(&directory.join(name), draft.path(), &Path::new(STAGED_DIR).join(name))?);
    }
    // Warmup may produce a replacement for a missing or invalid cache. Record any authored cache
    // now and the actual warmed cache independently before measurement.
    let cache = authored.join("Cannon_Exterior.ibl");
    if cache.is_file() {
        let relative = Path::new(STAGED_DIR).join("Cannon_Exterior.ibl");
        fs::copy(&cache, draft.path().join(&relative))?;
        assets.push(verify_staged(&cache, draft.path(), &relative)?);
    }
    artifacts.close().context("remove private Cargo artifacts before publishing the candidate")?;
    let candidate = output.join("candidate");
    fs::rename(draft.path(), &candidate).with_context(|| format!("publish checked candidate {}", candidate.display()))?;
    Ok(Prepared {
        candidate,
        rustc,
        deployment: Deployment {
            provider,
            serialization,
            scene,
            viewer,
            ncb,
            applications,
            assets,
        },
    })
}

#[cfg(test)]
mod tests {
    use crate::workspace::Member;
    use super::*;
    use serde_json::{Value, json};

    /// A similarly named library or a second receipt cannot substitute for the plugin Cargo built.
    #[test]
    fn requires_one_locked_serialization_artifact() {
        let directory = tempfile::tempdir().unwrap();
        let build = directory.path().canonicalize().unwrap();
        let path = build.join(format!("{}nc_serialization{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX));
        fs::write(&path, b"codec").unwrap();
        let mut record = json!({
            "reason": "compiler-artifact",
            "package_id": "registry+https://example.org/index#nc-serialization@1.0.0",
            "manifest_path": build.join("Cargo.toml"),
            "target": {"name": "nc_serialization", "kind": ["cdylib"]},
            "filenames": [path],
        });
        let select = |data: &str| serialization_artifact(data.as_bytes(), &build);
        assert_eq!(select(&record.to_string()).unwrap().path, path);
        assert!(select("").is_err());
        assert!(select(&format!("{record}\n{record}")).is_err());
        record["package_id"] = json!("registry+https://example.org/index#other@1.0.0");
        assert!(select(&record.to_string()).is_err());
    }

    /// The fixture includes actual files so receipt paths pass the same physical checks as production.
    fn binary_receipt(member: &Member, target: &Path, name: &str) -> Value {
        let path = target.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        fs::write(&path, name).unwrap();
        json!({
            "reason": "compiler-artifact",
            "package_id": member.id,
            "manifest_path": member.manifest_path,
            "target": {"name": name, "kind": ["bin"]},
            "features": ["dynamic"],
            "filenames": [path],
            "executable": path,
        })
    }

    /// Exactly the three workloads must come from the selected package, features, kind and final root.
    #[test]
    fn rejects_foreign_duplicate_wrong_feature_and_out_of_root_receipts() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        let target = root.join("target");
        fs::create_dir(&target).unwrap();
        let manifest_path = root.join("Cargo.toml");
        fs::write(&manifest_path, []).unwrap();
        let member = Member {
            id: "examples@1".into(),
            name: EXAMPLES.into(),
            manifest_path,
        };
        let mut all = Vec::new();
        for name in APPLICATIONS {
            all.push(binary_receipt(&member, &target, name));
        }
        let select = |records: &[Value]| {
            super::select(
                records.iter().map(Value::to_string).collect::<Vec<_>>().join("\n").as_bytes(),
                &member,
                "dynamic",
                Kind::Application,
                &APPLICATIONS,
                &target,
            )
        };
        assert_eq!(select(&all).unwrap().len(), APPLICATIONS.len());
        let unrelated = binary_receipt(&member, &target, "deployment_probe");
        all.push(unrelated);
        assert_eq!(select(&all).unwrap().len(), APPLICATIONS.len());
        all.pop();
        let backup = all[0].clone();
        all[0]["package_id"] = json!("other-package@1");
        assert!(select(&all).unwrap_err().to_string().contains("artifact package ID"));
        all[0] = backup.clone();
        let alternate = root.join("alternate.toml");
        fs::write(&alternate, []).unwrap();
        all[0]["manifest_path"] = json!(alternate);
        assert!(select(&all).unwrap_err().to_string().contains("artifact manifest"));
        all[0] = backup.clone();
        all[0]["features"] = json!(["dynamic", "shader-python"]);
        assert!(select(&all).unwrap_err().to_string().contains("artifact features"));
        all[0] = backup.clone();
        all[0]["target"]["kind"] = json!(["example"]);
        assert!(select(&all).unwrap_err().to_string().contains("matching bin receipt"));
        all[0] = binary_receipt(&member, &root, APPLICATIONS[0]);
        assert!(select(&all).unwrap_err().to_string().contains("outside the run's final target directory"));
        all[0] = backup.clone();
        all.push(backup);
        assert!(select(&all).unwrap_err().to_string().contains("multiple matching Cargo receipts"));
    }
}
