//! Device dispatch for the core Vulkan commands this renderer calls.
//! The instance still targets Vulkan 1.1. Swapchain commands have their
//! own extension table and never pass through this core loader.

use super::{Entry, ResourceGuard, Result, vk};
use std::{ffi::CStr, ptr};

/// Keep each name and calling convention together. A PFN type identifier
/// includes the complete case-sensitive symbol after the literal PFN_.
macro_rules! device_commands {
    ($($field:ident : $pfn:ident,)+) => {
        /// Build the typed table only after every required lookup succeeds.
        ///
        /// # Safety
        /// The resolver must supply the Vulkan ABI for each requested name
        /// on the same device as the supplied destructor.
        unsafe fn commands(
            destroy: vk::PFN_vkDestroyDevice,
            mut resolve: impl FnMut(&CStr) -> vk::PFN_vkVoidFunction,
        ) -> Result<ash::DeviceFnV1_0> {
            $(let $field = {
                const NAME: &CStr = const {
                    let (_, name) = concat!(stringify!($pfn), "\0").as_bytes().split_at(4);
                    match CStr::from_bytes_with_nul(name) {
                        Ok(name) => name,
                        Err(_) => panic!("invalid PFN name"),
                    }
                };
                resolve(NAME).ok_or_else(|| missing(NAME))?
            };)+
            Ok(ash::DeviceFnV1_0 {
                destroy_device: destroy,
                // SAFETY: Each non-null address is resolved using its own
                // PFN type name. The target field checks the ABI signature.
                $($field: unsafe { std::mem::transmute::<unsafe extern "system" fn(), vk::$pfn>($field) },)+
                ..ash::DeviceFnV1_0::load(|_| ptr::null())
            })
        }

        /// Derived from the same declarations as the production table.
        #[cfg(test)]
        const LOADED: &[(&str, &str)] = &[
            ("destroy_device", "vkDestroyDevice"),
            $((stringify!($field), stringify!($pfn).split_at(4).1),)+
        ];

        /// Preserve the declared calling convention even in fault injection.
        /// The unavailable-command stubs are acquired and stored, never invoked.
        #[cfg(test)]
        fn test_resolver(table: &ash::DeviceFnV1_0, name: &CStr) -> vk::PFN_vkVoidFunction {
            $(if name.to_bytes() == &stringify!($pfn).as_bytes()[4..] {
                // SAFETY: Erase this typed stub exactly as the Vulkan resolver
                // would. Only commands() reinstates its original PFN signature.
                return Some(unsafe { std::mem::transmute::<vk::$pfn, unsafe extern "system" fn()>(table.$field) });
            })+
            None
        }
    }
}

/// Report the first unavailable entry before any queue or resource can use it.
#[cold]
fn missing(name: &CStr) -> String {
    format!("missing Vulkan device command {}", name.to_string_lossy())
}

