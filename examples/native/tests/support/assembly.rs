//! Integration binaries live outside the deployment. Use Cargo's explicit stage root.
use neocogi_platform_examples::Assembly;

/// Exercise the application's exact bootstrap at the test deployment.
pub(super) fn staged() -> Assembly {
    // SAFETY: The harness supplies the trusted deployment assembled with this target.
    unsafe { Assembly::from_stage(std::path::Path::new(env!("NEOCOGI_PLUGIN_STAGE_DIR"))) }.unwrap()
}

/// Check the selected CI provider when the deployment is dynamic.
pub(super) fn backend() -> Option<String> {
    #[cfg(feature = "dynamic")]
    return Some(std::env::var("NEOCOGI_TEST_BACKEND").unwrap_or_else(|_| "glow".into()));
    #[cfg(feature = "static")]
    None
}
