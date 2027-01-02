//! Owned operation outcomes at the COM boundary and ordinary Rust error values.
//!
//! Native libraries exchange immutable status/text reports, never Rust String
//! layout or a shared last-error slot. Rust adapters finish reading that same
//! report before returning Err(RenderError); its text then outlives every COM
//! object involved. Creation reports exclusively own unpublished result handles.
use crate::render::abi::*;
use crate::render::backend::abi::{
    IDrawableAbi, IDrawableResult, IDrawableResultAbi, IDrawableResultVtblFor, IRenderDeviceResult, IRenderDeviceResultAbi, IRenderDeviceResultVtblFor,
};
use crate::render::platform::{
    PlatformAbi,
    assembly::{IPlatformBindingResult, IPlatformBindingResultAbi, IPlatformBindingResultVtblFor},
};
use crate::render::platform::{
    IApplicationHostAbi, IApplicationHostResult, IApplicationHostResultAbi, IApplicationHostResultVtblFor, IPlatformWindowAbi, IWindowCreationResult,
    IWindowCreationResultAbi, IWindowCreationResultVtblFor,
};
use neocogi_com_sdk::{ComResult, com_object, ComBox, ComArc, INcStringAbi, ComStringExt, NcStatus, NcString, NC_E_INVALID_ARG, NC_OK};

/// Maximum UTF-8 length and retained String capacity after failure normalization.
pub const MAX_RENDER_ERROR_BYTES: usize = 4096;

/// One failed operation's status and independently owned explanation.
///
/// Constructors and COM adapters bound text and reject successful failure codes.
/// An application may retain or aggregate these values without keeping a window,
/// driver, plugin report or previous shared diagnostic state alive.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderError {
    /// Original failing code, preserved even when diagnostic export itself fails.
    pub status: NcStatus,
    /// UTF-8 explanation copied before the operation returns to its Rust caller.
    pub message: String,
}
impl RenderError {
    /// Normalizes status and bounds retained UTF-8 length/capacity before publication.
    /// Input conversion and invalid-status formatting may allocate before normalization.
    pub fn new(status: NcStatus, message: impl Into<String>) -> Self {
        let mut message = message.into();
        let status = if status.is_err() {
            status
        } else {
            message = format!("invalid successful error status {status}: {message}");
            NC_E_INVALID_ARG
        };
        let message = crate::diagnostic::bounded_message(message, MAX_RENDER_ERROR_BYTES);
        Self { status, message }
    }

    /// Adds the local operation name without consulting any other operation's state.
    pub fn context(self, operation: &str) -> Self {
        Self::new(self.status, format!("{operation}: {}", self.message))
    }
}
impl From<NcStatus> for RenderError {
    /// Transport/admission failures still carry their own status and readable fallback.
    fn from(status: NcStatus) -> Self {
        Self::new(status, status.to_string())
    }
}
impl std::fmt::Display for RenderError {
    /// Keep the machine-readable status and human-readable detail together in logs.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.status, self.message)
    }
}
impl std::error::Error for RenderError {
    /// The status is a stable underlying error; no borrowed native error is retained.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.status)
    }
}

/// Reads one owned report, with no query of the renderer or any global error state.
/// Successful reports never read text. If text export fails or exceeds the cap,
/// preserve the original operation code and supply a bounded local explanation.
/// Derived creation wrappers dereference to this same generated base wrapper.
pub fn check_outcome(report: &IRenderOutcomeWrapper, operation: &str) -> Result<(), RenderError> {
    match outcome_error(report, operation).map_err(|status| RenderError::from(status).context(operation))? {
        None => Ok(()),
        Some(error) => Err(error),
    }
}

