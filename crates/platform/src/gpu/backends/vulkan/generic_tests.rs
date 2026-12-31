//! Headless direct-Vulkan acceptance uses real COM recording, native passes and readback.
use super::*;
use crate::gpu::backends::vulkan::sampled;
use crate::gpu::source::{Bytes, PipelineDesc};
use neocogi_com_sdk::{ComArc, ComBox, NcCopyFromBufferOffset};

type Fixture = crate::gpu::testing::TestDevice<Backend>;

/// Opens a graphics device without requiring a native window or presentation extension.
fn core() -> Rc<Core> {
    let entry = Entry::linked();
    let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_1);
    let instance = unsafe { entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&app), None) }.unwrap();
    let (physical, family) = unsafe { instance.enumerate_physical_devices() }
        .unwrap()
        .into_iter()
        .filter(|&physical| supports_inputs(&instance, physical))
        .find_map(|physical| {
            unsafe { instance.get_physical_device_queue_family_properties(physical) }
                .iter()
                .position(|queue| queue.queue_count > 0 && queue.queue_flags.contains(vk::QueueFlags::GRAPHICS))
                .map(|family| (physical, family as u32))
        })
        .expect("a graphics-capable Vulkan device is required");
    let queues = [vk::DeviceQueueCreateInfo::default().queue_family_index(family).queue_priorities(&[1.])];
    let features = device_features(&instance, physical);
    let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues).enabled_features(&features);
    let support = feedback::Support::probe(&instance, physical);
    let extensions = support.extensions(&[]);
    let mut xfb = vk::PhysicalDeviceTransformFeedbackFeaturesEXT::default().transform_feedback(true);
    let info = if support.enabled() {
        info.enabled_extension_names(&extensions).push_next(&mut xfb)
    } else {
        info
    };
    // SAFETY: This queue family belongs to the selected physical device.
    // Use production dispatch even when no surface extension is requested.
    let device = unsafe { crate::gpu::backends::vulkan::dispatch::create(&entry, &instance, physical, &info) }.unwrap();
    Core::new(entry, instance, physical, device, family, &features, support)
}

/// Uncertain submit/wait observations keep the real transfer and accounting alive,
/// reject reuse, and leave an already produced immutable output untouched.
#[test]
#[ignore = "requires a native Vulkan graphics adapter"]
fn uncertain_upload_status_retains_owners_until_idle_and_rejects_reuse() {
    for failure in [UploadFailure::Submit, UploadFailure::Wait] {
        let core = core();
        let mut executor = Executor::new(core.clone()).unwrap();
        let mut target = Target::new(core.clone(), 8, 8);
        target.render_color(&mut executor, Vec::new(), Size { width: 8, height: 8 }, [0.25, 0.5, 0.75, 1.]);
        let previous = target.read(&target.pixels);
        let baseline = core.memory_count.get();
        let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();

        let image = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 4]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let source = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        executor.upload_failure = Some(failure);
        let error = match executor.upload_image(
            source.desc().size(),
            vk::Format::R8G8B8A8_UNORM,
            Some(source.pixels().unwrap()),
            Some(source.receipt()),
        ) {
            Ok(_) => panic!("injected observation failure must reject the upload"),
            Err(error) => error,
        };
        assert!(error.contains("complete graphics image upload"));
        assert!(executor.unusable());
        assert!(executor.transfer.is_some());
        drop((image, source));
        assert_eq!(gpu.live_bytes().unwrap(), 4);
        assert_eq!(core.memory_count.get(), baseline + 2);
        assert!(
            executor
                .upload_image(Size { width: 1, height: 1 }, vk::Format::R8G8B8A8_UNORM, Some(&[0; 4]), None)
                .is_err()
        );
        executor.collect().unwrap();
        assert!(executor.transfer.is_some());
        assert_eq!(target.read(&target.pixels), previous);
        // The real queue is healthy: bounded native wait proves completion, then
        // normal executor teardown performs its production idle-before-release path.
        unsafe { core.device.wait_for_fences(&[executor.transfer.as_ref().unwrap().fence], true, 5_000_000_000) }.unwrap();
        drop(executor);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(core.memory_count.get(), baseline);
    }
}

/// A target destroys framebuffer references before its independently owned attachment images.
struct Image {
    /// Cache-free native device ownership.
    core: Rc<Core>,
    /// One optimal native attachment.
    raw: vk::Image,
    /// Exactly one bound allocation.
    _memory: Memory,
    /// Single-mip attachment view.
    view: vk::ImageView,
}
impl Image {
    /// Creates initialized ownership; render-pass clear supplies all attachment contents.
    fn new(core: &Rc<Core>, format: vk::Format, usage: vk::ImageUsageFlags, aspect: vk::ImageAspectFlags, extent: vk::Extent2D) -> Self {
        unsafe {
            let raw = core
                .device
                .create_image(
                    &vk::ImageCreateInfo::default()
                        .image_type(vk::ImageType::TYPE_2D)
                        .format(format)
                        .extent(vk::Extent3D {
                            width: extent.width,
                            height: extent.height,
                            depth: 1,
                        })
                        .mip_levels(1)
                        .array_layers(1)
                        .samples(vk::SampleCountFlags::TYPE_1)
                        .tiling(vk::ImageTiling::OPTIMAL)
                        .usage(usage)
                        .sharing_mode(vk::SharingMode::EXCLUSIVE),
                    None,
                )
                .unwrap();
            let needs = core.device.get_image_memory_requirements(raw);
            let kind = core.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL).unwrap();
            let memory = core
                .allocate(&vk::MemoryAllocateInfo::default().allocation_size(needs.size).memory_type_index(kind))
                .unwrap();
            core.device.bind_image_memory(raw, memory.raw, 0).unwrap();
            let range = vk::ImageSubresourceRange::default().aspect_mask(aspect).level_count(1).layer_count(1);
            let view = core
                .device
                .create_image_view(
                    &vk::ImageViewCreateInfo::default()
                        .image(raw)
                        .view_type(vk::ImageViewType::TYPE_2D)
                        .format(format)
                        .subresource_range(range),
                    None,
                )
                .unwrap();
            Self {
                core: core.clone(),
                raw,
                _memory: memory,
                view,
            }
        }
    }
}
impl Drop for Image {
    /// The target waits before destroying its framebuffer and then these attachment owners.
    fn drop(&mut self) {
        unsafe {
            self.core.device.destroy_image_view(self.view, None);
            self.core.device.destroy_image(self.raw, None);
        }
    }
}

/// Serial native target supports color and depth readback without any backend-native callback seam.
struct Target {
    /// Device lifetime is independent of the renderer facade and application handles.
    core: Rc<Core>,
    /// Physical framebuffer dimensions.
    extent: vk::Extent2D,
    /// Exact pipeline attachment compatibility.
    signature: Signature,
    /// Color becomes transfer-readable at pass completion.
    color: Image,
    /// Depth also becomes transfer-readable to test sentinels outside view roots.
    depth: Image,
    /// Initialized host-visible RGBA destination.
    pixels: Allocation,
    /// Initialized host-visible D32 destination.
    depths: Allocation,
    /// Color/depth attachment contract for production pipelines.
    pass: vk::RenderPass,
    /// References the owned attachment views.
    framebuffer: vk::Framebuffer,
    /// Resettable serial command storage.
    pool: vk::CommandPool,
    /// Reused only after observed completion.
    command: vk::CommandBuffer,
    /// Owned fence outlives executor completion collection in every test.
    fence: vk::Fence,
}
impl Target {
    /// Constructs a tiny native color/depth/readback session with explicit transfer dependencies.
    fn new(core: Rc<Core>, width: u32, height: u32) -> Self {
        let extent = vk::Extent2D { width, height };
        let signature = Signature::single(vk::Format::R8G8B8A8_UNORM, Some(vk::Format::D32_SFLOAT));
        let color = Image::new(
            &core,
            signature.colors[0],
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::COLOR,
            extent,
        );
        let depth = Image::new(
            &core,
            signature.depth.unwrap(),
            vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
            vk::ImageAspectFlags::DEPTH,
            extent,
        );
        let pixels = Allocation::new(&core, (width * height * 4) as usize, None, vk::BufferUsageFlags::TRANSFER_DST).unwrap();
        let depths = Allocation::new(&core, (width * height * 4) as usize, None, vk::BufferUsageFlags::TRANSFER_DST).unwrap();
        unsafe {
            let pass = crate::gpu::backends::vulkan::pass::create(
                &core.device,
                signature,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                Some(vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            )
            .unwrap();
            let views = [color.view, depth.view];
            let framebuffer = core
                .device
                .create_framebuffer(
                    &vk::FramebufferCreateInfo::default()
                        .render_pass(pass)
                        .attachments(&views)
                        .width(width)
                        .height(height)
                        .layers(1),
                    None,
                )
                .unwrap();
            let pool = core
                .device
                .create_command_pool(
                    &vk::CommandPoolCreateInfo::default()
                        .queue_family_index(core.family)
                        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER),
                    None,
                )
                .unwrap();
            let command = core
                .device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(pool)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .unwrap()[0];
            let fence = core
                .device
                .create_fence(&vk::FenceCreateInfo::default().flags(vk::FenceCreateFlags::SIGNALED), None)
                .unwrap();
            Self {
                core,
                extent,
                signature,
                color,
                depth,
                pixels,
                depths,
                pass,
                framebuffer,
                pool,
                command,
                fence,
            }
        }
    }

    /// Replays production snapshots, submits them and retains their real fence owners.
    fn render(&mut self, executor: &mut Executor, blocks: Vec<PreparedBlock>, logical: Size) {
        self.render_color(executor, blocks, logical, [0.2, 0.2, 0.2, 1.]);
    }

