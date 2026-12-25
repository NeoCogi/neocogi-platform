//! Native test binaries keep fixtures in Cargo's test output, away from live deployments.
use neocogi_platform_contracts::build::layout::stage_library;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Reuse one private directory per harness. Production hosts never see artifact paths.
/// Each new test process checks the current target artifacts before its first load.
pub(crate) fn root() -> &'static Path {
    static ROOT: OnceLock<PathBuf> = OnceLock::new();
    ROOT.get_or_init(|| {
        let executable = std::env::current_exe().unwrap();
        // Loader-only tests can run without a Platform. Give that case its own
        // directory so a previous graphics run cannot satisfy missing input.
        #[cfg(feature = "dynamic")]
        let platform = {
            let profile = std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").or_else(|| std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR"));
            neocogi_platform_contracts::build::layout::output_root(Some(&executable), profile.map(PathBuf::from))
                .ok()
                .map(|root| root.join("lib").join(neocogi_example_plugins::library_filename()))
                .filter(|path| path.try_exists().unwrap())
        };
        #[cfg(feature = "static")]
        let platform: Option<PathBuf> = None;
        let directory = executable.with_extension(if platform.is_some() { "graphics-fixtures" } else { "file-fixtures" });
        for source in [
            env!("CARGO_CDYLIB_FILE_NC_SERIALIZATION_nc_serialization"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_GLTF_DYLIB_nc_gltf"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_SCENE_NCB_nc_scene_ncb"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_VIEWER_DYLIB_nc_viewer"),
        ] {
            stage_library(Path::new(source), &directory).unwrap();
        }
        if let Some(platform) = platform {
            stage_library(&platform, &directory).unwrap();
        }
        directory
    })
}
