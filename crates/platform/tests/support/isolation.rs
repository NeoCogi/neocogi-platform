//! Capabilities confined to construction and host callbacks.
use neocogi_com_sdk::{ComArc, IUnknown, NC_E_NOINTERFACE};
use neocogi_platform_contracts::render::{
    backend::abi::*,
    platform::assembly::*,
    shader::ir::{IShaderEmissionAbi, IShaderProgramV1Abi, IShaderWriterV1Abi},
};

/// A public platform or compilation identity must reject the assembly, host, backend and writer projections.
pub(super) fn assert_no_bootstrap(owner: &ComArc<IUnknown>) {
    assert_eq!(owner.query::<IPlatformAssemblyAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IWindowAttachmentFactoryAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IHostWindowAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IWindowExtentAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IRenderBackendAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IDrawableSourceAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IDrawableAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<INativeWindowTargetAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IGlesContextAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(
        owner.query::<neocogi_platform_contracts::render::abi::IRenderDeviceAbi>().err(),
        Some(NC_E_NOINTERFACE)
    );
    assert_eq!(owner.query::<IShaderWriterV1Abi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IShaderEmissionAbi>().err(), Some(NC_E_NOINTERFACE));
    assert_eq!(owner.query::<IShaderProgramV1Abi>().err(), Some(NC_E_NOINTERFACE));
}