    /// Host clear selection remains independent from every drawing pipeline and root.
    fn render_color(&mut self, executor: &mut Executor, blocks: Vec<PreparedBlock>, logical: Size, clear: [f32; 4]) {
        for block in &blocks {
            executor.admit(block, self.signature).unwrap();
        }
        unsafe {
            self.core.device.wait_for_fences(&[self.fence], true, u64::MAX).unwrap();
            executor.collect().unwrap();
            assert!(executor.slots[0].is_none());
            self.core.device.reset_command_pool(self.pool, vk::CommandPoolResetFlags::empty()).unwrap();
            self.core
                .device
                .begin_command_buffer(self.command, &vk::CommandBufferBeginInfo::default())
                .unwrap();
            let clears = [
                vk::ClearValue {
                    color: vk::ClearColorValue { float32: clear },
                },
                vk::ClearValue {
                    depth_stencil: vk::ClearDepthStencilValue { depth: 0., stencil: 0 },
                },
            ];
            let area = vk::Rect2D {
                offset: vk::Offset2D::default(),
                extent: self.extent,
            };
            self.core.device.cmd_begin_render_pass(
                self.command,
                &vk::RenderPassBeginInfo::default()
                    .render_pass(self.pass)
                    .framebuffer(self.framebuffer)
                    .render_area(area)
                    .clear_values(&clears),
                vk::SubpassContents::INLINE,
            );
            let physical = Size {
                width: self.extent.width as i32,
                height: self.extent.height as i32,
            };
            for block in &blocks {
                executor.record(self.command, block, logical, physical, self.signature).unwrap();
            }
            self.core.device.cmd_end_render_pass(self.command);
            for (image, aspect, buffer) in [
                (&self.color, vk::ImageAspectFlags::COLOR, &self.pixels),
                (&self.depth, vk::ImageAspectFlags::DEPTH, &self.depths),
            ] {
                let copy = vk::BufferImageCopy::default()
                    .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(aspect).layer_count(1))
                    .image_extent(vk::Extent3D {
                        width: self.extent.width,
                        height: self.extent.height,
                        depth: 1,
                    });
                self.core
                    .device
                    .cmd_copy_image_to_buffer(self.command, image.raw, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, buffer.raw, &[copy]);
            }
            self.core.device.cmd_pipeline_barrier(
                self.command,
                vk::PipelineStageFlags::TRANSFER,
                vk::PipelineStageFlags::HOST,
                vk::DependencyFlags::empty(),
                &[vk::MemoryBarrier::default()
                    .src_access_mask(vk::AccessFlags::TRANSFER_WRITE)
                    .dst_access_mask(vk::AccessFlags::HOST_READ)],
                &[],
                &[],
            );
            self.core.device.end_command_buffer(self.command).unwrap();
            self.core.device.reset_fences(&[self.fence]).unwrap();
            executor.slots[0] = Some(Submitted {
                fence: self.fence,
                batch: super::super::Batch::fixture(blocks),
            });
            self.core
                .device
                .queue_submit(executor.queue, &[vk::SubmitInfo::default().command_buffers(&[self.command])], self.fence)
                .unwrap();
        }
    }

    /// Host reads happen only after completion and explicit noncoherent visibility handling.
    fn read(&self, buffer: &Allocation) -> Vec<u8> {
        unsafe {
            self.core.device.wait_for_fences(&[self.fence], true, u64::MAX).unwrap();
            self.core
                .device
                .invalidate_mapped_memory_ranges(&[vk::MappedMemoryRange::default().memory(buffer.memory.memory.raw).offset(0).size(vk::WHOLE_SIZE)])
                .unwrap();
            std::slice::from_raw_parts(buffer.memory.pointer.as_ptr(), (self.extent.width * self.extent.height * 4) as usize).to_vec()
        }
    }
}
impl Drop for Target {
    /// Native target references are destroyed before attachment/readback owners and the core.
    fn drop(&mut self) {
        self.core.wait_idle();
        unsafe {
            self.core.device.destroy_fence(self.fence, None);
            self.core.device.destroy_command_pool(self.pool, None);
            self.core.device.destroy_framebuffer(self.framebuffer, None);
            self.core.device.destroy_render_pass(self.pass, None);
        }
    }
}

/// Client-owned shader semantics deliberately differ from the native backend's resource vocabulary.
const SHADER: &str = r#"(module
  (struct Values (color vec4) (params vec4))
  (uniform vertex_values Values vertex 0)
  (uniform fragment_values Values fragment 0)
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) (. (. vertex_values params) x) 1.0)))
  (fragment fs () (returns vec4 (location 0)) (return (. fragment_values color))))"#;

/// Builds a portable reflected pipeline through real generated COM calls.
fn pipeline(gpu: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>, mask: u8) -> ComBox<IGpuPipelineAbi> {
    pipeline_state(
        gpu,
        resources,
        GpuPipelineInfo {
            blend: GpuBlendState { color_write: mask, ..Default::default() },
            depth: GpuDepthState {
                write: true,
                compare: GpuCompare::LessEqual,
                ..Default::default()
            },
            ..Default::default()
        },
    )
}

/// Vary raster state without introducing a native-only test pipeline.
fn pipeline_state(gpu: &mut Fixture, resources: &ComArc<IRenderSurfaceAbi>, state: GpuPipelineInfo) -> ComBox<IGpuPipelineAbi> {
    let source = Bytes::source(SHADER.as_bytes().to_vec());
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        state,
        bindings: [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
            .map(|stage| GpuShaderBinding {
                stage,
                slot: 0,
                kind: GpuBindingKind::Uniform(32),
            })
            .to_vec(),
        ..Default::default()
    }
    .source()
    .unwrap();
    gpu.create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap()
}
/// Explicit initialized uniform bytes never borrow Rust structure storage.
fn values(gpu: &mut Fixture, view: &mut ComBox<IRenderViewAbi>, color: [f32; 4], depth: f32) -> Vec<ComBox<IGpuBufferPageAbi>> {
    let bytes: Vec<_> = color.into_iter().chain([depth, 0., 0., 0.]).flat_map(f32::to_le_bytes).collect();
    [GpuShaderStage::Vertex, GpuShaderStage::Fragment]
        .into_iter()
        .map(|stage| crate::gpu::testing::bind_uniform(gpu, view, stage, 0, &bytes).unwrap())
        .collect()
}

/// Native color AND depth readback proves confinement, reset, ordered scopes and exact DPI mapping.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn regional_depth_and_copied_uniforms_preserve_surrounding_targets() {
    let core = core();
    let mut target = Target::new(core.clone(), 64, 64);
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let pipeline = pipeline(&mut gpu, &resources, 15);
    let hidden = self::pipeline(&mut gpu, &resources, 0);
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let first = Rect { x: 2, y: 2, width: 28, height: 28 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: first, target: first })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [1., 0., 0., 1.], 0.25);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.push_clip(view.as_com_mut(), Rect { x: 14, y: 0, width: 14, height: 28 })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [0., 0., 1., 1.], 0.75);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.reset(view.as_com_mut()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [1., 1., 0., 1.], 0.9);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let first = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    let second = Rect { x: 10, y: 10, width: 12, height: 12 };
    let mut second_view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: second, target: second })
        .into_result()
        .unwrap();
    gpu.clear_depth(second_view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(second_view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut second_view, [0., 1., 0., 1.], 0.75);
    gpu.draw(second_view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(second_view.as_com_mut()).into_result().unwrap();
    let second = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    let third = Rect { x: 1, y: 1, width: 1, height: 1 };
    let mut third_view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: third, target: third })
        .into_result()
        .unwrap();
    gpu.clear_depth(third_view.as_com_mut(), 1.0).into_result().unwrap();
    gpu.bind_pipeline(third_view.as_com_mut(), hidden.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut third_view, [1., 0., 1., 1.], 0.5);
    gpu.draw(third_view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.clear_color(third_view.as_com_mut(), 0xffffffff).into_result().unwrap();
    gpu.end_view(third_view.as_com_mut()).into_result().unwrap();
    let third = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let mut blocks = Vec::new();
    for owner in [&first, &second, &third] {
        blocks.push(
            executor
                .prepare(&gpu.block_snapshot(owner.as_com_ref()).unwrap(), target.pass, target.signature)
                .unwrap(),
        );
    }
    drop((first, second, third, view, second_view, third_view, frame, pipeline, hidden));
    let charged = gpu.recording_usage().unwrap().0;
    assert!(charged > 0);
    target.render(&mut executor, blocks, Size { width: 32, height: 32 });
    assert_eq!(gpu.recording_usage().unwrap(), (charged, 0));
    let pixels = target.read(&target.pixels);
    let depth = target.read(&target.depths);
    let pixel = |x: usize, y: usize| &pixels[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let z = |x: usize, y: usize| f32::from_le_bytes(depth[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4].try_into().unwrap());
    assert_eq!(pixel(8, 8), [255, 0, 0, 255]);
    assert_eq!(pixel(52, 8), [0, 0, 255, 255]);
    assert_eq!(pixel(24, 24), [0, 255, 0, 255]);
    assert_eq!(pixel(2, 2), [255; 4]);
    assert_eq!(pixel(0, 0), [51, 51, 51, 255]);
    assert_eq!(z(0, 0), 0.);
    assert_eq!(z(8, 8), 0.25);
    assert_eq!(z(52, 8), 0.75);
    assert_eq!(z(24, 24), 0.75);
    assert_eq!(z(2, 2), 0.5);
    executor.collect().unwrap();
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}

/// Every direct format must support vertex buffers independently of
/// texture support. No larger table can stand in for one missing encoding.
#[test]
fn vertex_input_requires_every_format_and_limit() {
    let limits = vk::PhysicalDeviceLimits {
        max_vertex_input_bindings: 8,
        max_vertex_input_attributes: 16,
        max_vertex_input_binding_stride: 252,
        max_vertex_input_attribute_offset: 251,
        ..Default::default()
    };
    let full = |_| vk::FormatFeatureFlags::VERTEX_BUFFER;
    assert!(supports_vertex_input(&limits, full));
    for short in [
        vk::PhysicalDeviceLimits { max_vertex_input_bindings: 7, ..limits },
        vk::PhysicalDeviceLimits {
            max_vertex_input_attributes: 15,
            ..limits
        },
        vk::PhysicalDeviceLimits {
            max_vertex_input_binding_stride: 251,
            ..limits
        },
        vk::PhysicalDeviceLimits {
            max_vertex_input_attribute_offset: 250,
            ..limits
        },
    ] {
        assert!(!supports_vertex_input(&short, full));
    }
    let formats = GpuVertexFormat::ALL.map(vertex_format);
    for (index, &missing) in formats.iter().enumerate() {
        assert!(!formats[..index].contains(&missing));
        assert!(!supports_vertex_input(&limits, |format| if format == missing {
            vk::FormatFeatureFlags::SAMPLED_IMAGE
        } else {
            full(format)
        }));
    }
}

/// Exercise direct vertex fetch on a real Vulkan graphics queue without a window.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn all_direct_vertex_formats_reach_native_pixels() {
    let core = core();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut executor = Executor::new(core).unwrap();
    let mut gpu = Fixture::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let owner = sampled::direct_fetch::block(&mut gpu, &resources);
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
    target.render(&mut executor, vec![prepared], Size { width: 8, height: 8 });
    sampled::direct_fetch::assert_pixels(&target.read(&target.pixels));
    executor.collect().unwrap();
}

