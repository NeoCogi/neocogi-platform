//! Test adapter used only to drive the real presentation code with generated fixtures.
use super::{scene::Scene, launch};
impl Scene {
    /// Resolve a fixture through the staged importer and release its owner after copying.
    pub(crate) fn load(path: &std::path::Path) -> Result<Self, String> {
        let scene = launch::load_scene(launch::Source::Gltf, path)?;
        Self::snapshot(scene.as_com_ref()).map_err(|e| e.to_string())
    }
}
