//! Contiguous storage for one lowered block. No borrowed group entries escape construction.
use super::*;
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};

/// Captured vertex stream and byte base used at pass encoding.
type Vertex = (u32, Rc<Buffer>, u64);
/// Slot and stage are needed only while creating groups. Keep just owners afterward.
type Sample = (Rc<Image>, Rc<Sampler>, BackingCharge);

/// Clear commands and their group handles before releasing the referenced resources.
/// Only empty vectors are eligible for the account's two reusable records.
#[derive(Default)]
pub(crate) struct NativeRows {
    /// Position within a submission. This selects empty capacity only.
    pub(crate) ordinal: usize,
    /// Painter order, one record per logical command including clears.
    pub(super) commands: Vec<PreparedCommand>,
    /// The only binding range accessed again during pass encoding.
    vertices: Vec<Vertex>,
    /// Each import keeps its own accounting receipt.
    textures: Vec<Sample>,
    /// Offset and length were already captured by the bind group.
    uniforms: Vec<Rc<Buffer>>,
}

impl NativeRows {
    /// The idle account must never own a resource or a charge.
    pub(crate) fn is_empty(&self) -> bool {
        self.commands.is_empty() && self.vertices.is_empty() && self.textures.is_empty() && self.uniforms.is_empty()
    }

    /// Exact native types and all four array headers.
    fn bytes(counts: [usize; 4]) -> Result<usize, NcStatus> {
        let widths = [size_of::<PreparedCommand>(), size_of::<Vertex>(), size_of::<Sample>(), size_of::<Rc<Buffer>>()];
        counts.into_iter().zip(widths).try_fold(size_of::<Self>(), |sum, (count, width)| {
            count.checked_mul(width).and_then(|bytes| sum.checked_add(bytes)).ok_or(NC_E_OUT_OF_RANGE)
        })
    }

    /// Exact layout compatibility avoids retaining an oversized sibling array.
    fn capacities(&self) -> [usize; 4] {
        [
            self.commands.capacity(),
            self.vertices.capacity(),
            self.textures.capacity(),
            self.uniforms.capacity(),
        ]
    }

