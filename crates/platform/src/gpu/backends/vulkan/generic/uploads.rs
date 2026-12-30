//! Upload planning spans every pass and segment in one graphics submission.
//! Preparation reserves owners only. Queue acceptance publishes their contents.
use super::*;
use std::{borrow::Cow, ops::Range};
use vk::{AccessFlags as Access, ImageLayout as Layout, PipelineStageFlags as Stage};

/// Dense writes in first-use order. All versions are pinned until the
/// executor clears its identity index, so addresses cannot be recycled
/// or collide across columns. No address is converted back to a pointer.
#[derive(Default)]
pub(in crate::gpu::backends::vulkan) struct Uploads {
    /// At most one write for a given linear epoch, even across roles and stages.
    buffers: Vec<Linear>,
    /// At most one copy for all views of a sampled allocation.
    images: Vec<Sample>,
}

/// Exclusive dirty slot or fresh uninitialized storage.
struct Linear {
    /// Retains the exact initialized bytes until publication.
    source: Option<Rc<BufferVersion>>,
    /// Owned by prepared draws and this transaction.
    native: Rc<Buffer>,
    /// Includes every pending change, or the entire fresh version.
    span: Range<usize>,
}

/// A complete upload operation. Staging survives until the graphics fence.
struct Sample {
    /// Pins authored contents only until publication.
    source: Option<Rc<TextureVersion>>,
    /// Converted native payload for RGB expansion or split depth and stencil.
    expanded: Option<Vec<u8>>,
    /// Also covers temporary staging for immutable initializations.
    staging: Rc<Allocation>,
    /// Keeps destination, charge and any reusable staging alive.
    native: Rc<Texture>,
    /// Validated copy footprints and initial layout.
    copy: ImageCopy,
}

impl Executor {
    /// Begin before compiling the first pass, after collecting earlier completions.
    pub(in crate::gpu::backends::vulkan) fn begin_uploads(&mut self) {
        // An unwind during CPU preparation can bypass end_uploads. Drop
        // every stale index before releasing its pinned source allocation.
        self.upload_indices.clear();
        self.planned = Some(Uploads::default());
    }
    /// Take on every preparation exit. Dropping an unsubmitted plan publishes nothing.
    pub(in crate::gpu::backends::vulkan) fn end_uploads(&mut self) -> Uploads {
        self.upload_indices.clear();
        self.planned.take().expect("paired Vulkan upload planning")
    }
}

