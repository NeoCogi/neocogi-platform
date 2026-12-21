//! Executable-relative loading of serialization and Platform through the application's COM host.
#![deny(missing_docs)]
#![cfg(not(target_arch = "wasm32"))]
/// Canonical schema contracts; this loader has no renderer SDK dependency.
pub use neocogi_platform_contracts as sdk;
mod artifacts;
/// Recognized platform identities; runtime requests verify the library's compiled backend.
pub use artifacts::Backend;
use sdk::render::abi::RenderError;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// Exact filename of the platform library on this executable's target system.
pub fn library_filename() -> &'static str {
    artifacts::library_filename(artifacts::System::from_os(std::env::consts::OS))
}

/// Cargo's target-specific serialization cdylib basename, also used by relocation tests.
pub fn serialization_filename() -> &'static str {
    artifacts::serialization_filename(artifacts::System::from_os(std::env::consts::OS))
}

/// Both required files are checked before the host pins either implementation.
#[derive(Debug, PartialEq)]
struct Deployment {
    /// Published nc.serialization implementation, independent of renderer choice.
    serialization: PathBuf,
    /// One prebuilt renderer, compiler and audio implementation.
    platform: PathBuf,
    /// Optional CLI assertion about the selected Platform descriptor.
    expected: Option<Backend>,
}

/// Invalid backend requests reject before filesystem work. The SDK opens each path again to load it.
fn preflight(requested: Option<&str>, directory: &Path) -> Result<Deployment, RenderError> {
    let expected = requested
        .map(|name| {
            Backend::parse(name).ok_or_else(|| {
                RenderError::new(
                    neocogi_com_sdk::NC_E_INVALID_ARG,
                    format!("Unknown backend {name}; --backend accepts glow, vulkan or wgpu"),
                )
            })
        })
        .transpose()?;
    let platform = directory.join(library_filename());
    let serialization = directory.join(serialization_filename());
    require_library(&platform, || preparation_command(expected.unwrap_or(Backend::Glow)))?;
    require_library(&serialization, || {
        let profile = env!("NEOCOGI_PLUGIN_BUILD_PROFILE");
        let profile = if profile.is_empty() { "dev" } else { profile };
        format!(
            "cargo build --profile {profile} -p neocogi-platform-examples --no-default-features --features dynamic \
             (cross builds need the COM workspace's nc-serialization library in the target profile directory)"
        )
    })?;
    Ok(Deployment { platform, serialization, expected })
}

/// Only construct a build hint if the expected file cannot be opened for reading.
fn require_library(path: &Path, prepare: impl FnOnce() -> String) -> Result<(), RenderError> {
    if path.is_file() && File::open(path).is_ok() {
        return Ok(());
    }
    Err(RenderError::new(
        neocogi_com_sdk::NC_E_LOAD_FAILED,
        format!(
            "Required plugin library is missing or inaccessible: {}. Build matching library with: {}",
            path.display(),
            prepare()
        ),
    ))
}