device_commands! {
    get_device_queue: PFN_vkGetDeviceQueue,
    queue_submit: PFN_vkQueueSubmit,
    device_wait_idle: PFN_vkDeviceWaitIdle,
    allocate_memory: PFN_vkAllocateMemory,
    free_memory: PFN_vkFreeMemory,
    map_memory: PFN_vkMapMemory,
    unmap_memory: PFN_vkUnmapMemory,
    flush_mapped_memory_ranges: PFN_vkFlushMappedMemoryRanges,
    invalidate_mapped_memory_ranges: PFN_vkInvalidateMappedMemoryRanges,
    bind_buffer_memory: PFN_vkBindBufferMemory,
    bind_image_memory: PFN_vkBindImageMemory,
    get_buffer_memory_requirements: PFN_vkGetBufferMemoryRequirements,
    get_image_memory_requirements: PFN_vkGetImageMemoryRequirements,
    create_query_pool: PFN_vkCreateQueryPool,
    destroy_query_pool: PFN_vkDestroyQueryPool,
    get_query_pool_results: PFN_vkGetQueryPoolResults,
    cmd_reset_query_pool: PFN_vkCmdResetQueryPool,
    cmd_begin_query: PFN_vkCmdBeginQuery,
    cmd_end_query: PFN_vkCmdEndQuery,
    create_fence: PFN_vkCreateFence,
    destroy_fence: PFN_vkDestroyFence,
    reset_fences: PFN_vkResetFences,
    get_fence_status: PFN_vkGetFenceStatus,
    wait_for_fences: PFN_vkWaitForFences,
    create_semaphore: PFN_vkCreateSemaphore,
    destroy_semaphore: PFN_vkDestroySemaphore,
    create_buffer: PFN_vkCreateBuffer,
    destroy_buffer: PFN_vkDestroyBuffer,
    create_image: PFN_vkCreateImage,
    destroy_image: PFN_vkDestroyImage,
    create_image_view: PFN_vkCreateImageView,
    destroy_image_view: PFN_vkDestroyImageView,
    create_shader_module: PFN_vkCreateShaderModule,
    destroy_shader_module: PFN_vkDestroyShaderModule,
    create_graphics_pipelines: PFN_vkCreateGraphicsPipelines,
    destroy_pipeline: PFN_vkDestroyPipeline,
    create_pipeline_layout: PFN_vkCreatePipelineLayout,
    destroy_pipeline_layout: PFN_vkDestroyPipelineLayout,
    create_sampler: PFN_vkCreateSampler,
    destroy_sampler: PFN_vkDestroySampler,
    create_descriptor_set_layout: PFN_vkCreateDescriptorSetLayout,
    destroy_descriptor_set_layout: PFN_vkDestroyDescriptorSetLayout,
    create_descriptor_pool: PFN_vkCreateDescriptorPool,
    destroy_descriptor_pool: PFN_vkDestroyDescriptorPool,
    reset_descriptor_pool: PFN_vkResetDescriptorPool,
    allocate_descriptor_sets: PFN_vkAllocateDescriptorSets,
    update_descriptor_sets: PFN_vkUpdateDescriptorSets,
    create_framebuffer: PFN_vkCreateFramebuffer,
    destroy_framebuffer: PFN_vkDestroyFramebuffer,
    create_render_pass: PFN_vkCreateRenderPass,
    destroy_render_pass: PFN_vkDestroyRenderPass,
    create_command_pool: PFN_vkCreateCommandPool,
    destroy_command_pool: PFN_vkDestroyCommandPool,
    reset_command_pool: PFN_vkResetCommandPool,
    allocate_command_buffers: PFN_vkAllocateCommandBuffers,
    free_command_buffers: PFN_vkFreeCommandBuffers,
    begin_command_buffer: PFN_vkBeginCommandBuffer,
    end_command_buffer: PFN_vkEndCommandBuffer,
    reset_command_buffer: PFN_vkResetCommandBuffer,
    cmd_bind_pipeline: PFN_vkCmdBindPipeline,
    cmd_set_viewport: PFN_vkCmdSetViewport,
    cmd_set_scissor: PFN_vkCmdSetScissor,
    cmd_set_stencil_write_mask: PFN_vkCmdSetStencilWriteMask,
    cmd_set_stencil_reference: PFN_vkCmdSetStencilReference,
    cmd_bind_descriptor_sets: PFN_vkCmdBindDescriptorSets,
    cmd_bind_index_buffer: PFN_vkCmdBindIndexBuffer,
    cmd_bind_vertex_buffers: PFN_vkCmdBindVertexBuffers,
    cmd_draw: PFN_vkCmdDraw,
    cmd_draw_indexed: PFN_vkCmdDrawIndexed,
    cmd_copy_buffer: PFN_vkCmdCopyBuffer,
    cmd_copy_buffer_to_image: PFN_vkCmdCopyBufferToImage,
    cmd_fill_buffer: PFN_vkCmdFillBuffer,
    cmd_copy_image: PFN_vkCmdCopyImage,
    cmd_blit_image: PFN_vkCmdBlitImage,
    cmd_copy_image_to_buffer: PFN_vkCmdCopyImageToBuffer,
    cmd_clear_attachments: PFN_vkCmdClearAttachments,
    cmd_clear_color_image: PFN_vkCmdClearColorImage,
    cmd_pipeline_barrier: PFN_vkCmdPipelineBarrier,
    cmd_begin_render_pass: PFN_vkCmdBeginRenderPass,
    cmd_end_render_pass: PFN_vkCmdEndRenderPass,
}

/// Guard the new device throughout dispatch acquisition. Successful import
/// hands sole destruction responsibility to the caller.
///
/// # Safety
/// `destroy` must release `handle` with the default allocator. Every returned
/// command must have the corresponding Vulkan ABI for this device.
unsafe fn finish(handle: vk::Device, destroy: vk::PFN_vkDestroyDevice, resolve: impl FnMut(&CStr) -> vk::PFN_vkVoidFunction) -> Result<ash::Device> {
    let guard = ResourceGuard::new(handle, |device| {
        // SAFETY: No resource has been created on this device yet. The
        // preflighted destructor belongs to the parent instance.
        unsafe { destroy(device, ptr::null()) };
    });
    // SAFETY: The caller tied both dispatch sources to this new generation.
    let core = unsafe { commands(destroy, resolve) }?;
    let device = ash::Device::from_parts_1_3(
        handle,
        core,
        ash::DeviceFnV1_1::load(|_| ptr::null()),
        ash::DeviceFnV1_2::load(|_| ptr::null()),
        ash::DeviceFnV1_3::load(|_| ptr::null()),
    );
    guard.into_inner();
    Ok(device)
}

