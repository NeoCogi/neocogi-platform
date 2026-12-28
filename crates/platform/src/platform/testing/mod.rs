//! Explicit acceptance diagnostics. No native API handle is returned or retained by a probe.
use super::*;
use neocogi_platform::gpu::native::NativeResources;

#[cfg(feature = "glow")]
pub use neocogi_platform::gpu::backends::glow::Backend as NativeBackend;
#[cfg(feature = "vulkan")]
pub use neocogi_platform::gpu::backends::vulkan::Backend as NativeBackend;
#[cfg(feature = "wgpu")]
pub use neocogi_platform::gpu::backends::wgpu::Backend as NativeBackend;
#[cfg(feature = "webgl")]
pub use neocogi_platform::gpu::backends::webgl::Backend as NativeBackend;

#[cfg(all(feature = "glow", not(target_arch = "wasm32")))]
pub(crate) mod calls;
/// Owned metadata for one measurement; never enters a renderer ABI.
pub struct Sample {
    /// Window/assets/UI/application drawing setup, including CPU shader compilation.
    pub setup_ns: u128,
    /// Real retained painting into authenticated immutable blocks.
    pub record_ns: u128,
    /// Includes a separately owned procedural application drawing contribution.
    pub mixed: bool,
    /// Actual admitted commands in painter order.
    pub commands: usize,
    /// Actual draws, excluding regional clears.
    pub draws: usize,
    /// Distinct logical vertex/index versions.
    pub buffers: usize,
    /// Distinct logical sampled image versions.
    pub textures: usize,
    /// Distinct logical pipelines; native links are counted separately.
    pub pipelines: usize,
}

use crate::gpu::endpoint::NativeDevice;
use neocogi_com_sdk::{ComBox, ComExclusiveObject};

/// One exclusive production window and an observer with no execution authority.
pub struct NativeWindow {
    /// Borrow the device through the window for each diagnostic.
    pub window: ComBox<IPlatformWindowAbi>,
    /// Never holds a strong device or core reference.
    pub probe: NativeProbe,
}

/// Test-only construction evidence for one locally created device.
/// The weak lifetime prevents a recycled allocation from matching an old probe.
#[derive(Clone)]
pub struct NativeProbe {
    /// Canonical address used only for equality.
    address: usize,
    /// Only the original local Device holds this strong marker.
    alive: Weak<()>,
    /// Physical lifetime may outlast both input and execution.
    core: Weak<<NativeBackend as NativeResources>::Core>,
}

/// Construct the direct built-in device. A foreign plugin cannot supply this result.
pub fn window(title: &str, size: Size) -> Result<NativeWindow, RenderError> {
    window_with_budget(title, size, RenderBudget::default())
}

/// Construct the observed window with explicit application limits on this device.
pub fn window_with_budget(title: &str, size: Size, budget: RenderBudget) -> Result<NativeWindow, RenderError> {
    let mut native = PlatformObject::new().window_with_budget(title, size, budget)?;
    // SAFETY: the direct platform constructs the selected NativeDevice in this library.
    let probe = unsafe { NativeProbe::observe(&mut native.device) };
    Ok(NativeWindow { window: ComBox::try_new(native)?, probe })
}
impl NativeProbe {
    /// Create test evidence from the direct built-in path only.
    ///
    /// # Safety
    /// The sole owner must have been created by NativeDevice in this binary.
    pub(super) unsafe fn observe(device: &mut ComBox<IRenderDeviceAbi>) -> Self {
        let object = std::ptr::NonNull::new(device.as_com_mut().as_raw().object).unwrap();
        // SAFETY: required by the caller. No reference escapes this exclusive borrow.
        let (alive, core) = unsafe { NativeDevice::borrow_abi_mut(object) }.unwrap().observe();
        Self {
            address: object.as_ptr() as usize,
            alive,
            core,
        }
    }

    /// Construction provenance is checked before using the SDK's typed hook.
    /// Replacing the owner or dropping the original invalidates this observation.
    pub(super) fn local<'a>(&self, device: neocogi_com_sdk::ComMut<'a, IRenderDeviceAbi>) -> Result<&'a mut NativeDevice, NcStatus> {
        let object = std::ptr::NonNull::new(device.as_raw().object).ok_or(RENDER_E_OWNER)?;
        if self.address != object.as_ptr() as usize || !self.is_alive() {
            return Err(RENDER_E_OWNER);
        }
        // SAFETY: observe established exact type and allocation. The original remains
        // live, the checked address matches, and the result exclusively borrows the projection.
        unsafe { NativeDevice::borrow_abi_mut(object) }
    }
    /// True only while the original execution owner survives.
    pub fn is_alive(&self) -> bool {
        self.alive.strong_count() > 0
    }
    /// A native allocation or observer may still retain physical lifetime.
    pub fn native_alive(&self) -> bool {
        self.core.strong_count() > 0
    }
    /// Count storage still retained by live versions.
    pub fn live_bytes(&self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>) -> Result<u64, NcStatus> {
        self.local(device)?.live_bytes()
    }
    /// Observe a particular image registration.
    pub fn contains_image(&self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, key: usize) -> bool {
        self.local(device).is_ok_and(|d| d.contains_image(key))
    }
    /// Observe a particular surface registration.
    pub fn contains_surface(&self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>, key: usize) -> bool {
        self.local(device).is_ok_and(|d| d.contains_surface(key))
    }
    /// Copy test-only readback from this device.
    #[cfg(feature = "glow")]
    pub fn pixels(&self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>) -> Result<Vec<u8>, NcStatus> {
        Ok(self.local(device)?.pixels())
    }
    /// Wait for issued commands before checking exact retirement.
    #[cfg(feature = "glow")]
    pub fn finish(&self, device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>) -> Result<(), RenderError> {
        use glow::HasContext;
        let core = self.local(device)?.physical();
        core.current().map_err(|e| RenderError::new(RENDER_E_BACKEND, e))?;
        // SAFETY: the exclusive owner selected the live context for this call.
        unsafe {
            core.dispatch().finish();
        }
        Ok(())
    }
    /// Resolve public block references for this measurement only. A probe
    /// cannot hand out a strong native snapshot that survives its window.
    #[cfg(feature = "glow")]
    pub fn measure(
        &self,
        device: neocogi_com_sdk::ComMut<'_, IRenderDeviceAbi>,
        blocks: &[ComRef<'_, IRenderViewBlockAbi>],
        sample: Sample,
    ) -> Result<(), NcStatus> {
        let device = self.local(device)?;
        let snapshots = blocks.iter().map(|block| device.snapshot(*block)).collect::<Result<Vec<_>, _>>()?;
        device.measure(&snapshots, sample)
    }
}
#[cfg(target_arch = "wasm32")]
pub use crate::platform::input::tests::run_platform_input_tests;

#[cfg(target_arch = "wasm32")]
mod clipboard_tests;
#[cfg(target_arch = "wasm32")]
pub use clipboard_tests::run_platform_clipboard_tests;
