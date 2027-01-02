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

/// During host setup, keep the execution owner and the observer of its
/// initial drawable together until the first window receives its binding.
pub(super) struct Attached {
    /// Sole execution owner.
    pub(super) device: ComBox<IRenderDeviceAbi>,
    /// Different COM object observing the same drawable.
    pub(super) extent: ComArc<IRenderExtentAbi>,
}
impl Attached {
    /// Only the built-in backend issues the device. Acquire its independent
    /// observer before the first drawable is handed to the application.
    pub(super) fn bind(mut device: ComBox<IRenderDeviceAbi>) -> Result<Self, NcStatus> {
        let surface = device.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        let extent = device.extent(surface.as_com_ref()).into_result()?;
        check_observer(&extent, &[&ITextClipboardAbi::INTERFACE_ID])?;
        Ok(Self { device, extent })
    }
}
