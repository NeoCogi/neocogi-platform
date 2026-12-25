//! Select exact Cargo outputs for deployment and native shader qualification.
use crate::{
    assets::digest,
    cargo_artifacts::{ArtifactReceipt, owned_artifact, receipts},
    workspace::{Member, Workspace},
};
use anyhow::{Context, Result, ensure};
use neocogi_platform_contracts::build::layout::{mirror_library, stage_library};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The normal library provider is a separate package from the measured applications.
pub(crate) const SHIM: &str = "neocogi-platform-dylib";

/// Exactly the build-selected native platform implementations.
#[derive(Clone, Copy, clap::ValueEnum)]
pub(crate) enum Backend {
    /// GLSL ES 3.00 through GLES3.
    Glow,
    /// Direct SPIR-V through Vulkan.
    Vulkan,
    /// WGSL through WGPU's checked native translation.
    Wgpu,
}
impl Backend {
    /// Shared Cargo feature and optional runtime descriptor assertion.
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Glow => "glow",
            Self::Vulkan => "vulkan",
            Self::Wgpu => "wgpu",
        }
    }

    /// The only optional feature of the selected shim is the Python-like frontend.
    pub(crate) fn features(self, shader_python: bool) -> String {
        format!("{}{}", self.name(), if shader_python { ",shader-python" } else { "" })
    }
}

/// One admitted receipt and the exact native file selected from it.
#[derive(Debug)]
pub(crate) struct ProducedArtifact {
    /// Cargo's package, target and feature evidence.
    pub(crate) receipt: ArtifactReceipt,
    /// The verified native file in this run's Cargo directories.
    pub(crate) path: PathBuf,
}

/// Distinguish native final outputs from similarly named targets and intermediates.
#[derive(Clone, Copy)]
pub(crate) enum Kind {
    /// A normal Platform build for the selected target, which can differ from this host.
    Platform,
    /// A provider exposing its discovery entry point as a cdylib.
    Provider,
    /// A named workload's normal executable target.
    Application,
}

impl Kind {
    /// Select the exact target kind declared by the native workspace.
    pub(crate) fn cargo_name(self) -> &'static str {
        match self {
            Self::Provider | Self::Platform => "cdylib",
            Self::Application => "bin",
        }
    }

    /// Require a single normal final file, with path layout independent of Cargo profile placement.
    pub(crate) fn output(self, receipt: &ArtifactReceipt) -> Result<PathBuf> {
        let name = &receipt.target.name;
        let native_name = match self {
            Self::Platform => None,
            Self::Provider => Some(format!("{}{name}{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX)),
            Self::Application => Some(format!("{name}{}", std::env::consts::EXE_SUFFIX)),
        };
        let mut files = receipt.filenames.iter().filter(|file| {
            let basename = file.file_name().and_then(|name| name.to_str());
            match native_name.as_deref() {
                Some(expected) => basename == Some(expected),
                None => matches!(basename, Some("nc_platform.dll" | "libnc_platform.dylib" | "libnc_platform.so")),
            }
        });
        let file = files.next().with_context(|| format!("Cargo did not report the final file for {name}"))?;
        ensure!(files.next().is_none(), "Cargo reported multiple final files for {name}");
        if matches!(self, Self::Application) {
            ensure!(receipt.executable.as_ref() == Some(file), "Cargo did not report {name} as a final executable");
        }
        Ok(file.clone())
    }
}

/// Select exactly one valid receipt per requested target, ignoring unrelated Cargo outputs.
pub(crate) fn select<'a>(
    bytes: &[u8],
    member: &Member,
    requested_features: &str,
    kind: Kind,
    names: &[&'a str],
    target: &Path,
) -> Result<BTreeMap<&'a str, ProducedArtifact>> {
    let manifest = member.manifest_path.canonicalize()?;
    let features: BTreeSet<_> = requested_features.split(',').filter(|name| !name.is_empty()).collect();
    let mut selected = BTreeMap::new();
    for receipt in receipts(bytes)? {
        let Some(&name) = names.iter().find(|&&name| name == receipt.target.name) else {
            continue;
        };
        if receipt.target.kind != [kind.cargo_name()] {
            continue;
        }
        receipt.require_source(&member.id, &manifest)?;
        let actual: BTreeSet<_> = receipt.features.iter().map(String::as_str).collect();
        ensure!(actual == features, "unexpected {name} artifact features: {actual:?}, expected {features:?}");
        let path = owned_artifact(&kind.output(&receipt)?, target)?;
        ensure!(
            selected.insert(name, ProducedArtifact { receipt, path }).is_none(),
            "multiple matching Cargo receipts for {name}"
        );
    }
    for name in names {
        ensure!(
            selected.contains_key(name),
            "Cargo did not report a matching {} receipt for {name}",
            kind.cargo_name()
        );
    }
    Ok(selected)
}

