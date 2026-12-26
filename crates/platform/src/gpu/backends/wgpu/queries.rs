//! One render pass has one occlusion set. Its resolve buffer cannot also
//! be mapped on portable devices, so copy to a dedicated readback buffer.
use super::Core;
use std::{
    rc::Rc,
    sync::{Arc, OnceLock},
};

/// One fresh set and its ordered staging copy, retained by prepared blocks.
pub(crate) struct QueryPool {
    /// Installed once on the pass descriptor.
    pub(super) set: wgpu::QuerySet,
    /// GPU-only resolve output.
    resolved: wgpu::Buffer,
    /// Read only after both the queue and the mapping callback finish.
    staging: wgpu::Buffer,
    /// wgpu may deliver the single mapping callback on another thread.
    mapped: Arc<OnceLock<Result<(), wgpu::BufferAsyncError>>>,
    /// One native allocation charge per contributing resource group occurrence.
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
                mapped: Arc::default(),
                _storage: storage,
            }))
        })
    }

    /// Queue resolve and mapping after the render pass in the same command buffer.
    pub(super) fn resolve(&self, encoder: &mut wgpu::CommandEncoder) {
        encoder.resolve_query_set(&self.set, 0..self.set.count(), &self.resolved, 0);
        encoder.copy_buffer_to_buffer(&self.resolved, 0, &self.staging, 0, self.staging.size());
        let mapped = self.mapped.clone();
        encoder.map_buffer_on_submit(&self.staging, wgpu::MapMode::Read, .., move |result| {
            let _ = mapped.set(result);
        });
    }
}
impl crate::gpu::query::Reader for QueryPool {
    fn bytes_per_slot() -> usize {
        2 * wgpu::QUERY_SIZE as usize
    }
    fn read(&self, words: &mut [u64]) -> Result<bool, String> {
        let Some(mapped) = self.mapped.get() else { return Ok(false) };
        mapped.as_ref().map_err(|e| e.to_string())?;
        let view = self.staging.slice(..).get_mapped_range().map_err(|e| e.to_string())?;
        for (word, bytes) in words.iter_mut().zip(view.as_chunks::<8>().0) {
            *word = u64::from_ne_bytes(*bytes);
        }
        drop(view);
        self.staging.unmap();
        Ok(true)
    }
}
