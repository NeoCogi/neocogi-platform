//! Validate the owner before any input registration or public transfer.
use super::*;
use crate::render::{
    backend::abi::{IDrawableAbi, IDrawableSourceAbi, INativeWindowTargetAbi, IGlesContextAbi, IRenderBackendAbi},
    platform::assembly::{IHostWindowAbi, IWindowAttachmentFactoryAbi, IPlatformAssemblyAbi, IWindowExtentAbi},
    shader::ir::IShaderWriterV3Abi,
};
use neocogi_com_sdk::{ComBox, ComInterface, NcInterfaceId, NC_E_NOINTERFACE};

/// Neither a clipboard nor an extent may offer rendering, input or
/// construction interfaces. Probe exact generated signatures without
/// acquiring an owning reference for each check. Only a missing interface
/// proves separation, so propagate failures while inspecting the table.
pub(super) fn check_observer<T: ComInterface>(owner: &ComArc<T>, extra: &[&NcInterfaceId]) -> Result<(), NcStatus> {
    const EXCLUDED: &[&NcInterfaceId] = &[
        &IHostWindowAbi::INTERFACE_ID,
        &IInputSinkAbi::INTERFACE_ID,
        &IDrawableAbi::INTERFACE_ID,
        &IDrawableSourceAbi::INTERFACE_ID,
        &INativeWindowTargetAbi::INTERFACE_ID,
        &IGlesContextAbi::INTERFACE_ID,
        &IWindowAttachmentFactoryAbi::INTERFACE_ID,
        &IPlatformAssemblyAbi::INTERFACE_ID,
        &IRenderBackendAbi::INTERFACE_ID,
        &IShaderWriterV3Abi::INTERFACE_ID,
        &PlatformAbi::INTERFACE_ID,
        &IPlatformWindowAbi::INTERFACE_ID,
        &IApplicationHostAbi::INTERFACE_ID,
        &IRenderDeviceAbi::INTERFACE_ID,
        &IRenderHostAbi::INTERFACE_ID,
        &IRenderEncoderAbi::INTERFACE_ID,
        &IRenderTargetsAbi::INTERFACE_ID,
        &IRenderTransferAbi::INTERFACE_ID,
        &IRenderCompletionAbi::INTERFACE_ID,
        &IRenderSurfaceAbi::INTERFACE_ID,
        &ShaderCompilerFactoryAbi::INTERFACE_ID,
        &ShaderCompilerAbi::INTERFACE_ID,
        &IWindowExtentAbi::INTERFACE_ID,
    ];
    for interface in EXCLUDED.iter().chain(extra) {
        match owner.supports_interface_id(interface) {
            Err(NC_E_NOINTERFACE) => {}
            Err(status) => return Err(status),
            Ok(()) => return Err(NC_E_INVALID_ARG),
        }
    }
    Ok(())
}

/// A verified attachment moves intact into a full window. Only a graphics-only
/// external attachment transfers its execution owner directly to the caller.
pub(super) struct Attached {
    /// Sole execution owner.
    pub(super) device: ComBox<IRenderDeviceAbi>,
    /// Different COM object observing the same drawable.
    pub(super) extent: ComArc<IRenderExtentAbi>,
}
impl Attached {
    /// Check projection identity and token equality through short borrows.
    pub(super) fn bind(mut device: ComBox<IRenderDeviceAbi>) -> Result<Self, NcStatus> {
        let address = device.as_raw().object;
        let token = device.driver_identity().into_result()?;
        let check = |object, driver: ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus>| {
            if address != object || identity(&driver.into_result()?) != identity(&token) {
                return Err(RENDER_E_OWNER);
            }
            Ok(())
        };
        let host = device.query_mut::<IRenderHostAbi>()?;
        check(host.as_raw().object, host.driver_identity())?;
        let encoder = device.query_mut::<IRenderEncoderAbi>()?;
        check(encoder.as_raw().object, encoder.driver_identity())?;
        let targets = device.query_mut::<IRenderTargetsAbi>()?;
        check(targets.as_raw().object, targets.driver_identity())?;
        let transfer = device.query_mut::<IRenderTransferAbi>()?;
        check(transfer.as_raw().object, transfer.driver_identity())?;
        let completion = device.query_mut::<IRenderCompletionAbi>()?;
        check(completion.as_raw().object, completion.driver_identity())?;
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let extent = device.extent(surface.as_com_ref()).into_result()?;
        if extent.as_raw().object == address || identity(&extent.driver_identity().into_result()?) != identity(&token) {
            return Err(RENDER_E_OWNER);
        }
        check_observer(&extent, &[&ITextClipboardAbi::INTERFACE_ID])?;
        Ok(Self { device, extent })
    }
}