impl Preparation<'_> {
    /// Reuse a prepared binding or reserve capacity while retaining dirty bytes.
    pub(super) fn linear(&mut self, source: &Rc<BufferVersion>) -> Result<Rc<Buffer>, String> {
        let Some(plan) = &mut self.executor.planned else {
            // Legacy private fixtures lower one block without a graphics command.
            #[cfg(test)]
            return source.native(self);
            #[cfg(not(test))]
            return Err("missing Vulkan graphics upload plan".into());
        };
        let core = &self.executor.core;
        if !Rc::ptr_eq(core, &source.core) {
            return Err("foreign Vulkan buffer".into());
        }
        let key = Rc::as_ptr(source).addr();
        if let Some(&index) = self.executor.upload_indices.get(&key) {
            return Ok(plan.buffers[index].native.clone());
        }
        let (existing, dirty) = source.plan_native()?;
        let len = source.bytes().len();
        let (native, span) = match existing {
            Some(native) if !dirty => return Ok(native),
            Some(native) => (native, source.dirty_range()),
            None => {
                let allocation = Allocation::reserve(core, len, Executor::buffer_usage(source))?;
                (Rc::new(Buffer { allocation, _charge: source.receipt() }), 0..len)
            }
        };
        if span.start > span.end || span.end > len || Allocation::padded_size(len)? > native.allocation.size {
            return Err("invalid Vulkan buffer update range".into());
        }
        plan.buffers.try_reserve(1).map_err(|e| e.to_string())?;
        self.executor.upload_indices.try_reserve(1).map_err(|e| e.to_string())?;
        self.executor.upload_indices.insert(key, plan.buffers.len());
        plan.buffers.push(Linear {
            source: Some(source.clone()),
            native: native.clone(),
            span,
        });
        Ok(native)
    }
    /// Imported images and earlier pass outputs require no graphics upload.
    pub(super) fn sampled(
        &mut self,
        binding: &crate::gpu::command::SampleSource<Backend>,
        outputs: &[crate::gpu::blit::PassImages<Texture>],
    ) -> Result<Rc<Texture>, String> {
        let crate::gpu::command::SampleSource::Texture(source) = binding else {
            return binding.native(self, outputs);
        };
        let Some(plan) = &mut self.executor.planned else {
            #[cfg(test)]
            return source.native(self);
            #[cfg(not(test))]
            return Err("missing Vulkan graphics upload plan".into());
        };
        let core = &self.executor.core;
        if !Rc::ptr_eq(core, &source.core) {
            return Err("foreign Vulkan image".into());
        }
        if let Some(image) = source.imported_image() {
            return Ok(image.clone());
        }
        let key = Rc::as_ptr(source).addr();
        if let Some(&index) = self.executor.upload_indices.get(&key) {
            return Ok(plan.images[index].native.clone());
        }
        let (existing, dirty) = source.plan_native()?;
        if !dirty && let Some(native) = &existing {
            return Ok(native.clone());
        }
        let (desc, pixels) = source.upload_pixels()?;
        let copy = ImageCopy::new(desc, existing.is_some(), pixels.len())?;
        let (native, staging) = match existing {
            Some(native) => {
                let staging = native.upload.clone().ok_or("immutable texture has no writable upload storage")?;
                if Allocation::padded_size(pixels.len())? > staging.capacity {
                    return Err("invalid Vulkan staging buffer extent".into());
                }
                (native, staging)
            }
            None => {
                let image = Image::allocate_levels(
                    core,
                    ImageShape::from_desc(desc),
                    sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?,
                    vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
                    image_aspects(desc.format).0,
                )?;
                let staging = Rc::new(Allocation::reserve(core, pixels.len(), vk::BufferUsageFlags::TRANSFER_SRC)?);
                let native = Rc::new(Texture {
                    format: desc.format,
                    native: image,
                    size: desc.size(),
                    upload: matches!(desc.update, GpuTextureUpdate::Dynamic | GpuTextureUpdate::Streamed).then(|| staging.clone()),
                    _charge: Some(source.receipt()),
                });
                (native, staging)
            }
        };
        let expanded = match pixels {
            Cow::Borrowed(_) => None,
            Cow::Owned(bytes) => Some(bytes),
        };
        plan.images.try_reserve(1).map_err(|e| e.to_string())?;
        self.executor.upload_indices.try_reserve(1).map_err(|e| e.to_string())?;
        self.executor.upload_indices.insert(key, plan.images.len());
        plan.images.push(Sample {
            source: Some(source.clone()),
            expanded,
            staging,
            native: native.clone(),
            copy,
        });
        Ok(native)
    }
}

impl Uploads {
    /// Record once, on the graphics queue's primary command buffer, outside
    /// all render passes. No mapped write precedes complete CPU preparation.
    /// Even a failed flush leaves the published dirty ranges intact for retry.
    pub(in crate::gpu::backends::vulkan) fn record(&self, command: vk::CommandBuffer) -> Result<(), String> {
        for step in &self.buffers {
            let source = step.source.as_ref().ok_or("published Vulkan buffer upload")?;
            let bytes = source.bytes().as_slice();
            step.native.allocation.patch(step.span.start, &bytes[step.span.clone()], bytes.len())?;
        }
        for step in &self.images {
            let source = step.source.as_ref().ok_or("published Vulkan image upload")?;
            let bytes = step.expanded.as_deref().or_else(|| source.pixels()).ok_or("missing sampled texture bytes")?;
            step.staging.overwrite(bytes.len(), Some(bytes))?;
        }
        // SAFETY: All writes and required flushes are complete. These
        // dedicated mappings have no aliasing host or GPU accesses.
        unsafe {
            if let Some(linear) = self.buffers.first() {
                linear.native.allocation.core().device.cmd_pipeline_barrier(
                    command,
                    Stage::HOST,
                    Stage::VERTEX_INPUT | Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER,
                    vk::DependencyFlags::empty(),
                    &[host_write(Access::INDEX_READ | Access::VERTEX_ATTRIBUTE_READ | Access::UNIFORM_READ)],
                    &[],
                    &[],
                );
            }
            for step in &self.images {
                step.copy.record(command, &step.staging, &step.native.native);
            }
        }
        Ok(())
    }

