//! Executable-relative loading of serialization and Platform through the application's COM host.
#![deny(missing_docs)]
#![cfg(not(target_arch = "wasm32"))]
/// Canonical schema contracts; this loader has no renderer SDK dependency.
pub use neocogi_platform_contracts as sdk;
mod artifacts;

/// Recognized platform identities; runtime requests verify the library's compiled backend.
pub use backend::Backend;
#[path = "../../backend.rs"]
mod backend;

impl Backend {
    /// Expected descriptor identity; the deployed library must match an explicit request.
    pub const fn plugin_name(self) -> &'static str {
        match self {
            Self::Glow => "neocogi.platform.glow",
            Self::Vulkan => "neocogi.platform.vulkan",
            Self::Wgpu => "neocogi.platform.wgpu",
        }
    }
}

use sdk::render::abi::RenderError;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

/// Exact filename of the platform library on this executable's target system.
pub fn library_filename() -> &'static str {
    artifacts::library_filename(artifacts::System::from_os(std::env::consts::OS))
}

/// Both required files are checked before the host pins either implementation.
#[derive(Debug, PartialEq)]
pub struct Deployment {
    /// Published nc.serialization implementation, independent of renderer choice.
    serialization: PathBuf,
    /// One prebuilt renderer, compiler and audio implementation.
    platform: PathBuf,
    /// Optional CLI assertion about the selected Platform descriptor.
    expected: Option<Backend>,
}

/// Invalid backend requests reject before filesystem work. The SDK opens each path again to load it.
pub fn preflight(requested: Option<&str>, directory: &Path, serialization: PathBuf) -> Result<Deployment, RenderError> {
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
    require_library(&platform, || preparation_command(expected.unwrap_or(Backend::Glow)))?;
    require_library(&serialization, || preparation_command(expected.unwrap_or(Backend::Glow)))?;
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

impl Deployment {
    /// The serializer admitted alongside the selected provider, ready for host registration.
    pub fn serialization(&self) -> &Path {
        &self.serialization
    }

    /// Load the selected Platform after the application has registered serialization.
    /// The descriptor must identify a supported backend and match any CLI assertion.
    ///
    /// # Safety
    /// The caller must trust the native library in the preflight directory and
    /// ensure it remains trusted until the host has pinned the implementation.
    pub unsafe fn acquire(self, runtime: neocogi_com_sdk::RuntimeHandle) -> Result<neocogi_com_sdk::ComArc<sdk::render::platform::PlatformAbi>, RenderError> {
        // SAFETY: the caller provides the same trusted deployment guarantee.
        unsafe { self.acquire_with_backend(runtime) }.map(|(platform, _)| platform)
    }

    /// Return the backend authenticated by the loaded plugin descriptor.
    ///
    /// # Safety
    /// The caller must satisfy the trusted deployment conditions of [`Self::acquire`].
    pub unsafe fn acquire_with_backend(
        self,
        runtime: neocogi_com_sdk::RuntimeHandle,
    ) -> Result<(neocogi_com_sdk::ComArc<sdk::render::platform::PlatformAbi>, Backend), RenderError> {
        let Self { platform, expected, .. } = self;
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
                    "Platform library {} uses {}; it does not identify the requested {} backend. Select it with {}.",
                    library_filename(),
                    backend.name(),
                    expected.name(),
                    preparation_command(expected)
                ),
            ));
        }
        Ok((plugin.acquire_root()?, backend))
    }
}

/// Select and deploy the library with the same profile as this application.
/// Cross-target deployments add the same --target used for the application.
pub fn preparation_command(backend: Backend) -> String {
    let profile = env!("NEOCOGI_PLUGIN_BUILD_PROFILE");
    let backend = backend.name();
    if profile.is_empty() {
        format!(
            "cargo xtask build --dynamic --backend {backend} \
             (use the same Cargo profile and target)"
        )
    } else {
        format!("cargo xtask build --dynamic --backend {backend} --profile {profile}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both paths are required for every backend. Neither is opened for an invalid request.
    #[test]
    fn preflight_checks_both_libraries_and_rejects_invalid_requests() {
        let root = tempfile::tempdir().unwrap();
        let serialization = root.path().join("serialization");
        let check = |requested| preflight(requested, root.path(), serialization.clone());
        for backend in Backend::ALL {
            let error = check(Some(backend.name())).unwrap_err();
            assert_eq!(error.status, neocogi_com_sdk::NC_E_LOAD_FAILED);
            assert!(error.message.contains(library_filename()));
            assert!(error.message.contains(&preparation_command(backend)));
            assert!(!error.message.contains("--examples"));
        }
        assert_eq!(check(None).unwrap_err().status, neocogi_com_sdk::NC_E_LOAD_FAILED);
        let path = root.path().join(library_filename());
        std::fs::create_dir(&path).unwrap();
        let error = check(None).unwrap_err();
        assert_eq!(error.status, neocogi_com_sdk::NC_E_LOAD_FAILED);
        assert!(error.message.contains(&path.display().to_string()));
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, []).unwrap();
        let error = check(None).unwrap_err();
        assert!(error.message.contains(&serialization.display().to_string()));
        assert!(error.message.contains("cargo xtask build --dynamic"));
        std::fs::write(&serialization, []).unwrap();
        let mut deployment = Deployment {
            platform: path,
            serialization: serialization.clone(),
            expected: None,
        };
        assert_eq!(check(None).unwrap(), deployment);
        for backend in Backend::ALL {
            deployment.expected = Some(backend);
            assert_eq!(check(Some(backend.name())).unwrap(), deployment);
        }
        for unknown in ["", "GLow", "metal", "../vulkan"] {
            assert_eq!(check(Some(unknown)).unwrap_err().status, neocogi_com_sdk::NC_E_INVALID_ARG);
        }
    }
}
