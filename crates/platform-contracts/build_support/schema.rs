//! Build-time source owner for the shared Platform interfaces.
//!
//! Declare this package under `[build-dependencies]`. Its packaged `schemas`
//! directory is the only authored source tree for these namespaces. Consumers
//! generate into their own `OUT_DIR`; they never search the surrounding checkout
//! or depend on another contract crate's build output. A build-only dependency
//! suffices for fully local projections; importing canonical Rust definitions
//! also requires this package as a normal dependency.
#![deny(missing_docs)]

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Generation request and results from the pinned IDL toolchain.
pub use neocogi_idl::cargo::{BuildError, BuildOutput, SharedSources};

/// A namespace whose ordinary Rust definitions have one established library location.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Module {
    /// Renderer values, compiler results and recording in render::abi.
    Renderer,
    /// Independent PCM interfaces, types, limits and validation in audio.
    Audio,
    /// Window, input, clipboard and system-service discovery in render::platform.
    Platform,
    /// Typed shader program and writer bindings in render::shader::ir.
    Shader,
    /// Backend, drawable and endpoint bindings in render::backend::abi.
    Backend,
    /// Trusted assembly isolated from public application interface identities.
    Assembly,
    /// Exclusive application callbacks in render::app.
    Application,
}

/// Complete set used by local generation and by default import resolution.
pub(crate) const MODULES: [Module; 7] = [
    Module::Renderer,
    Module::Audio,
    Module::Shader,
    Module::Backend,
    Module::Platform,
    Module::Assembly,
    Module::Application,
];

impl Module {
    /// Authored dotted namespace, independent of the consuming package's location.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Renderer => "neocogi.renderer",
            Self::Audio => "neocogi.audio",
            Self::Platform => "neocogi.platform",
            Self::Shader => "neocogi.shader",
            Self::Backend => "neocogi.backend",
            Self::Assembly => "neocogi.assembly",
            Self::Application => "neocogi.application",
        }
    }

    /// Library path used when importing ordinary Rust values from this namespace.
    pub(crate) fn rust_path(self) -> &'static str {
        match self {
            Self::Renderer => "neocogi_platform_contracts::render::abi",
            Self::Audio => "neocogi_platform_contracts::audio",
            Self::Platform => "neocogi_platform_contracts::render::platform",
            Self::Shader => "neocogi_platform_contracts::render::shader::ir",
            Self::Backend => "neocogi_platform_contracts::render::backend::abi",
            Self::Assembly => "neocogi_platform_contracts::render::platform::assembly",
            Self::Application => "neocogi_platform_contracts::render::app",
        }
    }
}

/// Canonical files embedded from the one authored tree. Embedding lets a cached
/// helper survive Cargo relocating or removing the dependency's source directory.
const SOURCES: &[(&str, &[u8])] = &[
    (
        "neocogi/application/session.ncidl",
        include_bytes!("../schemas/neocogi/application/session.ncidl"),
    ),
    ("neocogi/audio/audio.ncidl", include_bytes!("../schemas/neocogi/audio/audio.ncidl")),
    (
        "neocogi/platform/dependencies.ncidl",
        include_bytes!("../schemas/neocogi/platform/dependencies.ncidl"),
    ),
    ("neocogi/platform/input.ncidl", include_bytes!("../schemas/neocogi/platform/input.ncidl")),
    ("neocogi/platform/path.ncidl", include_bytes!("../schemas/neocogi/platform/path.ncidl")),
    ("neocogi/platform/window.ncidl", include_bytes!("../schemas/neocogi/platform/window.ncidl")),
    ("neocogi/renderer/frames.ncidl", include_bytes!("../schemas/neocogi/renderer/frames.ncidl")),
    ("neocogi/renderer/geometry.ncidl", include_bytes!("../schemas/neocogi/renderer/geometry.ncidl")),
    ("neocogi/renderer/gpu.ncidl", include_bytes!("../schemas/neocogi/renderer/gpu.ncidl")),
    (
        "neocogi/renderer/resources.ncidl",
        include_bytes!("../schemas/neocogi/renderer/resources.ncidl"),
    ),
    ("neocogi/renderer/compiler.ncidl", include_bytes!("../schemas/neocogi/renderer/compiler.ncidl")),
    (
        "neocogi/assembly/dependencies.ncidl",
        include_bytes!("../schemas/neocogi/assembly/dependencies.ncidl"),
    ),
    ("neocogi/assembly/assembly.ncidl", include_bytes!("../schemas/neocogi/assembly/assembly.ncidl")),
    (
        "neocogi/shader/dependencies.ncidl",
        include_bytes!("../schemas/neocogi/shader/dependencies.ncidl"),
    ),
    (
        "neocogi/shader/expressions.ncidl",
        include_bytes!("../schemas/neocogi/shader/expressions.ncidl"),
    ),
    ("neocogi/shader/ids.ncidl", include_bytes!("../schemas/neocogi/shader/ids.ncidl")),
    ("neocogi/shader/program.ncidl", include_bytes!("../schemas/neocogi/shader/program.ncidl")),
    ("neocogi/shader/statements.ncidl", include_bytes!("../schemas/neocogi/shader/statements.ncidl")),
    ("neocogi/shader/types.ncidl", include_bytes!("../schemas/neocogi/shader/types.ncidl")),
    ("neocogi/shader/writer.ncidl", include_bytes!("../schemas/neocogi/shader/writer.ncidl")),
    ("neocogi/backend/backend.ncidl", include_bytes!("../schemas/neocogi/backend/backend.ncidl")),
    (
        "neocogi/backend/dependencies.ncidl",
        include_bytes!("../schemas/neocogi/backend/dependencies.ncidl"),
    ),
    ("neocogi/backend/drawable.ncidl", include_bytes!("../schemas/neocogi/backend/drawable.ncidl")),
    ("neocogi/backend/endpoint.ncidl", include_bytes!("../schemas/neocogi/backend/endpoint.ncidl")),
];

