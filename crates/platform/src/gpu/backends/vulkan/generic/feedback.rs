//! VK_EXT_transform_feedback on stream zero. A capture uses a fresh
//! host-visible allocation per slot, disjoint offsets on subsequent draws
//! and one host barrier after the render pass. No indirect draw, geometry
//! streams or persistent counter buffer are required.
use super::{Allocation, Core};
use ash::{ext::transform_feedback as xfb, vk};
use crate::gpu::feedback::{Batch, Output};
use std::{ffi::c_char, ptr, rc::Rc};

/// Extension and stream query availability are independent.
#[derive(Clone, Copy)]
pub(in crate::gpu::backends::vulkan) enum Support {
    /// No device feature chain or extension name is added.
    Disabled,
    /// The complete portable capture layout is usable.
    Enabled {
        /// Optional native check against the validated primitive count.
        queries: bool,
        /// The device can limit individual output ranges independently of ordinary buffers.
        max_bytes: u64,
    },
}
impl Support {
    /// Select only physical devices with all required portable limits.
    /// A missing optional extension never prevents ordinary rasterization.
    pub(in crate::gpu::backends::vulkan) fn probe(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Self {
        // SAFETY: physical belongs to this Vulkan 1.1 instance. Both
        // pNext chains are scoped to the corresponding query.
        unsafe {
            if instance.get_physical_device_properties(physical).api_version < vk::API_VERSION_1_1
                || !instance
                    .enumerate_device_extension_properties(physical)
                    .is_ok_and(|items| items.iter().any(|e| e.extension_name_as_c_str().ok() == Some(xfb::NAME)))
            {
                return Self::Disabled;
            }
            let mut features = vk::PhysicalDeviceTransformFeedbackFeaturesEXT::default();
            instance.get_physical_device_features2(physical, &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features));
            if features.transform_feedback != vk::TRUE {
                return Self::Disabled;
            }
            let mut limits = vk::PhysicalDeviceTransformFeedbackPropertiesEXT::default();
            instance.get_physical_device_properties2(physical, &mut vk::PhysicalDeviceProperties2::default().push_next(&mut limits));
            if limits.max_transform_feedback_streams < 1
                || limits.max_transform_feedback_buffers < 4
                || limits.max_transform_feedback_stream_data_size < 256
                || limits.max_transform_feedback_buffer_data_size < 256
                || limits.max_transform_feedback_buffer_data_stride < 256
            {
                return Self::Disabled;
            }
            Self::Enabled {
                queries: limits.transform_feedback_queries == vk::TRUE,
                max_bytes: limits.max_transform_feedback_buffer_size,
            }
        }
    }
    /// The feature structure is chained only when the extension was selected.
    pub(in crate::gpu::backends::vulkan) fn enabled(self) -> bool {
        matches!(self, Self::Enabled { .. })
    }
    /// Keep every previously selected extension, including presentation.
    pub(in crate::gpu::backends::vulkan) fn extensions(self, base: &[*const c_char]) -> Vec<*const c_char> {
        let mut result = base.to_vec();
        if self.enabled() {
            result.push(xfb::NAME.as_ptr());
        }
        result
    }
    /// Never expose ash's missing-command stubs as real device support.
    pub(super) fn load(self, instance: &ash::Instance, device: &ash::Device) -> Option<Dispatch> {
        let Self::Enabled { queries, max_bytes } = self else {
            return None;
        };
        let mut available = true;
        let functions = xfb::DeviceFn::load(|name| {
            // SAFETY: the extension is enabled for this logical device.
            match unsafe { instance.get_device_proc_addr(device.handle(), name.as_ptr()) } {
                Some(f) => f as *const _,
                None => {
                    available = false;
                    ptr::null()
                }
            }
        });
        available.then_some(Dispatch { functions, queries, max_bytes })
    }
}

