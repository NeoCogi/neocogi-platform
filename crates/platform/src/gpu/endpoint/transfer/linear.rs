//! Linear writes into private versions. Preserve unchanged ranges on the GPU
//! even when alignment requires a small host-side edge repair.
use super::*;

/// A word-aligned upload. When the residues match, compact the edge
/// words side by side and copy the intervening bytes directly on the GPU.
pub(super) struct Patch {
    /// Physical destination including any zero tail.
    pub(super) span: Range<usize>,
    /// At most eight bytes for matching source and destination alignment.
    pub(super) bytes: Vec<u8>,
    /// Original source offset and aligned destination interior.
    #[cfg(feature = "wgpu")]
    pub(super) middle: Option<(usize, Range<usize>)>,
}

/// Only wgpu needs word-aligned copies. Different residues require
/// repacking the selected interval, never the whole old destination.
pub(super) fn patch<B: NativeResources, D: Driver<B>>(
    slot: &mut Option<Staging<B, D::Fence>>, driver: &mut D,
    input: &Rc<BufferVersion<B>>, offset: usize, old: &Rc<BufferVersion<B>>, range: Range<usize>,
) -> Result<Option<Patch>, RenderError> {
    let align = D::LINEAR_ALIGNMENT;
    if offset.is_multiple_of(align) && range.start.is_multiple_of(align) && range.len().is_multiple_of(align) {
        return Ok(None);
    }
    let low = range.start / align * align;
    let high = range.end.checked_next_multiple_of(align).ok_or(NC_E_OUT_OF_RANGE)?;
    let start = range.start.next_multiple_of(align);
    let end = range.end / align * align;
    let split = offset % align == range.start % align && start < end;
    let mut bytes = zeroed(high - low - if split { end - start } else { 0 })?;
    // Merge both lanes at once for a single boundary word. Never let a
    // complete replacement depend on the readiness of the previous head.
    let limit = high.min(old.byte_len());
    let first = low..(low + align).min(limit);
    if range.start != low || (high - low == align && range.end != limit) {
        let data = Staging::linear(slot, driver, old, first.clone())?;
        bytes[..data.len()].copy_from_slice(&data);
    }
    if high - low > align && range.end < limit {
        let data = Staging::linear(slot, driver, old, high - align..limit)?;
        let at = bytes.len() - align;
        bytes[at..at + data.len()].copy_from_slice(&data);
    }
    let mut fill = |part: Range<usize>, at: usize| -> Result<(), RenderError> {
        if !part.is_empty() {
            let from = offset + (part.start - range.start);
            let target = &mut bytes[at..at + part.len()];
            if !input.copy_input(from..from + part.len(), target) {
                target.copy_from_slice(&Staging::linear(slot, driver, input, from..from + part.len())?);
            }
        }
        Ok(())
    };
    if split {
        fill(range.start..start, range.start - low)?;
        fill(end..range.end, start - low)?;
    } else {
        fill(range.clone(), range.start - low)?;
    }
    Ok(Some(Patch {
        span: low..high, bytes,
        #[cfg(feature = "wgpu")]
        middle: split.then(|| (offset + (start - range.start), start..end)),
    }))
}

/// Preserve only if the patch leaves logical bytes untouched. The caller
/// has already established readiness for a partially covered destination.
pub(super) fn request<'a, B: NativeResources>(
    input: &'a BufferVersion<B>, offset: usize, old: &'a BufferVersion<B>, candidate: &'a BufferVersion<B>, range: Range<usize>,
) -> DirectCopy<'a, B> {
    DirectCopy {
        src: CopyStorage::Buffer(input), dst: CopyStorage::Buffer(candidate),
        offset, target: range.start, len: range.len(),
        #[cfg(feature = "wgpu")]
        middle: None,
        previous: (range.start != 0 || range.end < old.byte_len()).then_some(old),
    }
}

/// A physical driver must accept every validated linear command. Never
/// retry through the CPU if native preparation or submission fails.
pub(super) fn submit<B: NativeResources, D: Driver<B>>(
    driver: &mut D, state: &mut IssueState, request: DirectCopy<'_, B>,
) -> Result<D::Fence, RenderError> {
    driver.direct_copy(state, request)?.ok_or_else(|| RENDER_E_BACKEND.into())
}