    /// Commit exactly the known queue-accepted writes, before presentation.
    /// The retained native owners protect mapped bytes until completion.
    pub(in crate::gpu::backends::vulkan) fn publish(&mut self) {
        for step in &mut self.buffers {
            if let Some(source) = step.source.take() {
                source.commit_planned(&step.native);
            }
        }
        for step in &mut self.images {
            if let Some(source) = step.source.take() {
                source.commit_planned(&step.native);
            }
            step.expanded = None;
            step.copy.regions = Vec::new();
        }
    }
}

/// Make a flushed host write visible to its first GPU use.
fn host_write(access: Access) -> vk::MemoryBarrier<'static> {
    vk::MemoryBarrier::default().src_access_mask(Access::HOST_WRITE).dst_access_mask(access)
}

/// An ordinary sampled image has one known full-chain layout after
/// publication. Views narrow the sampled mips but never change that layout.
pub(super) struct ImageCopy {
    /// Vulkan 1.1 transitions both aspects of any packed attachment together.
    range: vk::ImageSubresourceRange,
    /// A published texture is shader-readable. A fresh image has no contents.
    initialized: bool,
    /// One copy per mip and aspect, using every layer or all volume slices.
    regions: Vec<vk::BufferImageCopy>,
}

impl ImageCopy {
    /// Validate the exact physical payload before mapping or issuing work.
    pub(super) fn new(desc: GpuTextureDesc, initialized: bool, bytes: usize) -> Result<Self, String> {
        let (aspect, transition) = image_aspects(desc.format);
        let levels = crate::gpu::resource::planes(desc).map_err(|e| e.to_string())?;
        let layers = ImageShape::from_desc(desc).layers;
        let range = vk::ImageSubresourceRange::default()
            .aspect_mask(transition)
            .level_count(desc.mip_count)
            .layer_count(layers);
        let mut regions = Vec::new();
        let planes = if aspect == transition { 1 } else { 2 };
        let count = (desc.mip_count as usize).checked_mul(planes).ok_or("too many Vulkan copy regions")?;
        regions.try_reserve_exact(count).map_err(|e| e.to_string())?;
        for (mip, (level, offsets)) in levels.enumerate() {
            if offsets.end > bytes as u64 {
                return Err("incomplete Vulkan image upload".into());
            }
            let [width, height, slices] = level.extent;
            let depth = if desc.dimension == GpuTextureDimension::D3 { slices } else { 1 };
            for (offset, plane) in std::iter::once((offsets.first, aspect)).chain(offsets.stencil.map(|n| (n, vk::ImageAspectFlags::STENCIL))) {
                regions.push(
                    vk::BufferImageCopy::default()
                        .buffer_offset(offset)
                        .image_subresource(
                            vk::ImageSubresourceLayers::default()
                                .aspect_mask(plane)
                                .mip_level(mip as u32)
                                .layer_count(layers),
                        )
                        .image_extent(vk::Extent3D { width, height, depth }),
                );
            }
        }
        Ok(Self { range, initialized, regions })
    }