/// Untrusted dynamic indices cannot read outside uniform storage or write past private arrays.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn generated_bounds_guards_execute_on_the_native_driver() {
    let core = core();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut executor = Executor::new(core).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
  (vertex vs ((i u32 (builtin vertex_index))) (returns vec4 (builtin position))
    (let p ((array vec2 3) (vec2 (- 1.0) (- 1.0)) (vec2 3.0 (- 1.0)) (vec2 (- 1.0) 3.0)))
    (return (vec4 (index p i) 0.5 1.0)))
  (struct Values (items (array vec4 2)) (indices uvec4))
  (uniform data Values fragment 0)
  (fragment fs () (returns vec4 (location 0))
    (var local ((array vec4 2) (vec4 0.25) (vec4 0.75)))
    (set (index local (. (. data indices) x)) (vec4 1.0))
    (return (+ (index (. data items) (. (. data indices) y)) (index local 0)))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        bindings: vec![GpuShaderBinding {
            stage: GpuShaderStage::Fragment,
            slot: 0,
            kind: GpuBindingKind::Uniform(48),
        }],
        ..Default::default()
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let mut bytes = vec![0; 32];
    for index in [2u32, 999, 0, 0] {
        bytes.extend_from_slice(&index.to_le_bytes());
    }
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &bytes).unwrap();
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniform);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let prepared = executor
        .prepare(&gpu.block_snapshot(owner.as_com_ref()).unwrap(), target.pass, target.signature)
        .unwrap();
    target.render(&mut executor, vec![prepared], Size { width: 8, height: 8 });
    for pixel in target.read(&target.pixels).as_chunks::<4>().0 {
        assert_eq!(*pixel, [64; 4]);
    }
    executor.collect().unwrap();
}

/// Native vertex/index interpretation, texture orientation and per-draw versions are portable.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn indexed_texture_versions_and_unscaled_min_max_blending_reach_native_pixels() {
    for operation in [GpuBlendEquation::Min, GpuBlendEquation::Max] {
        for imported in [false, true] {
            indexed_texture_case(operation, imported);
        }
    }
}

/// Factor-free min/max preserve exact image/uniform snapshots and painter order.
fn indexed_texture_case(operation: GpuBlendEquation, imported: bool) {
    let core = core();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut executor = Executor::new(core).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let source = Bytes::source(
        br#"(module
  (struct Output (pos vec4 (builtin position)) (uv vec2 (location 0)) (color vec4 (location 1)))
  (vertex vs ((p vec2 (location 0)) (color vec4 (location 1))) (returns Output)
    (var out Output)
    (set (. out pos) (vec4 p 0.5 1.0))
    (set (. out uv) (vec2 (+ (* (. p x) 0.5) 0.5) (- 0.5 (* (. p y) 0.5))))
    (set (. out color) color)
    (return out))
  (struct Values (tint vec4))
  (texture image fragment 0)
  (uniform values Values fragment 0)
  (fragment fs ((input Output)) (returns vec4 (location 0))
    (return (* (* (sample image (. input uv)) (. input color)) (. values tint)))))"#
            .to_vec(),
    );
    let vs = gpu
        .create_shader(GpuShaderStage::Vertex, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"vs"))
        .unwrap();
    let fs = gpu
        .create_shader(GpuShaderStage::Fragment, source.as_com_ref(), NcCopyFromBufferOffset::new(0, b"fs"))
        .unwrap();
    let desc = PipelineDesc {
        feedback_varyings: Vec::new(),
        state: GpuPipelineInfo {
            blend: GpuBlendState::equations(operation, operation),
            ..Default::default()
        },
        vertex_buffers: vec![GpuVertexBufferLayout {
            slot: 3,
            stride: 12,
            step: GpuStepMode::Vertex,
        }],
        attributes: vec![
            GpuVertexAttribute::stream(0, 3, 0, GpuVertexFormat::Float32x2),
            GpuVertexAttribute::stream(1, 3, 8, GpuVertexFormat::Unorm8x4),
        ],
        bindings: vec![
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::SampledTexture(GpuSampledType::FLOAT_2D),
            },
            GpuShaderBinding {
                stage: GpuShaderStage::Fragment,
                slot: 0,
                kind: GpuBindingKind::Uniform(16),
            },
        ],
    }
    .source()
    .unwrap();
    let pipeline = gpu
        .create_pipeline(resources.as_com_ref(), desc.as_com_ref(), vs.as_com_ref(), fs.as_com_ref())
        .into_result()
        .unwrap();
    let mut vertex_bytes = Vec::new();
    for [x, y] in [[-1.0f32, 1.], [1., 1.], [1., -1.], [-1., -1.]] {
        vertex_bytes.extend_from_slice(&x.to_le_bytes());
        vertex_bytes.extend_from_slice(&y.to_le_bytes());
        vertex_bytes.extend_from_slice(&[255; 4]);
    }
    let source = Bytes::source(vertex_bytes);
    let vertices = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 48,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Device,
            },
            neocogi_com_sdk::ComOption::Some(source.as_com_ref()),
        )
        .into_result()
        .unwrap();
    use neocogi_platform::render::geometry::{GpuGeometryDesc, GpuIndexData, GpuIndexDesc, GpuVertexStream, create_geometry};
    let vertices = {
        let page = gpu.current_buffer_page(vertices.as_com_ref()).into_result().unwrap();
        drop(vertices);
        page
    };
    // A nonzero first index exercises element-to-byte conversion in native replay.
    let geometry = create_geometry(
        &mut gpu.encoder(),
        GpuGeometryDesc {
            primitive: Default::default(),
            streams: &[
                None,
                None,
                None,
                Some(GpuVertexStream {
                    page: vertices.as_com_ref(),
                    offset: 0,
                    stride: 12,
                    element_count: 4,
                }),
            ],
            indices: Some(GpuIndexDesc {
                data: GpuIndexData::U16(&[3, 0, 1, 2, 0, 2, 3]),
                sets_per_page: 0,
            }),
            ranges: &[GpuDrawRange { first: 1, count: 6 }],
        },
    )
    .unwrap();
    let mut image = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Streamed),
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    crate::gpu::testing::write_pixels(
        &mut gpu,
        image.as_com_mut(),
        Rect { x: 0, y: 0, width: 2, height: 2 },
        &[255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255],
    )
    .unwrap();
    let mut image = if imported {
        import_native_image(&mut gpu, &mut executor, image)
    } else {
        image
    };
    let sampler = gpu.create_sampler(GpuSamplerDesc::default()).into_result().unwrap();
    let mut recording = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(recording.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    gpu.bind_texture(
        view.as_com_mut(),
        GpuShaderStage::Fragment,
        0,
        image.as_com_ref(),
        Default::default(),
        sampler.as_com_ref(),
    )
    .into_result()
    .unwrap();
    let white: Vec<_> = [1.0f32; 4].into_iter().flat_map(f32::to_le_bytes).collect();
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &white).unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 0, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    drop(_uniform);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    let image_b = if imported {
        let pixel = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
                neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 16]).as_com_ref()),
            )
            .into_result()
            .unwrap();
        let image_b = import_native_image(&mut gpu, &mut executor, pixel);
        gpu.bind_texture(
            view.as_com_mut(),
            GpuShaderStage::Fragment,
            0,
            image_b.as_com_ref(),
            Default::default(),
            sampler.as_com_ref(),
        )
        .into_result()
        .unwrap();
        Some(image_b)
    } else {
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &[255; 16]).unwrap();
        None
    };
    let magenta: Vec<_> = [1.0f32, 0., 1., 1.].into_iter().flat_map(f32::to_le_bytes).collect();
    let _uniform = crate::gpu::testing::bind_uniform(&mut gpu, &mut view, GpuShaderStage::Fragment, 0, &magenta).unwrap();
    gpu.push_view(view.as_com_mut(), Rect { x: 4, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.draw_geometry(view.as_com_mut(), geometry.as_com_ref(), 0, 1).into_result().unwrap();
    drop(_uniform);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    drop(image_b);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(recording.as_com_mut()).into_result().unwrap();
    gpu.end_frame(recording.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let prepared = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
    drop((snapshot, owner, view, recording, vertices, geometry, pipeline, image, sampler, vs, fs));
    // This fixture separates the CPU recorder and the native executor.
    // Release dead registrations before executing with only prepared owners.
    gpu.maintain().unwrap();

    let clear = if operation == GpuBlendEquation::Min { [1.; 4] } else { [0., 0., 0., 1.] };
    target.render_color(&mut executor, vec![prepared], Size { width: 8, height: 8 }, clear);
    let pixels = target.read(&target.pixels);
    let pixel = |x: usize, y: usize| &pixels[(y * 8 + x) * 4..(y * 8 + x) * 4 + 4];
    assert_eq!(pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(pixel(3, 0), [0, 255, 0, 255]);
    assert_eq!(pixel(0, 7), [0, 0, 255, 255]);
    assert_eq!(pixel(3, 7), [255, 255, 0, 255]);
    assert_eq!(pixel(6, 3), [255, 0, 255, 255]);

    executor.collect().unwrap();
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
}

/// Portable front-face state preserves winding across canonical-to-Vulkan coordinates.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn front_face_and_culling_match_canonical_winding() {
    let core = core();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut executor = Executor::new(core).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    for (front_face, cull, visible) in [
        (GpuFrontFace::Ccw, GpuCullMode::Back, true),
        (GpuFrontFace::Cw, GpuCullMode::Back, false),
        (GpuFrontFace::Ccw, GpuCullMode::Front, false),
        (GpuFrontFace::Cw, GpuCullMode::Front, true),
    ] {
        let pipeline = pipeline_state(
            &mut gpu,
            &resources,
            GpuPipelineInfo {
                rasterization: GpuRasterizationState { front_face, cull, ..Default::default() },
                ..Default::default()
            },
        );
        let mut frame = gpu.begin_frame().into_result().unwrap();
        let root = Rect { x: 0, y: 0, width: 8, height: 8 };
        let mut view = gpu
            .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
            .into_result()
            .unwrap();
        gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
        let _uniforms = values(&mut gpu, &mut view, [1., 0., 0., 1.], 0.5);
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
        drop(_uniforms);
        gpu.end_view(view.as_com_mut()).into_result().unwrap();
        let block = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
        gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
        let prepared = executor
            .prepare(&gpu.block_snapshot(block.as_com_ref()).unwrap(), target.pass, target.signature)
            .unwrap();
        target.render(&mut executor, vec![prepared], Size { width: 8, height: 8 });
        let pixels = target.read(&target.pixels);
        let expected = if visible { [255, 0, 0, 255] } else { [51, 51, 51, 255] };
        assert_eq!(&pixels[4 * (4 * 8 + 4)..4 * (4 * 8 + 4) + 4], expected);
    }
    executor.collect().unwrap();
}

/// Prepared resources may escape the presentation owner without retaining a renderer/cache cycle.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn escaped_prepared_block_keeps_only_its_cache_free_native_core_alive() {
    let core = core();
    let weak = Rc::downgrade(&core);
    let target = Target::new(core.clone(), 8, 8);
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let pipeline = pipeline(&mut gpu, &resources, 15);
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let root = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), resources.as_com_ref(), RenderViewRoot { local: root, target: root })
        .into_result()
        .unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let _uniforms = values(&mut gpu, &mut view, [1., 0., 0., 1.], 0.5);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(_uniforms);
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let prepared = executor
        .prepare(&gpu.block_snapshot(owner.as_com_ref()).unwrap(), target.pass, target.signature)
        .unwrap();
    drop((owner, view, frame, pipeline, resources, gpu));
    drop((executor, target, core));
    assert!(weak.upgrade().is_some(), "prepared native children must retain their device");
    drop(prepared);
    assert!(weak.upgrade().is_none(), "cache-free native owners must not form an idle cycle");
}

