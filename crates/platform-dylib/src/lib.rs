//! Final dynamic link root for neocogi-platform::platform; reusable code has no loader export.
//! The descriptor, acquisition policy and COM objects remain owned by the implementation.
#![deny(missing_docs)]

/// Returns the implementation's immutable descriptor through the discovery ABI.
///
/// # Safety
/// `out` must be null or aligned and writable for one descriptor pointer. The caller
/// must retain this library while using any reachable metadata or implementation code.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nc_get_plugin_descriptor(out: *mut *const neocogi_com::NcPluginDescriptor) -> neocogi_com::NcStatus {
    // SAFETY: the caller supplies the output slot; the complete static descriptor graph
    // and its acquisition functions remain mapped as part of this final library.
    unsafe { neocogi_com::return_plugin_descriptor(out, neocogi_platform::platform::plugin_descriptor()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neocogi_com::{NC_COM_ABI_MAGIC, NC_COM_ABI_VERSION, NC_E_ABI_VERSION, NcHostApi};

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
        assert!(core::ptr::eq(descriptor, neocogi_platform::platform::plugin_descriptor()));
        // SAFETY: Discovery returned a pointer to an immutable descriptor graph with static lifetime.
        assert_eq!(unsafe { neocogi_com::validate_plugin_descriptor(descriptor) }, neocogi_com::NC_OK);
    }

    /// The host validates independent service tables before invoking any v4 factory.
    /// A stale marker or version must reject before resolving service pointers.
    #[test]
    fn host_ingress_rejects_incompatible_headers_before_acquisition() {
        for (abi_magic, abi_version) in [(0, NC_COM_ABI_VERSION), (NC_COM_ABI_MAGIC, 3), (NC_COM_ABI_MAGIC, NC_COM_ABI_VERSION + 1)] {
            let host = NcHostApi {
                size: core::mem::size_of::<NcHostApi>(),
                abi_magic,
                abi_version,
                runtime: core::ptr::null(),
                debug: core::ptr::null(),
                persistence: core::ptr::null(),
            };
            // SAFETY: The complete initialized record has no reachable tables. The
            // incompatible header prevents acquisition with an invalid host graph.
            assert_eq!(unsafe { neocogi_com::validate_host_api(&host) }, NC_E_ABI_VERSION);
        }
    }
}
