//! Release-set policy, archive inspection and external consumer qualification, without publication.
use crate::cargo_artifacts::{CargoDirectories, owned_artifact, receipts};
use crate::workspace::Workspace;
use anyhow::{Context, Result, ensure};
use flate2::read::GzDecoder;
use serde::Deserialize;
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::Command,
};

/// Canonical source owner must be published before its implementation consumers.
const CONTRACTS: &str = "neocogi-platform-contracts";
/// Canonical documentation owner in the extracted release set.
const SDK: &str = "neocogi-platform";
/// The normal native provider selected by the extracted consumers.
const SHIM: &str = "neocogi-platform-dylib";
/// Complete authored declarations, including platform PCM services.
const SCHEMA_COUNT: usize = 23;
/// The complete release set; adding a workspace tool must not add a published crate.
const RELEASE_ORDER: &[&str] = &[CONTRACTS, SDK, SHIM];
/// Files needed by each implementation package's self-contained README.
/// The SDK owns the canonical screenshots/report; the final shim packages matching copies.
const DOCUMENTATION_FILES: &[&str] = &[
    "docs/images/damaged-helmet.png",
    "docs/images/brainstem.png",
    "docs/benchmarks/shader-examples-2026-11-12.json",
    "docs/licenses/DamagedHelmet-LICENSE.md",
    "docs/licenses/BrainStem-LICENSE.md",
    "docs/licenses/LicenseRef-Poser-EULA.txt",
    "docs/licenses/Cannon_Exterior-LICENSE.md",
    "docs/licenses/Cannon_Exterior-CC0.txt",
];
/// Known workspace applications, fixtures and development tools are always unpublished.
const PRIVATE: &[&str] = &[
    "neocogi-typed-buffer-tests",
    "neocogi-platform-examples",
    "neocogi-render-gallery",
    "neocogi-render-gallery-web",
    "neocogi-example-plugins",
    "neocogi-scene-contracts",
    "neocogi-scene-runtime",
    "neocogi-scene-ncb",
    "neocogi-gltf",
    "neocogi-gltf-dylib",
    "neocogi-viewer-contracts",
    "neocogi-viewer",
    "neocogi-viewer-dylib",
    "neocogi-browser-tests",
    "xtask",
];

/// Relevant Cargo metadata, retaining member IDs to exclude third-party packages.
#[derive(Deserialize)]
struct Metadata {
    /// Package IDs belonging to this workspace, rather than its dependencies.
    workspace_members: HashSet<String>,
    /// Cargo's resolved packages and declared publication policy.
    packages: Vec<Package>,
    /// The final target configured for the developer, which selects the build volume.
    target_directory: PathBuf,
}

/// Registry identity and publication policy used to compare actual archive manifests.
#[derive(Debug, Deserialize)]
struct Package {
    /// Cargo's source-aware package identity.
    id: String,
    /// Registry package name.
    name: String,
    /// Exact release version; all release members must agree.
    version: String,
    /// Manifest for this concrete package source, after Cargo applies configuration patches.
    manifest_path: PathBuf,
    /// None permits all registries; release members must explicitly select crates-io.
    publish: Option<Vec<String>>,
}

/// Validate policy before creating archives; unknown private members cannot silently become releases.
fn published_packages(metadata: &Metadata) -> Result<BTreeMap<&str, &Package>> {
    let mut selected = BTreeMap::new();
    for package in &metadata.packages {
        if !metadata.workspace_members.contains(&package.id) {
            continue;
        }
        if PRIVATE.contains(&package.name.as_str()) {
            ensure!(
                package.publish.as_ref().is_some_and(Vec::is_empty),
                "private package enabled for publication: {}",
                package.name
            );
        } else {
            ensure!(
                package.publish.as_deref() == Some(&["crates-io".to_owned()]),
                "release package must explicitly select crates.io: {}",
                package.name
            );
            selected.insert(package.name.as_str(), package);
        }
    }
    ensure!(selected.contains_key(CONTRACTS), "shared source owner is missing from release set");
    ensure!(
        selected.values().map(|package| &package.version).collect::<HashSet<_>>().len() == 1,
        "release members have inconsistent versions"
    );
    ensure!(
        selected.keys().copied().collect::<HashSet<_>>() == RELEASE_ORDER.iter().copied().collect(),
        "release set must contain exactly contracts, SDK and cdylib shim"
    );
    Ok(selected)
}