/// Tiny test caps prove early, device-wide count admission without stressing a real driver's limits.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn native_allocation_and_sampler_counts_refund_only_on_physical_release() {
    let mut core = core();
    let limits = &mut Rc::get_mut(&mut core).unwrap().limits;
    limits.max_memory_allocation_count = 2;
    limits.max_sampler_allocation_count = 1;
    let first = Allocation::new(&core, 16, None, vk::BufferUsageFlags::VERTEX_BUFFER).unwrap();
    let second = Allocation::new(&core, 16, None, vk::BufferUsageFlags::UNIFORM_BUFFER).unwrap();
    assert_eq!(core.memory_count.get(), 2);
    let error = Allocation::new(&core, 16, None, vk::BufferUsageFlags::TRANSFER_SRC).err().unwrap();
    assert!(error.contains("allocation count exhausted"));
    assert_eq!(core.memory_count.get(), 2);
    drop(first);
    assert_eq!(core.memory_count.get(), 1);
    let retry = Allocation::new(&core, 16, None, vk::BufferUsageFlags::TRANSFER_SRC).unwrap();
    drop((retry, second));
    assert_eq!(core.memory_count.get(), 0);

    let sampler = core.sampler(&vk::SamplerCreateInfo::default()).unwrap();
    assert_eq!(core.sampler_count.get(), 1);
    assert!(
        core.sampler(&vk::SamplerCreateInfo::default())
            .err()
            .unwrap()
            .contains("allocation count exhausted")
    );
    assert_eq!(core.sampler_count.get(), 1);
    drop(sampler);
    let retry = core.sampler(&vk::SamplerCreateInfo::default()).unwrap();
    drop(retry);
    assert_eq!(core.sampler_count.get(), 0);
}

/// A byte-bounded logical resource must not reach an invalid native image creation call.
#[test]
#[ignore = "requires a native Vulkan graphics device, including a software device"]
fn logical_images_exceeding_native_dimensions_reject_before_native_allocation() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let width = core.limits.max_image_dimension2_d.checked_add(1).unwrap();
    // Keep the probe bounded even on a future device whose dimensions exceed ordinary CPU quotas.
    if width > 262144 {
        assert!(core.image_extent(vk::Format::R8G8B8A8_UNORM, width, 1, vk::ImageUsageFlags::SAMPLED).is_err());
        return;
    }
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();

    let bytes = Bytes::source(vec![255; width as usize * 4]);
    // The device now applies its reported limit at creation. Exercise the
    // driver's independent extent check without constructing an invalid image.
    let image = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: width as i32, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
            neocogi_com_sdk::ComOption::Some(bytes.as_com_ref()),
        )
        .into_result();
    assert!(matches!(image, Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE)));
    let error = core
        .image_extent(vk::Format::R8G8B8A8_UNORM, width, 1, vk::ImageUsageFlags::SAMPLED)
        .unwrap_err();
    assert_eq!(error, "Vulkan image dimensions exceed device limits");
    assert_eq!(core.memory_count.get(), 0);
    assert!(!executor.unusable());
    let valid = gpu
        .create_texture(
            GpuTextureDesc::sampled_2d(Size { width: 1, height: 1 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static),
            neocogi_com_sdk::ComOption::Some(Bytes::source(vec![255; 4]).as_com_ref()),
        )
        .into_result()
        .unwrap();
    let version = gpu.texture_snapshot(valid.as_com_ref()).unwrap();
    let native = version
        .native(&mut Preparation {
            executor: &mut executor,
            pass: vk::RenderPass::null(),
        })
        .unwrap();
    assert_eq!(core.memory_count.get(), 1);
    drop(native);
    drop(valid);
    gpu.maintain().unwrap();
    drop(executor);
    assert_eq!(core.memory_count.get(), 1, "returned version owns native storage beyond the driver");
    drop(version);
    assert_eq!(core.memory_count.get(), 0);
}

/// Initialize the native image and import it directly without creating a public `ITexture` handle.
fn import_native_image(gpu: &mut Fixture, executor: &mut Executor, pixel: ComBox<IGpuTextureAbi>) -> ComBox<IGpuTextureAbi> {
    let source = gpu.texture_snapshot(pixel.as_com_ref()).unwrap();
    let native = executor
        .create_image(source.desc().size(), vk::Format::R8G8B8A8_UNORM, Some(source.pixels().unwrap()), None)
        .unwrap();
    gpu.import_native(native).unwrap()
}

/// Production private-output pass and fence submission render initialized generic UI pixels.
#[test]
#[ignore = "requires a native Vulkan device"]
fn private_output_uses_production_pass_upload_and_completion_paths() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let output_session = crate::gpu::backends::vulkan::offscreen::Offscreen::new(&core).unwrap();
    let size = Size { width: 2, height: 2 };
    let native = super::Image::allocate(
        &core,
        size,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_SRC,
        vk::ImageAspectFlags::COLOR,
    )
    .unwrap();
    let views = [native.view];
    let framebuffer = unsafe {
        core.device.create_framebuffer(
            &vk::FramebufferCreateInfo::default()
                .render_pass(output_session.render_pass)
                .attachments(&views)
                .width(2)
                .height(2)
                .layers(1),
            None,
        )
    }
    .unwrap();
    let image = executor.own_image(native.clone(), size, None);
    let output = Rc::new(crate::gpu::backends::vulkan::OutputState {
        depth_regions: Vec::new(),
        target: crate::gpu::direct::identity::<crate::gpu::backends::vulkan::Backend>(&core, &image),
        colors: None,
        image,
        framebuffer: crate::gpu::backends::vulkan::FramebufferAllocation {
            core: core.clone(),
            raw: framebuffer,
            pass: None,
        },
    });
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(executor.core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let colors = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 0, 255];
    let owner = sampled::block(&mut gpu, &resources, Rect { x: 0, y: 0, width: 2, height: 2 }, size, &colors);
    let prepared = executor
        .prepare(
            &gpu.block_snapshot(owner.as_com_ref()).unwrap(),
            output_session.render_pass,
            Signature::single(vk::Format::R8G8B8A8_UNORM, None),
        )
        .unwrap();
    drop(owner);
    // Use the same command recording as production with the test target's
    // command and fence. No separate offscreen session exists.
    let harness = Target::new(core.clone(), 2, 2);
    // SAFETY: Fresh fixture command, matching pass/target and live owners
    // remain in scope through the successful wait on this single submit.
    unsafe {
        core.device
            .begin_command_buffer(harness.command, &vk::CommandBufferBeginInfo::default())
            .unwrap();
        super::super::offscreen::Offscreen::record(
            &core.device,
            output_session.render_pass,
            harness.command,
            &executor,
            &output,
            vk::ClearValue {
                color: vk::ClearColorValue { float32: [0., 0., 0., 1.] },
            },
            2,
            2,
            std::slice::from_ref(&prepared),
        )
        .unwrap();
        core.device.end_command_buffer(harness.command).unwrap();
        core.device.reset_fences(&[harness.fence]).unwrap();
        core.device
            .queue_submit(executor.queue, &[vk::SubmitInfo::default().command_buffers(&[harness.command])], harness.fence)
            .unwrap();
        core.device.wait_for_fences(&[harness.fence], true, u64::MAX).unwrap();
    }
    assert_eq!(readback(&executor, &native, size), colors);
    core.wait_idle();
    drop(output);
    executor.collect().unwrap();
}

