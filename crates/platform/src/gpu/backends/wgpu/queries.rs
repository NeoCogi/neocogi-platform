//! One render pass has one occlusion set. Its resolve buffer cannot also
//! be mapped on portable devices, so copy to a dedicated readback buffer.
use super::{Core, completion::ReadMap};
use std::rc::Rc;

/// One fresh set and its ordered staging copy, retained by prepared blocks.
pub(crate) struct QueryPool {
    /// Installed once on the pass descriptor.
    pub(super) set: wgpu::QuerySet,
    /// GPU-only resolve output.
    resolved: wgpu::Buffer,
    /// Read only after both the queue and the mapping callback finish.
    staging: wgpu::Buffer,
    /// wgpu may deliver the single mapping callback on another thread.
    mapped: ReadMap,
    /// One native allocation charge per contributing block occurrence.
    _storage: Vec<crate::gpu::budget::ByteCharge>,
}
impl QueryPool {
    /// Reserve all three objects under validation scopes before acquisition.
    pub(crate) fn new(
        core: Rc<Core>,
        count: u32,
        storage: Vec<crate::gpu::budget::ByteCharge>,
        batch: crate::gpu::feedback::Batch,
    ) -> Result<Rc<Self>, String> {
        if !batch.slots.is_empty() {
            return Err("transform feedback unavailable".into());
        }
        let size = u64::from(count) * wgpu::QUERY_SIZE as u64;
        if count > wgpu::QUERY_SET_MAX_QUERIES || size > core.device.limits().max_buffer_size {
            return Err("occlusion result exceeds adapter limits".into());
        }
        core.scoped(|| {
            let set = core.device.create_query_set(&wgpu::QuerySetDescriptor {
                label: Some("pass occlusion"),
                ty: wgpu::QueryType::Occlusion,
                count,
            });
            let buffer = |label, usage| {
                core.device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some(label),
                    size,
                    usage,
                    mapped_at_creation: false,
                })
            };
            let resolved = buffer("resolve occlusion", wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC);
            let staging = buffer("read occlusion", wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ);
            Ok(Rc::new(Self {
                set,
                resolved,
                staging,
                mapped: ReadMap::default(),
                _storage: storage,
            }))
        })
    }

    /// Encode the resolve. Scheduling waits until the executor actually submits this command buffer.
    pub(super) fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.resolve_query_set(&self.set, 0..self.set.count(), &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.staging, 0, self.staging.size());
    }
    /// Arm once even when several blocks share this pass.
    pub(super) fn start(&self) {
        self.mapped.start(&self.staging);
    }
    /// A failed earlier query cannot strand this pool on a discarded receipt.
    pub(super) fn pending(&self) -> bool {
        self.mapped.pending()
    }
}
impl Drop for QueryPool {
    fn drop(&mut self) {
        self.mapped.unmap(&self.staging);
    }
}
impl crate::gpu::query::Reader for QueryPool {
    fn bytes_per_slot() -> usize {
        2 * wgpu::QUERY_SIZE as usize
    }
    fn read(&self, words: &mut [u64]) -> Result<bool, String> {
        if !self.mapped.ready()? {
            return Ok(false);
        }
        let view = self.staging.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        for (word, bytes) in words.iter_mut().zip(view.as_chunks::<8>().0) {
            *word = u64::from_ne_bytes(*bytes);
        }
        drop(view);
        self.mapped.unmap(&self.staging);
        Ok(true)
    }
}
