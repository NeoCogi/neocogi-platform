//! Contiguous storage for one replay of a sealed block. The owning slot
//! retains the prepared block until its command buffer can be invalidated.
use super::*;
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};

/// Native stream slot, buffer and byte offset.
type Vertex = (u32, Rc<Buffer>, u64);
/// Descriptor group, binding, buffer, offset and exact visible size.
type Uniform = (u32, u32, Rc<Buffer>, u64, u64);
/// Each stage has an image and a uniform namespace, even when empty.
type Layouts = [vk::DescriptorSetLayout; 4];
/// Set row in exactly the corresponding pipeline's layout order.
type Groups = [vk::DescriptorSet; 4];

/// Typed columns permit reuse without a heap allocation for each draw.
/// The idle cache may own only empty arrays and never a Vulkan handle.
#[derive(Default)]
pub(crate) struct NativeRows {
    /// Clears and draws keep their original order, including query boundaries.
    pub(super) commands: Vec<PreparedCommand>,
    /// Original vertex and instance bindings with their captured byte bases.
    pub(super) vertices: Vec<Vertex>,
    /// Sampled views with their images and samplers.
    pub(super) textures: Vec<SampledBinding>,
    /// User and private uniform buffers.
    pub(super) uniforms: Vec<Uniform>,
    /// Scratch for a single descriptor allocation in painter order.
    pub(super) layouts: Vec<Layouts>,
    /// Exactly four allocated handles for every draw.
    pub(super) groups: Vec<Groups>,
}

impl NativeRows {
    /// Derive each column independently. A clear uses no bindings or descriptors.
    pub(super) fn counts(block: &PassCommands) -> Result<([usize; 6], PoolCapacity), NcStatus> {
        let [vertices, textures, uniforms] = block.binding_counts();
        let draws = block.commands().iter().filter(|cmd| matches!(cmd, Command::Draw(_))).count();
        let counts = [block.commands().len(), vertices, textures, uniforms, draws, draws];
        let checked = |n| u32::try_from(n).map_err(|_| NC_E_OUT_OF_RANGE);
        let capacity = PoolCapacity {
            sets: checked(counts[5])?.checked_mul(4).ok_or(NC_E_OUT_OF_RANGE)?,
            images: checked(counts[2])?,
            uniforms: checked(counts[3])?,
        };
        Ok((counts, capacity))
    }

    /// Reserve the full command, owner and descriptor storage before any
    /// native allocation. A larger idle trace must not inflate a small replay.
    pub(super) fn reserve(counts: [usize; 6]) -> Result<Self, NcStatus> {
        let mut rows = Self::default();
        let oom = |_| NC_E_OUT_OF_MEMORY;
        rows.commands.try_reserve_exact(counts[0]).map_err(oom)?;
        rows.vertices.try_reserve_exact(counts[1]).map_err(oom)?;
        rows.textures.try_reserve_exact(counts[2]).map_err(oom)?;
        rows.uniforms.try_reserve_exact(counts[3]).map_err(oom)?;
        rows.layouts.try_reserve_exact(counts[4]).map_err(oom)?;
        rows.groups.try_reserve_exact(counts[5]).map_err(oom)?;
        Ok(rows)
    }

    /// Allocate all compatible and mixed layouts in one call. The initialized
    /// output is the exact storage bound during recording. No temporary ash Vec.
    pub(super) fn descriptors(&mut self, core: &Core, pool: &PoolAllocation) -> Result<(), String> {
        let count = self.layouts.len();
        if count == 0 || count > self.groups.capacity() || count > (pool.capacity.sets / 4) as usize {
            return Err("invalid Vulkan descriptor batch size".into());
        }
        self.groups.resize(count, [vk::DescriptorSet::null(); 4]);
        let info = vk::DescriptorSetAllocateInfo::default()
            .descriptor_pool(pool.raw)
            .set_layouts(self.layouts.as_flattened());
        let output = self.groups.as_flattened_mut();
        // SAFETY: The loaded device function receives two disjoint, initialized
        // arrays of 4 * count handles. Every layout is retained by its draw.
        // No raw output is used on failure and the pool owns every created set.
        unsafe { (core.device.fp_v1_0().allocate_descriptor_sets)(core.device.handle(), &info, output.as_mut_ptr()) }
            .result()
            .map_err(|error| core.failure("allocate graphics descriptor sets", error))?;
        self.layouts.clear();
        for command in &self.commands {
            let PreparedCommand::Draw(draw) = command else { continue };
            let [_, images, uniforms] = draw.bindings.ranges();
            let groups = &self.groups[draw.group];
            // Stack arrays borrow only for one synchronous update. Native
            // owners remain in the corresponding column until completion.
            for pair in &self.textures[images] {
                let SampledBinding { group, slot, sampler, .. } = pair;
                let view = pair.view.unwrap_or(pair.texture.native.view);
                let image = [vk::DescriptorImageInfo::default()
                    .image_view(view)
                    .image_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)];
                let sampled = [vk::DescriptorImageInfo::default().sampler(sampler.native.raw)];
                let writes = [
                    vk::WriteDescriptorSet::default()
                        .dst_set(groups[*group as usize])
                        .dst_binding(slot * 2)
                        .descriptor_type(vk::DescriptorType::SAMPLED_IMAGE)
                        .image_info(&image),
                    vk::WriteDescriptorSet::default()
                        .dst_set(groups[*group as usize])
                        .dst_binding(slot * 2 + 1)
                        .descriptor_type(vk::DescriptorType::SAMPLER)
                        .image_info(&sampled),
                ];
                // SAFETY: Both descriptors use this draw's matching layout.
                unsafe { core.device.update_descriptor_sets(&writes, &[]) };
            }
            for (group, slot, uniform, offset, len) in &self.uniforms[uniforms] {
                let buffer = [vk::DescriptorBufferInfo::default().buffer(uniform.allocation.raw).offset(*offset).range(*len)];
                let write = vk::WriteDescriptorSet::default()
                    .dst_set(groups[*group as usize])
                    .dst_binding(*slot)
                    .descriptor_type(vk::DescriptorType::UNIFORM_BUFFER)
                    .buffer_info(&buffer);
                // SAFETY: The buffer owner and admitted byte range are live.
                unsafe { core.device.update_descriptor_sets(&[write], &[]) };
            }
        }
        Ok(())
    }
}