/// Native fixture readback preserves a completed image's shader-readable layout for later sampling.
pub(in crate::gpu::backends::vulkan) fn readback(executor: &Executor, native: &super::Image, size: Size) -> Vec<u8> {
    let core = &executor.core;
    // Target supplies only independent command/readback ownership; this image was rendered by
    // the production Offscreen session above, rather than a second test-only output executor.
    let target = Target::new(core.clone(), size.width as u32, size.height as u32);
    unsafe {
        core.device
            .begin_command_buffer(target.command, &vk::CommandBufferBeginInfo::default())
            .unwrap();
        let barrier = vk::ImageMemoryBarrier::default()
            .image(native.raw)
            .old_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .new_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .src_access_mask(vk::AccessFlags::COLOR_ATTACHMENT_WRITE | vk::AccessFlags::SHADER_READ)
            .dst_access_mask(vk::AccessFlags::TRANSFER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        core.device.cmd_pipeline_barrier(
            target.command,
            vk::PipelineStageFlags::COLOR_ATTACHMENT_OUTPUT | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::PipelineStageFlags::TRANSFER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[barrier],
        );
        let copy = vk::BufferImageCopy::default()
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(vk::ImageAspectFlags::COLOR).layer_count(1))
            .image_extent(vk::Extent3D {
                width: size.width as u32,
                height: size.height as u32,
                depth: 1,
            });
        core.device
            .cmd_copy_image_to_buffer(target.command, native.raw, vk::ImageLayout::TRANSFER_SRC_OPTIMAL, target.pixels.raw, &[copy]);
        let restore = vk::ImageMemoryBarrier::default()
            .image(native.raw)
            .old_layout(vk::ImageLayout::TRANSFER_SRC_OPTIMAL)
            .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
            .src_access_mask(vk::AccessFlags::TRANSFER_READ)
            .dst_access_mask(vk::AccessFlags::SHADER_READ)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .subresource_range(
                vk::ImageSubresourceRange::default()
                    .aspect_mask(vk::ImageAspectFlags::COLOR)
                    .level_count(1)
                    .layer_count(1),
            );
        core.device.cmd_pipeline_barrier(
            target.command,
            vk::PipelineStageFlags::TRANSFER,
            vk::PipelineStageFlags::VERTEX_SHADER | vk::PipelineStageFlags::FRAGMENT_SHADER,
            vk::DependencyFlags::empty(),
            &[],
            &[],
            &[restore],
        );
        core.device.end_command_buffer(target.command).unwrap();
        core.device.reset_fences(&[target.fence]).unwrap();
        core.device
            .queue_submit(executor.queue, &[vk::SubmitInfo::default().command_buffers(&[target.command])], target.fence)
            .unwrap();
    }
    target.read(&target.pixels)
}

/// Native variants reuse their own target signatures without retaining the source or a driver cache.
#[test]
#[ignore = "requires a native Vulkan device"]
fn unsubmitted_variants_reuse_native_objects_and_reject_other_cores() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let target = Target::new(core.clone(), 8, 8);
    let output = crate::gpu::backends::vulkan::offscreen::Offscreen::new(&core).unwrap();
    let offscreen = Signature::single(vk::Format::R8G8B8A8_UNORM, None);
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let mut other = Executor::new(self::core()).unwrap();
    let baseline = core.live_allocations();
    for _ in 0..8 {
        let owner = sampled::block(
            &mut gpu,
            &resources,
            Rect { x: 0, y: 0, width: 8, height: 8 },
            Size { width: 1, height: 1 },
            &[255; 4],
        );
        let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
        let draw = snapshot.draw_at(0).unwrap();
        // A texture-only stage must never allocate a metadata buffer.
        assert_eq!(draw.textures.len(), 1);
        assert!(draw.uniforms.is_empty());
        let source = Rc::downgrade(&draw.pipeline);
        assert!(other.prepare(&snapshot, vk::RenderPass::null(), offscreen).is_err());
        let first = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
        let second = executor.prepare(&snapshot, output.render_pass, offscreen).unwrap();
        let repeated = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
        let native = |block: &PreparedBlock| {
            let PreparedCommand::Draw(draw) = &block.0.rows.commands[0] else {
                panic!("draw")
            };
            let [_, textures, uniforms] = draw.bindings.ranges();
            assert!(uniforms.is_empty());
            assert!(block.0.rows.textures[textures][0].view.is_none(), "identity mapping must reuse the full view");
            draw.pipeline.clone()
        };
        assert!(Rc::ptr_eq(&native(&first), &native(&repeated)));
        assert!(!Rc::ptr_eq(&native(&first), &native(&second)));
        assert!(other.admit(&first, target.signature).is_err());
        drop((snapshot, owner));
        assert!(source.upgrade().is_none());
        drop((first, second, repeated));
        executor.collect().unwrap();
        assert_eq!(gpu.live_bytes().unwrap(), 0);
        assert_eq!(gpu.recording_usage().unwrap(), (0, 0));
        // Retiring final native owners releases every resource allocation.
        assert_eq!(core.live_allocations(), baseline);
    }
}

/// Constructor/completion loss observations invalidate existing Ready slots on that same native core.
#[test]
#[ignore = "requires a native Vulkan device"]
fn observed_device_loss_rejects_previously_realized_native_storage() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(core.clone()).unwrap();

    let mut buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 16,
                usage: GpuBufferUsage::VERTEX,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    let page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[0; 16]).unwrap();
    let source = gpu.page_snapshot(page.as_com_ref()).unwrap();
    drop(page);
    let native = source
        .native(&mut Preparation {
            executor: &mut executor,
            pass: vk::RenderPass::null(),
        })
        .unwrap();
    assert_eq!(core.live_allocations(), 1);
    // Exercise the same error classifier used by actual Vulkan calls; deliberately losing a
    // physical device is neither deterministic nor necessary to test the authoritative latch.
    assert!(
        core.failure("observed native operation", vk::Result::ERROR_DEVICE_LOST)
            .contains("ERROR_DEVICE_LOST")
    );
    assert!(
        source
            .native(&mut Preparation {
                executor: &mut executor,
                pass: vk::RenderPass::null()
            })
            .is_err()
    );
    drop((source, buffer, native));
    gpu.maintain().unwrap();
    assert!(executor.collect().is_err());
    assert_eq!(core.live_allocations(), 0, "final release must destroy native backing even after terminal loss");
}

/// Pool reset waits for every prepared clone and completion owner, then real replay rewrites
/// every consumed descriptor and produces identical sampled output after native pool reuse.
#[test]
#[ignore = "requires a native Vulkan device"]
fn descriptor_capacity_reuses_only_after_final_prepared_and_completion_ownership() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(core.clone()).unwrap();
    let resources = gpu.framebuffer().unwrap();
    let owner = sampled::block(
        &mut gpu,
        &resources,
        Rect { x: 0, y: 0, width: 8, height: 8 },
        Size { width: 1, height: 1 },
        &[255; 4],
    );
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let first = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
    let handle = first.0._pool.as_ref().unwrap().raw;
    let columns = |block: &PreparedBlock| {
        let rows = &block.0.rows;
        (rows.commands.as_ptr(), rows.textures.as_ptr(), rows.groups.as_ptr(), rows.layouts.as_ptr())
    };
    let original = columns(&first);
    let retained = first.clone();
    target.render_color(&mut executor, vec![first], Size { width: 8, height: 8 }, [0., 0., 0., 1.]);
    let expected = target.read(&target.pixels);
    assert!(expected.as_chunks::<4>().0.iter().all(|pixel| pixel == &[255; 4]));
    executor.collect().unwrap();
    assert!(
        executor.pools.cached.iter().all(|pool| Rc::strong_count(pool) > 1),
        "a prepared clone still owns the descriptor handles"
    );
    let second = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
    assert_ne!(second.0._pool.as_ref().unwrap().raw, handle);
    let outstanding = columns(&second);
    assert_ne!(original.0, outstanding.0);
    assert_ne!(original.1, outstanding.1);
    assert_ne!(original.2, outstanding.2);
    assert_ne!(original.3, outstanding.3);
    drop(retained);
    executor.collect().unwrap();
    assert_eq!(executor.pools.cached.iter().filter(|pool| Rc::strong_count(pool) == 1).count(), 1);
    let reused = executor.prepare(&snapshot, target.pass, target.signature).unwrap();
    assert_eq!(reused.0._pool.as_ref().unwrap().raw, handle);
    assert_eq!(columns(&reused), original);
    target.render_color(&mut executor, vec![reused], Size { width: 8, height: 8 }, [0., 0., 0., 1.]);
    assert_eq!(target.read(&target.pixels), expected);
    drop((second, snapshot, owner));
    gpu.maintain().unwrap();
    executor.collect().unwrap();
    assert_eq!(gpu.live_bytes().unwrap(), 0);
    assert!(executor.pools.sets <= IDLE_DESCRIPTOR_SETS);
    assert_eq!(executor.pools.cached.len(), 2);
}