/// Register the serialization provider, then load Platform and acquire its typed root.
/// Its descriptor identifies the build-selected backend; an explicit request must agree.
/// File admission returns an owned startup error. The SDK handles native validation.
pub fn acquire(
    runtime: neocogi_com_sdk::RuntimeHandle,
    requested: Option<&str>,
) -> Result<neocogi_com_sdk::ComArc<sdk::render::platform::PlatformAbi>, RenderError> {
    let executable = std::env::current_exe().map_err(|_| neocogi_com_sdk::NC_E_INVALID_ARG)?;
    let directory = executable.parent().ok_or(neocogi_com_sdk::NC_E_INVALID_ARG)?.join("lib");
    let Deployment { platform, serialization, expected } = preflight(requested, &directory)?;
    // SAFETY: The application ships the trusted target cdylib from the locked
    // nc-serialization package. The linked host pins it for the process lifetime.
    let codec = unsafe { runtime.load_plugin_library(serialization) };
    if codec.plugin_id() != neocogi_com_sdk::guid_from_qualified_name("nc.serialization") {
        return Err(RenderError::new(neocogi_com_sdk::NC_E_INVALID_ARG, "Expected the nc.serialization plugin"));
    }
    // Validate the factory interface signature now. Callers acquire formats only when needed.
    codec.bind_root::<neocogi_com_sdk::serialization::ISerializationPluginAbi>()?;
    // SAFETY: The second trusted Cargo artifact is the deployment's selected
    // Platform. The same host validates and pins its code and metadata.
    let plugin = unsafe { runtime.load_plugin_library(platform) };
    let backend = Backend::ALL
        .into_iter()
        .find(|backend| plugin.plugin_id() == neocogi_com_sdk::guid_from_qualified_name(backend.plugin_name()))
        .ok_or_else(|| RenderError::new(neocogi_com_sdk::NC_E_INVALID_ARG, "Platform library has an unrecognized backend descriptor"))?;
    if let Some(expected) = expected
        && backend != expected
    {
        return Err(RenderError::new(
            neocogi_com_sdk::NC_E_INVALID_ARG,
            format!(
                "Platform library {} uses {}; it does not identify the requested {} backend. Rebuild it with --features {}.",
                library_filename(),
                backend.name(),
                expected.name(),
                expected.name()
            ),
        ));
    }
    plugin.acquire_root().map_err(Into::into)
}

/// Standard Cargo command for the normal library, preserving this application's profile.
/// Cross-target deployments add the same --target used for the application.
pub fn preparation_command(backend: Backend) -> String {
    let profile = env!("NEOCOGI_PLUGIN_BUILD_PROFILE");
    let backend = backend.name();
    if profile.is_empty() {
        format!(
            "cargo build -p neocogi-platform-dylib --no-default-features --features {backend} \
             (use the same Cargo profile and target, then set NEOCOGI_CARGO_PROFILE_DIR to the absolute final profile directory)"
        )
    } else {
        format!("cargo build --profile {profile} -p neocogi-platform-dylib --no-default-features --features {backend}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both paths are required for every backend. Neither is opened for an invalid request.
    #[test]
    fn preflight_checks_both_libraries_and_rejects_invalid_requests() {
        let root = tempfile::tempdir().unwrap();
        for backend in Backend::ALL {
            let error = preflight(Some(backend.name()), root.path()).unwrap_err();
            assert_eq!(error.status, neocogi_com_sdk::NC_E_LOAD_FAILED);
            assert!(error.message.contains(library_filename()));
            assert!(error.message.contains(&preparation_command(backend)));
            assert!(!error.message.contains("--examples"));
        }
        assert_eq!(preflight(None, root.path()).unwrap_err().status, neocogi_com_sdk::NC_E_LOAD_FAILED);
        let path = root.path().join(library_filename());
        std::fs::create_dir(&path).unwrap();
        let error = preflight(None, root.path()).unwrap_err();
        assert_eq!(error.status, neocogi_com_sdk::NC_E_LOAD_FAILED);
        assert!(error.message.contains(&path.display().to_string()));
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, []).unwrap();
        let serialization = root.path().join(serialization_filename());
        let error = preflight(None, root.path()).unwrap_err();
        assert!(error.message.contains(&serialization.display().to_string()));
        assert!(error.message.contains("--features dynamic"));
        std::fs::write(&serialization, []).unwrap();
        let mut deployment = Deployment {
            platform: path,
            serialization,
            expected: None,
        };
        assert_eq!(preflight(None, root.path()).unwrap(), deployment);
        for backend in Backend::ALL {
            deployment.expected = Some(backend);
            assert_eq!(preflight(Some(backend.name()), root.path()).unwrap(), deployment);
        }
        for unknown in ["", "GLow", "metal", "../vulkan"] {
            assert_eq!(preflight(Some(unknown), root.path()).unwrap_err().status, neocogi_com_sdk::NC_E_INVALID_ARG);
        }
    }
}