    /// SAFETY: The caller keeps the validated staging and image owners alive
    /// through proof. The command buffer is recording outside a render pass.
    pub(super) unsafe fn record(&self, command: vk::CommandBuffer, staging: &Allocation, native: &Image) {
        let device = &native.core().device;
        let barrier = |old, new, src, dst| {
            vk::ImageMemoryBarrier::default()
                .old_layout(old)
                .new_layout(new)
                .src_access_mask(src)
                .dst_access_mask(dst)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(native.raw)
                .subresource_range(self.range)
        };
        let users = Stage::TRANSFER | Stage::VERTEX_SHADER | Stage::FRAGMENT_SHADER;
        let readers = Access::SHADER_READ | Access::TRANSFER_READ;
        let (layout, prior, access) = if self.initialized {
            (Layout::SHADER_READ_ONLY_OPTIMAL, users, readers | Access::TRANSFER_WRITE)
        } else {
            (Layout::UNDEFINED, Stage::empty(), Access::empty())
        };
        // SAFETY: The whole validated chain uses the same prior layout.
        // Copies address disjoint subresources. Each packed copy selects one
        // aspect even though both transitions cover the whole image.
        unsafe {
            device.cmd_pipeline_barrier(
                command,
                prior | Stage::HOST,
                Stage::TRANSFER,
                vk::DependencyFlags::empty(),
                &[host_write(Access::TRANSFER_READ)],
                &[],
                &[barrier(layout, Layout::TRANSFER_DST_OPTIMAL, access, Access::TRANSFER_WRITE)],
            );
            device.cmd_copy_buffer_to_image(command, staging.raw, native.raw, Layout::TRANSFER_DST_OPTIMAL, &self.regions);
            device.cmd_pipeline_barrier(
                command,
                Stage::TRANSFER,
                users,
                vk::DependencyFlags::empty(),
                &[],
                &[],
                &[barrier(
                    Layout::TRANSFER_DST_OPTIMAL,
                    Layout::SHADER_READ_ONLY_OPTIMAL,
                    Access::TRANSFER_WRITE,
                    readers,
                )],
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every result uses a different memory object. Neither atom-aligned
    /// operation can invalidate or overwrite the neighbouring result.
    #[test]
    fn separate_four_byte_reads_on_256_byte_atoms() {
        use ash::vk::Handle;
        let atom = 256;
        let len = Allocation::padded_size(4).unwrap();
        assert!(len < atom);
        let [first, second] = [1, 2].map(|n| Allocation::whole_mapping(vk::DeviceMemory::from_raw(n)));
        assert!(first.memory != second.memory);
        for range in [first, second] {
            assert_eq!(range.offset % atom, 0);
            assert_eq!(range.size, vk::WHOLE_SIZE);
        }
    }

    /// A 2x2 + 1x1 packed mip chain unpacks to a 4+1 byte plane
    /// layout per texel. Transition both aspects at each mip.
    #[test]
    fn packed_upload_checks_the_last_stencil_byte_before_issue() {
        let desc = GpuTextureDesc {
            mip_count: 2,
            ..GpuTextureDesc::sampled_2d(Size { width: 2, height: 2 }, GpuTextureFormat::Depth24Stencil8, GpuTextureUpdate::Dynamic)
        };
        assert!(ImageCopy::new(desc, true, 24).is_err());
        let copy = ImageCopy::new(desc, true, 25).unwrap();
        assert!(copy.initialized);
        assert!(copy.range.aspect_mask == (vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL));
        assert_eq!(copy.range.level_count, 2);
        assert_eq!(copy.regions.len(), 4);
        assert_eq!(copy.regions[3].buffer_offset, 24);
        assert!(copy.regions[3].image_subresource.aspect_mask == vk::ImageAspectFlags::STENCIL);
        assert_eq!(copy.regions[3].image_subresource.mip_level, 1);
    }

    /// Array layers stay constant. Volume depth halves at each mip.
    #[test]
    fn subresources_distinguish_layers_from_depth() {
        use GpuTextureDimension as D;
        for (dimension, layers, depth) in [(D::D3, 1, 2), (D::D2Array, 4, 1), (D::Cube, 6, 1)] {
            let desc = GpuTextureDesc {
                dimension,
                depth_or_layers: layers.max(4),
                mip_count: 2,
                ..GpuTextureDesc::sampled_2d(Size { width: 4, height: 4 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static)
            };
            let copy = ImageCopy::new(desc, false, 480).unwrap();
            assert!(!copy.initialized);
            assert_eq!(copy.range.layer_count, layers);
            assert_eq!(copy.regions[1].image_extent.depth, depth);
            assert_eq!(copy.regions[1].image_subresource.layer_count, layers);
        }
    }
}