/// More sets than the idle pool budget remain legal. Consecutive draws
/// use separate ranges even across an intervening clear and a clip change.
#[test]
#[ignore = "requires a native Vulkan device"]
fn large_descriptor_batch_checks_rows_before_pool_creation_and_replays_every_range() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut target = Target::new(core.clone(), 8, 8);
    let mut gpu = Fixture::new(core).unwrap();
    let surface = gpu.framebuffer().unwrap();
    let pipeline = pipeline(&mut gpu, &surface, 15);
    let mut frame = gpu.begin_frame().into_result().unwrap();
    let rect = Rect { x: 0, y: 0, width: 8, height: 8 };
    let mut view = gpu
        .begin_view(frame.as_com_mut(), surface.as_com_ref(), RenderViewRoot { local: rect, target: rect })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
    gpu.bind_pipeline(view.as_com_mut(), pipeline.as_com_ref()).into_result().unwrap();
    let pages = values(&mut gpu, &mut view, [1., 0., 0., 1.], 0.25);
    let draws = IDLE_DESCRIPTOR_SETS as usize / 4 + 1;
    for _ in 1..draws {
        gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    }
    drop(pages);
    gpu.push_clip(view.as_com_mut(), Rect { x: 4, y: 0, width: 4, height: 8 })
        .into_result()
        .unwrap();
    gpu.clear_depth(view.as_com_mut(), 1.).into_result().unwrap();
    let pages = values(&mut gpu, &mut view, [0., 1., 0., 1.], 0.75);
    gpu.draw(view.as_com_mut(), 3, 1, 0).into_result().unwrap();
    drop(pages);
    gpu.pop(view.as_com_mut()).into_result().unwrap();
    gpu.end_view(view.as_com_mut()).into_result().unwrap();
    let owner = gpu.take_block(frame.as_com_mut()).into_result().unwrap();
    gpu.end_frame(frame.as_com_mut()).into_result().unwrap();
    let snapshot = gpu.block_snapshot(owner.as_com_ref()).unwrap();
    let account = gpu.account().unwrap();
    let (counts, capacity) = NativeRows::counts(&snapshot).unwrap();
    assert_eq!(counts, [draws + 2, 0, 0, 2 * draws, draws, draws]);
    assert_eq!(capacity.sets as usize, 4 * draws);
    let bytes = NativeRows::bytes(counts).unwrap() as u64;
    let baseline = account.pending_bytes();
    let pressure = account.pending((account.limits.pending_bytes - baseline - bytes + 1) as usize).unwrap();
    let error = executor.prepare_checked(&snapshot, target.pass, target.signature, &[], None).err().unwrap();
    assert_eq!(error.status, neocogi_com_sdk::NC_E_OUT_OF_RANGE);
    assert_eq!(account.pending_bytes(), account.limits.pending_bytes - bytes + 1);
    assert!(executor.pools.cached.is_empty());
    drop(pressure);
    let prepared = executor.prepare_checked(&snapshot, target.pass, target.signature, &[], None).unwrap();
    assert_eq!(account.pending_bytes(), baseline + bytes);
    let rows = &prepared.0.rows;
    assert_eq!(rows.capacities(), counts);
    assert_eq!(rows.groups.len(), draws);
    assert!(rows.layouts.is_empty());
    assert!(rows.groups.as_flattened().iter().all(|set| *set != vk::DescriptorSet::null()));
    assert_eq!(prepared.0._pool.as_ref().unwrap().capacity.sets, capacity.sets);
    assert!(executor.pools.cached.is_empty());
    let mut next = 0;
    for command in &rows.commands {
        if let PreparedCommand::Draw(draw) = command {
            assert_eq!(draw.group, next);
            assert_eq!(draw.bindings.ranges(), [0..0, 0..0, 2 * next..2 * next + 2]);
            next += 1;
        }
    }
    assert_eq!(next, draws);
    target.render(&mut executor, vec![prepared], Size { width: 8, height: 8 });
    let pixels = target.read(&target.pixels);
    assert_eq!(&pixels[0..4], &[255, 0, 0, 255]);
    assert_eq!(&pixels[28..32], &[0, 255, 0, 255]);
    executor.collect().unwrap();
    assert_eq!(account.pending_bytes(), baseline);
    assert_eq!(account.idle_bytes(), bytes);
}

/// Descriptor caches bound both opaque native pool count and total declared set capacity.
#[test]
#[ignore = "requires a native Vulkan device"]
fn idle_descriptor_capacity_obeys_pool_and_set_bounds() {
    let core = core();
    let make = |sets, uniforms, images| {
        let mut sizes = Vec::new();
        for (ty, count) in [
            (vk::DescriptorType::UNIFORM_BUFFER, uniforms),
            (vk::DescriptorType::SAMPLED_IMAGE, images),
            (vk::DescriptorType::SAMPLER, images),
        ] {
            if count > 0 {
                sizes.push(vk::DescriptorPoolSize { ty, descriptor_count: count });
            }
        }
        // SAFETY: Every capacity is backed by the corresponding native pool descriptor.
        let raw = unsafe {
            core.device
                .create_descriptor_pool(&vk::DescriptorPoolCreateInfo::default().max_sets(sets).pool_sizes(&sizes), None)
        }
        .unwrap();
        Rc::new(PoolAllocation {
            core: core.clone(),
            raw,
            capacity: PoolCapacity { sets, uniforms, images },
        })
    };
    let mut pools = DescriptorPools::default();
    for _ in 0..IDLE_DESCRIPTOR_POOLS + 1 {
        pools.put(make(4, 0, 0));
    }
    assert_eq!(pools.cached.len(), IDLE_DESCRIPTOR_POOLS);
    assert_eq!(pools.sets, 4 * IDLE_DESCRIPTOR_POOLS as u32);
    pools.clear();
    for (sets, uniforms, images) in [
        (IDLE_DESCRIPTOR_SETS + 4, 0, 0),
        (4, IDLE_DESCRIPTOR_BINDINGS + 1, 0),
        (4, 0, IDLE_DESCRIPTOR_BINDINGS + 1),
    ] {
        pools.put(make(sets, uniforms, images));
        assert!(pools.cached.is_empty());
        assert_eq!((pools.sets, pools.uniforms, pools.images), (0, 0, 0));
    }
    for _ in 0..2 {
        pools.put(make(4, IDLE_DESCRIPTOR_BINDINGS / 2, IDLE_DESCRIPTOR_BINDINGS / 2));
    }
    pools.put(make(4, 1, 1));
    assert_eq!(pools.cached.len(), 2, "aggregate category capacities also obey their bounds");
    assert_eq!((pools.uniforms, pools.images), (IDLE_DESCRIPTOR_BINDINGS, IDLE_DESCRIPTOR_BINDINGS));
    let allocation = pools.take(PoolCapacity { sets: 4, uniforms: 1, images: 1 }).unwrap();
    assert_eq!((pools.uniforms, pools.images), (IDLE_DESCRIPTOR_BINDINGS / 2, IDLE_DESCRIPTOR_BINDINGS / 2));
    pools.put(allocation);
    pools.clear();
    assert_eq!((pools.sets, pools.uniforms, pools.images), (0, 0, 0));
}

/// Native mapping lengths stay representable on both 32-bit and 64-bit hosts.
#[test]
fn native_buffer_padding_rejects_unrepresentable_host_lengths() {
    for (len, expected) in [(0, 16), (1, 16), (16, 16), (17, 32)] {
        assert_eq!(Allocation::padded_size(len).unwrap(), expected);
    }
    assert!(Allocation::padded_size(usize::MAX).is_err());
}

