//! Shared bootstrap for the converter and the native model launchers.
use neocogi_com_sdk::{ComArc, ComInterface, NC_E_LOAD_FAILED, NC_E_INVALID_ARG, serialization::ISerializationPluginAbi};
use neocogi_platform_examples::{gltf_filename, sdk::render::abi::RenderError};
use neocogi_scene_contracts::abi::ISceneLoaderAbi;

/// Open only an executable-relative deployment artifact. Cargo runs integration
/// binaries in a separate directory, so tests use the actual staging root.
pub(crate) fn acquire<T: ComInterface>(filename: &str, identity: &str) -> Result<ComArc<T>, RenderError> {
    #[cfg(test)]
    let directory = std::path::Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR")).join("lib");
    #[cfg(not(test))]
    let directory = std::env::current_exe()
        .map_err(|_| NC_E_INVALID_ARG)?
        .parent()
        .ok_or(NC_E_INVALID_ARG)?
        .join("lib");
    let path = directory.join(filename);
    if !path.is_file() || std::fs::File::open(&path).is_err() {
        return Err(RenderError::new(
            NC_E_LOAD_FAILED,
            format!(
                "Missing or unreadable plugin {}. Rebuild the native examples and deploy their lib directory.",
                path.display()
            ),
        ));
    }
    let runtime = neocogi_com_host::initialize_runtime();
    // SAFETY: callers only select the trusted libraries staged with this
    // executable. The host validates descriptors and pins their code.
    let plugin = unsafe { runtime.load_plugin_library(path) };
    if plugin.plugin_id() != neocogi_com_sdk::guid_from_qualified_name(identity) {
        return Err(RenderError::new(NC_E_INVALID_ARG, format!("Expected the {identity} plugin")));
    }
    plugin.acquire_root().map_err(Into::into)
}

/// Acquire the selected file importer independently from presentation.
pub(crate) fn acquire_scene_loader() -> Result<ComArc<ISceneLoaderAbi>, RenderError> {
    acquire(gltf_filename(), "neocogi.examples.gltf")
}

/// Static Platform and the headless converter need the same published NCB
/// factory as dynamic Platform. Registration is idempotent for the same path.
pub(crate) fn require_codec() -> Result<(), RenderError> {
    let filename = format!("{}nc_serialization{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    acquire::<ISerializationPluginAbi>(&filename, "nc.serialization").map(drop)
}