/// Adds concrete operation/path context to failures before any binding generation starts.
fn io_error(operation: &'static str, path: &Path, source: std::io::Error) -> BuildError {
    BuildError::Io { operation, path: path.to_owned(), source }
}

/// Removes stale generated inputs only inside the helper-owned OUT_DIR subtree.
/// Expected files keep their timestamps; no caller-authored source tree is touched.
fn prune(root: &Path, directory: &Path) -> Result<(), BuildError> {
    let entries = fs::read_dir(directory).map_err(|error| io_error("read generated sources", directory, error))?;
    for entry in entries {
        let entry = entry.map_err(|error| io_error("read generated source entry", directory, error))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|error| io_error("inspect generated source", &path, error))?;
        if kind.is_dir() {
            prune(root, &path)?;
        } else if !SOURCES.iter().any(|(name, _)| root.join(name) == path) || !kind.is_file() {
            fs::remove_file(&path).map_err(|error| io_error("remove obsolete generated source", &path, error))?;
        }
    }
    Ok(())
}

/// Publish a complete sibling in place of a changed entry. The previous
/// inode may also belong to another path, even when it is a regular file.
fn publish(path: &Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::{ErrorKind, Write};
    match fs::read(path) {
        Ok(bytes) if bytes == contents => return Ok(()),
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let parent = path.parent().expect("fixed source name has a parent");
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(contents)?;
    file.flush()?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// Materializes derived inputs in this consumer's own output, preserving unchanged
/// mtimes and pruning removed declarations so old files cannot reenter resolution.
fn materialize(output: &Path) -> Result<PathBuf, BuildError> {
    let root = output.join("neocogi-shared-sources");
    fs::create_dir_all(output).map_err(|error| io_error("prepare consumer output", output, error))?;
    match fs::create_dir(&root) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            // The caller selects the outer path. Only a real directory at its reserved
            // child grants pruning authority, so inspect that entry without following it.
            let kind = fs::symlink_metadata(&root)
                .map_err(|error| io_error("inspect generated sources", &root, error))?
                .file_type();
            if !kind.is_dir() {
                return Err(io_error("admit generated sources directory", &root, error));
            }
        }
        Err(error) => return Err(io_error("create generated sources", &root, error)),
    }
    prune(&root, &root)?;
    for (name, contents) in SOURCES {
        let path = root.join(name);
        let parent = path.parent().expect("fixed source name has a parent");
        fs::create_dir_all(parent).map_err(|error| io_error("create generated namespace", parent, error))?;
        publish(&path, contents).map_err(|error| io_error("publish generated source", &path, error))?;
    }
    Ok(root)
}

