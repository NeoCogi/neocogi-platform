/// A subprocess uses the same private plugins as its harness, even on a clean test build.
pub(crate) fn path(source: &str) -> std::path::PathBuf {
    use crate::assembly::plugins;
    plugins::copy(std::path::Path::new(source), plugins::root())
}