/// Validate normalized dependency tables, including target-specific normal/build/dev dependencies.
fn registry_dependencies(manifest: &toml::Value) -> Result<()> {
    let mut tables = vec![manifest];
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        tables.extend(targets.values());
    }
    for table in tables {
        for group in ["dependencies", "build-dependencies", "dev-dependencies"] {
            if let Some(dependencies) = table.get(group).and_then(toml::Value::as_table) {
                for (name, dependency) in dependencies {
                    if let Some(fields) = dependency.as_table() {
                        ensure!(
                            !["path", "git", "workspace"].iter().any(|key| fields.contains_key(*key)),
                            "nonregistry dependency: {name}"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

/// Inspect an owned archive snapshot for unique regular files and directories beneath one root.
fn inspect_archive(bytes: &[u8], package: &Package) -> Result<String> {
    let prefix = format!("{}-{}", package.name, package.version);
    let root = PathBuf::from(&prefix);
    let manifest_path = root.join("Cargo.toml");
    let mut archive = tar::Archive::new(GzDecoder::new(bytes));
    // Rebuilding the components uses host separators. Compare paths throughout
    // so slash-separated tar names and nested requirements agree on Windows.
    let mut names = HashSet::<PathBuf>::new();
    let mut files = HashSet::<PathBuf>::new();
    let mut manifest = None;
    for entry in archive.entries()? {
        let mut entry = entry?;
        let member = entry.path()?;
        ensure!(
            member.components().next() == Some(Component::Normal(prefix.as_ref()))
                && member.components().all(|component| matches!(component, Component::Normal(_))),
            "invalid archive path: {}",
            member.display()
        );
        let path: PathBuf = member.components().collect();
        let name = path.to_str().context("archive member path is not UTF-8")?;
        let kind = entry.header().entry_type();
        ensure!(kind.is_file() || kind.is_dir(), "archive contains nonregular member: {name}");
        ensure!(
            !name.contains("OPEN_ITEMS") && !name.contains("ADVERSARIAL"),
            "local review notes leaked into archive"
        );
        ensure!(names.insert(path.clone()), "duplicate archive member: {name}");
        if path == manifest_path {
            ensure!(kind.is_file(), "archive manifest must be a regular file");
            let mut text = String::new();
            entry.read_to_string(&mut text)?;
            manifest = Some(toml::from_str::<toml::Value>(&text)?);
        }
        if kind.is_file() {
            files.insert(path);
        }
    }
    for required in ["Cargo.toml", "README.md", "LICENSE"] {
        ensure!(files.contains(&root.join(required)), "missing regular {required} in {prefix}");
    }
    if matches!(package.name.as_str(), SDK | SHIM) {
        for &required in DOCUMENTATION_FILES {
            ensure!(files.contains(&root.join(required)), "missing packaged documentation {required} in {prefix}");
        }
    }
    let manifest = manifest.context("missing Cargo.toml")?;
    let identity = manifest.get("package").context("archive manifest is missing its package identity")?;
    ensure!(
        identity.get("name").and_then(toml::Value::as_str) == Some(&package.name)
            && identity.get("version").and_then(toml::Value::as_str) == Some(&package.version),
        "archive package identity differs from selected metadata"
    );
    registry_dependencies(&manifest)?;
    let schemas = files
        .iter()
        .filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.ends_with(".ncidl")))
        .count();
    ensure!(
        schemas == if package.name == CONTRACTS { SCHEMA_COUNT } else { 0 },
        "incorrect shared source ownership in {prefix}"
    );
    Ok(prefix)
}

/// Inspect and unpack the same compressed bytes into the run's fresh package directory.
fn inspect_and_unpack_archive(bytes: &[u8], package: &Package, destination: &Path) -> Result<String> {
    let prefix = inspect_archive(bytes, package)?;
    tar::Archive::new(GzDecoder::new(bytes)).unpack(destination)?;
    Ok(prefix)
}

/// Compare one pair at a time after archive membership and regular-file
/// checks. Package-specific READMEs and manifests intentionally differ.
fn compare_documentation(manifests: &BTreeMap<&str, PathBuf>) -> Result<()> {
    let sdk = manifests[SDK].parent().context("SDK manifest has no parent")?;
    let shim = manifests[SHIM].parent().context("shim manifest has no parent")?;
    for file in DOCUMENTATION_FILES {
        let read = |root: &Path| {
            let path = root.join(file);
            fs::read(&path).with_context(|| format!("read packaged documentation {}", path.display()))
        };
        ensure!(read(sdk)? == read(shim)?, "packaged {SDK} and {SHIM} differ at {file}");
    }
    Ok(())
}

/// Repository instructions intentionally omitted from the published crates.
/// The two READMEs share four destinations and have different integration links.
const SHARED_GUIDES: &[&str] = &[
    "examples/native/README.md",
    "docs/contracts/SHADER_COMPILATION.md",
    "docs/contracts/SHADER_COMPILATION.md#performance-qualification",
    "xtask/README.md",
];
/// Base used to detect additional repository links as well as moved or missing ones.
const REPOSITORY: &str = "https://github.com/NeoCogi/neocogi-platform/";

/// Check the packaged Markdown against the release tree without network access.
/// Public tag identity is checked separately before upload.
fn verify_guide_links(root: &Path, manifests: &BTreeMap<&str, PathBuf>, version: &str) -> Result<()> {
    let sdk = ["docs/contracts/RENDER_SURFACES.md#linked-host-attachment", "crates/platform-dylib/README.md"];
    let shim = ["docs/project/RELEASING.md"];
    for (package, destinations) in [(SDK, sdk.as_slice()), (SHIM, shim.as_slice())] {
        let path = manifests[package].with_file_name("README.md");
        let readme = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        verify_guide(root, package, &readme, version, destinations)?;
    }
    Ok(())
}

/// Validate the exact inline links authored for one guide. Each known fragment
/// names a unique level-two heading in this revision of its contract.
fn verify_guide(root: &Path, package: &str, readme: &str, version: &str, destinations: &[&str]) -> Result<()> {
    let reference = match version.strip_suffix("-wip").and_then(|v| v.rsplit_once('.')) {
        Some((series, _)) => format!("{series}-wip"),
        None => format!("v{version}"),
    };
    for &destination in SHARED_GUIDES.iter().chain(destinations) {
        let link = format!("]({REPOSITORY}blob/{reference}/{destination})");
        ensure!(
            readme.matches(&link).count() == 1,
            "{package} {version} needs exactly one link to {reference}/{destination}"
        );
        let (file, fragment) = destination.split_once('#').unwrap_or((destination, ""));
        let path = root.join(file);
        ensure!(path.is_file(), "{package} {version} missing guide {destination}");
        if !fragment.is_empty() {
            let heading = match fragment {
                "linked-host-attachment" => "## Linked host attachment",
                "performance-qualification" => "## Performance qualification",
                _ => anyhow::bail!("unrecognized guide fragment in {destination}"),
            };
            let text = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
            ensure!(
                text.lines().filter(|line| *line == heading).count() == 1,
                "{package} {version} missing or ambiguous heading for {destination}"
            );
        }
    }
    ensure!(
        readme.matches(REPOSITORY).count() == SHARED_GUIDES.len() + destinations.len(),
        "{package} {version} has an unexpected repository link"
    );
    Ok(())
}

/// Copy the authored consumer fixture without retaining a checkout dependency or target cache.
fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = destination.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else {
            ensure!(kind.is_file(), "consumer fixture contains a nonregular file");
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// Own this run's artifacts on Cargo's configured build volume, separate from the extracted sources.
fn private_cargo_artifacts(configured_target: &Path) -> Result<tempfile::TempDir> {
    fs::create_dir_all(configured_target).with_context(|| format!("prepare configured Cargo target {}", configured_target.display()))?;
    tempfile::Builder::new()
        .prefix("neocogi-qualification-")
        .tempdir_in(configured_target)
        .with_context(|| format!("create private qualification artifacts in {}", configured_target.display()))
}

/// Build and test the extracted workspace with a canonical temporary parent and no audio device.
fn extracted_cargo(toolchain: &str, workspace: &Path, outputs: &CargoDirectories) -> Command {
    let mut command = outputs.command(crate::process::cargo(workspace, Some(toolchain)));
    command.env("SDL_AUDIODRIVER", "dummy");
    // Resource staging also checks ancestors of temporary inputs created by the tests.
    let temporary_parent = workspace.parent().expect("the extracted workspace has a temporary parent");
    for key in TEMP_DIRECTORY_KEYS {
        command.env(key, temporary_parent);
    }
    command
}

/// Verify the effective source of every internal package before any extracted build.
/// Metadata without `--no-deps` includes the dependencies selected by Cargo's resolver.
fn extracted_shim_id(metadata: &Metadata, expected: &BTreeMap<&str, PathBuf>) -> Result<String> {
    let mut checked = BTreeMap::new();
    for package in &metadata.packages {
        let name = package.name.as_str();
        let Some(manifest) = expected.get(name) else { continue };
        let resolved = package
            .manifest_path
            .canonicalize()
            .with_context(|| format!("resolve Cargo manifest for {name}"))?;
        ensure!(
            resolved == *manifest,
            "qualification resolved {name} from {}, expected {}",
            resolved.display(),
            manifest.display()
        );
        ensure!(
            checked.insert(name, &package.id).is_none(),
            "qualification resolved multiple packages named {name}"
        );
    }
    for name in expected.keys() {
        ensure!(checked.contains_key(name), "qualification did not resolve packaged {name}");
    }
    let shim = checked[SHIM];
    ensure!(!metadata.workspace_members.contains(shim), "qualification shim must be a nonmember dependency");
    Ok(shim.clone())
}

/// Verify both ends of the receipt against this resolution and this run's output directory.
fn qualified_library(output: &[u8], target: &Path, shim_id: &str, shim_manifest: &Path) -> Result<PathBuf> {
    let mut artifact = None;
    for receipt in receipts(output)? {
        if receipt.target.name == "nc_platform" && receipt.target.kind == ["cdylib"] {
            receipt.require_source(shim_id, shim_manifest)?;
            for filename in receipt.filenames {
                if filename.extension().and_then(|value| value.to_str()) == Some(std::env::consts::DLL_EXTENSION) {
                    ensure!(artifact.replace(filename).is_none(), "multiple normal platform libraries in Cargo output");
                }
            }
        }
    }
    owned_artifact(&artifact.context("Cargo did not produce the normal platform cdylib")?, &target.canonicalize()?)
}

/// Name the environment setting Rust uses when it selects the OS temporary directory.
#[cfg(windows)]
const TEMP_DIRECTORY_SETTING: &str = "TMP or TEMP";
/// Name the environment setting Rust uses when it selects the OS temporary directory.
#[cfg(not(windows))]
const TEMP_DIRECTORY_SETTING: &str = "TMPDIR";
/// Temporary directory environment keys of the extracted child processes.
#[cfg(windows)]
const TEMP_DIRECTORY_KEYS: &[&str] = &["TMP", "TEMP"];
/// Temporary directory environment keys of the extracted child processes.
#[cfg(not(windows))]
const TEMP_DIRECTORY_KEYS: &[&str] = &["TMPDIR"];

/// Check a resolved location by path component so a sibling may share the checkout's name prefix.
fn verify_external_path(checkout: &Path, requested: &Path, resolved: &Path) -> Result<()> {
    ensure!(
        !resolved.starts_with(checkout),
        "package qualification temporary location {} resolves inside checkout {} (resolved location {}). Set {TEMP_DIRECTORY_SETTING} to a directory outside the checkout",
        requested.display(),
        checkout.display(),
        resolved.display(),
    );
    Ok(())
}

/// Own a fresh workspace under the canonical OS temporary parent and verify its created location.
fn external_workspace(checkout: &Path, parent: &Path) -> Result<(tempfile::TempDir, PathBuf)> {
    let checkout = checkout.canonicalize().with_context(|| format!("resolve checkout {}", checkout.display()))?;
    let resolved_parent = parent.canonicalize().with_context(|| {
        format!(
            "resolve package qualification temporary parent {}. Set {TEMP_DIRECTORY_SETTING} to an existing directory outside the checkout",
            parent.display(),
        )
    })?;
    verify_external_path(&checkout, parent, &resolved_parent)?;
    let outside = tempfile::Builder::new()
        .prefix("neocogi-package-check-")
        .tempdir_in(&resolved_parent)
        .with_context(|| {
            format!(
                "create package qualification workspace under {}. Set {TEMP_DIRECTORY_SETTING} to a writable directory outside the checkout",
                resolved_parent.display(),
            )
        })?;
    let workspace = outside
        .path()
        .canonicalize()
        .with_context(|| format!("resolve created package qualification workspace {}", outside.path().display()))?;
    verify_external_path(&checkout, parent, &workspace)?;
    Ok((outside, workspace))
}

/// Reuse the same profile across two runtime configurations and verify the actual
/// published files. A fresh return to the default build must still execute the task.
fn qualify_staging(toolchain: &str, workspace: &Path, outputs: &CargoDirectories, flags: &[&str], profile: &Path) -> Result<()> {
    let asset = workspace.join("consumer/asset.txt");
    let alternate = workspace.join("consumer/alternate.txt");
    fs::write(&alternate, b"B")?;
    let stage = |switch: bool, cached: bool| -> Result<()> {
        let mut command = extracted_cargo(toolchain, workspace, outputs);
        command
            .args(["run", "--locked", "-p", "xtask", "--message-format=json-render-diagnostics"])
            .args(flags);
        if switch {
            command.args(["--", "--switch"]);
        }
        let records = receipts(&crate::process::capture(&mut command)?)?;
        let task = records
            .iter()
            .find(|r| r.target.name == "xtask" && r.target.kind == ["bin"])
            .context("missing deployment task")?;
        ensure!(!cached || task.fresh, "deployment test requires a fresh Cargo artifact on {toolchain}");
        let expected = fs::read(if switch { &alternate } else { &asset })?;
        ensure!(fs::read(profile.join("leaf"))? == expected, "wrong selected file");
        let opt = profile.join("opt");
        if switch {
            ensure!(fs::read(opt)? == expected, "wrong optional file");
        } else {
            ensure!(!opt.try_exists()?, "optional file survived withdrawal");
        }
        ensure!(fs::read(profile.join("asset.txt"))? == fs::read(&asset)?, "wrong deployed snapshot");
        Ok(())
    };
    // Both inputs predate compilation. Repeat with equal and older source times.
    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    fs::File::options().write(true).open(&asset)?.set_modified(time)?;
    for delta in [0, 60] {
        fs::File::options()
            .write(true)
            .open(&alternate)?
            .set_modified(time - std::time::Duration::from_secs(delta))?;
        stage(false, delta != 0)?;
        stage(true, delta != 0)?;
        stage(false, true)?;
        stage(false, true)?;
    }
    fs::remove_file(profile.join("asset.txt"))?;
    stage(false, true)?;
    fs::write(&asset, format!("changed packaged staging input on {toolchain}\n"))?;
    stage(false, true)?;
    println!("PASS: {toolchain} cached A/B/A and absent/B/absent deployment, restoration and changed input");
    Ok(())
}

/// Construct, inspect and exercise actual Cargo archives from an isolated temporary workspace.
pub(crate) fn qualify(source: &Workspace, allow_dirty: bool, offline: bool, stable: Option<&str>) -> Result<()> {
    use crate::process::{capture, run};
    let root = source.root();
    let (_outside, workspace) = external_workspace(root, &std::env::temp_dir())?;
    let flags = if offline { vec!["--offline"] } else { vec![] };
    let metadata: Metadata = serde_json::from_slice(&capture(
        source.cargo_workspace("metadata").args(["--locked", "--format-version=1"]).args(&flags),
    )?)?;
    let selected = published_packages(&metadata)?;
    let artifacts = private_cargo_artifacts(&metadata.target_directory)?;
    let package_outputs = CargoDirectories::create(artifacts.path(), "package-target")?;
    let outputs = CargoDirectories::create(artifacts.path(), "consumer-target")?;
    let toolchain: toml::Value = toml::from_str(&fs::read_to_string(root.join("rust-toolchain.toml"))?)?;
    let toolchain = toolchain["toolchain"]["channel"].as_str().context("missing workspace toolchain channel")?;
    // Package together so Cargo resolves the unpublished release chain in this run's package index.
    let mut package = package_outputs.command(source.cargo_workspace("package"));
    package.args(["--locked", "--no-verify"]).args(&flags);
    if allow_dirty {
        package.arg("--allow-dirty");
    }
    for name in RELEASE_ORDER {
        package.args(["-p", name]);
    }
    run(&mut package)?;
    let packages = workspace.join("packages");
    fs::create_dir(&packages)?;
    let mut members = vec!["consumer".to_owned(), "local-consumer".to_owned(), "xtask".to_owned()];
    let mut excluded = Vec::new();
    let mut manifest = toml::toml! { workspace = { resolver = "3" } };
    let mut patches = toml::map::Map::new();
    let mut expected = BTreeMap::new();
    for (name, package) in &selected {
        let archive = package_outputs.target.join("package").join(format!("{name}-{}.crate", package.version));
        let bytes = fs::read(&archive).with_context(|| format!("read Cargo archive {}", archive.display()))?;
        let prefix = inspect_and_unpack_archive(&bytes, package, &packages).with_context(|| format!("qualify Cargo archive {}", archive.display()))?;
        expected.insert(*name, packages.join(&prefix).join("Cargo.toml").canonicalize()?);
        let path = format!("packages/{prefix}");
        if *name == SHIM {
            // The shim must also work as a consumer's registry dependency, rather
            // than relying on being a member of this repository's workspace.
            excluded.push(toml::Value::String(path.clone()));
        } else {
            members.push(path.clone());
        }
        let mut dependency = toml::map::Map::new();
        dependency.insert("path".into(), toml::Value::String(path));
        patches.insert((*name).to_owned(), toml::Value::Table(dependency));
    }
    compare_documentation(&expected)?;
    verify_guide_links(root, &expected, &selected[SDK].version)?;
    manifest
        .get_mut("workspace")
        .and_then(toml::Value::as_table_mut)
        .expect("authored workspace table")
        .insert("members".into(), toml::Value::Array(members.into_iter().map(toml::Value::String).collect()));
    manifest["workspace"]
        .as_table_mut()
        .expect("authored workspace table")
        .insert("exclude".into(), toml::Value::Array(excluded));
    manifest.insert(
        "patch".into(),
        toml::Value::Table(toml::map::Map::from_iter([("crates-io".into(), toml::Value::Table(patches))])),
    );
    fs::write(workspace.join("Cargo.toml"), toml::to_string(&manifest)?)?;
    copy_tree(&root.join("xtask/package-consumer"), &workspace.join("consumer"))?;
    copy_tree(&root.join("xtask/package-local-consumer"), &workspace.join("local-consumer"))?;
    copy_tree(&root.join("xtask/package-xtask"), &workspace.join("xtask"))?;
    fs::copy(root.join("Cargo.lock"), workspace.join("Cargo.lock"))?;
    let resolve = |toolchain: &str, lock: &[&str]| -> Result<String> {
        let metadata: Metadata = serde_json::from_slice(&capture(
            extracted_cargo(toolchain, &workspace, &outputs)
                .args(["metadata", "--format-version=1"])
                .args(&flags)
                .args(lock),
        )?)?;
        extracted_shim_id(&metadata, &expected).with_context(|| format!("verify extracted sources under {toolchain}"))
    };
    // The copied development lock must first be resolved in the new workspace.
    // Lock every later build to this graph and validate it on both toolchains.
    let shim = resolve(toolchain, &[])?;
    let stable_shim = stable.map(|stable| resolve(stable, &["--locked"])).transpose()?;
    let execute = |toolchain: &str, arguments: &[&str]| -> Result<()> {
        // Cargo options must precede the executable's argument separator.
        let (cargo_arguments, executable_arguments) = arguments.split_at(arguments.iter().position(|argument| *argument == "--").unwrap_or(arguments.len()));
        run(extracted_cargo(toolchain, &workspace, &outputs)
            .args(cargo_arguments)
            .args(&flags)
            .arg("--locked")
            .args(executable_arguments))
    };
    // Document each actual library, including the excluded cdylib dependency.
    // Cargo forwards trailing arguments only to this target, preserving inherited
    // rustdoc flags and keeping the strict lint out of third-party builds.
    for channel in std::iter::once(toolchain).chain(stable) {
        for name in RELEASE_ORDER {
            execute(channel, &["rustdoc", "--lib", "-p", name, "--", "-D", "rustdoc::broken_intra_doc_links"])?;
        }
    }
    // Compile the shipped tests without enabling the consumer fixtures' features.
    // An application build alone never checks the SDK's cfg(test) code.
    if let Some(channel) = stable {
        execute(channel, &["check", "-p", SDK, "--tests"])?;
        #[cfg(windows)]
        {
            // Keep each renderer isolated from the default Glow consumers.
            for backend in ["glow", "vulkan", "wgpu"] {
                execute(channel, &["check", "-p", SDK, "--lib", "--no-default-features", "--features", backend])?;
            }
            execute(channel, &["check", "-p", SHIM, "--lib"])?;
            execute(channel, &["check", "-p", SDK, "--tests", "--no-default-features", "--features", "wgpu"])?;
        }
    }
    execute(toolchain, &["build", "--workspace", "--all-targets"])?;
    execute(toolchain, &["test", "-p", CONTRACTS, "--features", "build-support,test-support"])?;
    execute(
        toolchain,
        &[
            "test",
            "--lib",
            "--test",
            "compiler",
            "--test",
            "shader_targets",
            "--test",
            "sexp_compiler",
            "--test",
            "shader_optimization",
            "-p",
            SDK,
            "--features",
            "test-support,glow",
        ],
    )?;
    // Default consumers must also qualify without the optional parser. Opt in
    // separately so frontend tests do not hide accidental default activation.
    execute(
        toolchain,
        &[
            "test",
            "-p",
            SDK,
            "--features",
            "test-support,shader-python,glow",
            "--test",
            "python_compiler",
            "--test",
            "sexp_compiler",
            "--test",
            "shader_targets",
            "--test",
            "compiler_plugin",
        ],
    )?;
    // Build the shim as an ordinary library from extracted registry-style inputs.
    // Read the final path from Cargo rather than accepting a library-example artifact.
    let library = |toolchain: &str, shim_id: &str| -> Result<PathBuf> {
        qualified_library(
            &capture(
                extracted_cargo(toolchain, &workspace, &outputs)
                    .args(["build", "--locked", "--lib", "-p", SHIM, "--message-format=json"])
                    .args(&flags),
            )?,
            &outputs.target,
            shim_id,
            &expected[SHIM],
        )
    };
    let platform = library(toolchain, &shim)?;
    let consumer = |toolchain, platform: &Path| -> Result<()> {
        let profile = platform.parent().context("missing library profile directory")?;
        qualify_staging(toolchain, &workspace, &outputs, &flags, profile)?;
        execute(
            toolchain,
            &[
                "run",
                "-p",
                "neocogi-package-consumer",
                "--",
                platform.to_str().context("platform path is not UTF-8")?,
            ],
        )
    };
    consumer(toolchain, &platform)?;
    let local_consumer = |toolchain, platform: &Path| {
        execute(
            toolchain,
            &[
                "run",
                "-p",
                "neocogi-package-local-consumer",
                "--",
                platform.to_str().context("platform path is not UTF-8")?,
            ],
        )
    };
    local_consumer(toolchain, &platform)?;
    if let Some((stable, shim_id)) = stable.zip(stable_shim) {
        // Qualify the actual stable-built plugin as well as the stable-built caller.
        let platform = library(stable, &shim_id)?;
        consumer(stable, &platform)?;
        local_consumer(stable, &platform)?;
    }
    ensure!(!workspace.join("target").exists(), "package qualification created a second target directory");
    println!(
        "PASS: {} archives and both external consumers; internal sources came only from extracted archives",
        selected.len()
    );
    Ok(())
}

#[cfg(test)]
#[path = "packages_tests.rs"]
mod tests;