/// Inspect a report before forwarding it across another COM boundary.
/// A failed status call propagates directly. Only a completed rejection
/// supplies an error for a new report. Success never reads diagnostic text.
pub fn outcome_error(report: &IRenderOutcomeWrapper, operation: &str) -> Result<Option<RenderError>, NcStatus> {
    let status = NcStatus::from_code(report.status().into_result()?);
    if status.is_ok() {
        return Ok(None);
    }
    let message = match report.message().into_result().and_then(|text| text.to_string_bounded(MAX_RENDER_ERROR_BYTES)) {
        Ok(message) if !message.is_empty() => message,
        Ok(_) => format!("{operation} failed: {status}"),
        Err(detail_status) => format!("{operation} failed: {status}; error text unavailable: {detail_status}"),
    };
    Ok(Some(RenderError::new(status, message)))
}

/// Rust callers receive either an exclusive shader or the owned failure from that exact call.
impl IRenderEncoderWrapper {
    /// Compiles and imports a shader, copying failure detail before the report is released.
    /// Raw COM consumers use `create_shader_result` and own its one-shot report.
    pub fn create_shader(
        &mut self,
        stage: GpuShaderStage,
        code: neocogi_com_sdk::ComRef<'_, IGpuDataSourceAbi>,
        entry: neocogi_com_sdk::NcCopyFromBufferOffset<'_, u8>,
    ) -> Result<ComBox<IGpuShaderAbi>, RenderError> {
        let mut report = self
            .create_shader_result(stage, code, entry)
            .into_result()
            .map_err(|status| RenderError::from(status).context("create shader"))?;
        check_outcome(&report, "create shader")?;
        report
            .take_shader()
            .into_result()
            .map_err(|status| RenderError::from(status).context("take compiled shader"))
    }
}

/// Provider-side exclusive result ownership. Only an explicit successful take
/// consumes the payload; a rejected outcome retains its own immutable failure.
enum Outcome<T> {
    /// Complete unpublished capability, owned until the result is taken or dropped.
    Ready(T),
    /// Normalized owned detail, with no device/renderer/report back-reference.
    Rejected(RenderError),
    /// Terminal state after exactly one successful capability transfer.
    Consumed,
}
impl<T> Outcome<T> {
    /// Validate public error values before exposing a COM success/failure discriminator.
    fn new(result: Result<T, RenderError>) -> Self {
        match result {
            Ok(value) => Self::Ready(value),
            Err(error) => Self::Rejected(RenderError::new(error.status, error.message)),
        }
    }
    /// The report is readable until consumption; failure statuses are successful getter outputs.
    fn status(&self) -> Result<i32, NcStatus> {
        match self {
            Self::Ready(_) => Ok(NC_OK.code()),
            Self::Rejected(error) => Ok(error.status.code()),
            Self::Consumed => Err(RENDER_E_STATE),
        }
    }
    /// Every returned text is an independent immutable snapshot of this operation alone.
    fn message(&self) -> Result<ComArc<INcStringAbi>, NcStatus> {
        match self {
            Self::Ready(_) => Ok(NcString::from_utf8_str("")),
            Self::Rejected(error) => Ok(NcString::from_utf8_str(&error.message)),
            Self::Consumed => Err(RENDER_E_STATE),
        }
    }
    /// Transfer a ready capability once; invalid takes leave a rejected outcome readable.
    fn take(&mut self) -> Result<T, NcStatus> {
        match std::mem::replace(self, Self::Consumed) {
            Self::Ready(value) => Ok(value),
            Self::Rejected(error) => {
                let status = error.status;
                *self = Self::Rejected(error);
                Err(status)
            }
            Self::Consumed => Err(RENDER_E_STATE),
        }
    }
}