/// Configures local generation and imports for the shared namespaces.
///
/// Each `local` entry selects an independent emission and its crate-rooted Rust
/// path. Name this crate through an explicit self alias and include the generated
/// file at that path. Other reachable namespaces use their canonical library
/// definitions. Local placement changes Rust type names without changing COM
/// identities. The IDL toolchain validates the supplied locators and rejects
/// conflicting placements. An empty selection is useful when extending the
/// request with a consumer-owned namespace using [`SharedSources::module`].
/// Every reachable external namespace still needs an explicit Rust location.
/// Embedded inputs are materialized under the calling build script's OUT_DIR;
/// missing environment or filesystem failures return before generation. Cached
/// helpers never depend on their original downloaded source path remaining live.
/// The caller may select an aliased OUT_DIR. The reserved `neocogi-shared-sources`
/// entry must be a real directory whenever it already exists. A changed schema
/// replaces its own directory entry without writing through other hard links.
/// Unchanged bytes retain their timestamps. The caller owns this tree exclusively
/// while generating. Publication is per file and does not guarantee crash durability.
pub fn sources(local: &[(Module, &str)]) -> Result<SharedSources, BuildError> {
    let output = std::env::var_os("OUT_DIR").ok_or(BuildError::MissingEnvironment("OUT_DIR"))?;
    let mut request = SharedSources::new(materialize(Path::new(&output))?);
    for module in MODULES {
        if !local.iter().any(|(selected, _)| *selected == module) {
            request = request.import(module.name(), module.rust_path());
        }
    }
    for &(module, path) in local {
        request = request.module(module.name(), path);
    }
    Ok(request)
}