/// Immutable extension dispatch owned by the selected logical device.
pub(super) struct Dispatch {
    /// All entries resolved for the same live device.
    functions: xfb::DeviceFn,
    /// Maximum size of a single bound transform feedback range.
    pub(super) max_bytes: u64,
    /// Native counter comparison can be omitted on devices lacking this property.
    queries: bool,
}

/// All capture allocations and counters of one native pass.
pub(in crate::gpu::backends::vulkan) struct Buffers {
    /// Native commands and receipts may independently retain the device.
    core: Rc<Core>,
    /// Dedicated mapped output for each slot of each block occurrence.
    slots: Vec<Allocation>,
    /// A transform feedback stream query reports written and needed counts.
    counters: Option<vk::QueryPool>,
    /// Immutable segment layout and destination capacities.
    batch: Batch,
}
impl Buffers {
    /// Allocate the entire native layout before command recording.
    pub(in crate::gpu::backends::vulkan) fn new(core: Rc<Core>, batch: Batch) -> Result<Self, String> {
        let mut slots = Vec::new();
        let mut counters = None;
        if !batch.writes.is_empty() {
            let dispatch = core.feedback.as_ref().ok_or("transform feedback extension unavailable")?;
            slots.try_reserve_exact(batch.slots.len()).map_err(|e| e.to_string())?;
            for slot in &batch.slots {
                slots.push(Allocation::reserve(
                    &core,
                    slot.capacity as usize,
                    vk::BufferUsageFlags::TRANSFORM_FEEDBACK_BUFFER_EXT | vk::BufferUsageFlags::TRANSFER_DST,
                )?);
            }
            if dispatch.queries {
                let info = vk::QueryPoolCreateInfo::default()
                    .query_type(vk::QueryType::TRANSFORM_FEEDBACK_STREAM_EXT)
                    .query_count(u32::try_from(batch.writes.len()).map_err(|_| "too many Vulkan transform feedback queries")?);
                // SAFETY: the enabled device advertises transformFeedbackQueries.
                counters = Some(unsafe { core.device.create_query_pool(&info, None) }.map_err(|e| core.failure("create transform feedback queries", e))?);
            }
        }
        Ok(Self { core, slots, counters, batch })
    }
    /// SAFETY: the graphics command buffer is recording outside a pass.
    pub(in crate::gpu::backends::vulkan) unsafe fn reset(&self, command: vk::CommandBuffer) {
        if !self.slots.is_empty() {
            // SAFETY: Each dedicated buffer has TRANSFER_DST usage and a
            // four-byte-aligned size. Preserve initialized fallback contents
            // even where stream counters are unavailable. Delay the first
            // write until command execution, after complete preflight.
            unsafe {
                for buffer in &self.slots {
                    self.core.device.cmd_fill_buffer(command, buffer.raw, 0, buffer.size, 0);
                }
                self.core.device.cmd_pipeline_barrier(
                    command,
                    vk::PipelineStageFlags::TRANSFER,
                    vk::PipelineStageFlags::TRANSFORM_FEEDBACK_EXT,
                    vk::DependencyFlags::empty(),
                    &[vk::MemoryBarrier::default()
                        .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                        .dst_access_mask(vk::AccessFlags::TRANSFORM_FEEDBACK_WRITE_EXT)],
                    &[],
                    &[],
                );
            }
        }
        if let Some(pool) = self.counters {
            // SAFETY: the caller guarantees recording state, the pool is new.
            unsafe {
                self.core.device.cmd_reset_query_pool(command, pool, 0, self.batch.writes.len() as u32);
            }
        }
    }
    /// SAFETY: caller has installed the matching capture-only graphics
    /// pipeline in the active render pass. The closure issues one direct draw.
    pub(in crate::gpu::backends::vulkan) unsafe fn draw(&self, command: vk::CommandBuffer, index: usize, issue: impl FnOnce()) -> Result<(), String> {
        let functions = &self.core.feedback.as_ref().ok_or("missing transform feedback dispatch")?.functions;
        let write = &self.batch.writes[index];
        let mut buffers = [vk::Buffer::null(); 4];
        let mut offsets = [0; 4];
        let mut sizes = [0; 4];
        for (i, slot) in write.slots.clone().enumerate() {
            let stride = u64::from(self.batch.slots[slot].stride);
            buffers[i] = self.slots[slot].raw;
            offsets[i] = stride * u64::from(write.segment.first);
            sizes[i] = stride * u64::from(write.segment.records);
        }
        // SAFETY: preflight proved every buffer interval, stream zero and
        // the one-to-one pairing of begin/end around a nonindexed draw.
        unsafe {
            (functions.cmd_bind_transform_feedback_buffers_ext)(command, 0, write.slots.len() as u32, buffers.as_ptr(), offsets.as_ptr(), sizes.as_ptr());
            if let Some(pool) = self.counters {
                (functions.cmd_begin_query_indexed_ext)(command, pool, index as u32, vk::QueryControlFlags::empty(), 0);
            }
            (functions.cmd_begin_transform_feedback_ext)(command, 0, 0, ptr::null(), ptr::null());
            issue();
            (functions.cmd_end_transform_feedback_ext)(command, 0, 0, ptr::null(), ptr::null());
            if let Some(pool) = self.counters {
                (functions.cmd_end_query_indexed_ext)(command, pool, index as u32, 0);
            }
        }
        Ok(())
    }
    /// SAFETY: caller has ended the pass on this same command buffer.
    pub(in crate::gpu::backends::vulkan) unsafe fn finish(&self, command: vk::CommandBuffer) {
        if self.slots.is_empty() {
            return;
        }
        let barrier = vk::MemoryBarrier::default()
            .src_access_mask(vk::AccessFlags::TRANSFORM_FEEDBACK_WRITE_EXT | vk::AccessFlags::TRANSFER_WRITE)
            .dst_access_mask(vk::AccessFlags::HOST_READ);
        // SAFETY: all writes are on this queue and the device enables Xfb.
        unsafe {
            self.core.device.cmd_pipeline_barrier(
                command,
                vk::PipelineStageFlags::TRANSFORM_FEEDBACK_EXT | vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[barrier],
                &[],
                &[],
            );
        }
    }
    /// Read only after the submission fence has signalled. Validate both
    /// counter words so truncation never appears as a successful short write.
    pub(in crate::gpu::backends::vulkan) fn read(&self, outputs: &mut [Output]) -> Result<bool, String> {
        if let Some(pool) = self.counters {
            for (i, write) in self.batch.writes.iter().enumerate() {
                let mut counts = [[0u64; 2]];
                // SAFETY: exactly one two-word query in a completed pass.
                match unsafe {
                    self.core
                        .device
                        .get_query_pool_results(pool, i as u32, &mut counts, vk::QueryResultFlags::TYPE_64)
                } {
                    Ok(()) => {}
                    Err(vk::Result::NOT_READY) => return Ok(false),
                    Err(e) => return Err(self.core.failure("read transform feedback counter", e)),
                }
                if counts[0] != [u64::from(write.segment.primitives); 2] {
                    return Err(format!(
                        "transform feedback count mismatch {:?}, expected {}",
                        counts[0], write.segment.primitives
                    ));
                }
            }
        }
        for (output, buffer) in outputs.iter_mut().zip(&self.slots) {
            let dst = &mut Rc::get_mut(&mut output.data).ok_or("feedback result already shared")?.bytes;
            buffer.invalidate("invalidate transform feedback")?;
            let memory = &buffer.memory;
            // SAFETY: a dedicated whole mapping, visible after the host
            // barrier and fence. The validated prefix fits this allocation.
            unsafe {
                let len = dst.len();
                dst.copy_from_slice(std::slice::from_raw_parts(memory.pointer.as_ptr(), len));
            }
        }
        Ok(true)
    }
}
impl Drop for Buffers {
    fn drop(&mut self) {
        if let Some(pool) = self.counters.take() {
            // SAFETY: recorded owners retain the entire pool through retirement.
            unsafe {
                self.core.device.destroy_query_pool(pool, None);
            }
        }
    }
}