#[com_object(persist = false, interfaces(IRenderOutcome))]
/// Immutable result for an operation with no success payload.
struct Completion {
    /// Success contains no device; failure contains only bounded owned error data.
    outcome: Outcome<()>,
}
impl IRenderOutcome for Completion {
    /// Exposes only this operation's discriminator.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Copies only this operation's immutable text.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
/// Build a detailed report when a provider already owns an accepted
/// operation. The provider can return its reserved fallback on failure.
pub fn try_operation_error(error: RenderError) -> Result<ComArc<IRenderOutcomeAbi>, NcStatus> {
    ComArc::try_new(Completion { outcome: Outcome::new(Err(error)) })
}

/// Publishes an owned completion report; providers may retain/reuse an immutable
/// success report to avoid allocating a new object for every successful frame.
pub fn operation_result(result: Result<(), RenderError>) -> ComArc<IRenderOutcomeAbi> {
    ComArc::new(Completion { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IShaderCreationResult), ownership = exclusive)]
/// Exclusive carrier for one shader or one failure; dropping it drops an untaken shader.
struct ShaderCreation {
    /// Real resource ownership, never a borrowed facade or a numeric lookup key.
    outcome: Outcome<ComBox<IGpuShaderAbi>>,
}
impl IRenderOutcome for ShaderCreation {
    /// Return this result's fixed status while it is unconsumed.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Return independently owned text from this result only.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IShaderCreationResult for ShaderCreation {
    /// Exclusive access permits ordinary owned mutation and one transfer without a RefCell.
    fn take_shader(&mut self) -> ComResult<ComBox<IGpuShaderAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Packages a shader result without discarding either its resource owner or failure detail.
pub fn shader_creation_result(result: Result<ComBox<IGpuShaderAbi>, RenderError>) -> ComBox<IShaderCreationResultAbi> {
    ComBox::new(ShaderCreation { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(ITextureImportResult), ownership = exclusive)]
/// Exclusive carrier for a prepared logical texture import or an owned failure.
struct TextureImport {
    /// An untaken import keeps its native resource alive.
    outcome: Outcome<ComBox<IGpuTextureAbi>>,
}
impl IRenderOutcome for TextureImport {
    /// Return only this operation's success/failure discriminator.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Export immutable text independently of later operations.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl ITextureImportResult for TextureImport {
    /// Transfer the exclusive imported resource once.
    fn take_texture(&mut self) -> ComResult<ComBox<IGpuTextureAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Packages a texture import without retaining a shared diagnostic slot.
pub fn texture_import_result(result: Result<ComBox<IGpuTextureAbi>, RenderError>) -> ComBox<ITextureImportResultAbi> {
    ComBox::new(TextureImport { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(ITextureCreationResult), ownership = exclusive)]
/// One exclusive report owns an ordinary shareable native image until transfer.
struct TextureCreation {
    /// Untaken success retains pixels; rejection retains only bounded text/status.
    outcome: Outcome<ComArc<ITextureAbi>>,
}
impl IRenderOutcome for TextureCreation {
    /// Reads this operation's unconsumed discriminator.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Exports immutable text owned by this operation.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl ITextureCreationResult for TextureCreation {
    /// Transfers the one image capability and consumes this report's success.
    fn take_texture(&mut self) -> ComResult<ComArc<ITextureAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Publishes a native image or its original owned failure without a shared diagnostic slot.
pub fn texture_creation_result(result: Result<ComArc<ITextureAbi>, RenderError>) -> ComBox<ITextureCreationResultAbi> {
    ComBox::new(TextureCreation { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IWindowCreationResult), ownership = exclusive)]
/// Successful construction has only one transferable owner.
struct WindowCreation {
    /// Untaken success closes the window. Failure retains its diagnostic.
    outcome: Outcome<ComBox<IPlatformWindowAbi>>,
}
impl IRenderOutcome for WindowCreation {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IWindowCreationResult for WindowCreation {
    /// Move the whole window once. Repeated failed takes preserve the rejection.
    fn take_window(&mut self) -> ComResult<ComBox<IPlatformWindowAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Retain an exclusive window or the original construction error.
pub fn window_creation_result(result: Result<ComBox<IPlatformWindowAbi>, RenderError>) -> ComBox<IWindowCreationResultAbi> {
    ComBox::new(WindowCreation { outcome: Outcome::new(result) })
}
/// Allocation failure drops the complete window in normal teardown order.
pub fn try_window_creation_result(result: Result<ComBox<IPlatformWindowAbi>, RenderError>) -> Result<ComBox<IWindowCreationResultAbi>, NcStatus> {
    ComBox::try_new(WindowCreation { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IApplicationHostResult), ownership = exclusive)]
/// Successful construction has only one transferable owner.
struct HostCreation {
    /// Untaken success closes the host. Failure retains its diagnostic.
    outcome: Outcome<ComBox<IApplicationHostAbi>>,
}
impl IRenderOutcome for HostCreation {
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IApplicationHostResult for HostCreation {
    /// Move the whole host once. Repeated failed takes preserve the rejection.
    fn take_host(&mut self) -> ComResult<ComBox<IApplicationHostAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Retain an exclusive host or the original construction error.
pub fn host_creation_result(result: Result<ComBox<IApplicationHostAbi>, RenderError>) -> ComBox<IApplicationHostResultAbi> {
    ComBox::new(HostCreation { outcome: Outcome::new(result) })
}
/// Allocation failure drops the complete host in normal teardown order.
pub fn try_host_creation_result(result: Result<ComBox<IApplicationHostAbi>, RenderError>) -> Result<ComBox<IApplicationHostResultAbi>, NcStatus> {
    ComBox::try_new(HostCreation { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IPlatformBindingResult), ownership = exclusive)]
/// A ready activation owns its configured root until the first successful transfer.
struct Binding {
    /// Rejection retains only bounded diagnostic data.
    outcome: Outcome<ComArc<PlatformAbi>>,
}
impl IRenderOutcome for Binding {
    /// Expose activation status without transferring ownership.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Return an independently owned diagnostic.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IPlatformBindingResult for Binding {
    /// Rejections remain readable and a second take fails with RENDER_E_STATE.
    fn take_platform(&mut self) -> ComResult<ComArc<PlatformAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Package a registered activation or its original rejection. Allocation
/// failure is an outer call failure and drops any provisional root.
pub fn platform_binding_result(result: Result<ComArc<PlatformAbi>, RenderError>) -> Result<ComBox<IPlatformBindingResultAbi>, NcStatus> {
    ComBox::try_new(Binding { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IRenderDeviceResult), ownership = exclusive)]
/// A ready attachment owns its complete device until the first successful transfer.
struct DeviceCreation {
    /// Rejection retains only bounded diagnostic data.
    outcome: Outcome<ComBox<IRenderDeviceAbi>>,
}
impl IRenderOutcome for DeviceCreation {
    /// Expose attachment status without transferring ownership.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Return an independently owned diagnostic.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IRenderDeviceResult for DeviceCreation {
    /// Rejections remain readable and a second take fails with RENDER_E_STATE.
    fn take_device(&mut self) -> ComResult<ComBox<IRenderDeviceAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Package a renderer attachment or its original rejection. Allocation
/// failure is an outer call failure and drops any provisional device.
pub fn render_device_result(result: Result<ComBox<IRenderDeviceAbi>, RenderError>) -> Result<ComBox<IRenderDeviceResultAbi>, NcStatus> {
    ComBox::try_new(DeviceCreation { outcome: Outcome::new(result) })
}

#[com_object(persist = false, interfaces(IDrawableResult), ownership = exclusive)]
/// A successful acquisition owns its complete drawable until the first successful transfer.
struct DrawableCreation {
    /// Rejection retains only bounded diagnostic data.
    outcome: Outcome<ComArc<IDrawableAbi>>,
}
impl IRenderOutcome for DrawableCreation {
    /// Expose attachment status without transferring ownership.
    fn status(&self) -> ComResult<i32, NcStatus> {
        self.outcome.status().into()
    }
    /// Return an independently owned diagnostic.
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        self.outcome.message().into()
    }
}
impl IDrawableResult for DrawableCreation {
    /// Rejections remain readable and a second take fails with RENDER_E_STATE.
    fn take_drawable(&mut self) -> ComResult<ComArc<IDrawableAbi>, NcStatus> {
        self.outcome.take().into()
    }
}
/// Package a reserved drawable or its original rejection. Allocation
/// failure is an outer call failure and drops any provisional drawable.
pub fn drawable_result(result: Result<ComArc<IDrawableAbi>, RenderError>) -> Result<ComBox<IDrawableResultAbi>, NcStatus> {
    ComBox::try_new(DrawableCreation { outcome: Outcome::new(result) })
}

impl crate::render::platform::PlatformWrapper {
    /// Constructs one host or returns the failure and text belonging to that construction.
    ///
    /// Full hosts and graphics-only attachments return distinct owners.
    /// ```
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::{platform::IApplicationHostResultAbi, backend::abi::IRenderDeviceResultAbi};
    /// # fn example(mut full: ComBox<IApplicationHostResultAbi>, mut graphics: ComBox<IRenderDeviceResultAbi>) {
    /// let host = full.take_host().into_result().unwrap();
    /// let device = graphics.take_device().into_result().unwrap();
    /// # }
    /// ```
    ///
    /// A host report cannot transfer its device separately.
    /// ```compile_fail,E0599
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostResultAbi;
    /// # fn example(mut report: ComBox<IApplicationHostResultAbi>) {
    /// let _ = report.take_device();
    /// # }
    /// ```
    ///
    /// Two rendering projections cannot overlap.
    /// ```compile_fail,E0499
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostAbi;
    /// # fn example(mut host: ComBox<IApplicationHostAbi>) {
    /// let mut device = host.device().into_result().unwrap();
    /// let _other = host.encoder();
    /// let _ = device.create_batch();
    /// # }
    /// ```
    ///
    /// Window creation waits until the mutable projection ends.
    /// ```compile_fail,E0499
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostAbi;
    /// # fn example(mut host: ComBox<IApplicationHostAbi>) {
    /// let mut device = host.device().into_result().unwrap();
    /// let _peer = host.take_initial_window();
    /// let _ = device.create_batch();
    /// # }
    /// ```
    ///
    /// Closing the owner invalidates a live borrow.
    /// ```compile_fail,E0505
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostAbi;
    /// # fn example(mut host: ComBox<IApplicationHostAbi>) {
    /// let mut device = host.device().into_result().unwrap();
    /// drop(host);
    /// let _ = device.create_batch();
    /// # }
    /// ```
    ///
    /// The projection cannot escape its owner.
    /// ```compile_fail,E0597
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostAbi;
    /// # fn example(mut host: ComBox<IApplicationHostAbi>) {
    /// let mut device = host.device().into_result().unwrap();
    /// let _escaped: &'static mut _ = &mut *device;
    /// let _ = device.create_batch();
    /// # }
    /// ```
    ///
    /// An encoder cannot widen its authority to submit frames.
    /// ```compile_fail,E0599
    /// # use neocogi_com_sdk::ComBox;
    /// # use neocogi_platform_contracts::render::platform::IApplicationHostAbi;
    /// # fn example(mut host: ComBox<IApplicationHostAbi>) {
    /// let mut encoder = host.encoder().into_result().unwrap();
    /// let _ = encoder.create_batch();
    /// # }
    /// ```
    pub fn create_host(&self, title: neocogi_com_sdk::NcCopyFromBufferOffset<'_, u8>, size: Size) -> Result<ComBox<IApplicationHostAbi>, RenderError> {
        let mut report = self
            .create_host_result(title, size)
            .into_result()
            .map_err(|status| RenderError::from(status).context("create host"))?;
        check_outcome(&report, "create host")?;
        report
            .take_host()
            .into_result()
            .map_err(|status| RenderError::from(status).context("take host"))
    }
}
impl crate::render::platform::IApplicationHostWrapper {
    /// Open another peer using the current device. Failure preserves existing windows.
    pub fn create_window(&mut self, title: neocogi_com_sdk::NcCopyFromBufferOffset<'_, u8>, size: Size) -> Result<ComBox<IPlatformWindowAbi>, RenderError> {
        let mut report = self
            .create_window_result(title, size)
            .into_result()
            .map_err(|status| RenderError::from(status).context("create window"))?;
        check_outcome(&report, "create window")?;
        report
            .take_window()
            .into_result()
            .map_err(|status| RenderError::from(status).context("take window"))
    }
}
impl IRenderDeviceWrapper {
    /// Uploads an ordinary immutable image, retaining any native failure in the returned error.
    pub fn create_image(&mut self, size: Size, pixels: InitialGpuData<'_>) -> Result<ComArc<ITextureAbi>, RenderError> {
        let mut report = self
            .create_image_result(size, pixels)
            .into_result()
            .map_err(|status| RenderError::from(status).context("create native texture"))?;
        check_outcome(&report, "create native texture")?;
        report
            .take_texture()
            .into_result()
            .map_err(|status| RenderError::from(status).context("take native texture"))
    }
}
impl IRenderDeviceWrapper {
    /// Submits one frame and returns that submission's complete owned failure, if any.
    pub fn render_window(&mut self, surface: neocogi_com_sdk::ComRef<'_, IRenderSurfaceAbi>, info: RenderInfo, stream: neocogi_com_sdk::ComRef<'_, IRenderStreamAbi>) -> Result<(), RenderError> {
        let report = self
            .render_window_result(surface, info, stream)
            .into_result()
            .map_err(|status| RenderError::from(status).context("render"))?;
        check_outcome(&report, "render")
    }
}
impl IRenderHostWrapper {
    /// Render to an image without presenting. Read the completed image only after success.
    pub fn render_image(
        &mut self,
        surface: neocogi_com_sdk::ComRef<'_, IRenderSurfaceAbi>,
        info: RenderInfo,
        stream: neocogi_com_sdk::ComRef<'_, IRenderStreamAbi>,
    ) -> Result<(), RenderError> {
        let report = self
            .render_image_result(surface, info, stream)
            .into_result()
            .map_err(|s| RenderError::from(s).context("render image"))?;
        check_outcome(&report, "render image")
    }

    /// Poll outstanding work without presenting. Use this when frames stop
    /// and pending operations, including uploads, may still hold storage.
    /// One call can leave work pending. Idle native allocations are released
    /// on final drop without this call. Both paths may select the GL context.
    pub fn maintain(&mut self) -> Result<(), RenderError> {
        let report = self
            .maintain_result()
            .into_result()
            .map_err(|status| RenderError::from(status).context("maintain renderer"))?;
        check_outcome(&report, "maintain renderer")
    }
    /// Imports an authenticated image on this device, or returns this import's failure.
    pub fn import_texture(&mut self, image: neocogi_com_sdk::ComRef<'_, ITextureAbi>) -> Result<ComBox<IGpuTextureAbi>, RenderError> {
        let mut report = self
            .import_texture_result(image)
            .into_result()
            .map_err(|status| RenderError::from(status).context("import texture"))?;
        check_outcome(&report, "import texture")?;
        report
            .take_texture()
            .into_result()
            .map_err(|status| RenderError::from(status).context("take imported texture"))
    }
    /// Prepares one imported image before recording, with owned native failure detail.
    pub fn prepare_texture(&mut self, texture: neocogi_com_sdk::ComRef<'_, IGpuTextureAbi>) -> Result<(), RenderError> {
        let report = self
            .prepare_texture_result(texture)
            .into_result()
            .map_err(|status| RenderError::from(status).context("prepare texture"))?;
        check_outcome(&report, "prepare texture")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, rc::Rc};

    #[com_object(persist = false, interfaces(IRenderDriverIdentity))]
    /// Local identity for this mock only. The production device issues its own.
    struct TestIdentity;
    impl IRenderDriverIdentity for TestIdentity {}

    #[com_object(persist = false, interfaces(IGpuShader), ownership = exclusive)]
    /// Minimal real COM shader owner records exactly one destruction after transfer or abandonment.
    struct Shader {
        /// Ordinary driver identity keeps interface metadata concrete.
        identity: ComArc<IRenderDriverIdentityAbi>,
        /// Observation only; no observer retains the resource itself.
        drops: Rc<Cell<usize>>,
    }
    impl IGpuShader for Shader {}
    impl IRenderDriverBound for Shader {
        /// Returns the immutable metadata identity, not a native owner.
        fn driver_identity(&self) -> ComResult<ComArc<IRenderDriverIdentityAbi>, NcStatus> {
            ComResult::Ok(self.identity.clone())
        }
    }
    impl Drop for Shader {
        /// Records actual final object destruction.
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }
    /// Construct the actual exclusive COM capability used by result-transfer regressions.
    fn shader(drops: Rc<Cell<usize>>) -> ComBox<IGpuShaderAbi> {
        ComBox::new(Shader {
            identity: ComArc::new(TestIdentity),
            drops,
        })
    }

    #[com_object(persist = false, interfaces(IRenderOutcome))]
    /// Valid foreign-style report storage isolates error-text failure from the operation status.
    struct UnreadableFailure {
        /// Oversized successful text export versus an explicit failing getter.
        oversized: bool,
    }
    impl IRenderOutcome for UnreadableFailure {
        /// The original failed operation always retains its distinct backend status.
        fn status(&self) -> ComResult<i32, NcStatus> {
            ComResult::Ok(RENDER_E_BACKEND.code())
        }
        /// Both forms are legal COM interactions with initialized storage.
        fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
            ComResult::from_fn(|| {
                if self.oversized {
                    Ok(NcString::from_utf8_str(&"x".repeat(MAX_RENDER_ERROR_BYTES + 1)))
                } else {
                    Err(NC_E_INVALID_ARG)
                }
            })
        }
    }
    /// A secondary getter/size failure must not replace the actual operation's code.
    #[test]
    fn unreadable_report_text_preserves_original_operation_status() {
        for oversized in [false, true] {
            let report: ComArc<IRenderOutcomeAbi> = ComArc::new(UnreadableFailure { oversized });
            let error = check_outcome(&report, "native upload").unwrap_err();
            drop(report);
            assert_eq!(error.status, RENDER_E_BACKEND);
            assert!(error.message.contains("native upload"));
            assert!(error.message.contains("error text unavailable"));
            assert!(error.message.len() <= MAX_RENDER_ERROR_BYTES);
        }
    }

    /// Real COM reports preserve normalized failures after releasing oversized input storage.
    #[test]
    fn normalized_storage_and_com_exports_remain_bounded_and_owned() {
        for (input, expected) in [
            (String::new(), String::new()),
            ("short".to_owned(), "short".to_owned()),
            ("x".repeat(MAX_RENDER_ERROR_BYTES + 5), "x".repeat(MAX_RENDER_ERROR_BYTES)),
            (format!("{}🦀", "x".repeat(MAX_RENDER_ERROR_BYTES - 1)), "x".repeat(MAX_RENDER_ERROR_BYTES - 1)),
        ] {
            let mut storage = String::with_capacity(MAX_RENDER_ERROR_BYTES * 32);
            storage.push_str(&input);
            let normalized = RenderError::new(RENDER_E_BACKEND, storage);
            assert_eq!(normalized.message, expected);
            assert!(normalized.message.capacity() <= MAX_RENDER_ERROR_BYTES);
            let mut storage = String::with_capacity(MAX_RENDER_ERROR_BYTES * 32);
            storage.push_str(&input);
            // Exercise normalization at the provider boundary, including an ordinary Rust
            // error literal whose caller did not invoke the constructor first.
            let Outcome::Rejected(failure) = Outcome::<()>::new(Err(RenderError {
                status: RENDER_E_BACKEND,
                message: storage,
            })) else {
                panic!("expected retained provider failure");
            };
            assert_eq!(failure.message, expected);
            assert!(failure.message.capacity() <= MAX_RENDER_ERROR_BYTES);
            let report = operation_result(Err(failure));
            let snapshot = report.message().into_result().unwrap();
            let retained = check_outcome(&report, "bounded report").unwrap_err();
            assert_eq!(retained.status, RENDER_E_BACKEND);
            assert!(retained.message.capacity() <= MAX_RENDER_ERROR_BYTES);
            if !expected.is_empty() {
                assert_eq!(retained.message, expected);
            }
            drop(report);
            assert_eq!(snapshot.to_string_bounded(MAX_RENDER_ERROR_BYTES).unwrap(), expected);
        }
        let invalid = RenderError::new(NC_OK, "x".repeat(MAX_RENDER_ERROR_BYTES * 32));
        assert_eq!(invalid.status, NC_E_INVALID_ARG);
        assert!(invalid.message.starts_with("invalid successful error status"));
        assert!(invalid.message.capacity() <= MAX_RENDER_ERROR_BYTES);
    }

    /// Reports survive unrelated success, later failures and final report destruction as Rust errors.
    #[test]
    fn failures_are_owned_bounded_and_never_erased_by_another_result() {
        let report = operation_result(Err(RenderError::new(RENDER_E_BACKEND, "first failure")));
        let error = check_outcome(&report, "render").unwrap_err();
        let success = operation_result(Ok(()));
        check_outcome(&success, "render").unwrap();
        let later = operation_result(Err(RenderError::new(NC_E_INVALID_ARG, "later failure")));
        assert_eq!(check_outcome(&later, "render").unwrap_err().message, "later failure");
        drop((report, success, later));
        assert_eq!(error.status, RENDER_E_BACKEND);
        assert_eq!(error.message, "first failure");
        let unicode = RenderError::new(RENDER_E_BACKEND, "☃".repeat(MAX_RENDER_ERROR_BYTES));
        assert!(unicode.message.len() <= MAX_RENDER_ERROR_BYTES);
        assert!(unicode.message.chars().all(|ch| ch == '☃'));
        let invalid = operation_result(Err(RenderError {
            status: NC_OK,
            message: "bad error code".into(),
        }));
        assert_eq!(check_outcome(&invalid, "render").unwrap_err().status, NC_E_INVALID_ARG);
    }

    /// Ready resources transfer once; abandonment and consumption preserve exclusive ownership.
    #[test]
    fn creation_results_transfer_or_release_exactly_one_resource() {
        let drops = Rc::new(Cell::new(0));
        let mut result = shader_creation_result(Ok(shader(drops.clone())));
        check_outcome(&result, "create shader").unwrap();
        let owner = result.take_shader().into_result().unwrap();
        assert_eq!(result.take_shader().into_result().err(), Some(RENDER_E_STATE));
        drop(result);
        assert_eq!(drops.get(), 0);
        drop(owner);
        assert_eq!(drops.get(), 1);
        drop(shader_creation_result(Ok(shader(drops.clone()))));
        assert_eq!(drops.get(), 2);
        let mut rejected = shader_creation_result(Err(RenderError::new(NC_E_INVALID_ARG, "invalid source")));
        assert_eq!(rejected.take_shader().into_result().err(), Some(NC_E_INVALID_ARG));
        assert_eq!(check_outcome(&rejected, "create shader").unwrap_err().message, "invalid source");
    }
}
