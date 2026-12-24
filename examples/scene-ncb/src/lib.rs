//! Private NCB scene loader. Uses the shared scene model independently of glTF and graphics.
#![deny(missing_docs)]
use neocogi_com_sdk::{ComArc, ComBox, ComResult, NcCopyFromBufferOffset, NcStatus, RuntimeHandle, com_object};
use neocogi_scene_contracts::abi::*;

/// Bind to the same runtime that registered the dynamic serialization provider.
#[neocogi_com_sdk::plugin(name = "neocogi.examples.scene_ncb")]
fn acquire_root(runtime: RuntimeHandle) -> Result<ComArc<ISceneLoaderAbi>, NcStatus> {
    ComArc::try_new(Loader(runtime))
}

#[com_object(persist = false, interfaces(ISceneLoader))]
/// The shared loader owns no individual load state.
struct Loader(RuntimeHandle);

impl ISceneLoader for Loader {
    fn load(&self, path: NcCopyFromBufferOffset<'_, u8>) -> ComResult<ComBox<ISceneLoadAbi>, NcStatus> {
        neocogi_scene_runtime::outcome(path, |file| neocogi_scene_runtime::archive::load(self.0, file))
    }
}

/// Returns the implementation's immutable descriptor through the discovery ABI.
///
/// # Safety
/// `out` must be null or aligned and writable for one descriptor pointer. The caller
/// must retain this library while using any reachable metadata or implementation code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_get_plugin_descriptor(out: *mut *const neocogi_com::NcPluginDescriptor) -> neocogi_com::NcStatus {
    // SAFETY: the caller supplies the output slot; the complete static descriptor graph
    // and its acquisition functions remain mapped as part of this final library.
    unsafe { neocogi_com::return_plugin_descriptor(out, plugin_descriptor()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The discovery ABI borrows the exact descriptor and rejects a null output
    /// without invoking a factory, initializing SDL or installing a runtime.
    #[test]
    fn discovery_preserves_descriptor_identity_and_rejects_null_output() {
        // Keep the actual exported spelling synchronized with the SDK loader ABI.
        assert_eq!(neocogi_com::NC_GET_PLUGIN_DESCRIPTOR_SYMBOL, stringify!(nc_get_plugin_descriptor));
        // SAFETY: Null is explicitly accepted by the discovery ABI and rejected.
        assert_eq!(unsafe { nc_get_plugin_descriptor(core::ptr::null_mut()) }, neocogi_com::NC_E_POINTER);
        let mut descriptor = core::ptr::null();
        // SAFETY: The output is one aligned writable descriptor pointer slot.
        assert_eq!(unsafe { nc_get_plugin_descriptor(&mut descriptor) }, neocogi_com::NC_OK);
        assert!(core::ptr::eq(descriptor, plugin_descriptor()));
        // SAFETY: Discovery returned a pointer to an immutable descriptor graph with static lifetime.
        assert_eq!(unsafe { neocogi_com::validate_plugin_descriptor(descriptor) }, neocogi_com::NC_OK);
    }
}
