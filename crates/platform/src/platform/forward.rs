//! Validate the owner before any input registration or public transfer.
use super::*;
use neocogi_com_sdk::{ComBox, NC_E_NOINTERFACE};

/// The window receives only the observer. The device goes to the application.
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
        let extent = device.extent().into_result()?;
        if extent.as_raw().object == address || identity(&extent.driver_identity().into_result()?) != identity(&token) {
            return Err(RENDER_E_OWNER);
        }
        // A shared observer must not unlock any rendering receiver.
        if !matches!(extent.query::<IRenderEncoderAbi>(), Err(NC_E_NOINTERFACE))
            || !matches!(extent.query::<IRenderHostAbi>(), Err(NC_E_NOINTERFACE))
            || !matches!(extent.query::<IRenderDeviceAbi>(), Err(NC_E_NOINTERFACE))
        {
            return Err(NC_E_INVALID_ARG);
        }
        Ok(Self { device, extent })
    }
}
