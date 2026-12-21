//! Example-owned command-line bootstrap shared by all native binaries.
use crate::sdk::render::{abi::RenderError, platform::PlatformAbi};
use neocogi_com_sdk::{ComArc, ComInterface, NC_E_INVALID_ARG, NC_E_LOAD_FAILED, RegisteredPlugin, RuntimeHandle, serialization::ISerializationPluginAbi};
use neocogi_scene_contracts::abi::ISceneLoaderAbi;
use neocogi_viewer_contracts::abi::IViewerAbi;
use std::path::{Path, PathBuf};

neocogi_example_stage::stage_serialization!();
neocogi_example_stage::stage_gltf!();
neocogi_example_stage::stage_ncb!();
neocogi_example_stage::stage_viewer!();

/// The plugin names and expected descriptor identities are fixed by the example package.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Library {
    /// Published NCB and JSON codec factory.
    Serialization,
    /// Original interchange documents and conversion.
    Gltf,
    /// Self-contained converted scenes.
    Ncb,
    /// Presentation independent of the scene file format.
    Viewer,
}
impl Library {
    /// Target basename and descriptor identity must always travel together.
    fn descriptor(self) -> (&'static str, &'static str) {
        match self {
            Self::Serialization => ("nc_serialization", "nc.serialization"),
            Self::Gltf => ("nc_gltf", "neocogi.examples.gltf"),
            Self::Ncb => ("nc_scene_ncb", "neocogi.examples.scene_ncb"),
            Self::Viewer => ("nc_viewer", "neocogi.examples.viewer"),
        }
    }

    /// Apply this executable's target naming rules without consulting runtime input.
    fn filename(self) -> String {
        format!("{}{}{}", std::env::consts::DLL_PREFIX, self.descriptor().0, std::env::consts::DLL_SUFFIX)
    }
}

/// Published NCB and JSON factory filename for deployment checks.
pub fn serialization_filename() -> String {
    Library::Serialization.filename()
}

/// NCB scene provider available independently from the glTF importer.
pub fn ncb_filename() -> String {
    Library::Ncb.filename()
}

/// Private viewer plugin on the executable's target OS.
pub fn viewer_filename() -> String {
    Library::Viewer.filename()
}

/// Private glTF library name for the viewer's native target.
pub fn gltf_filename() -> String {
    Library::Gltf.filename()
}

/// Select one input provider before importing, without probing other formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Original interchange file, including external buffers and images.
    Gltf,
    /// Converted self-contained binary scene with embedded source images.
    Ncb,
}

/// Platform consumers specify the document format, if any, before registration.
#[derive(Clone, Copy)]
pub enum Application {
    /// Triangle or the deployment probe.
    Standalone,
    /// A viewer with one selected importer.
    Viewer(Source),
}

/// File-only operations never require a Platform or viewer.
#[derive(Clone, Copy)]
pub enum Files {
    /// Load a document with the selected importer.
    Load(Source),
    /// Read glTF and write NCB through the converter interface.
    Convert,
}

/// Runtime backend request separated from each application's remaining arguments.
pub struct LaunchArguments {
    /// User spelling is resolved to the loader's typed backend before any plugin/native work.
    pub backend: Option<String>,
    /// Model, rendering or triangle arguments, kept in their original order.
    pub arguments: Vec<String>,
}
impl LaunchArguments {
    /// Remove one --backend NAME option; duplicate/missing values are ordinary input errors.
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, RenderError> {
        let mut args = args;
        let mut result = Self { backend: None, arguments: Vec::new() };
        while let Some(argument) = args.next() {
            if argument == "--backend" {
                if result.backend.is_some() {
                    return Err(RenderError::new(neocogi_com_sdk::NC_E_INVALID_ARG, "--backend may be specified only once"));
                }
                let value = args
                    .next()
                    .filter(|value| !value.is_empty() && !value.starts_with("--"))
                    .ok_or_else(|| RenderError::new(neocogi_com_sdk::NC_E_INVALID_ARG, "--backend requires a name: glow, vulkan or wgpu"))?;
                result.backend = Some(value);
            } else {
                result.arguments.push(argument);
            }
        }
        Ok(result)
    }
}

