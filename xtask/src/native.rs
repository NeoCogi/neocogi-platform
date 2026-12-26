//! Select exact Cargo outputs for deployment and native shader qualification.
use crate::{
    assets::digest,
    cargo_artifacts::{ArtifactReceipt, CargoDirectories, owned_artifact, physical_path, receipts},
    workspace::{Member, Workspace},
};
use anyhow::{Context, Result, ensure};
use neocogi_platform_contracts::build::layout::{CargoLayout, FileSlot, stage_file_slots, stage_library};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// The normal library provider is a separate package from the measured applications.
pub(crate) const SHIM: &str = "neocogi-platform-dylib";

/// Reuse Platform builds between tasks without writing a Cargo library beside the apps.
/// Both Cargo roots for the shim live here, even when the application's roots are split.
const PLATFORM_CACHE: &str = ".neocogi-platform";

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

    /// Backend and language selection common to deployment and compact shader qualification.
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
    /// A provider exposing its discovery entry point as a cdylib.
    Provider,
    /// A named workload's normal executable target.
    Application,
}

impl Kind {
    /// Select the exact target kind declared by the native workspace.
    pub(crate) fn cargo_name(self) -> &'static str {
        match self {
            Self::Provider => "cdylib",
            Self::Application => "bin",
        }
    }

    /// Require a single normal final file, with path layout independent of Cargo profile placement.
    pub(crate) fn output(self, receipt: &ArtifactReceipt) -> Result<PathBuf> {
        let name = &receipt.target.name;
        // Receipts describe the target even when the task is compiled for another OS.
        let names = match self {
            Self::Application => vec![name.clone(), format!("{name}.exe")],
            Self::Provider => vec![format!("lib{name}.so"), format!("lib{name}.dylib"), format!("{name}.dll")],
        };
        let mut files = receipt.filenames.iter().filter(|file| {
            file.file_name()
                .and_then(|value| value.to_str())
                .is_some_and(|v| names.iter().any(|expected| expected == v))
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
    /// Renderer selected for Platform.
    #[arg(long, value_enum)]
    backend: Backend,
    /// Match the application profile, including custom profiles such as min-size.
    #[arg(long, default_value = "dev")]
    profile: String,
    /// Build for an explicit target triple.
    #[arg(long)]
    target: Option<String>,
    /// Enable the Python-like frontend in addition to S-expressions.
    #[arg(long)]
    shader_python: bool,
    /// Enable the optional rendering implementations in the linked or staged provider.
    #[arg(long)]
    extended_rendering: bool,
    /// Use only locally cached Cargo dependencies.
    #[arg(long)]
    offline: bool,
}

/// The native applications own the shared glTF artwork inventory.
pub(crate) const EXAMPLES: &str = "neocogi-platform-examples";

/// Build a complete runnable set of native examples. Static Platform remains the default.
#[derive(clap::Args)]
pub(crate) struct BuildExamples {
    /// Common target, profile and renderer selection for both builds.
    #[command(flatten)]
    options: StagePlatform,
    /// Load the selected Platform at runtime from the executable's lib directory.
    #[arg(long)]
    dynamic: bool,
}

impl BuildExamples {
    /// Run deployment on every invocation, including a completely fresh Cargo graph.
    /// Keep the same selection lock as stage-platform across both builds and deployment.
    pub(crate) fn run(self, workspace: &Workspace) -> Result<()> {
        let options = &self.options;
        let dirs = workspace.developer_directories()?;
        let (_lock, target) = selection_lock(&dirs.target)?;
        let examples = workspace.member(EXAMPLES, "examples/native/Cargo.toml")?;
        let features = options.application_features(self.dynamic);
        let mut command = options.command(workspace, EXAMPLES, &features);
        let mut names = vec!["triangle", "gltf_to_ncb", "gltf_damaged_helmet", "gltf_brainstem"];
        // The gallery exercises extended-only APIs. Keep it out of compact
        // deployments without changing the dynamic client's feature selection.
        if options.extended_rendering {
            names.push("gallery");
        }
        if self.dynamic {
            names.push("deployment_probe");
        }
        for name in &names {
            command.args(["--bin", name]);
        }
        let records = crate::process::capture(&mut command)?;
        let apps = select(&records, examples, &features, Kind::Application, &names, &target)?;
        let profile = apps["triangle"].path.parent().context("missing application profile")?;
        ensure!(apps.values().all(|app| app.path.parent() == Some(profile)), "different application profiles");
        let plugins = Plugins::select(workspace, &records, &dirs.build.canonicalize()?)?;
        let platform = if self.dynamic {
            let library = options.build_platform(workspace, &target)?;
            ensure!(library.application_profile == profile, "different application and Platform profiles");
            Some(library)
        } else {
            None
        };
        let root = destination(
            &target,
            profile,
            std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(PathBuf::from),
            std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(PathBuf::from),
        )?;
        let mut slots = crate::assets::inventory(workspace.root())?;
        // Detached exports include the exact executables that produced these receipts.
        // Cargo owns profile binaries. Never reserve or replace those as resources.
        if root != profile {
            for app in apps.values() {
                slots.push(FileSlot {
                    source: Some(app.path.clone()),
                    destination: app.path.file_name().context("missing application filename")?.into(),
                });
            }
        }
        stage_file_slots(
            &workspace.root().join("examples/native"),
            &CargoLayout {
                profile: Some(profile.to_owned()),
                destination: Some(root.clone()),
            },
            &slots,
        )?;
        plugins.stage(&root)?;
        if let Some(library) = platform {
            install(&library.source, &root)?;
        }
        println!("Staged {features} examples in {}", root.display());
        Ok(())
    }
}

/// Private providers always come from the current application's artifact dependencies.
pub(crate) struct Plugins {
    /// Registry codec used for NCB conversion and playback.
    pub(crate) serialization: ProducedArtifact,
    /// glTF scene importer.
    pub(crate) scene: ProducedArtifact,
    /// Native viewer implementation.
    pub(crate) viewer: ProducedArtifact,
    /// Converted scene importer.
    pub(crate) ncb: ProducedArtifact,
}

impl Plugins {
    /// Require the correct workspace sources and the unique locked codec before copying.
    pub(crate) fn select(workspace: &Workspace, records: &[u8], build: &Path) -> Result<Self> {
        let plugin = |package: &str, manifest: &str, name: &str| -> Result<ProducedArtifact> {
            Ok(select(records, workspace.member(package, manifest)?, "", Kind::Provider, &[name], build)?
                .remove(name)
                .expect("validated plugin receipt"))
        };
        Ok(Self {
            serialization: serialization_artifact(records, build)?,
            scene: plugin("neocogi-gltf-dylib", "examples/gltf/dylib/Cargo.toml", "nc_gltf")?,
            viewer: plugin("neocogi-viewer-dylib", "examples/viewer/dylib/Cargo.toml", "nc_viewer")?,
            ncb: plugin("neocogi-scene-ncb", "examples/scene-ncb/Cargo.toml", "nc_scene_ncb")?,
        })
    }

    /// Copy only the selected artifacts, including those reported fresh by Cargo.
    pub(crate) fn stage(&self, root: &Path) -> Result<()> {
        for provider in [&self.serialization, &self.scene, &self.viewer, &self.ncb] {
            stage_library(&provider.path, root)?;
        }
        Ok(())
    }
}

/// Serialize selection across application and standalone Platform tasks. The
/// layout lock remains local to each actual staging operation.
fn selection_lock(target: &Path) -> Result<(fs::File, PathBuf)> {
    fs::create_dir_all(target)?;
    let target = target.canonicalize()?;
    let lock_path = target.join(".neocogi-platform-selection.lock");
    ensure!(!lock_path.is_symlink(), "unexpected symlink at {}", lock_path.display());
    let lock = fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(lock_path)?;
    lock.lock().context("lock Platform selection")?;
    Ok((lock, target))
}

/// One private Cargo output and its corresponding public application profile.
struct PlatformLibrary {
    /// Verified cdylib reported by this invocation, including on cache hits.
    source: PathBuf,
    /// Destination for the selected target and profile before an optional export override.
    application_profile: PathBuf,
}

impl PlatformLibrary {
    /// Preserve Cargo's exact target and profile suffix, including explicit targets
    /// and custom profiles. Standalone staging can precede the first application build.
    fn new(target: &Path, cache: &Path, source: PathBuf) -> Result<Self> {
        let relative = source.parent().context("missing Platform profile")?.strip_prefix(cache)?;
        ensure!(!relative.as_os_str().is_empty(), "missing Platform profile");
        let application_profile = target.join(relative);
        ensure!(physical_path(&application_profile)? == application_profile, "redirected application profile");
        Ok(Self { source, application_profile })
    }
}

impl StagePlatform {
    /// Select exactly the features required of the provider's Cargo receipt.
    fn provider_features(&self) -> String {
        let mut features = self.backend.features(self.shader_python);
        if self.extended_rendering {
            features.push_str(",extended-rendering");
        }
        features
    }

    /// A dynamic client links the same contracts for both provider selections.
    fn application_features(&self, dynamic: bool) -> String {
        if dynamic {
            if self.shader_python { "dynamic,shader-python" } else { "dynamic" }.to_owned()
        } else {
            format!("static,{}", self.provider_features())
        }
    }

    /// Keep the compact artifact available across extended builds. Check each
    /// parent before creating a child so a redirected cache cannot receive writes.
    fn provider_cache(&self, target: &Path) -> Result<PathBuf> {
        let mut path = target.to_owned();
        for directory in [Some(PLATFORM_CACHE), self.extended_rendering.then_some("extended-rendering")]
            .into_iter()
            .flatten()
        {
            path.push(directory);
            fs::create_dir_all(&path)?;
            ensure!(path.canonicalize()? == path, "redirected Platform cache: {}", path.display());
        }
        Ok(path)
    }

    /// Build and verify exactly one selected Platform even if no application is requested.
    pub(crate) fn run(self, workspace: &Workspace) -> Result<()> {
        let (_lock, target) = selection_lock(&workspace.developer_directories()?.target)?;
        let library = self.build_platform(workspace, &target)?;
        let root = destination(
            &target,
            &library.application_profile,
            std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(PathBuf::from),
            std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(PathBuf::from),
        )?;
        let path = install(&library.source, &root)?;
        println!("Staged {} from {} to {}", self.provider_features(), library.source.display(), path.display());
        Ok(())
    }

    /// Select identical target and profile settings for the application and shim.
    fn command(&self, workspace: &Workspace, package: &str, features: &str) -> std::process::Command {
        let mut build = workspace.cargo_workspace("build");
        build.args([
            "--locked",
            "-p",
            package,
            "--no-default-features",
            "--features",
            features,
            "--profile",
            &self.profile,
            "--message-format=json-render-diagnostics",
        ]);
        if let Some(triple) = &self.target {
            build.arg("--target").arg(triple);
        }
        if self.offline {
            build.arg("--offline");
        }
        build
    }

    /// Keep the shim's final and intermediate artifacts in one persistent private
    /// directory. A direct Cargo build owns any library at the application root.
    fn build_platform(&self, workspace: &Workspace, target: &Path) -> Result<PlatformLibrary> {
        let member = workspace.member(SHIM, "crates/platform-dylib/Cargo.toml")?;
        let features = self.provider_features();
        let cache = self.provider_cache(target)?;
        let dirs = CargoDirectories { target: cache.clone(), build: cache };
        let mut command = dirs.command(self.command(workspace, SHIM, &features));
        let output = crate::process::capture(command.arg("--lib"))?;
        let artifact = select(&output, member, &features, Kind::Provider, &["nc_platform"], &dirs.target)?
            .remove("nc_platform")
            .expect("validated Platform receipt");
        PlatformLibrary::new(target, &dirs.target, artifact.path)
    }
}

/// The serialization dependency has no workspace member. Use the locked build's
/// registry receipt and require its file in Cargo's intermediate tree.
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

/// A profile override asserts the application's Cargo location. A detached export
/// may be elsewhere, but no deployment may write into the private Platform cache.
fn destination(target: &Path, profile: &Path, claimed: Option<PathBuf>, destination: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(expected) = claimed {
        ensure!(
            expected.is_absolute() && expected.canonicalize().is_ok_and(|root| root == profile),
            "NEOCOGI_CARGO_PROFILE_DIR must name the selected profile {}",
            profile.display()
        );
    }
    let root = destination.as_deref().unwrap_or(profile);
    ensure!(root.is_absolute(), "NEOCOGI_NATIVE_OUTPUT_DIR must be absolute");
    let root = physical_path(root)?;
    ensure!(!root.starts_with(target.join(PLATFORM_CACHE)), "cannot deploy into the Platform cache");
    Ok(root)
}

/// Stage the selected Platform just like the other plugins. Neither an application
/// profile nor a detached export depends on continued existence of the build input.
fn install(source: &Path, root: &Path) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(source)?;
    ensure!(metadata.is_file() && metadata.len() > 0, "invalid Platform file {}", source.display());
    let filename = stage_library(source, root)?;
    let relative = Path::new("lib").join(filename);
    verify_staged(source, root, &relative)?;
    Ok(root.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The optional provider changes only a static client's receipt. Preserve the
    /// public profile path and keep the two cached providers independently usable.
    #[test]
    fn renderer_selection_owns_only_the_provider_and_static_application() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        for extended_rendering in [false, true] {
            for shader_python in [false, true] {
                let options = StagePlatform {
                    backend: Backend::Vulkan,
                    profile: "min-size".into(),
                    target: None,
                    shader_python,
                    extended_rendering,
                    offline: true,
                };
                let frontend = if shader_python { ",shader-python" } else { "" };
                let extended = if extended_rendering { ",extended-rendering" } else { "" };
                let expected = format!("vulkan{frontend}{extended}");
                assert_eq!(options.provider_features(), expected);
                assert_eq!(options.application_features(false), format!("static,{expected}"));
                assert_eq!(options.application_features(true), format!("dynamic{frontend}"));
                let cache = options.provider_cache(&target).unwrap();
                let compact = target.join(PLATFORM_CACHE);
                assert_eq!(cache, if extended_rendering { compact.join("extended-rendering") } else { compact });
                let source = cache.join("min-size/libnc_platform.so");
                assert_eq!(
                    PlatformLibrary::new(&target, &cache, source).unwrap().application_profile,
                    target.join("min-size")
                );
            }
        }
    }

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
        let check = |record: &str| select(record.as_bytes(), &member, "glow,shader-python", Kind::Provider, &["nc_platform"], &target);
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

    /// Both deployments survive removal of their input, including a subsequent
    /// SDK observation of a missing direct Cargo build in the application profile.
    #[test]
    fn publication_validates_overrides_and_preserves_detached_exports() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        let profile = target.join("debug");
        let private = target.join(PLATFORM_CACHE).join("debug");
        fs::create_dir_all(&private).unwrap();
        let source = private.join("libnc_platform.so");
        let export = profile.join("separate");
        fs::create_dir_all(&export).unwrap();
        fs::write(&source, b"shim").unwrap();
        let publish = |source: &Path, claimed, output| install(source, &destination(&target, &profile, claimed, output)?);
        assert!(publish(&source, Some(export.clone()), None).is_err());
        assert!(publish(&source, Some(private.clone()), None).is_err());
        assert!(publish(&source, None, Some(private.clone())).is_err());
        assert!(publish(&source, None, Some("relative".into())).is_err());
        assert!(!private.join("lib").exists());
        assert!(!profile.join("lib").exists());
        let alias = export.join("..");
        let path = publish(&source, Some(alias.clone()), Some(alias)).unwrap();
        assert!(!profile.join(".neocogi-library-libnc_platform.so.json").exists());
        let timestamp = path.metadata().unwrap().modified().unwrap();
        assert_eq!(publish(&source, None, None).unwrap().metadata().unwrap().modified().unwrap(), timestamp);
        let detached = publish(&source, None, Some(export)).unwrap();
        fs::write(&source, []).unwrap();
        assert!(publish(&source, None, None).is_err());
        fs::remove_file(&source).unwrap();
        assert!(publish(&source, None, None).is_err());
        neocogi_platform_contracts::build::layout::observe_library(&profile, "libnc_platform.so").unwrap();
        assert_eq!(fs::read(path).unwrap(), b"shim");
        assert_eq!(fs::read(detached).unwrap(), b"shim");
    }

    /// Map Cargo's actual output suffix without inferring directory names from
    /// command-line flags or creating an application profile for detached staging.
    #[test]
    fn private_library_preserves_target_and_profile() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        let cache = target.join(PLATFORM_CACHE);
        for suffix in ["debug", "min-size", "aarch64-unknown-linux-gnu/release"] {
            let source = cache.join(suffix).join("libnc_platform.so");
            let library = PlatformLibrary::new(&target, &cache, source).unwrap();
            assert_eq!(library.application_profile, target.join(suffix));
            assert!(!library.application_profile.exists());
        }
        assert!(PlatformLibrary::new(&target, &cache, cache.join("libnc_platform.so")).is_err());
        assert!(PlatformLibrary::new(&target, &cache, target.join("debug/libnc_platform.so")).is_err());
    }

    /// Missing profile components are allowed. Existing directory links must
    /// never redirect installation or turn an export into a cache write.
    #[cfg(unix)]
    #[test]
    fn rejects_redirected_profile_and_export_into_cache() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().canonicalize().unwrap();
        let cache = target.join(PLATFORM_CACHE);
        fs::create_dir(&cache).unwrap();
        let redirected = target.join("triple");
        std::os::unix::fs::symlink(&cache, &redirected).unwrap();
        assert!(PlatformLibrary::new(&target, &cache, cache.join("triple/debug/libnc_platform.so")).is_err());
        assert!(destination(&target, &target.join("debug"), None, Some(redirected.join("export"))).is_err());
        assert!(fs::read_dir(cache).unwrap().next().is_none());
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
