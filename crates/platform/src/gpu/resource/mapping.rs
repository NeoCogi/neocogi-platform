//! Isolated CPU mappings. Only a successful end publishes a buffer revision.
//! The map handle owns no storage, device borrow or native pointer.
use super::*;
use neocogi_com_sdk::{NcCopyFromBufferOffset, NcOutputWriter};
use std::ops::Range;

/// Bound map metadata including expired handles still held by the caller.
const MAX_MAPPINGS: usize = 1024;

/// A buffer holds a weak reference to this link. Ending a map destroys the link.
/// Dropping either public object disables it immediately, before table collection.
pub(super) struct Link {
    /// The exact public generation, independent of the retained vertex storage.
    source: Binding<IGpuBufferAbi>,
    /// Only the exclusive mapping receipt keeps this registration alive.
    registration: Weak<Registration>,
}
impl Link {
    /// Both objects must still be live to exclude new readers.
    pub(super) fn active(&self) -> bool {
        self.source.live() && self.registration.strong_count() != 0
    }
}

/// Scratch and any flushed bytes are charged for the duration of a single map.
pub(crate) struct Mapping<B: NativeResources> {
    /// Sole owner of the logical exclusion.
    link: Rc<Link>,
    /// Rechecked on every entry, including after final storage selection.
    domain: Rc<ResourceGroup<B>>,
    /// Absolute bounds, mode, initialization and flush policy.
    info: GpuMapInfo,
    /// The map-relative view, never lent to application code.
    scratch: Vec<u8>,
    /// A second interval snapshots explicit flushes in call order. Overlap
    /// overwrites the earlier snapshot without growing a span list.
    flushed: Option<Vec<u8>>,
    /// A streamed replacement clears omitted bytes at the first committed edit.
    streamed: bool,
    /// At least one nonempty implicit write or explicit flush.
    edited: bool,
    /// Actual scratch byte reservation, independent of physical buffer versions.
    _charge: ByteCharge,
}

/// Convert and check a map-relative interval before indexing or copying.
fn interval(offset: u64, len: usize, capacity: usize) -> Result<Range<usize>, NcStatus> {
    let start = usize::try_from(offset).map_err(|_| NC_E_OUT_OF_RANGE)?;
    let end = start.checked_add(len).filter(|&n| n <= capacity).ok_or(NC_E_OUT_OF_RANGE)?;
    Ok(start..end)
}

impl<B: NativeResources> Mapping<B> {
    /// Read and read-write mappings must have a synchronized view of the old contents.
    fn new(link: Rc<Link>, buffer: &BufferObject<B>, info: GpuMapInfo) -> Result<Self, NcStatus> {
        buffer.domain.ensure_open()?;
        buffer.ensure_unmapped()?;
        let update = buffer.info().update;
        if info.byte_len == 0 || (info.mode != GpuMapMode::Write && (info.invalidate != GpuInvalidate::Preserve || info.explicit_flush || info.unsynchronized))
        {
            return Err(NC_E_INVALID_ARG);
        }
        if update == GpuBufferUpdate::Device
            || (info.mode != GpuMapMode::Read && (update == GpuBufferUpdate::Static || !buffer.domain.permissions.write_resources))
        {
            return Err(RENDER_E_PERMISSION);
        }
        let len = usize::try_from(info.byte_len).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let range = interval(info.offset, len, buffer.contents().len())?;
        let count = len.checked_mul(1 + usize::from(info.explicit_flush)).ok_or(NC_E_OUT_OF_RANGE)?;
        let charge = buffer.owner.account().bytes(count)?;
        let mut scratch = zeroed(len)?;
        if info.invalidate == GpuInvalidate::Preserve {
            scratch.copy_from_slice(&buffer.contents()[range]);
        }
        let flushed = if info.explicit_flush {
            let mut snapshot = zeroed(len)?;
            snapshot.copy_from_slice(&scratch);
            Some(snapshot)
        } else {
            None
        };
        Ok(Self {
            link,
            domain: buffer.domain.clone(),
            info,
            scratch,
            flushed,
            streamed: update == GpuBufferUpdate::Streamed,
            edited: false,
            _charge: charge,
        })
    }
    /// The physical owner is reselected only when publication is requested.
    pub(crate) fn group(&self) -> &Rc<ResourceGroup<B>> {
        &self.domain
    }

    /// Revalidate live authority even for empty accesses and commits.
    fn check(&self, writing: bool) -> Result<(), NcStatus> {
        if !self.link.active() {
            return Err(RENDER_E_EXPIRED);
        }
        self.domain.ensure_open()?;
        if writing && (self.info.mode == GpuMapMode::Read || !self.domain.permissions.write_resources) {
            return Err(RENDER_E_PERMISSION);
        }
        Ok(())
    }

    /// Read staged changes at the caller's map-relative output offset.
    pub(crate) fn read(&self, mut output: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        self.check(false)?;
        if self.info.mode == GpuMapMode::Write {
            return Err(RENDER_E_PERMISSION);
        }
        let range = interval(output.offset(), output.capacity(), self.scratch.len())?;
        output.extend_from_slice(&self.scratch[range])
    }