/// A writable public object keeps its VkBuffer, VkImage and upload allocation across writes.
/// Native clones block CPU admission even after the recorded source snapshot is released.
#[test]
#[ignore = "requires a native Vulkan device"]
fn uploaded_buffers_and_textures_reuse_their_own_native_allocations() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(core.clone()).unwrap();

    let mut buffer = gpu
        .create_buffer(
            GpuBufferDesc {
                byte_len: 32,
                usage: GpuBufferUsage::UNIFORM,
                memory: GpuMemory::Upload,
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Repeated uploads to level one exercise the same native
    // names and staging capacity with a nonzero byte offset.
    let mip = 1;
    let size = Size { width: 2 << mip, height: 2 << mip };
    let mut image = gpu
        .create_texture(
            GpuTextureDesc {
                mip_count: mip + 1,
                ..GpuTextureDesc::sampled_2d(size, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic)
            },
            neocogi_com_sdk::ComOption::None,
        )
        .into_result()
        .unwrap();
    // Pin two linear captures and the first texture. The last slot
    // cannot be reused while its native owner survives.
    let pin = |gpu: &mut crate::gpu::testing::TestDevice<crate::gpu::backends::vulkan::Backend>, buffer: &mut neocogi_com_sdk::ComBox<IGpuBufferAbi>| {
        let page = crate::gpu::testing::upload_page(gpu, buffer.as_com_mut(), &[0; 16]).unwrap();
        gpu.page_snapshot(page.as_com_ref()).unwrap()
    };
    let pinned = (
        pin(&mut gpu, &mut buffer),
        pin(&mut gpu, &mut buffer),
        gpu.texture_snapshot(image.as_com_ref()).unwrap(),
    );
    // Reserving native capacity must leave each unused slot immediately writable.
    for slot in [&pinned.0, &pinned.1] {
        executor.reserve_buffer(slot).unwrap();
        assert!(slot.native.idle());
    }
    let mut handles = None;
    for fill in 1..=8u8 {
        let page = crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[fill; 16]).unwrap();
        crate::gpu::testing::write_mip(&mut gpu, image.as_com_mut(), mip, Rect { x: 0, y: 0, width: 2, height: 2 }, &[fill; 16]).unwrap();
        let source = gpu.page_snapshot(page.as_com_ref()).unwrap();
        drop(page);
        let pixels = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        if handles.is_none() {
            executor.reserve_buffer(&source).unwrap();
            assert!(source.native.idle());
            assert_eq!(core.live_allocations(), 3);
        }
        if fill == 1 || fill == 2 {
            // The first attempt aborts before any native write. The second records
            // the complete list but loses its acquisition before submission.
            let allocations = core.live_allocations();
            let buffer_dirty = source.plan_native().unwrap().1;
            let (prior, image_dirty) = pixels.plan_native().unwrap();
            let first = prior.is_none();
            drop(prior);
            executor.upload_state = Default::default();
            // A stale index can be in bounds and still identify a different
            // source in either typed column. Change both orders between plans.
            executor.begin_uploads();
            {
                let mut prep = Preparation {
                    executor: &mut executor,
                    pass: vk::RenderPass::null(),
                };
                let other = prep.linear(&pinned.0).unwrap();
                let other_image = prep.sampled(&crate::gpu::command::SampleSource::Texture(pinned.2.clone()), &[]).unwrap();
                source.native.upload_index.set(0);
                pixels.native.upload_index.set(0);
                assert!(!Rc::ptr_eq(&other, &prep.linear(&source).unwrap()));
                let actual = prep.sampled(&crate::gpu::command::SampleSource::Texture(pixels.clone()), &[]).unwrap();
                assert!(!Rc::ptr_eq(&other_image, &actual));
                assert_eq!(source.native.upload_index.get(), 1);
                assert_eq!(pixels.native.upload_index.get(), 1);
            }
            drop(executor.end_uploads());
            assert_eq!(core.live_allocations(), allocations);
            // A caught panic after indexing a live version must not let
            // the next preparation reuse its position in a discarded list.
            let aborted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                executor.begin_uploads();
                let mut prep = Preparation {
                    executor: &mut executor,
                    pass: vk::RenderPass::null(),
                };
                let _ = prep.linear(&source).unwrap();
                panic!("interrupted preparation");
            }));
            assert!(aborted.is_err());
            executor.begin_uploads();
            // The old positions are not authoritative for this plan.
            source.native.upload_index.set(usize::MAX);
            pixels.native.upload_index.set(usize::MAX);
            let mut prep = Preparation {
                executor: &mut executor,
                pass: vk::RenderPass::null(),
            };
            let sampled = crate::gpu::command::SampleSource::Texture(pixels.clone());
            let linear = prep.linear(&source).unwrap();
            let texture = prep.sampled(&sampled, &[]).unwrap();
            assert!(Rc::ptr_eq(&linear, &prep.linear(&source).unwrap()));
            assert!(Rc::ptr_eq(&texture, &prep.sampled(&sampled, &[]).unwrap()));
            let planned = executor.end_uploads();
            assert!(executor.transfer.is_none());
            assert!(!executor.upload_state.attempted());
            if fill == 2 {
                assert!(!first && image_dirty && buffer_dirty);
                // SAFETY: The previous synchronous transfer is complete. No
                // recorded or pending operation can access these mappings yet.
                unsafe {
                    assert_eq!(*texture.upload.as_ref().unwrap().memory.pointer.as_ptr().add(64), 1);
                    assert_eq!(*linear.allocation.memory.pointer.as_ptr(), 1);
                    let cmd = core
                        .device
                        .allocate_command_buffers(
                            &vk::CommandBufferAllocateInfo::default()
                                .command_pool(executor.uploads)
                                .level(vk::CommandBufferLevel::PRIMARY)
                                .command_buffer_count(1),
                        )
                        .unwrap()[0];
                    core.device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()).unwrap();
                    planned.record(cmd).unwrap();
                    core.device.end_command_buffer(cmd).unwrap();
                    core.device.free_command_buffers(executor.uploads, &[cmd]);
                }
            }
            drop((planned, linear, texture));
            assert_eq!(source.plan_native().unwrap().1, buffer_dirty);
            let (existing, dirty) = pixels.plan_native().unwrap();
            assert_eq!((existing.is_none(), dirty), (first, image_dirty));
            drop(existing);
            assert_eq!(core.live_allocations(), allocations);
        }
        executor.upload_state = Default::default();
        executor.begin_uploads();
        let mut prep = Preparation {
            executor: &mut executor,
            pass: vk::RenderPass::null(),
        };
        let native = prep.linear(&source).unwrap();
        let texture = prep.sampled(&crate::gpu::command::SampleSource::Texture(pixels.clone()), &[]).unwrap();
        let mut accepted = executor.end_uploads();
        // SAFETY: Every mapping, allocation and recorded owner belongs to
        // this queue and stays in scope until the independent fence signals.
        unsafe {
            let cmd = core
                .device
                .allocate_command_buffers(
                    &vk::CommandBufferAllocateInfo::default()
                        .command_pool(executor.uploads)
                        .level(vk::CommandBufferLevel::PRIMARY)
                        .command_buffer_count(1),
                )
                .unwrap()[0];
            let fence = core.device.create_fence(&vk::FenceCreateInfo::default(), None).unwrap();
            core.device.begin_command_buffer(cmd, &vk::CommandBufferBeginInfo::default()).unwrap();
            accepted.record(cmd).unwrap();
            core.device.end_command_buffer(cmd).unwrap();
            assert!(!executor.upload_state.attempted());
            core.device
                .queue_submit(executor.queue, &[vk::SubmitInfo::default().command_buffers(&[cmd])], fence)
                .unwrap();
            accepted.publish();
            core.device.wait_for_fences(&[fence], true, u64::MAX).unwrap();
            core.device.free_command_buffers(executor.uploads, &[cmd]);
            core.device.destroy_fence(fence, None);
        }
        drop(accepted);
        assert!(!source.plan_native().unwrap().1 && !pixels.plan_native().unwrap().1);
        let upload = texture.upload.as_ref().unwrap();
        let current = (native.allocation.raw, texture.native.raw, upload.raw);
        assert_eq!(*handles.get_or_insert(current), current);
        assert_eq!(core.live_allocations(), 5);
        // SAFETY: Synchronous upload completion has ended all device accesses, and
        // these initialized persistent mappings retain their native owners here.
        let bytes = unsafe { std::slice::from_raw_parts(native.allocation.memory.pointer.as_ptr(), 32) };
        assert_eq!(&bytes[..16], &[fill; 16]);
        assert_eq!(&bytes[16..], &[0; 16]);
        let offset = if mip == 0 { 0 } else { 4 * 4 * 4 };
        assert!(upload.size >= offset + 16);
        // SAFETY: The synchronous transfer completed. This initialized 2x2
        // level is inside the live persistent upload allocation checked above.
        assert_eq!(
            unsafe { std::slice::from_raw_parts(upload.memory.pointer.as_ptr().add(offset as usize), 16) },
            &[fill; 16]
        );
        drop((source, pixels));
        assert_eq!(gpu.acquire_upload_page(buffer.as_com_mut()).into_result().err(), Some(RENDER_E_BUSY));
        assert_eq!(
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]),
            Err(RENDER_E_BUSY)
        );
        drop((native, texture));
        crate::gpu::testing::upload_page(&mut gpu, buffer.as_com_mut(), &[fill; 4]).unwrap();
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 1, height: 1 }, &[fill; 4]).unwrap();
    }
    // The last upload has completed. The two unused native slots stay
    // alive through their captures, then expire without polling the executor.
    drop((buffer, image));
    assert!(gpu.live_bytes().unwrap() > 0);
    drop(pinned);
    assert_eq!(core.live_allocations(), 0);
    assert_eq!(gpu.live_bytes().unwrap(), 0);
}

/// A failed rewrite keeps the entire published slot alive, including its native allocation.
/// Another same-core executor must not overwrite staging until final idle retirement.
#[test]
#[ignore = "requires a native Vulkan graphics adapter"]
fn uncertain_texture_rewrites_exclude_uploads_and_other_compatible_executors() {
    for failure in [UploadFailure::Submit, UploadFailure::Wait] {
        let core = core();
        let mut executor = Executor::new(core.clone()).unwrap();
        let mut gpu = crate::gpu::testing::TestDevice::<crate::gpu::backends::vulkan::Backend>::new(core.clone()).unwrap();

        let mut image = gpu
            .create_texture(
                GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Dynamic),
                neocogi_com_sdk::ComOption::None,
            )
            .into_result()
            .unwrap();
        let rect = Rect { x: 0, y: 0, width: 2, height: 2 };
        // Leave only one writable version while the native rewrite is outstanding.
        let pinned = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), rect, &[1; 16]).unwrap();
        let first = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        let native = first
            .native(&mut Preparation {
                executor: &mut executor,
                pass: vk::RenderPass::null(),
            })
            .unwrap();
        let handle = native.native.raw;
        drop((first, native));
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), rect, &[2; 16]).unwrap();
        let changed = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        executor.upload_failure = Some(failure);
        assert!(
            changed
                .native(&mut Preparation {
                    executor: &mut executor,
                    pass: vk::RenderPass::null()
                })
                .is_err()
        );
        assert!(executor.transfer.is_some());
        let mut compatible = Executor::new(core.clone()).unwrap();
        assert!(
            changed
                .native(&mut Preparation {
                    executor: &mut compatible,
                    pass: vk::RenderPass::null()
                })
                .is_err()
        );
        drop(changed);
        assert_eq!(
            crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &[2; 16]),
            Err(RENDER_E_BUSY)
        );
        // Failed-executor destruction waits for actual device idle before releasing
        // the exact published owner and its uncertain command/staging aggregate.
        drop(executor);
        crate::gpu::testing::write_pixels(&mut gpu, image.as_com_mut(), Rect { x: 0, y: 0, width: 2, height: 2 }, &[2; 16]).unwrap();
        let changed = gpu.texture_snapshot(image.as_com_ref()).unwrap();
        let native = changed
            .native(&mut Preparation {
                executor: &mut compatible,
                pass: vk::RenderPass::null(),
            })
            .unwrap();
        assert_eq!(native.native.raw, handle);
        drop((pinned, native, changed, image));
        gpu.maintain().unwrap();
        compatible.collect().unwrap();
        assert_eq!(core.live_allocations(), 0);
        assert_eq!(gpu.live_bytes().unwrap(), 0);
    }
}

