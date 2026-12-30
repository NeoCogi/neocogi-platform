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
    /// Position within a submission. This selects empty capacity only.
    pub(crate) ordinal: usize,
    /// Clears and draws keep their original order, including query boundaries.
    pub(super) commands: Vec<PreparedCommand>,
    /// Original vertex and instance bindings with their captured byte bases.
    pub(super) vertices: Vec<Vertex>,
    /// Sampled view owners, images, samplers and independent charges.
    pub(super) textures: Vec<SampledBinding>,
    /// User and private uniform buffers.
    pub(super) uniforms: Vec<Uniform>,
    /// Scratch for a single descriptor allocation in painter order.
    pub(super) layouts: Vec<Layouts>,
    /// Exactly four allocated handles for every draw.
    pub(super) groups: Vec<Groups>,
}

impl NativeRows {
    /// No native lifetime or resource identity may survive in parked storage.
    pub(crate) fn is_empty(&self) -> bool {
        self.commands.is_empty()
            && self.vertices.is_empty()
            && self.textures.is_empty()
            && self.uniforms.is_empty()
            && self.layouts.is_empty()
            && self.groups.is_empty()
    }

    /// Derive each column independently. A clear uses no bindings or descriptors.
    pub(super) fn counts(block: &Block) -> Result<([usize; 6], PoolCapacity), NcStatus> {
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

    /// Exact typed shape for cache matching and charging actual capacity.
    pub(super) fn capacities(&self) -> [usize; 6] {
        [
            self.commands.capacity(),
            self.vertices.capacity(),
            self.textures.capacity(),
            self.uniforms.capacity(),
            self.layouts.capacity(),
            self.groups.capacity(),
        ]
    }

    /// Include all six array headers once, plus the native elements.
    pub(super) fn bytes(counts: [usize; 6]) -> Option<usize> {
        let units = [
            size_of::<PreparedCommand>(),
            size_of::<Vertex>(),
            size_of::<SampledBinding>(),
            size_of::<Uniform>(),
            size_of::<Layouts>(),
            size_of::<Groups>(),
        ];
        counts
            .into_iter()
            .zip(units)
            .try_fold(size_of::<Self>(), |bytes, (n, unit)| bytes.checked_add(n.checked_mul(unit)?))
    }

    /// Reserve the full command, owner and descriptor storage before any
    /// native allocation. A larger idle trace must not inflate a small replay.
    pub(super) fn reserve(source: &PendingCharge, counts: [usize; 6]) -> Result<(PendingCharge, Self), NcStatus> {
        let requested = Self::bytes(counts).ok_or(NC_E_OUT_OF_RANGE)?;
        let (mut rows, mut charge) = source.native_rows(requested, |rows| rows.capacities() == counts)?;
        debug_assert!(rows.is_empty());
        let oom = |_| NC_E_OUT_OF_MEMORY;
        rows.commands.try_reserve_exact(counts[0]).map_err(oom)?;
        rows.vertices.try_reserve_exact(counts[1]).map_err(oom)?;
        rows.textures.try_reserve_exact(counts[2]).map_err(oom)?;
        rows.uniforms.try_reserve_exact(counts[3]).map_err(oom)?;
        rows.layouts.try_reserve_exact(counts[4]).map_err(oom)?;
        rows.groups.try_reserve_exact(counts[5]).map_err(oom)?;
        let actual = Self::bytes(rows.capacities()).ok_or(NC_E_OUT_OF_RANGE)?;
        if actual != requested {
            charge.resize_unique(actual)?;
        }
        Ok((charge, rows))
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

impl Drop for PreparedData {
    /// Called only after the final prepared owner releases this occurrence.
    /// The cache never observes an occupied row, even during native deletion.
    fn drop(&mut self) {
        let mut rows = std::mem::take(&mut self.rows);
        rows.commands.clear();
        rows.vertices.clear();
        rows.textures.clear();
        rows.uniforms.clear();
        rows.layouts.clear();
        rows.groups.clear();
        if let Some(storage) = self.storage.take() {
            storage.park_native(rows);
        }
    }
}

/// Report target-specific layout and exercise real typed, empty allocations.
/// No Vulkan device or driver handle is needed to validate these charges.
#[cfg(test)]
#[test]
fn native_row_sizes_and_two_reusable_shapes_share_the_pending_ceiling() {
    let clear = NativeRows::bytes([1000, 0, 0, 0, 0, 0]).unwrap();
    let uniform = NativeRows::bytes([1000, 0, 0, 2000, 1000, 1000]).unwrap();
    let sampled = NativeRows::bytes([1000, 1000, 1000, 0, 1000, 1000]).unwrap();
    eprintln!(
        "Vulkan native bytes per draw {}, command {}, vertex {}, sampled {}, uniform {}, layouts {}, sets {}, headers {}. For 1000 commands clear {clear}, two uniforms {uniform}, vertex and image {sampled}.",
        size_of::<PreparedDraw>(),
        size_of::<PreparedCommand>(),
        size_of::<Vertex>(),
        size_of::<SampledBinding>(),
        size_of::<Uniform>(),
        size_of::<Layouts>(),
        size_of::<Groups>(),
        size_of::<NativeRows>(),
    );
    assert_eq!(clear, size_of::<NativeRows>() + 1000 * size_of::<PreparedCommand>());
    assert_eq!(uniform - clear, 1000 * (2 * size_of::<Uniform>() + size_of::<Layouts>() + size_of::<Groups>()));
    assert_eq!(
        sampled - clear,
        1000 * (size_of::<Vertex>() + size_of::<SampledBinding>() + size_of::<Layouts>() + size_of::<Groups>())
    );
    assert_eq!(NativeRows::bytes([usize::MAX; 6]), None);

    let shape = [3, 2, 1, 4, 2, 2];
    let bytes = NativeRows::bytes(shape).unwrap();
    let account = crate::gpu::budget::Account::new(RenderBudget {
        pending_bytes: (1 + 3 * bytes) as u64,
        ..Default::default()
    })
    .unwrap();
    let source = account.pending(1).unwrap();
    let live = [(); 3].map(|()| NativeRows::reserve(&source, shape).unwrap());
    assert_eq!(NativeRows::reserve(&source, shape).err(), Some(NC_E_OUT_OF_RANGE));
    let pointers = live.each_ref().map(|(_, rows)| rows.uniforms.as_ptr());
    for (charge, rows) in live {
        assert!(rows.is_empty());
        assert_eq!(rows.capacities(), shape);
        charge.park_native(rows);
    }
    assert_eq!(account.pending_bytes(), 1);
    assert_eq!(account.idle_bytes(), (2 * bytes) as u64);
    let reused = [(); 2].map(|()| NativeRows::reserve(&source, shape).unwrap());
    assert_eq!(account.idle_bytes(), 0);
    assert_eq!(reused.each_ref().map(|(_, rows)| rows.uniforms.as_ptr()), [pointers[2], pointers[1]]);
    for (charge, rows) in reused {
        charge.park_native(rows);
    }
    let pressure = account.pending(3 * bytes).unwrap();
    assert_eq!(account.idle_bytes(), 0);
    drop(pressure);
    let (charge, rows) = NativeRows::reserve(&source, [1, 0, 0, 0, 0, 0]).unwrap();
    assert_eq!(rows.capacities(), [1, 0, 0, 0, 0, 0]);
    assert_eq!(account.pending_bytes(), 1 + NativeRows::bytes(rows.capacities()).unwrap() as u64);
    drop((rows, charge, source));
    assert_eq!(account.pending_bytes(), 0);
}