    /// Edits to explicit maps remain invisible even to end until a flush.
    pub(crate) fn write(&mut self, input: NcCopyFromBufferOffset<'_, u8>) -> Result<(), NcStatus> {
        self.check(true)?;
        let bytes = input.as_slice();
        let range = interval(input.offset(), bytes.len(), self.scratch.len())?;
        if bytes.is_empty() {
            return Ok(());
        }
        if self.flushed.is_none() {
            if self.streamed && !self.edited {
                self.scratch.fill(0);
            }
            self.edited = true;
        }
        self.scratch[range].copy_from_slice(bytes);
        Ok(())
    }

    /// Freeze this interval now. Future writes cannot change a previous flush.
    pub(crate) fn flush(&mut self, offset: u64, byte_len: u64) -> Result<(), NcStatus> {
        self.check(true)?;
        let dest = self.flushed.as_mut().ok_or(RENDER_E_STATE)?;
        let range = interval(offset, usize::try_from(byte_len).map_err(|_| NC_E_OUT_OF_RANGE)?, dest.len())?;
        if range.is_empty() {
            return Ok(());
        }
        if self.streamed && !self.edited {
            dest.fill(0);
        }
        dest[range.clone()].copy_from_slice(&self.scratch[range]);
        self.edited = true;
        Ok(())
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Reclaim scratch on handle drop, group closure or lost buffer ownership.
    /// A live but expired mapping retains only the small table tombstone.
    pub(super) fn collect_maps(&mut self) {
        self.maps.collect();
        for (_, value) in self.maps.entries.values_mut() {
            if value.as_ref().is_some_and(|m| !m.link.active() || m.domain.ensure_open().is_err()) {
                *value = None;
            }
        }
    }
    /// Reserve scratch and table capacity before excluding other operations.
    pub(crate) fn begin_map(
        &mut self,
        identity: DriverIdentity,
        source: ComRef<'_, IGpuBufferAbi>,
        info: GpuMapInfo,
    ) -> Result<ComBox<IGpuMappingAbi>, NcStatus> {
        if self.maps.entries.len() >= MAX_MAPPINGS {
            return Err(RENDER_E_BUSY);
        }
        let lifetime = self.maps.registration();
        let registration = Rc::downgrade(&lifetime);
        let link = Rc::new(Link {
            source: self.buffers.binding(source)?,
            registration: registration.clone(),
        });
        let buffer = self.buffer(source)?;
        let mapping = Mapping::new(link.clone(), buffer, info)?;
        let handle: ComBox<IGpuMappingAbi> = ComBox::try_new(MapHandle { identity, _lifetime: lifetime })?;
        self.maps.reserve()?;
        self.buffer_mut(source)?.mapping = Rc::downgrade(&link);
        self.maps.install(handle.as_raw().object as usize, registration, Some(mapping));
        Ok(handle)
    }
    /// Validate the live receipt without invoking foreign callbacks.
    pub(crate) fn mapping(&mut self, map: ComRef<'_, IGpuMappingAbi>) -> Result<&mut Mapping<B>, NcStatus> {
        self.maps.get_mut(map)?.as_mut().ok_or(RENDER_E_EXPIRED)
    }
    /// End and cancellation both consume the mapping. The handle remains
    /// recognizable so a second call distinguishes expiry from a foreign owner.
    pub(crate) fn take_mapping(&mut self, map: ComRef<'_, IGpuMappingAbi>) -> Result<Mapping<B>, NcStatus> {
        let mapping = self.maps.get_mut(map)?.take().ok_or(RENDER_E_EXPIRED)?;
        mapping.check(false)?;
        Ok(mapping)
    }
    /// Recheck the source generation after context selection. Never hold a
    /// registration borrow or a mutable resource borrow across provider calls.
    pub(crate) fn commit_mapping(&mut self, mapping: Mapping<B>) -> Result<(), NcStatus> {
        let write = mapping.info.mode != GpuMapMode::Read;
        mapping.check(write)?;
        if !write || (!mapping.edited && mapping.info.invalidate == GpuInvalidate::Preserve) {
            return Ok(());
        }
        let key = &mapping.link.source;
        let entry = self
            .buffers
            .entries
            .get_mut(&key.object)
            .filter(|(marker, _)| Weak::ptr_eq(marker, &key.lifetime))
            .ok_or(RENDER_E_EXPIRED)?;
        let buffer = match &mut entry.1 {
            BufferEntry::Vertex(vertex) => self.vertices.storage_mut(vertex)?,
            BufferEntry::Other(buffer) => buffer,
        };
        same_domain(&mapping.domain, &buffer.domain)?;
        let data = mapping.flushed.as_deref().unwrap_or(&mapping.scratch);
        let old = buffer.content_key();
        buffer.commit_map(mapping.info, mapping.edited, data)?;
        self.invalidate_vertices(old);
        Ok(())
    }
}