/// Resolve destruction before allocating the raw device so even a broken
/// device resolver cannot leak the new generation.
///
/// # Safety
/// The physical device belongs to the live instance from this entry point.
/// The queue and extension slices in `info` must be valid for that device.
pub(super) unsafe fn create(entry: &Entry, instance: &ash::Instance, physical: vk::PhysicalDevice, info: &vk::DeviceCreateInfo<'_>) -> Result<ash::Device> {
    // SAFETY: The instance is live and the named core command is available
    // through instance dispatch for its child devices.
    let raw = unsafe { entry.get_instance_proc_addr(instance.handle(), c"vkDestroyDevice".as_ptr()) }.ok_or_else(|| missing(c"vkDestroyDevice"))?;
    // SAFETY: This is the exact function named by the preceding lookup.
    let destroy = unsafe { std::mem::transmute::<unsafe extern "system" fn(), vk::PFN_vkDestroyDevice>(raw) };
    let mut handle = vk::Device::null();
    // SAFETY: All input storage lives through creation. Use the default
    // allocator for both allocation and every subsequent cleanup path.
    unsafe { (instance.fp_v1_0().create_device)(physical, info, ptr::null(), &mut handle) }
        .result()
        .map_err(|err| format!("create_device failed: {err:?}"))?;
    // SAFETY: The just-created device belongs to this instance. The loader
    // requests only core device symbols from this exact device's resolver.
    unsafe { finish(handle, destroy, |name| instance.get_device_proc_addr(handle, name.as_ptr())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeSet,
        path::Path,
        sync::atomic::{AtomicUsize, Ordering},
    };

    /// Only the local fake destructor can ever be called on the inert test handle.
    #[test]
    fn missing_device_commands_roll_back_exactly_once() {
        static DESTROYED: AtomicUsize = AtomicUsize::new(0);
        /// Stand-in for the independent instance-level destructor.
        unsafe extern "system" fn destroy(_: vk::Device, _: *const vk::AllocationCallbacks<'_>) {
            DESTROYED.fetch_add(1, Ordering::Relaxed);
        }
        let stub = ash::DeviceFnV1_0::load(|_| ptr::null());
        let acquire = |omit: &str| {
            // SAFETY: All available pointers have their requested ABI. The
            // only invocation uses our fake destructor and its inert handle.
            unsafe {
                finish(vk::Device::null(), destroy, |name| {
                    if name.to_bytes() == omit.as_bytes() {
                        None
                    } else {
                        test_resolver(&stub, name)
                    }
                })
            }
        };
        for (i, &(_, name)) in LOADED[1..].iter().enumerate() {
            assert!(matches!(acquire(name), Err(error) if error.contains(name)));
            assert_eq!(DESTROYED.load(Ordering::Relaxed), i + 1);
        }
        let device = acquire("").unwrap();
        assert_eq!(DESTROYED.load(Ordering::Relaxed), LOADED.len() - 1);
        // SAFETY: Successful acquisition transferred responsibility to the
        // caller. The installed destructor is the test-only function above.
        unsafe { device.destroy_device(None) };
        assert_eq!(DESTROYED.load(Ordering::Relaxed), LOADED.len());
    }

    /// Scan the backend and its headless tests. This intentionally includes
    /// conditionally compiled calls and ignores this dispatch declaration.
    fn collect_source(path: &Path, source: &mut String) {
        for entry in std::fs::read_dir(path).unwrap() {
            let file = entry.unwrap().path();
            if file.is_dir() {
                collect_source(&file, source);
            } else if file.extension().is_some_and(|s| s == "rs") && file.file_name().unwrap() != "dispatch.rs" {
                for line in std::fs::read_to_string(file).unwrap().lines() {
                    source.extend(line.split("//").next().unwrap().chars().filter(|c| !c.is_whitespace()));
                }
            }
        }
    }

    /// Derive ash method spelling from its own lookup names, so introducing
    /// a new core device command without adding dispatch fails in CPU tests.
    #[test]
    fn device_dispatch_covers_core_calls() {
        let mut source = String::new();
        collect_source(Path::new("src/gpu/backends/vulkan"), &mut source);
        // SubmitInfo and PresentInfoKHR both have a builder method named
        // like the Vulkan 1.2 timeline command. Keep device calls visible.
        for builder in ["SubmitInfo", "PresentInfoKHR"] {
            source = source.replace(&format!("vk::{builder}::default().wait_semaphores("), "(");
        }
        let mut required = BTreeSet::new();
        let mut lookup = |symbol: &CStr| {
            let name = symbol.to_str().unwrap();
            let mut field = String::new();
            for ch in name.strip_prefix("vk").unwrap().chars() {
                if !field.is_empty() && ch.is_ascii_uppercase() {
                    field.push('_');
                }
                field.push(ch.to_ascii_lowercase());
            }
            // ash has convenience length queries backed by the same PFN.
            // The descriptor allocator calls the loaded PFN directly so
            // the driver writes into preallocated set rows without a new Vec.
            if source.contains(&format!(".{field}(")) || source.contains(&format!(".{field}_len(")) || source.contains(&format!(".fp_v1_0().{field})(")) {
                required.insert((field, name.to_owned()));
            }
            ptr::null()
        };
        ash::DeviceFnV1_0::load(&mut lookup);
        ash::DeviceFnV1_1::load(&mut lookup);
        ash::DeviceFnV1_2::load(&mut lookup);
        ash::DeviceFnV1_3::load(&mut lookup);
        let listed = LOADED.iter().map(|&(field, name)| (field.to_owned(), name.to_owned())).collect::<BTreeSet<_>>();
        assert_eq!(listed, required);
    }
}