/// A driver error observed after submission cannot release queue objects early.
#[test]
#[ignore = "requires a native Vulkan graphics adapter"]
fn uncertain_completion_submit_needs_a_later_marker_or_final_shutdown() {
    use crate::gpu::{
        backends::vulkan::{CompletionFence, completion::ReservedFence},
        native::Fence,
    };
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let mut previous = CompletionFence::insert(&mut executor, &mut Default::default()).unwrap();
    let mut observed = false;
    let mut state = crate::gpu::native::IssueState::default();
    let failure = ReservedFence::new(&mut executor).unwrap().issue(&mut executor, None, &mut state, |()| {
        observed = true;
        Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY)
    });
    assert!(observed && state.attempted());
    assert!(failure.err().unwrap().contains("submit completion fence"));
    assert_eq!(core.final_waits.get(), 0, "ordinary error handling cannot force final idle");
    assert!(previous.wait(5_000_000_000).unwrap());
    executor.collect().unwrap();
    assert_eq!(executor.proofs.borrow().len(), 1, "an earlier fence cannot protect later work");
    let initial = Rc::downgrade(&executor.proofs.borrow()[0]);
    let mut next = CompletionFence::insert(&mut executor, &mut Default::default()).unwrap();
    assert!(initial.upgrade().is_some(), "an unobserved marker cannot authorize release");
    assert!(next.wait(5_000_000_000).unwrap());
    assert!(initial.upgrade().is_none(), "the fallback marker covers earlier work");
    assert!(executor.proofs.borrow().is_empty());

    let late = CompletionFence::insert(&mut executor, &mut Default::default()).unwrap();
    let failure = ReservedFence::new(&mut executor)
        .unwrap()
        .issue(&mut executor, None, &mut state, |()| Err(vk::Result::ERROR_OUT_OF_HOST_MEMORY));
    assert!(failure.is_err());
    executor.collect().unwrap();
    assert_eq!(executor.proofs.borrow().len(), 2);
    let held = Rc::downgrade(executor.proofs.borrow().last().unwrap());
    core.shutdown_probe.set(Some((held.clone(), 32)));
    executor.shutdown();
    assert!(core.shutdown_probe.take().is_none(), "shutdown must reach the real wait");
    assert!(held.upgrade().is_none());
    executor.shutdown();
    let mut rejected = Default::default();
    assert!(CompletionFence::insert(&mut executor, &mut rejected).is_err());
    assert!(!rejected.attempted());
    drop((executor, previous, next, late));
    assert_eq!(core.final_waits.get(), 1, "late completion owners cannot repeat shutdown");
    // A second execution owner cannot inherit the first owner's observation.
    let mut another = Executor::new(core.clone()).unwrap();
    let next = CompletionFence::insert(&mut another, &mut Default::default()).unwrap();
    drop((next, another));
    assert_eq!(core.final_waits.get(), 2);
}

/// The test always supplies a terminal observation after the finite error
/// prefix. An early return leaves observable calls missing.
#[test]
fn teardown_retries_allocation_errors_until_idle_or_loss() {
    for (attempts, failure, terminal) in [
        (0, vk::Result::ERROR_OUT_OF_HOST_MEMORY, Ok(())),
        (0, vk::Result::ERROR_OUT_OF_DEVICE_MEMORY, Err(vk::Result::ERROR_DEVICE_LOST)),
        (1, vk::Result::ERROR_OUT_OF_HOST_MEMORY, Ok(())),
        (1, vk::Result::ERROR_OUT_OF_DEVICE_MEMORY, Err(vk::Result::ERROR_DEVICE_LOST)),
        (17, vk::Result::ERROR_OUT_OF_HOST_MEMORY, Ok(())),
    ] {
        let lost = Cell::new(false);
        let mut calls = 0;
        let owner = Rc::new(());
        let probe = Rc::downgrade(&owner);
        wait_for_teardown(&lost, || {
            calls += 1;
            assert!(probe.upgrade().is_some());
            assert!(calls <= attempts + 1);
            if calls <= attempts { Err(failure) } else { terminal }
        });
        drop(owner);
        assert_eq!(calls, attempts + 1);
        assert_eq!(lost.get(), terminal.is_err());
        assert!(probe.upgrade().is_none());
    }
}

/// Three available color formats across four slots supply 81 distinct
/// signatures. Each key uses a real compatible pass on the same device.
#[test]
#[ignore = "requires a native Vulkan graphics adapter"]
fn stencil_specialization_keeps_prepared_owners_alive_across_eviction() {
    let core = core();
    let mut executor = Executor::new(core.clone()).unwrap();
    let depth = [vk::Format::D24_UNORM_S8_UINT, vk::Format::D32_SFLOAT_S8_UINT]
        .into_iter()
        .find(|&format| core.image_extent(format, 1, 1, vk::ImageUsageFlags::DEPTH_STENCIL_ATTACHMENT).is_ok())
        .unwrap();
    let colors = [
        vk::Format::R8_UNORM,
        vk::Format::R8G8_UNORM,
        vk::Format::R8G8B8A8_UNORM,
        vk::Format::B8G8R8A8_UNORM,
        vk::Format::R16G16B16A16_SFLOAT,
        vk::Format::R8G8B8A8_SRGB,
    ]
    .into_iter()
    .filter(|&format| core.image_extent(format, 1, 1, vk::ImageUsageFlags::COLOR_ATTACHMENT).is_ok())
    .take(3)
    .collect::<Vec<_>>();
    assert_eq!(colors.len(), 3);
    let specialize = |executor: &mut Executor, mut code: usize| {
        let mut signature = Signature::single(colors[0], Some(depth));
        signature.mask = 15;
        signature.colors = std::array::from_fn(|_| {
            let color = colors[code % 3];
            code /= 3;
            color
        });
        let pass = crate::gpu::backends::vulkan::pass::create(
            &core.device,
            signature,
            vk::ImageLayout::COLOR_ATTACHMENT_OPTIMAL,
            Some(vk::ImageLayout::DEPTH_STENCIL_ATTACHMENT_OPTIMAL),
        )
        .unwrap();
        // SAFETY: Only synchronous pipeline construction uses the pass.
        // No framebuffer or submitted command references it.
        let pass = ResourceGuard::new(pass, |raw| unsafe { core.device.destroy_render_pass(raw, None) });
        executor.stencil_pipeline(signature, *pass.get()).unwrap()
    };
    let (_, counts) = crate::gpu::testing::derived::measure(|| {
        let first = specialize(&mut executor, 0);
        for code in 1..64 {
            drop(specialize(&mut executor, code));
        }
        assert_eq!(executor.stencil.len(), 64);
        assert!(Rc::ptr_eq(&first, &specialize(&mut executor, 0)));
        let last = specialize(&mut executor, 64);
        assert!(Rc::ptr_eq(&last, &specialize(&mut executor, 64)));
        assert_eq!(Rc::strong_count(&first), 1);
        assert!(!Rc::ptr_eq(&first, &specialize(&mut executor, 0)));
    });
    assert_eq!((counts.clear_builds, counts.clear_hits, counts.max_clear_entries), (66, 2, 64));
}

/// Public bindings fit both stages, their private blocks and all four
/// color outputs even when the per-type and combined limits disagree.
#[test]
fn descriptor_counts_include_both_stages_and_private_blocks() {
    use crate::render::shader::BindingLimits;
    let mut l = vk::PhysicalDeviceLimits {
        max_per_stage_resources: 128,
        max_per_stage_descriptor_uniform_buffers: 13,
        max_descriptor_set_uniform_buffers: 26,
        max_per_stage_descriptor_samplers: 16,
        max_per_stage_descriptor_sampled_images: 16,
        max_descriptor_set_samplers: 32,
        max_descriptor_set_sampled_images: 32,
        ..Default::default()
    };
    assert_eq!(descriptor_limits(&l), BindingLimits::MAX);
    l.max_per_stage_descriptor_uniform_buffers = 12;
    l.max_descriptor_set_samplers = 31;
    assert_eq!(descriptor_limits(&l), BindingLimits { uniforms: 11, textures: 15 });
    l.max_descriptor_set_uniform_buffers = 19;
    l.max_descriptor_set_sampled_images = 25;
    assert_eq!(descriptor_limits(&l), BindingLimits { uniforms: 8, textures: 12 });
    l.max_per_stage_resources = 32;
    assert_eq!(descriptor_limits(&l), BindingLimits { uniforms: 8, textures: 9 });
    l.max_per_stage_resources = 4;
    assert_eq!(descriptor_limits(&l), BindingLimits { uniforms: 0, textures: 0 });
}
