//! CPU fixtures use the same exclusive object, generated methods and resource
//! tables as native devices. Only the execution driver is replaced.
use super::*;
use crate::gpu::resource::{BufferVersion, SamplerVersion, PipelineVersion, ShaderVersion};
use crate::gpu::record::Block;
use neocogi_com_sdk::{ComExclusiveObject, ComMut};
use std::marker::PhantomData;

/// CPU fixtures cannot acquire, clear, present or allocate native targets.
struct Cpu<B: NativeResources> {
    /// Used only to verify storage and physical identity in backend tests.
    core: Rc<B::Core>,
}
impl<B: NativeResources> Driver<B> for Cpu<B> {
    fn core_ref(&self) -> &Rc<B::Core> {
        &self.core
    }
    fn select(&self) -> Result<(), String> {
        Ok(())
    }
    fn retire(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn upload_image(&mut self, _: Size, _: Option<&[u8]>) -> Result<Rc<B::Image>, String> {
        Err("CPU fixture".into())
    }
    fn prepare_image(&mut self, _: Rc<TextureVersion<B>>) -> Result<(), String> {
        Err("CPU fixture".into())
    }
    fn execute(&mut self, _: RenderInfo, _: ValidatedBlocks<'_, B>, #[cfg(feature = "glow")] _: &mut Vec<u8>) -> Result<Option<Rc<B::Image>>, RenderError> {
        Err(RENDER_E_BACKEND.into())
    }
    #[cfg(target_arch = "wasm32")]
    fn synchronize(&self, _: &web_sys::HtmlCanvasElement) -> Result<(), String> {
        Ok(())
    }
}
#[com_object(persist = false, interfaces(IRenderExtent))]
/// Fixed metadata without a physical window.
struct TestExtent {
    /// Device token for projection checks.
    identity: DriverIdentity,
}
impl IRenderDriverBound for TestExtent {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderExtent for TestExtent {
    fn size(&self) -> ComResult<Size, NcStatus> {
        ComResult::Ok(Size { width: 64, height: 64 })
    }
}

/// Non-cloneable typed test owner. Check the original allocation and its
/// lifetime at the concrete borrow, independently of the ABI wrapper layout.
pub struct TestDevice<B: NativeResources> {
    /// Address of the original Device<B,Cpu<B>> allocation.
    address: usize,
    /// Detect original destruction even if the allocator reused its address.
    alive: Weak<()>,
    /// Application-facing exclusive interface.
    owner: ComBox<IRenderDeviceAbi>,
    /// Compile-time family of immutable snapshots.
    family: PhantomData<B>,
}
impl<B: NativeResources> std::ops::Deref for TestDevice<B> {
    type Target = IRenderDeviceWrapper;
    fn deref(&self) -> &Self::Target {
        &self.owner
    }
}
impl<B: NativeResources> std::ops::DerefMut for TestDevice<B> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.owner
    }
}
impl<B: NativeResources> TestDevice<B> {
    /// Create a CPU-only fixture for a backend's own internal tests.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn new(core: Rc<B::Core>) -> Result<Self, NcStatus> {
        let compiler = ComArc::try_new(crate::render::compiler::CompilerObject::new(B::shader_target(&core))?)?;
        Ok(Self::with_compiler(core, compiler))
    }

    /// Fault injection is confined to test builds and this non-executing driver.
    pub(crate) fn with_compiler(core: Rc<B::Core>, compiler: ComArc<ShaderCompilerAbi>) -> Self {
        let identity = new_driver_identity();
        let extent = ComArc::new(TestExtent { identity: identity.clone() });
        let device = Device::<B, Cpu<B>> {
            alive: Rc::new(()),
            driver: Cpu { core },
            compiler,
            extent,
            identity,
            resources: ResourceManager::new(),
            render: RenderState::new(),
            success: operation_result(Ok(())),
            #[cfg(feature = "glow")]
            last_pixels: Vec::new(),
            #[cfg(target_arch = "wasm32")]
            canvas: None,
        };
        let alive = Rc::downgrade(&device.alive);
        let owner: ComBox<IRenderDeviceAbi> = ComBox::new(device);
        Self {
            address: owner.as_raw().object as usize,
            alive,
            owner,
            family: PhantomData,
        }
    }

    /// Lend the real generated encoder, including to independently generated callers.
    pub fn encoder(&mut self) -> ComMut<'_, IRenderEncoderAbi> {
        self.owner.query_mut().unwrap()
    }
    /// Test-only access to the exact object we allocated. There is no cast
    /// of an incoming interface and the saved address is never dereferenced.
    fn local(&mut self) -> Result<&mut Device<B, Cpu<B>>, NcStatus> {
        let object = std::ptr::NonNull::new(self.owner.as_com_mut().as_raw().object).unwrap();
        if self.alive.strong_count() == 0 || self.address != object.as_ptr() as usize {
            return Err(RENDER_E_OWNER);
        }
        // SAFETY: with_compiler established the exact type, the original allocation
        // is still live and the exclusive owner still has that same address.
        // The exclusive borrow of self outlives this SDK reborrow and precludes ABI calls.
        unsafe { Device::<B, Cpu<B>>::borrow_abi_mut(object) }
    }

    /// Force the next generated buffer creation through the allocation
    /// failure path after all data and quota checks have succeeded.
    #[cfg(test)]
    pub(crate) fn fail_next_buffer_registration(&mut self) {
        self.local().unwrap().resources.buffers.fail_next_reservation = true;
    }
    /// Fail the second reservation of a vertex allocation before either entry is installed.
    #[cfg(test)]
    pub(crate) fn fail_next_vertex_registration(&mut self) {
        self.local().unwrap().resources.fail_next_vertex_registration();
    }
    /// Force rollback after validating all initial index values and range metadata.
    #[cfg(test)]
    pub(crate) fn fail_next_geometry_registration(&mut self) {
        self.local().unwrap().resources.geometries.fail_next_reservation = true;
    }
    /// Transfer a real buffer registration into a recycled slot for a recorder test.
    /// The replacement owner may only be dropped after this point.
    #[cfg(test)]
    pub(crate) fn reuse_buffer_address(&mut self, expired: usize, replacement: ComRef<'_, IGpuBufferAbi>) {
        let device = self.local().unwrap();
        device.collect();
        device.resources.buffers.reuse_address(expired, replacement);
    }
    /// Read attempted work after cancellation, before aborting a CPU test frame.
    #[cfg(test)]
    pub(crate) fn render_state(&mut self) -> &RenderState<B> {
        &self.local().unwrap().render
    }
    /// Observe registrations only after releasing all unreachable owners.
    #[cfg(test)]
    pub(crate) fn tables(&mut self) -> &ResourceManager<B> {
        let device = self.local().unwrap();
        device.collect();
        &device.resources
    }
    /// Weak observation of the exclusive owner, independent of retained native storage.
    #[cfg(test)]
    pub(crate) fn lifetime(&mut self) -> std::rc::Weak<()> {
        self.alive.clone()
    }
    /// Observe device-free quota accounting after reclaiming dropped handles.
    pub fn live_bytes(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<u64, NcStatus> {
        Ok(self.domain(resources)?.account.live_bytes())
    }
    /// Query the CPU recording's retained bytes and independent view count.
    pub fn recording_usage(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<(u64, u32), NcStatus> {
        let group = self.domain(resources)?;
        Ok((group.account.pending_bytes(), group.account.live_views()))
    }
    /// Reclaim unused entries before inspecting quota counters.
    pub(crate) fn domain(&mut self, resources: ComRef<'_, IRenderResourcesAbi>) -> Result<Rc<ResourceGroup<B>>, NcStatus> {
        let device = self.local()?;
        device.collect();
        device.resources.resource_group(resources)
    }
    /// Construct an ordinary framebuffer group through the same host interface.
    pub fn group(&mut self, limits: RenderGroupLimits, permissions: RenderGroupPermissions) -> Result<ComBox<IRenderResourceGroupAbi>, NcStatus> {
        let surface = self.create_surface(RenderSurfaceDesc::Framebuffer).into_result()?;
        self.create_group(limits, surface.as_com_ref(), permissions).into_result()
    }
    /// Inspect the exact block the driver would prepare.
    pub fn block_snapshot(&mut self, block: ComRef<'_, IRenderViewBlockAbi>) -> Result<Rc<Block<B>>, NcStatus> {
        self.local()?.resources.block_snapshot(block)
    }
    /// For internal backend validation, use the physical owner of this test driver.
    #[cfg(test)]
    pub(crate) fn core(&mut self) -> Rc<B::Core> {
        self.local().unwrap().driver.core.clone()
    }
    /// Exercise the production image import path with a preallocated native image.
    #[cfg(test)]
    pub(crate) fn import_native(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, image: Rc<B::Image>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        let device = self.local()?;
        if !Rc::ptr_eq(&device.driver.core, B::image_core(&image)) {
            return Err(RENDER_E_OWNER);
        }
        let image = device.resources.register_texture(device.identity.clone(), image)?;
        self.import_texture(resources, image.as_com_ref()).map_err(|e| e.status)
    }
    /// Capture the same immutable version used in command validation.
    pub fn buffer_snapshot(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, handle: ComRef<'_, IGpuBufferAbi>) -> Result<Rc<BufferVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.buffer(handle)?;
        same_domain(&group, &value.domain)?;
        value.linear().cloned()
    }
    /// Capture the same immutable version used in command validation.
    pub fn texture_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuBufferAbi>,
    ) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.buffer(handle)?;
        same_domain(&group, &value.domain)?;
        value.texture().cloned()
    }
    /// Capture the same immutable version used in command validation.
    pub fn sampler_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuSamplerAbi>,
    ) -> Result<Rc<SamplerVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.samplers.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn shader_snapshot(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, handle: ComRef<'_, IGpuShaderAbi>) -> Result<Rc<ShaderVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.shaders.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
    /// Capture the same immutable version used in command validation.
    pub fn pipeline_snapshot(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        handle: ComRef<'_, IGpuPipelineAbi>,
    ) -> Result<Rc<PipelineVersion<B>>, NcStatus> {
        let group = self.domain(resources)?;
        let value = self.local()?.resources.pipelines.get(handle)?;
        same_domain(&group, &value.domain)?;
        Ok(value.current.clone())
    }
}