/// One launch shares the process host and a single resolved trusted directory.
/// COM retains the implementations independently of this value's lifetime.
pub struct Assembly {
    /// Linked application host used by all plugins in this launch.
    runtime: RuntimeHandle,
    /// Path resolved before acquisition and independent of the working directory.
    directory: PathBuf,
    /// Actual registration and factory binding calls for this invocation.
    #[cfg(test)]
    attempts: Vec<Attempt>,
}

/// Test-only record at the host call boundary, independent of any process cache.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
enum Attempt {
    /// Load the corresponding fixed library.
    Register(Library),
    /// Check the codec factory's declared root signature.
    BindSerialization,
    /// Register the static descriptor or load the preflighted provider.
    Platform,
}

impl Assembly {
    /// Use the deployment adjacent to the current executable.
    pub fn installed() -> Result<Self, RenderError> {
        let executable = std::env::current_exe().map_err(|_| NC_E_INVALID_ARG)?;
        let root = executable.parent().ok_or(NC_E_INVALID_ARG)?;
        // SAFETY: Native examples ship together with their trusted plugin directory.
        unsafe { Self::from_stage(root) }
    }

    /// Use the explicit deployment root supplied by the integration test harness.
    ///
    /// # Safety
    /// The root must contain only trusted native implementations under `lib/`.
    /// The caller must maintain this guarantee for the lifetime of the assembly.
    pub unsafe fn from_stage(root: &Path) -> Result<Self, RenderError> {
        if !root.is_absolute() {
            return Err(RenderError::new(NC_E_INVALID_ARG, "expected an absolute plugin staging directory"));
        }
        Ok(Self {
            runtime: neocogi_com_host::initialize_runtime(),
            directory: root.join("lib"),
            #[cfg(test)]
            attempts: Vec::new(),
        })
    }

    /// Inspect the same process registry used to register the deployment.
    pub fn runtime(&self) -> RuntimeHandle {
        self.runtime
    }

    /// Resolved library directory for checking the origin of registered providers.
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// Prepare the plugins needed by one Platform application before native work.
    pub fn platform(&mut self, requested: Option<&str>, application: Application) -> Result<ComArc<PlatformAbi>, RenderError> {
        #[cfg(feature = "static")]
        {
            if let Some(requested) = requested {
                let compiled = if cfg!(feature = "vulkan") {
                    "vulkan"
                } else if cfg!(feature = "wgpu") {
                    "wgpu"
                } else {
                    "glow"
                };
                if requested != compiled {
                    return Err(RenderError::new(
                        neocogi_com_sdk::NC_E_INVALID_ARG,
                        format!("This static application uses {compiled}; rebuild its backend or use dynamic assembly for --backend {requested}"),
                    ));
                }
            }

            if matches!(application, Application::Viewer(Source::Ncb)) {
                self.register_serialization(&self.admit(Library::Serialization)?)?;
            }
            #[cfg(test)]
            self.attempts.push(Attempt::Platform);
            // SAFETY: The complete descriptor graph and implementation stay linked for process lifetime.
            let plugin = unsafe { self.runtime.register_plugin_descriptor(crate::sdk::platform::plugin_descriptor()) }?;
            plugin.acquire_root().map_err(Into::into)
        }
        #[cfg(feature = "dynamic")]
        {
            // Dynamic Platform always requires the serializer, regardless of the application.
            let _ = application;
            let deployment = neocogi_example_plugins::preflight(requested, &self.directory, self.directory.join(serialization_filename()))?;
            self.register_serialization(deployment.serialization())?;
            #[cfg(test)]
            self.attempts.push(Attempt::Platform);
            // SAFETY: Preflight selected the fixed Platform basename in this assembly's trusted directory.
            unsafe { deployment.acquire(self.runtime) }
        }
    }