/// One input's verified bytes and relative path in the published candidate tree.
#[derive(Debug, Serialize)]
pub(crate) struct FileCheck {
    /// Original authored or Cargo-reported path at the time of staging.
    source: PathBuf,
    /// Destination relative to the candidate root.
    staged: PathBuf,
    /// SHA-256 of the source file immediately before candidate publication.
    source_sha256: String,
    /// Independently calculated SHA-256 of the staged file.
    staged_sha256: String,
    /// Length of the verified staged file.
    pub(crate) bytes: u64,
}

/// Check the staged bytes against the exact source before exposing the deployment.
pub(crate) fn verify_staged(source: &Path, draft: &Path, relative: &Path) -> Result<FileCheck> {
    let staged = draft.join(relative);
    let staged_metadata = fs::symlink_metadata(&staged).with_context(|| format!("inspect staged file {}", staged.display()))?;
    ensure!(staged_metadata.is_file(), "staged file is not a regular file: {}", staged.display());
    let source_sha256 = digest(fs::File::open(source).with_context(|| format!("open source file {}", source.display()))?)?;
    let staged_sha256 = digest(fs::File::open(&staged)?)?;
    ensure!(
        source_sha256 == staged_sha256,
        "staged bytes differ from {} at {}",
        source.display(),
        staged.display()
    );
    Ok(FileCheck {
        source: source.to_path_buf(),
        staged: relative.to_path_buf(),
        source_sha256,
        staged_sha256,
        bytes: staged_metadata.len(),
    })
}

/// Inputs for a single explicit selection, independent of application features.
#[derive(clap::Args)]
pub(crate) struct StagePlatform {
    /// Renderer built into the shared library.
    #[arg(long, value_enum)]
    backend: Backend,
    /// Match the application profile, including custom profiles such as min-size.
    #[arg(long, default_value = "dev")]
    profile: String,
    /// Forward the application's explicit target triple to the provider build.
    #[arg(long)]
    target: Option<String>,
    /// Enable the Python-like frontend in addition to S-expressions.
    #[arg(long)]
    shader_python: bool,
    /// Require locally cached Cargo dependencies for the provider.
    #[arg(long)]
    offline: bool,
}

impl StagePlatform {
    /// Keep competing selectors out from Cargo selection through byte verification.
    /// Layout locks are acquired only during publication. Independent raw builds
    /// and cleans must not replace the source until this operation completes.
    pub(crate) fn run(self, workspace: &Workspace) -> Result<()> {
        let member = workspace.member(SHIM, "crates/platform-dylib/Cargo.toml")?;
        let target = workspace.developer_directories()?.target;
        fs::create_dir_all(&target)?;
        let target = target.canonicalize()?;
        let lock_path = target.join(".neocogi-platform-selection.lock");
        ensure!(!lock_path.is_symlink(), "unexpected symlink at {}", lock_path.display());
        let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_path)?;
        lock.lock().context("lock Platform selection")?;
        let features = self.backend.features(self.shader_python);
        let mut build = workspace.cargo_workspace("build");
        build.args([
            "--locked",
            "-p",
            SHIM,
            "--lib",
            "--no-default-features",
            "--features",
            &features,
            "--profile",
            &self.profile,
            "--message-format=json-render-diagnostics",
        ]);
        if let Some(triple) = self.target {
            build.arg("--target").arg(triple);
        }
        if self.offline {
            build.arg("--offline");
        }
        let output = crate::process::capture(&mut build)?;
        let library = select(&output, member, &features, Kind::Platform, &["nc_platform"], &target)?
            .remove("nc_platform")
            .expect("validated Platform receipt");
        let path = publish(
            &library.path,
            std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(PathBuf::from),
            std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(PathBuf::from),
        )?;
        println!("Staged {features} from {} to {}", library.path.display(), path.display());
        Ok(())
    }
}

