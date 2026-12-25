//! Keep host test fixtures separate from the selected deployment.
use neocogi_platform_examples::Assembly;

/// Exercise the application's exact bootstrap at the test deployment.
pub(super) fn staged() -> Assembly {
    // SAFETY: The harness supplies the trusted deployment assembled with this target.
    unsafe { Assembly::from_stage(plugins::root()) }.unwrap()
}

/// Check the selected CI provider when the deployment is dynamic.
pub(super) fn backend() -> Option<String> {
    #[cfg(feature = "dynamic")]
    return Some(std::env::var("NEOCOGI_TEST_BACKEND").unwrap_or_else(|_| "glow".into()));
    #[cfg(feature = "static")]
    None
}

#[path = "plugins.rs"]
pub(crate) mod plugins;