    /// Prepare a single headless operation, including the serializer only for NCB reads or writes.
    pub fn files(&mut self, operation: Files) -> Result<ComArc<ISceneLoaderAbi>, RenderError> {
        if matches!(operation, Files::Load(Source::Ncb) | Files::Convert) {
            self.register_serialization(&self.admit(Library::Serialization)?)?;
        }
        self.loader(match operation {
            Files::Convert => Source::Gltf,
            Files::Load(source) => source,
        })
    }

    /// Load only the viewer chosen by the application.
    pub fn viewer(&mut self) -> Result<ComArc<IViewerAbi>, RenderError> {
        self.acquire(Library::Viewer)
    }

    /// Acquire the selected importer after the launch has established any codec dependency.
    pub fn loader(&mut self, source: Source) -> Result<ComArc<ISceneLoaderAbi>, RenderError> {
        self.acquire(match source {
            Source::Gltf => Library::Gltf,
            Source::Ncb => Library::Ncb,
        })
    }

    /// Check the serializer factory signature once. Documents acquire independent formats later.
    fn register_serialization(&mut self, path: &Path) -> Result<(), RenderError> {
        let plugin = self.register(Library::Serialization, path)?;
        #[cfg(test)]
        self.attempts.push(Attempt::BindSerialization);
        plugin.bind_root::<ISerializationPluginAbi>()?;
        Ok(())
    }

    /// A fixed library determines both the expected descriptor and the typed factory.
    fn acquire<T: ComInterface>(&mut self, library: Library) -> Result<ComArc<T>, RenderError> {
        let path = self.admit(library)?;
        self.register(library, &path)?.acquire_root().map_err(Into::into)
    }

    /// Check files outside dynamic preflight before offering them to the native loader.
    fn admit(&self, library: Library) -> Result<PathBuf, RenderError> {
        let path = self.directory.join(library.filename());
        if !path.is_file() || std::fs::File::open(&path).is_err() {
            return Err(RenderError::new(
                NC_E_LOAD_FAILED,
                format!(
                    "Missing or unreadable plugin {}. Rebuild the native examples and deploy their lib directory.",
                    path.display()
                ),
            ));
        }
        Ok(path)
    }

