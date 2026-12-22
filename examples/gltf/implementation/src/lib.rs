//! glTF import and offline conversion through the same source parser.
#![deny(missing_docs)]
mod scene;
use neocogi_com_sdk::{ComArc, ComBox, ComOption, ComResult, INcStringAbi, NcCopyFromBufferOffset, NcStatus, NcString, RuntimeHandle, com_object};
use neocogi_scene_contracts::abi::*;
use neocogi_scene_runtime::{archive, local_path, outcome, scene::ValidatedScene};

/// Bind the host runtime used to locate the optional NCB codec during conversion.
#[neocogi_com_sdk::plugin(name = "neocogi.examples.gltf")]
fn acquire_root(runtime: RuntimeHandle) -> Result<ComArc<ISceneLoaderAbi>, NcStatus> {
    ComArc::try_new(Loader(runtime))
}

#[com_object(persist = false, interfaces(ISceneLoader, ISceneConverter))]
/// The loader retains no path, imported data or diagnostic across calls.
struct Loader(RuntimeHandle);

impl ISceneLoader for Loader {
    fn load(&self, path: NcCopyFromBufferOffset<'_, u8>) -> ComResult<ComBox<ISceneLoadAbi>, NcStatus> {
        outcome(path, |file| scene::load(file).and_then(ValidatedScene::new))
    }
}

impl ISceneConverter for Loader {
    fn convert(
        &self,
        source: NcCopyFromBufferOffset<'_, u8>,
        destination: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComOption<ComArc<INcStringAbi>>, NcStatus> {
        ComResult::from_fn(|| {
            let path = local_path(&source)?;
            let output = local_path(&destination)?;
            let result = scene::read(path).and_then(|(scene, images)| archive::save(self.0, scene, images, output));
            Ok(result.err().map(neocogi_scene_contracts::failure).map(NcString::from_string).into())
        })
    }
}
