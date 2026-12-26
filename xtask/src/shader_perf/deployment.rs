//! Build the profiler input in private Cargo roots and publish one verified native deployment.
use super::{APPLICATIONS, Backend, Options};
use crate::{
    artwork::STAGED_DIR,
    assets::{gltf_download_directory, require_gltf_downloads},
    cargo_artifacts::CargoDirectories,
    native::{EXAMPLES, FileCheck, Kind, Plugins, ProducedArtifact, SHIM, select, verify_staged},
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

/// Exclusive size bounds for the complete compact Vulkan provider.
/// Opting into Python changes only that provider's allowance.
fn vulkan_size_limit(shader_python: bool) -> u64 {
    if shader_python { 600_000 } else { 524_288 }
}

/// Build every input in one isolated Cargo phase and publish only the fully checked candidate.
pub(super) fn prepare(workspace: &Workspace, options: &Options, output: &Path, logs: &Path) -> Result<Prepared> {
    let authored = gltf_download_directory(workspace.root())?;
    require_gltf_downloads(&authored)?;
    let shim = workspace.member(SHIM, "crates/platform-dylib/Cargo.toml")?;
    let examples = workspace.member(EXAMPLES, "examples/native/Cargo.toml")?;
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
            .env_remove("NEOCOGI_NATIVE_OUTPUT_DIR")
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
    // The task owns all copies into the candidate, including fresh artifact dependencies.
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
        .env_remove("NEOCOGI_CARGO_PROFILE_DIR")
        .env_remove("NEOCOGI_NATIVE_OUTPUT_DIR");
    for name in APPLICATIONS {
        build.args(["--bin", name]);
    }
    let apps_output = cargo_log(&mut build, logs, "applications")?;
    let records = fs::read(apps_output)?;
    let apps = select(&records, examples, application_features, Kind::Application, &APPLICATIONS, &target)?;
    let intermediate = directories.build.canonicalize()?;
    let plugins = Plugins::select(workspace, &records, &intermediate)?;
    plugins.stage(draft.path())?;
    let plugin = |artifact: ProducedArtifact| -> Result<BuiltArtifact> {
        let relative = Path::new("lib").join(artifact.path.file_name().context("example plugin filename")?);
        artifact.verify(draft.path(), &relative)
    };
    let scene = plugin(plugins.scene)?;
    let viewer = plugin(plugins.viewer)?;
    let ncb = plugin(plugins.ncb)?;
    let serialization = plugin(plugins.serialization)?;
    let library_relative = Path::new("lib").join(library.path.file_name().context("library filename")?);
    let provider = library.verify(draft.path(), &library_relative)?;
    if matches!(options.backend, Backend::Vulkan) {
        let limit = vulkan_size_limit(options.shader_python);
        ensure!(
            provider.file.bytes < limit,
            "complete Vulkan platform is {} bytes, expected less than {limit}",
            provider.file.bytes
        );
    }
    let mut applications = BTreeMap::new();
    for (name, artifact) in apps {
        let relative = PathBuf::from(artifact.path.file_name().context("executable filename")?);
        fs::copy(&artifact.path, draft.path().join(&relative))?;
        applications.insert(name, artifact.verify(draft.path(), &relative)?);
    }
    let slots = crate::assets::inventory(workspace.root())?;
    let layout = neocogi_platform_contracts::build::layout::CargoLayout {
        profile: None,
        destination: Some(draft.path().to_owned()),
    };
    neocogi_platform_contracts::build::layout::stage_file_slots(&workspace.root().join("examples/native"), &layout, &slots)?;
    let mut assets = Vec::new();
    for slot in slots {
        if let Some(source) = slot.source {
            assets.push(verify_staged(&source, draft.path(), &slot.destination)?);
        }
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

    /// A Python provider may exceed the default allocation. Its
    /// independent ceiling must match the CI dynamic library check.
    #[test]
    fn vulkan_provider_size_limit_depends_on_the_frontend() {
        assert_eq!(vulkan_size_limit(false), 524_288);
        assert_eq!(vulkan_size_limit(true), 600_000);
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