/// Generates requested bindings, then publishes stable include aliases for canonical modules.
///
/// Each requested built-in namespace publishes its corresponding include alias,
/// for example `neocogi.shader` publishes `IDL_NEOCOGI_SHADER`. Consumers select additional modules by exact name in the result
/// and publish [`BuildOutput::include`] under their own include aliases.
/// No include aliases are emitted unless generation succeeds.
/// Source admission, output ownership and filesystem failures retain the IDL
/// toolchain's typed error. Each caller owns its generated files and must handle
/// failure in its build script; no shared process state or Cargo `links` registry
/// is introduced.
pub fn build(request: SharedSources) -> Result<Vec<BuildOutput>, BuildError> {
    let modules = request.build()?;
    for (canonical, alias) in [
        (Module::Renderer, "IDL_NEOCOGI_RENDERER"),
        (Module::Audio, "IDL_NEOCOGI_AUDIO"),
        (Module::Platform, "IDL_NEOCOGI_PLATFORM"),
        (Module::Shader, "IDL_NEOCOGI_SHADER"),
        (Module::Backend, "IDL_NEOCOGI_BACKEND"),
        (Module::Assembly, "IDL_NEOCOGI_ASSEMBLY"),
        (Module::Application, "IDL_NEOCOGI_APPLICATION"),
    ] {
        if let Some(output) = modules.iter().find(|output| output.module_name == canonical.name()) {
            println!("cargo::rustc-env={alias}={}", output.include.display());
        }
    }
    Ok(modules)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Authored modules use the current IDL spelling without deprecated identity policies.
    #[test]
    fn canonical_modules_parse_with_the_pinned_compiler() {
        for module in MODULES {
            let directory = module.name().replace('.', "/");
            let directory = Path::new(&directory);
            let parts: Vec<_> = SOURCES
                .iter()
                .filter(|(name, _)| Path::new(name).parent() == Some(directory))
                .map(|(name, bytes)| neocogi_idl::ModuleSource {
                    path: Path::new(name),
                    text: std::str::from_utf8(bytes).unwrap(),
                })
                .collect();
            neocogi_idl::parse_module_parts(directory, &parts).unwrap();
        }
    }

    /// Warm reuse restores changed bytes, removes obsolete inputs and keeps unchanged mtimes.
    #[test]
    fn materialized_sources_are_complete_owned_and_reusable() {
        let output = tempfile::tempdir().unwrap();
        let root = materialize(output.path()).unwrap();
        for (name, contents) in SOURCES {
            assert_eq!(fs::read(root.join(name)).unwrap(), *contents);
        }
        let keep = root.join(SOURCES[0].0);
        let unchanged = fs::metadata(&keep).unwrap().modified().unwrap();
        let changed = root.join(SOURCES[1].0);
        fs::write(&changed, b"corrupt").unwrap();
        let stale = root.join("neocogi/shader/obsolete.ncidl");
        fs::create_dir_all(stale.parent().unwrap()).unwrap();
        fs::write(&stale, b"obsolete declaration").unwrap();
        // A cached pre-migration helper left the same audio declarations in platform.
        // Keeping that file would reintroduce platform-owned audio during resolution.
        let old_audio = root.join("neocogi/platform/audio.ncidl");
        fs::write(&old_audio, b"obsolete platform audio declarations").unwrap();
        assert_eq!(materialize(output.path()).unwrap(), root);
        assert!(!stale.exists());
        assert!(!old_audio.exists());
        assert!(root.join("neocogi/audio/audio.ncidl").is_file());
        assert_eq!(fs::metadata(keep).unwrap().modified().unwrap(), unchanged);
        assert_eq!(fs::read(changed).unwrap(), SOURCES[1].1);
    }

    /// A generated name may share storage with a caller-owned file. Refreshing
    /// that name must leave the other link intact even if its contents differ.
    #[test]
    fn changed_schema_replaces_only_the_generated_name() {
        let output = tempfile::tempdir().unwrap();
        let sentinel = output.path().join("caller-data");
        fs::write(&sentinel, b"do not touch").unwrap();
        let root = materialize(output.path()).unwrap();
        let name = "neocogi/renderer/gpu.ncidl";
        let path = root.join(name);
        let expected = fs::read(&path).unwrap();
        fs::remove_file(&path).unwrap();
        fs::hard_link(&sentinel, &path).unwrap();
        materialize(output.path()).unwrap();
        assert_eq!(fs::read(&sentinel).unwrap(), b"do not touch");
        assert_eq!(fs::read(&path).unwrap(), expected);
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        materialize(output.path()).unwrap();
        assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
    }

    /// A failed comparison cannot authorize removing the existing directory.
    #[test]
    fn invalid_schema_destination_preserves_its_contents() {
        let output = tempfile::tempdir().unwrap();
        let path = output.path().join("occupied");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("keep"), b"sentinel").unwrap();
        assert!(publish(&path, b"schema").is_err());
        assert_eq!(fs::read(path.join("keep")).unwrap(), b"sentinel");
        assert_eq!(fs::read_dir(output.path()).unwrap().count(), 1);
    }

    /// A second consumer gets its own inputs without depending on the first consumer's files.
    #[test]
    fn separate_consumers_reconstruct_inputs_after_the_first_is_removed() {
        let first = tempfile::tempdir().unwrap();
        let root = materialize(first.path()).unwrap();
        first.close().unwrap();
        assert!(!root.exists());
        let second = tempfile::tempdir().unwrap();
        let root = materialize(second.path()).unwrap();
        assert!(SOURCES.iter().all(|(name, _)| root.join(name).is_file()));
    }

    /// An existing file at the reserved entry remains caller-owned.
    #[test]
    fn materialization_rejects_a_file_at_the_reserved_entry() {
        let output = tempfile::tempdir().unwrap();
        let root = output.path().join("neocogi-shared-sources");
        fs::write(&root, b"caller data").unwrap();
        assert!(matches!(materialize(output.path()), Err(BuildError::Io { path, .. }) if path == root));
        assert_eq!(fs::read(root).unwrap(), b"caller data");
    }

    /// A borrowed output path is supported, while an aliased generated child has no deletion authority.
    #[cfg(unix)]
    #[test]
    fn materialization_admits_outer_alias_but_rejects_the_reserved_child_alias() {
        use std::os::unix::fs::symlink;

        let fixture = tempfile::tempdir().unwrap();
        let output = fixture.path().join("output");
        let alias = fixture.path().join("alias");
        fs::create_dir(&output).unwrap();
        symlink(&output, &alias).unwrap();
        let root = materialize(&alias).unwrap();
        assert_eq!(fs::read(root.join(SOURCES[0].0)).unwrap(), SOURCES[0].1);
        fs::remove_dir_all(&root).unwrap();

        let sibling = fixture.path().join("caller-owned");
        fs::create_dir(&sibling).unwrap();
        let sentinel = sibling.join("application-data.txt");
        fs::write(&sentinel, b"caller data").unwrap();
        symlink(&sibling, &root).unwrap();
        assert!(matches!(materialize(&alias), Err(BuildError::Io { path, .. }) if path == root));
        assert_eq!(fs::read(&sentinel).unwrap(), b"caller data");
        assert_eq!(fs::read_dir(&sibling).unwrap().count(), 1);

        fs::remove_file(&sentinel).unwrap();
        fs::remove_dir(&sibling).unwrap();
        assert!(matches!(materialize(&alias), Err(BuildError::Io { path, .. }) if path == root));
        assert!(fs::symlink_metadata(root).unwrap().is_symlink());
        assert!(!sibling.exists());
    }
}
