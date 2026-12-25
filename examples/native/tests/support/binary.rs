/// A subprocess uses the same private plugins as its harness, even on a clean test build.
pub(crate) fn path(source: &str) -> std::path::PathBuf {
    use neocogi_platform_contracts::build::layout::{Resource, stage_resources};
    use crate::assembly::plugins;
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let source = std::path::Path::new(source);
    let name = source.file_name().unwrap();
    stage_resources(
        manifest,
        plugins::root(),
        &[Resource {
            source: source.into(),
            destination: name.into(),
        }],
    )
    .unwrap();
    plugins::root().join(name)
}