    /// Precharge before allocation. Reconcile unavoidable allocator excess
    /// before capturing a single native owner or creating a bind group.
    pub(super) fn reserve(block: &Block) -> Result<(Self, PendingCharge), NcStatus> {
        let [vertices, textures, uniforms] = block.binding_counts();
        let counts = [block.commands().len(), vertices, textures, uniforms];
        let (mut rows, mut charge) = block
            .retain_capacity()
            .native_rows(Self::bytes(counts)?, |entry| entry.capacities() == counts)?;
        if rows.capacities() != counts {
            rows.commands.try_reserve_exact(counts[0]).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            rows.vertices.try_reserve_exact(vertices).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            rows.textures.try_reserve_exact(textures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            rows.uniforms.try_reserve_exact(uniforms).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            charge.resize_unique(Self::bytes(rows.capacities())?)?;
        }
        Ok((rows, charge))
    }

    /// The checked vertex interval is the only dynamic binding metadata a draw needs.
    pub(super) fn vertices(&self, draw: &PreparedDraw) -> &[Vertex] {
        &self.vertices[draw.vertices.start as usize..draw.vertices.end as usize]
    }

    /// Capture fully owned columns before lending any entry to the device.
    pub(super) fn draw(
        &mut self,
        executor: &mut Executor,
        draw: &Draw<'_>,
        signature: Signature,
        outputs: &[crate::gpu::blit::PassImages<Image>],
    ) -> Result<PreparedDraw, String> {
        let mut preparation = Preparation { executor };
        let pipeline = draw.pipeline.native(PipelineKey::new(signature, draw), &mut preparation)?;
        let textures = self.textures.len();
        for binding in draw.textures {
            self.textures.push((
                binding.texture.native(&mut preparation, outputs)?,
                binding.sampler.native(&mut preparation)?,
                binding.texture.receipt(),
            ));
        }
        let uniforms = self.uniforms.len();
        for binding in draw.uniforms {
            self.uniforms.push(binding.data.native(&mut preparation)?);
        }
        let start = self.vertices.len();
        for binding in draw.vertex_buffers {
            self.vertices.push((binding.slot, binding.buffer.native(&mut preparation)?, binding.offset));
        }
        let index = if let Some(binding) = &draw.index {
            Some((
                binding.buffer.native(&mut preparation)?,
                if binding.format == IndexFormat::U16 {
                    wgpu::IndexFormat::Uint16
                } else {
                    wgpu::IndexFormat::Uint32
                },
            ))
        } else {
            None
        };
        let group = |ordinal| {
            make_group(
                &executor.core.device,
                &pipeline,
                ordinal,
                draw,
                &self.textures[textures..],
                &self.uniforms[uniforms..],
            )
        };
        let groups = [group(0)?, group(1)?, group(2)?, group(3)?];
        // This command account is capped at 64 MiB. Even single-byte
        // records cannot produce an offset greater than u32::MAX.
        Ok(PreparedDraw {
            pipeline,
            vertices: start as u32..self.vertices.len() as u32,
            index,
            groups,
            range: draw.range,
            viewport: draw.viewport,
            clip: draw.clip,
        })
    }
}

/// The pipeline caches only groups with an empty layout. Every nonempty
/// group borrows the exact initialized suffix for this draw.
fn make_group(
    device: &wgpu::Device,
    pipeline: &Pipeline,
    ordinal: usize,
    draw: &Draw<'_>,
    textures: &[Sample],
    uniforms: &[Rc<Buffer>],
) -> Result<wgpu::BindGroup, String> {
    if let Some(group) = &pipeline.empty[ordinal] {
        return Ok(group.clone());
    }
    let group = ordinal as u32;
    let layout = &pipeline.groups[ordinal];
    if group.is_multiple_of(2) {
        let pairs = draw.textures.iter().zip(textures).filter(|(binding, _)| texture_group(binding.stage) == group);
        let entries = pairs.flat_map(|(binding, (texture, sampler, _))| {
            [
                wgpu::BindGroupEntry {
                    binding: binding.slot * 2,
                    resource: wgpu::BindingResource::TextureView(&texture.view),
                },
                wgpu::BindGroupEntry {
                    binding: binding.slot * 2 + 1,
                    resource: wgpu::BindingResource::Sampler(&sampler.raw),
                },
            ]
        });
        const PAIRS: usize = crate::render::shader::BindingLimits::MAX.textures as usize;
        create_group::<{ PAIRS * 2 }>(device, layout, entries)
    } else {
        let values = draw.uniforms.iter().zip(uniforms).filter(|(binding, _)| uniform_group(binding.stage) == group);
        let entries = values.map(|(binding, native)| wgpu::BindGroupEntry {
            binding: binding.slot,
            resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                buffer: &native.raw,
                offset: binding.data.offset(),
                size: NonZeroU64::new(binding.data.byte_len()),
            }),
        });
        const UNIFORMS: usize = crate::render::shader::BindingLimits::MAX.uniforms as usize + 1;
        create_group::<UNIFORMS>(device, layout, entries)
    }
}

/// Borrow a short-lived, bounded descriptor array. No placeholder references,
/// heap scratch, or borrowed entries survive the native creation call.
fn create_group<'a, const N: usize>(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    mut entries: impl Iterator<Item = wgpu::BindGroupEntry<'a>>,
) -> Result<wgpu::BindGroup, String> {
    let first = entries.next().ok_or("missing reflected binding")?;
    let mut scratch: [wgpu::BindGroupEntry<'a>; N] = std::array::from_fn(|_| first.clone());
    let mut used = 1;
    for entry in entries {
        *scratch.get_mut(used).ok_or("binding count exceeds the stage profile")? = entry;
        used += 1;
    }
    Ok(device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("neocogi.gpu.bindings"),
        layout,
        entries: &scratch[..used],
    }))
}

impl PreparedBlock {
    /// An independent reader or test snapshot can still own a completed block.
    /// Cache only a unique lowering after all queue and map proofs.
    pub(super) fn recycle(self) {
        if let Ok(data) = Rc::try_unwrap(self.0) {
            let mut rows = data.rows;
            rows.commands.clear();
            rows.vertices.clear();
            rows.textures.clear();
            rows.uniforms.clear();
            data.native.park_native(rows);
        }
    }
}

/// Headers and every occurrence of each column are paid exactly once.
#[test]
fn native_capacity_charges_the_physical_types_and_rejects_overflow() {
    let bytes = size_of::<NativeRows>() + size_of::<PreparedCommand>() + 2 * size_of::<Vertex>() + 3 * size_of::<Sample>() + 4 * size_of::<Rc<Buffer>>();
    assert_eq!(NativeRows::bytes([1, 2, 3, 4]), Ok(bytes));
    for i in 0..4 {
        let mut counts = [0; 4];
        counts[i] = usize::MAX;
        assert_eq!(NativeRows::bytes(counts), Err(NC_E_OUT_OF_RANGE));
    }
}