    /// Register an admitted plugin and check its identity before binding any interfaces.
    fn register(&mut self, library: Library, path: &Path) -> Result<RegisteredPlugin, RenderError> {
        #[cfg(test)]
        self.attempts.push(Attempt::Register(library));
        // SAFETY: Every caller supplied a fixed library name under the trusted
        // deployment root. The host validates descriptors and pins their code.
        let plugin = unsafe { self.runtime.load_plugin_library(path) };
        let identity = library.descriptor().1;
        if plugin.plugin_id() != neocogi_com_sdk::guid_from_qualified_name(identity) {
            return Err(RenderError::new(NC_E_INVALID_ARG, format!("Expected the {identity} plugin")));
        }
        Ok(plugin)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runtime selection may appear before or after application flags without reordering their values.
    #[test]
    fn backend_arguments_preserve_application_options_and_reject_missing_or_duplicate_values() {
        for args in [vec!["--backend", "vulkan", "--frames", "3"], vec!["--frames", "3", "--backend", "vulkan"]] {
            let parsed = LaunchArguments::parse(args.into_iter().map(str::to_owned)).unwrap();
            assert_eq!(parsed.backend.as_deref(), Some("vulkan"));
            assert_eq!(parsed.arguments, ["--frames", "3"]);
        }
        let empty = LaunchArguments::parse(std::iter::empty()).unwrap();
        assert!(empty.backend.is_none() && empty.arguments.is_empty());
        for args in [
            vec!["--backend"],
            vec!["--backend", ""],
            vec!["--backend", "--frames", "3"],
            vec!["--backend", "glow", "--backend", "vulkan"],
        ] {
            assert!(LaunchArguments::parse(args.into_iter().map(str::to_owned)).is_err());
        }
    }

    /// A runtime request cannot change the implementation linked by a static build.
    #[test]
    #[cfg(feature = "static")]
    fn static_assembly_rejects_other_backends_before_registration() {
        let other = if cfg!(feature = "glow") { "vulkan" } else { "glow" };
        let mut assembly = staged();
        let error = assembly.platform(Some(other), Application::Viewer(Source::Ncb)).unwrap_err();
        assert!(assembly.attempts.is_empty());
        assert_eq!(error.status, neocogi_com_sdk::NC_E_INVALID_ARG);
        assert!(error.message.contains("static application"));
    }

    /// Unit tests must use the non-hashed deployment, just like integration tests.
    fn staged() -> Assembly {
        // SAFETY: This root contains the known test artifacts of this target build.
        unsafe { Assembly::from_stage(Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR"))) }.unwrap()
    }

    /// Headless conversion and loader-only reads avoid Platform in either assembly mode.
    #[test]
    fn file_operations_prepare_only_their_declared_libraries() {
        use Attempt::{BindSerialization, Register};
        use Library::{Gltf, Ncb, Serialization};
        for (operation, expected) in [
            (Files::Load(Source::Gltf), vec![Register(Gltf)]),
            (Files::Load(Source::Ncb), vec![Register(Serialization), BindSerialization, Register(Ncb)]),
            (Files::Convert, vec![Register(Serialization), BindSerialization, Register(Gltf)]),
        ] {
            let mut host = staged();
            let loader = host.files(operation).unwrap();
            if matches!(operation, Files::Convert) {
                loader.query::<neocogi_scene_contracts::abi::ISceneConverterAbi>().unwrap();
            }
            assert_eq!(host.attempts, expected);
        }
    }

    /// Each application makes exactly one Platform request and at most one serializer bind.
    #[test]
    #[cfg_attr(feature = "dynamic", ignore = "requires an explicitly staged Platform")]
    fn application_registration_order() {
        use Attempt::{BindSerialization, Platform, Register};
        use Library::{Gltf, Ncb, Serialization, Viewer};
        for application in [Application::Standalone, Application::Viewer(Source::Gltf), Application::Viewer(Source::Ncb)] {
            let mut host = staged();
            let _platform = host.platform(None, application).unwrap();
            let mut expected = Vec::new();
            if cfg!(feature = "dynamic") || matches!(application, Application::Viewer(Source::Ncb)) {
                expected.extend([Register(Serialization), BindSerialization]);
            }
            expected.push(Platform);
            if let Application::Viewer(source) = application {
                let _viewer = host.viewer().unwrap();
                let _loader = host.loader(source).unwrap();
                expected.extend([Register(Viewer), Register(if source == Source::Ncb { Ncb } else { Gltf })]);
            }
            assert_eq!(host.attempts, expected);
        }
    }

    /// Neither implementation may be pinned if either required file is missing.
    #[cfg(feature = "dynamic")]
    #[test]
    fn dynamic_preflight_precedes_both_registrations() {
        let temp = tempfile::tempdir().unwrap();
        // SAFETY: Only copies of the trusted staged artifacts can be present here.
        let mut host = unsafe { Assembly::from_stage(temp.path()) }.unwrap();
        assert_eq!(host.platform(Some("invalid"), Application::Standalone).unwrap_err().status, NC_E_INVALID_ARG);
        std::fs::create_dir(host.directory()).unwrap();
        for filename in [serialization_filename(), neocogi_example_plugins::library_filename().into()] {
            let path = host.directory().join(&filename);
            // Use a known native plugin for the one present file. Its descriptor
            // must never be inspected when the companion is missing.
            std::fs::copy(staged().directory().join(gltf_filename()), &path).unwrap();
            let error = host.platform(None, Application::Standalone).unwrap_err();
            assert_eq!(error.status, NC_E_LOAD_FAILED);
            assert!(host.attempts.is_empty());
            std::fs::remove_file(path).unwrap();
        }
    }
}