/// A profile override is an assertion about the producing Cargo command.
/// Only a physically separate output may receive a detached, persistent copy.
fn publish(source: &Path, claimed: Option<PathBuf>, destination: Option<PathBuf>) -> Result<PathBuf> {
    let profile = source.parent().context("missing Platform profile directory")?;
    let filename = source.file_name().and_then(|name| name.to_str()).context("missing Platform filename")?;
    ensure!(
        fs::symlink_metadata(source)?.is_file() && source.metadata()?.len() > 0,
        "invalid Platform file {}",
        source.display()
    );
    if let Some(expected) = claimed {
        ensure!(
            expected.is_absolute() && expected.canonicalize().is_ok_and(|root| root == profile),
            "NEOCOGI_CARGO_PROFILE_DIR must name the selected profile {}",
            profile.display()
        );
    }
    let root = match destination {
        Some(root) => {
            ensure!(root.is_absolute(), "NEOCOGI_NATIVE_OUTPUT_DIR must be absolute");
            fs::create_dir_all(&root)?;
            root.canonicalize()?
        }
        None => profile.to_path_buf(),
    };
    if root == profile {
        mirror_library(profile, filename)?;
    } else {
        stage_library(source, &root)?;
    }
    let relative = Path::new("lib").join(filename);
    verify_staged(source, &root, &relative)?;
    Ok(root.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A cached target receipt can include import libraries and sidecars. Only one
    /// normal file with the selected package and complete feature set is admitted.
    #[test]
    fn cross_target_platform_receipts_are_exact_even_when_fresh() {
        let directory = tempfile::tempdir().unwrap();
        let target = directory.path().canonicalize().unwrap();
        let manifest = target.join("Cargo.toml");
        fs::write(&manifest, []).unwrap();
        let member = Member {
            name: SHIM.into(),
            id: "selected".into(),
            manifest_path: manifest.clone(),
        };
        let mut record = json!({
            "reason": "compiler-artifact", "fresh": true, "package_id": member.id, "manifest_path": manifest,
            "target": {"name":"nc_platform", "kind":["cdylib"]}, "features":["glow", "shader-python"],
        });
        let check = |record: &str| select(record.as_bytes(), &member, "glow,shader-python", Kind::Platform, &["nc_platform"], &target);
        for name in ["nc_platform.dll", "libnc_platform.so", "libnc_platform.dylib"] {
            let file = target.join(name);
            fs::write(&file, b"selected").unwrap();
            record["filenames"] = json!([target.join("nc_platform.dll.lib"), file, target.join("nc_platform.pdb")]);
            assert_eq!(check(&record.to_string()).unwrap()["nc_platform"].path, file);
        }
        assert!(check(&format!("{record}\n{record}")).is_err());
        let mut wrong = record.clone();
        wrong["features"] = json!(["vulkan", "shader-python"]);
        assert!(check(&wrong.to_string()).is_err());
        record["filenames"] = json!([target.join("libnc_platform.so"), target.join("nc_platform.dll")]);
        assert!(check(&record.to_string()).is_err());
        record["filenames"] = json!([target.join("nc_platform.dll.lib")]);
        assert!(check(&record.to_string()).is_err());
    }

    /// Profile aliases share ownership. Detached snapshots survive removal of the Cargo input.
    #[test]
    fn publication_validates_overrides_and_preserves_detached_exports() {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().canonicalize().unwrap();
        let source = profile.join("libnc_platform.so");
        let export = profile.join("separate");
        fs::create_dir(&export).unwrap();
        fs::write(&source, b"shim").unwrap();
        assert!(publish(&source, Some(export.clone()), None).is_err());
        assert!(publish(&source, None, Some("relative".into())).is_err());
        assert!(!profile.join("lib").exists());
        let alias = export.join("..");
        let path = publish(&source, Some(alias.clone()), Some(alias)).unwrap();
        let timestamp = path.metadata().unwrap().modified().unwrap();
        assert_eq!(publish(&source, None, None).unwrap().metadata().unwrap().modified().unwrap(), timestamp);
        let detached = publish(&source, None, Some(export)).unwrap();
        fs::remove_file(&source).unwrap();
        assert!(publish(&source, None, None).is_err());
        assert!(path.is_file());
        neocogi_platform_contracts::build::layout::observe_library(&profile, "libnc_platform.so").unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read(detached).unwrap(), b"shim");
    }

    /// Existing files with equal lengths cannot pass deployment verification if their bytes differ.
    #[test]
    fn checks_staged_bytes_before_candidate_publication() {
        let directory = tempfile::tempdir().unwrap();
        let source = directory.path().join("source");
        let relative = Path::new("staged");
        let staged = directory.path().join(relative);
        fs::write(&source, b"library bytes").unwrap();
        assert!(verify_staged(&source, directory.path(), relative).is_err());
        fs::write(&staged, b"another bytes").unwrap();
        assert!(
            verify_staged(&source, directory.path(), relative)
                .unwrap_err()
                .to_string()
                .contains("staged bytes differ")
        );
        fs::copy(&source, &staged).unwrap();
        let check = verify_staged(&source, directory.path(), relative).unwrap();
        assert_eq!(check.bytes, 13);
        assert_eq!(check.source_sha256, check.staged_sha256);
    }
}
