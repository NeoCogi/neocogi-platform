//! Test adapter used only to drive the real presentation code with generated fixtures.
use super::{scene::Scene, launch};
use neocogi_scene_contracts::abi::{ISceneAbi, ISceneWrapper};
use neocogi_platform_examples::{Files, Source};

/// Read the complete provider inventory before any viewer-side remapping.
pub(crate) fn load(source: Source, path: &std::path::Path) -> Result<neocogi_com_sdk::ComArc<ISceneAbi>, String> {
    let loader = super::assembly::staged().files(Files::Load(source)).map_err(|e| e.to_string())?;
    launch::load_scene(&loader, path)
}

impl Scene {
    /// Resolve a fixture through the staged importer and release its owner after copying.
    pub(crate) fn load(path: &std::path::Path) -> Result<Self, String> {
        let scene = load(Source::Gltf, path)?;
        Self::snapshot(scene.as_com_ref()).map_err(|e| e.to_string())
    }
}

/// Compare raw provider inventories before the viewer remaps any material or image.
/// Reuse bounded pixel buffers so even unused images are checked by original slot.
pub(crate) fn assert_inventory(original: &ISceneWrapper, converted: &ISceneWrapper) {
    use neocogi_com_sdk::NcOutputBuffer;
    let info = original.info().into_result().unwrap();
    assert_eq!(info, converted.info().into_result().unwrap());
    for index in 0..info.meshes {
        let mesh_info = |scene: &ISceneWrapper| scene.mesh(index).into_result().unwrap().info().into_result().unwrap();
        assert_eq!(mesh_info(original), mesh_info(converted), "mesh {index}");
    }
    for index in 0..info.materials {
        let material = |scene: &ISceneWrapper| scene.material(index).into_result().unwrap().description().into_result().unwrap();
        assert_eq!(material(original), material(converted), "material {index}");
    }
    let mut left = NcOutputBuffer::new();
    let mut right = NcOutputBuffer::new();
    for index in 0..info.images {
        let a = original.image(index).into_result().unwrap();
        let b = converted.image(index).into_result().unwrap();
        let size = a.size().into_result().unwrap();
        assert_eq!(size, b.size().into_result().unwrap(), "image {index}");
        let bytes = (size.width as usize).checked_mul(size.height as usize).and_then(|n| n.checked_mul(4)).unwrap();
        for start in (0..bytes).step_by(256 * 1024) {
            let count = (bytes - start).min(256 * 1024);
            a.pixels(left.output(start as u64, count)).into_result().unwrap();
            b.pixels(right.output(start as u64, count)).into_result().unwrap();
            assert_eq!(left.len(), count);
            assert!(left.as_slice() == right.as_slice(), "image {index}, byte offset {start}");
        }
    }
}
