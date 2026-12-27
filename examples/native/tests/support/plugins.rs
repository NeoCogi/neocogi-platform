//! Native test binaries keep fixtures in Cargo's test output, away from live deployments.
/// Fixtures are private to one test process. Concurrent callers can publish the
/// same executable, but must never truncate an image in use.
pub(crate) fn copy(source: &Path, directory: &Path) -> PathBuf {
    std::fs::create_dir_all(directory).unwrap();
    let dest = directory.join(source.file_name().unwrap());
    if !dest.exists() {
        let temp = tempfile::NamedTempFile::new_in(directory).unwrap();
        std::fs::copy(source, temp.path()).unwrap();
        if let Err(error) = temp.into_temp_path().persist_noclobber(&dest) {
            assert_eq!(error.error.kind(), std::io::ErrorKind::AlreadyExists);
        }
    }
    dest
}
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
            profile
                .map(PathBuf::from)
                .inspect(|root| assert!(root.is_absolute() && root.is_dir(), "expected an absolute example output directory"))
                .or_else(|| executable.ancestors().find(|p| p.join(".cargo-lock").is_file()).map(Path::to_owned))
                .map(|root| root.join("lib").join(neocogi_example_plugins::library_filename()))
                .filter(|path| path.try_exists().unwrap())
        };
        #[cfg(feature = "static")]
        let platform: Option<PathBuf> = None;
        let directory = tempfile::Builder::new()
            .prefix(if platform.is_some() { "graphics-fixtures-" } else { "file-fixtures-" })
            .tempdir_in(executable.parent().unwrap())
            .unwrap()
            .keep();
        let lib = directory.join("lib");
        for source in [
            env!("CARGO_CDYLIB_FILE_NC_SERIALIZATION_nc_serialization"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_GLTF_DYLIB_nc_gltf"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_SCENE_NCB_nc_scene_ncb"),
            env!("CARGO_CDYLIB_FILE_NEOCOGI_VIEWER_DYLIB_nc_viewer"),
        ] {
            copy(Path::new(source), &lib);
        }
        if let Some(platform) = platform {
            copy(&platform, &lib);
        }
        directory
    })
}
