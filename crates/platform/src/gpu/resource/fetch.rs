//! Bounded device cache of aligned, converted and divisor-expanded streams.
//! Neither a strong nor a weak pointer to an upload slot can be kept here.
//! Both would prevent the owner from reusing an otherwise idle slot.
use super::*;
use crate::gpu::{command::VertexBinding, vertex::DIRECT_INSTANCE};

/// One entry per recent source span and immutable layout. The cache is a
/// performance optimization. Recorded commands independently own their bytes.
pub(super) struct Converted<B: NativeResources> {
    /// The registration generation identifies all field, format and divisor choices.
    pipeline: Weak<Handle<IGpuPipelineAbi>>,
    /// Physical slot within this pipeline.
    slot: u32,
    /// Constants are independent of any user buffer.
    source: Option<Span>,
    /// Dense records starting at zero. A larger prefix serves smaller draws.
    buffer: Rc<BufferVersion<B>>,
}

/// The same storage can provide several distinct subarrays at the same offset.
#[derive(Clone, Copy, Eq, PartialEq)]
struct Span {
    /// Includes the revision even for an in-place write.
    key: ContentKey,
    /// First record's byte base.
    offset: u64,
    /// Number of complete records in the binding.
    records: u32,
}

impl<B: NativeResources> Converted<B> {
    /// Removed before charging unrelated work on the next collection.
    pub(super) fn live(&self) -> bool {
        self.pipeline.strong_count() != 0
    }
}

/// Prune on logical replacement or last vertex registration drop. Native
/// retirement and spare-slot lifetimes are independent of this decision.
pub(super) fn discard<B: NativeResources>(cache: &mut Vec<Converted<B>>, old: ContentKey) {
    cache.retain(|entry| entry.source.is_none_or(|span| span.key != old));
}

impl<B: NativeResources> ResourceManager<B> {
    /// Called after a successful revision change. Already recorded commands
    /// retain their own converted versions, independently of this cache.
    pub(crate) fn invalidate_vertices(&mut self, old: ContentKey) {
        discard(&mut self.converted, old);
    }

    /// Called only for nonempty work, after every logical span and binding
    /// has been validated. The fast path never visits the cache.
    pub(crate) fn prepare_vertices(
        &mut self,
        core: &Rc<B::Core>,
        account: &Rc<Account>,
        pipeline: &Weak<Handle<IGpuPipelineAbi>>,
        input: &crate::gpu::vertex::Input,
        streams: &mut [VertexBinding<B>],
        instances: u32,
    ) -> Result<Option<VertexBinding<B>>, NcStatus> {
        // Conversion may replace only this draw’s bindings. The caller owns
        // the reserved tail for the optional, trailing constant stream.
        let mut constant = None;
        // At most one new entry per physical slot. Keep the live cache intact
        // until every stream, including a possible constant stream, succeeds.
        let mut additions = Vec::new();
        for (index, layout) in input.layouts.iter().copied().enumerate() {
            let bound = streams.get(index);
            let logical = input.logical.get(index);
            let packed = logical.is_none() || input.packed & (1 << layout.slot) != 0;
            let divisor = match logical.map(|v| v.step) {
                Some(GpuStepMode::Instance { divisor }) if !DIRECT_INSTANCE => divisor,
                _ => 1,
            };
            if !packed && divisor == 1 && bound.is_some_and(|b| b.offset.is_multiple_of(4)) {
                continue;
            }
            let stride = logical.map_or(0, |v| v.stride as usize);
            let records = match logical.map(|v| v.step) {
                Some(GpuStepMode::Vertex) => bound.unwrap().records,
                Some(GpuStepMode::Instance { divisor }) if DIRECT_INSTANCE => instances.div_ceil(divisor),
                _ => instances,
            };
            let source = bound.map(|b| Span {
                key: b.buffer.key,
                offset: b.offset,
                records: b.records,
            });
            let len = (records as usize)
                .checked_mul(layout.stride as usize)
                .filter(|len| *len <= MAX_BUFFER_BYTES)
                .ok_or(NC_E_OUT_OF_RANGE)?;
            let found = self
                .converted
                .iter()
                .position(|e| e.slot == layout.slot && e.pipeline.ptr_eq(pipeline) && e.source == source);
            let buffer = if let Some(j) = found.filter(|&j| self.converted[j].buffer.bytes.len() >= len) {
                #[cfg(any(test, feature = "test-support"))]
                crate::gpu::testing::derived::record(|work| work.conversion_hits += 1);
                self.converted[j].buffer.clone()
            } else {
                // Grow only the missing suffix. Published prefixes may still be
                // in flight and keep their own independent native receipts.
                let previous = found.map(|j| &self.converted[j].buffer);
                additions.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
                let charge = account.linear(len, false, false)?;
                let mut bytes = zeroed(len)?;
                let mut skip = 0;
                if let Some(old) = previous {
                    skip = old.bytes.len();
                    bytes[..skip].copy_from_slice(old.bytes.as_slice());
                }
                let src = bound.map_or(&[][..], |v| &self.writers.bytes(&v.buffer)[v.offset as usize..]);
                let first = skip / layout.stride as usize;
                if packed {
                    input.convert(layout, src, stride, divisor as usize, first, &mut bytes[skip..]);
                } else {
                    // Rebase misaligned addresses or repeat whole direct records.
                    for (i, out) in bytes[skip..].chunks_exact_mut(stride).enumerate() {
                        let start = (first + i) / divisor as usize * stride;
                        out.copy_from_slice(&src[start..start + stride]);
                    }
                }
                #[cfg(any(test, feature = "test-support"))]
                crate::gpu::testing::derived::record(|work| {
                    work.conversions += 1;
                    work.converted_bytes += (len - skip) as u64;
                    work.conversion_prefix_bytes += skip as u64;
                });
                let buffer = Rc::new(BufferVersion::linear(
                    core,
                    self.content_key()?,
                    LinearRole::Buffer(GpuBufferUsage::VERTEX),
                    false,
                    VersionBytes::Owned(bytes),
                    charge,
                ));
                additions.push(Converted {
                    pipeline: pipeline.clone(),
                    slot: layout.slot,
                    source,
                    buffer: buffer.clone(),
                });
                buffer
            };
            let vertex = VertexBinding {
                source: bound.map(|v| v.buffer.clone()),
                slot: layout.slot,
                buffer,
                offset: 0,
                records,
            };
            if let Some(dest) = streams.get_mut(index) {
                *dest = vertex;
            } else {
                debug_assert_eq!(index, streams.len());
                constant = Some(vertex);
            }
        }
        if !additions.is_empty() {
            self.converted.try_reserve(additions.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            for entry in additions {
                if let Some(i) = self
                    .converted
                    .iter()
                    .position(|e| e.slot == entry.slot && e.pipeline.ptr_eq(pipeline) && e.source == entry.source)
                {
                    self.converted[i] = entry;
                } else {
                    if self.converted.len() == 64 {
                        self.converted.remove(0);
                    }
                    self.converted.push(entry);
                }
            }
        }
        Ok(constant)
    }
}
