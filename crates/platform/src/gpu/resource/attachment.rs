//! Attachment identity is independent of the COM handle, surface and individual images.
//! Only the issuing device can advance a storage revision.
use super::*;
use neocogi_com_sdk::ComOption;

#[com_object(persist = false, interfaces(IRenderAttachment))]
/// A public token grants host access and keeps its registration live.
struct AttachmentHandle {
    /// Stable physical device identity.
    identity: DriverIdentity,
    /// Released independently of the target's storage reference.
    _handle: Rc<Handle<IRenderAttachmentAbi>>,
}
impl IRenderDriverBound for AttachmentHandle {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderAttachment for AttachmentHandle {}

/// Private family, independent of the public attachment registration.
pub(crate) enum ImageStorage {}

/// Targets and staged writes retain storage independently of the public shell.
pub(crate) type Attachment = Rc<Handle<ImageStorage>>;

/// One physical D2 image per selected mip and slice. Every accepted
/// render produces a fresh immutable image. A load reuses the previous
/// image as a source, never as the destination of an in-place edit.
pub(crate) struct Plane<I> {
    /// Selected dimensions, including the reduced dimensions at this mip.
    pub(crate) size: Size,
    /// First byte of this plane in the tightly packed texture.
    pub(crate) offset: usize,
    /// None before initialization or after a discard.
    pub(crate) image: Option<Rc<I>>,
    /// Packed images can stay live for only one of their two aspects.
    /// Color images use image presence alone.
    pub(crate) stored: crate::gpu::blit::Aspects,
    /// Queued work and old exports can pin at most three physical versions.
    slots: [Weak<I>; 3],
    /// Scratch count for admission, reset when staging each new batch.
    pub(crate) planned: u8,
}

/// Canonical payload shared by all exports of a complete multi-plane revision.
/// Single-level D2 continues to carry the native image without a download.
pub(crate) struct Snapshot {
    /// Storage identity and revision. A write to any plane advances this key.
    pub(crate) key: ContentKey,
    /// Logical descriptor with only the requested export usages.
    pub(crate) desc: GpuTextureDesc,
    /// Mips in ascending order, then slices in ascending layer or face order.
    pub(crate) bytes: Vec<u8>,
}

/// The mutable head belongs only to the device. Disjoint writes into a
/// storage share one revision and keep every unselected plane unchanged.
pub(crate) struct Contents<B: NativeResources> {
    /// Immutable allocation and export contract.
    pub(crate) desc: GpuAttachmentDesc,
    /// Monotonically advances even if all written planes are discarded.
    pub(crate) key: ContentKey,
    /// Dense metadata only. Native allocation waits until the first write.
    pub(crate) planes: Vec<Plane<B::Image>>,
    /// Limit whole-texture copies, including older exports and sampled views.
    pub(crate) snapshots: [Weak<Snapshot>; 3],
}

/// A selected subresource can share its storage with another color.
pub(crate) struct Selection {
    /// Strong identity independent of the caller's attachment handle.
    pub(crate) storage: Attachment,
    /// Unique plane within that storage, checked at target creation.
    pub(crate) plane: usize,
}

/// A preflight for one storage, indexed by logical color location.
pub(crate) struct Write<'a, B: NativeResources> {
    /// Exclusive from admission to acceptance.
    contents: &'a mut Contents<B>,
    /// Each active entry contains a plane index and a free physical slot.
    slots: [Option<(usize, usize)>; 4],
    /// Checked before any native command can run.
    revision: u64,
}
/// Stencil-only targets use a private packed allocation with no exported
/// depth or sample access. Account for up to eight bytes per pixel on
/// devices whose physical depth precision is opaque.
fn layout(mut desc: GpuTextureDesc) -> GpuTextureDesc {
    if desc.format == GpuTextureFormat::Stencil8 {
        desc.format = GpuTextureFormat::Depth32FloatStencil8;
    }
    desc
}

impl<B: NativeResources> Contents<B> {
    /// Allocate metadata only after descriptor admission bounds every axis.
    fn new(desc: GpuAttachmentDesc, key: ContentKey) -> Result<Self, NcStatus> {
        let mut planes = Vec::new();
        for level in layout(desc.texture).levels()? {
            let [width, height, depth] = level.extent;
            planes.try_reserve_exact(depth as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
            for z in 0..depth {
                planes.push(Plane {
                    size: Size {
                        width: width as i32,
                        height: height as i32,
                    },
                    offset: (level.offset + level.slice * u64::from(z)) as usize,
                    image: None,
                    stored: Default::default(),
                    slots: Default::default(),
                    planned: 0,
                });
            }
        }
        Ok(Self {
            desc,
            key,
            planes,
            snapshots: Default::default(),
        })
    }

    /// A volume shrinks in all three dimensions. Cubes and arrays keep
    /// the same number of faces or layers at every mip.
    fn plane(&self, mip: u32, layer: u32) -> Result<usize, NcStatus> {
        let d = self.desc.texture;
        if layer >= d.level_extent(mip)?[2] {
            return Err(NC_E_OUT_OF_RANGE);
        }
        Ok(layout(d).levels()?.take(mip as usize).map(|l| l.extent[2] as usize).sum::<usize>() + layer as usize)
    }

    /// No head changes until every participating storage has reserved
    /// every selected plane and the renderer has accepted the whole pass.
    fn write(&mut self, selected: [Option<usize>; 4]) -> Result<Write<'_, B>, NcStatus> {
        let revision = self.key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let mut slots = [None; 4];
        for (i, plane) in selected.into_iter().enumerate() {
            if let Some(index) = plane {
                let slot = self.planes[index].slots.iter().position(|v| v.strong_count() == 0).ok_or(RENDER_E_BUSY)?;
                slots[i] = Some((index, slot));
            }
        }
        Ok(Write { contents: self, slots, revision })
    }
}

impl<B: NativeResources> Write<'_, B> {
    /// A failed implicit-source blit has a live private write but cannot
    /// publish its data. Only its weak occupancy is externally relevant.
    pub(crate) fn retain_slots(self, images: &crate::gpu::blit::Images<B::Image>) {
        for (i, slot) in self.slots.into_iter().enumerate() {
            if let Some((index, slot)) = slot {
                self.contents.planes[index].slots[slot] = Rc::downgrade(images[i].as_ref().expect("validated attachment set"));
            }
        }
    }
    /// Advance the single depth/stencil plane once. Discarded aspects
    /// cannot be loaded even if the other aspect pins the physical image.
    pub(crate) fn accept_depth(self, image: Option<Rc<B::Image>>, stored: crate::gpu::blit::Aspects) {
        let (index, _) = self.slots[0].expect("validated depth or stencil plane");
        self.contents.planes[index].stored = stored;
        let store = if stored.any() { GpuStore::Store } else { GpuStore::Discard };
        self.accept(&[image, None, None, None], [store; 4]);
    }

    /// Infallible after preflight. No intervening observer can see only
    /// some of the writes to this revision.
    pub(crate) fn accept(self, images: &crate::gpu::blit::Images<B::Image>, stores: [GpuStore; 4]) -> crate::gpu::blit::Images<B::Image> {
        // The caller can defer final release until the proof is registered.
        let mut previous: crate::gpu::blit::Images<B::Image> = Default::default();
        for (i, slot) in self.slots.into_iter().enumerate() {
            if let Some((index, slot)) = slot {
                let image = images[i].as_ref().expect("validated attachment set");
                let plane = &mut self.contents.planes[index];
                plane.slots[slot] = Rc::downgrade(image);
                previous[i] = std::mem::replace(&mut plane.image, (stores[i] == GpuStore::Store).then(|| image.clone()));
            }
        }
        self.contents.key.revision = self.revision;
        previous
    }
}

/// Validated target identity. A surface and all its sealed blocks share this
/// immutable selection without keeping the source provider alive.
pub(crate) struct Target {
    /// Selected extent, occupied slots and physical attachment formats.
    pub(crate) info: GpuTargetInfo,
    /// Physical storages indexed by shader location, including holes.
    pub(crate) colors: [Option<Selection>; 4],
    /// Single backing plane for depth, stencil or both aspects.
    pub(crate) depth: Option<Selection>,
}
impl Target {
    /// Validate a transfer selector before touching any version or queue.
    pub(crate) fn color(&self, point: GpuAttachmentPoint) -> Result<&Selection, NcStatus> {
        let GpuAttachmentPoint::Color(slot) = point else {
            return Err(NC_E_INVALID_ARG);
        };
        self.colors.get(slot as usize).and_then(Option::as_ref).ok_or(NC_E_INVALID_ARG)
    }
    /// A blit touches exactly one selected plane at each end. Depth and
    /// stencil share a storage selection and validate their aspects later.
    pub(crate) fn blit_plane(&self, point: GpuAttachmentPoint) -> Result<&Selection, NcStatus> {
        match point {
            GpuAttachmentPoint::Color(_) => self.color(point),
            _ => self.depth.as_ref().ok_or(NC_E_INVALID_ARG),
        }
    }
    /// Only occupied slots can receive fragment outputs.
    pub(crate) fn mask(&self) -> u8 {
        crate::gpu::blit::color_mask(&self.colors)
    }
}
/// Shared descriptor validation for host creation and capability queries.
/// Only known writers can create an allocation with transfer destinations.
pub(crate) fn validate(desc: GpuAttachmentDesc, limits: &GpuLimits, color: Option<crate::gpu::native::AttachmentLimits>) -> Result<(), NcStatus> {
    let d = desc.texture;
    if desc.samples == 0 || !d.usage.valid() || d.update != GpuTextureUpdate::Device || !d.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
        return Err(NC_E_INVALID_ARG);
    }
    let bytes = layout(d).texture_bytes(limits.max_texture_bytes)?;
    let color = color.ok_or(RENDER_E_UNSUPPORTED)?;
    if desc.samples != 1 {
        let info = d.format.info()?;
        // Color storage also retains its single-sample resolve. Depth and
        // stencil are transient and cannot be loaded or copied.
        // GL retains a complete single-sample framebuffer alongside
        // its renderbuffers, including a separate depth plane.
        let planes = if info.color_renderable || cfg!(any(feature = "glow", feature = "webgl")) {
            5
        } else {
            4
        };
        if desc.samples != 4
            || limits.max_samples < 4
            || d.dimension != GpuTextureDimension::D2
            || d.mip_count != 1
            || d.usage != GpuTextureUsage::RENDER_ATTACHMENT
            || matches!(info.class, GpuTextureClass::Sint | GpuTextureClass::Uint)
            || d.width > color.multisample_extent[0]
            || d.height > color.multisample_extent[1]
            || bytes > limits.max_texture_bytes / planes
        {
            return Err(RENDER_E_UNSUPPORTED);
        }
    }
    if d.width > limits.max_render_width
        || d.height > limits.max_render_height
        || d.width > limits.max_2d
        || d.height > limits.max_2d
        || d.width > color.extent[0]
        || d.height > color.extent[1]
        || d.usage.contains(GpuTextureUsage::COPY_DST)
    {
        return Err(RENDER_E_UNSUPPORTED);
    }
    // Packed exports import through the ordinary texture uploader. RGB
    // may fit the canonical limit yet exceed the expanded RGBA limit.
    if (d.dimension != GpuTextureDimension::D2 || d.mip_count != 1)
        && (d.usage.contains(GpuTextureUsage::SAMPLED) || d.usage.contains(GpuTextureUsage::COPY_SRC))
    {
        texture::slot_bytes(d, bytes as usize)?;
    }
    Ok(())
}
/// A drawable exposes only the aspects available for rendering. An opaque
/// depth buffer can be backed by a packed format without stencil access.
pub(crate) fn window_info(size: Size, color: GpuTargetFormat, depth: GpuTargetFormat, samples: u32) -> GpuTargetInfo {
    let mut info = color_info(size);
    info.colors[0] = ComOption::Some(color);
    info.presentation = ComOption::Some(color);
    info.window_blit = GpuSupport::Emulated;
    info.samples = samples;
    info.depth = ComOption::Some(depth);
    info
}

/// Offscreen RGBA8 surface metadata, shared by explicit and convenience images.
pub(crate) fn color_info(size: Size) -> GpuTargetInfo {
    let mut colors = [ComOption::None; 4];
    colors[0] = ComOption::Some(GpuTargetFormat::Texture(GpuTextureFormat::Rgba8Unorm));
    GpuTargetInfo {
        size,
        samples: 1,
        colors,
        depth: ComOption::None,
        stencil: ComOption::None,
        presentation: ComOption::None,
        window_capture: GpuSupport::Unsupported,
        window_blit: GpuSupport::Unsupported,
    }
}

impl<B: NativeResources> ResourceManager<B> {
    /// Install both registrations after the caller validates the descriptor.
    /// Reserve both tables first. The first render pass realizes native storage.
    pub(crate) fn attachment(&mut self, identity: DriverIdentity, desc: GpuAttachmentDesc) -> Result<ComArc<IRenderAttachmentAbi>, NcStatus> {
        let key = self.content_key()?;
        let public = self
            .attachments
            .prepare_shared(|_handle| ComArc::try_new(AttachmentHandle { identity, _handle }))?;
        let storage = self.images.prepare_storage()?;
        let state = Contents::new(desc, key)?;
        // No failure or callback between publishing the two halves.
        let pin = self.images.commit(storage, state);
        Ok(self.attachments.commit(public, pin))
    }

    /// Copy and authenticate each provider row before the next callback.
    /// Never retain a borrowed COM object or consult its identity method.
    pub(crate) fn select_target(&self, source: ComRef<'_, IRenderTargetSourceAbi>) -> Result<Target, NcStatus> {
        let count = source.len().into_result()?;
        if !(1..=6).contains(&count) {
            return Err(NC_E_INVALID_ARG);
        }
        let mut rows = Vec::new();
        rows.try_reserve_exact(count as usize).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        for index in 0..count {
            let info = source.info(index).into_result()?;
            let handle = source.attachment(index).into_result()?;
            rows.push((info, self.attachments.get(handle)?.clone()));
        }
        let mut slots = 0u8;
        let mut size = None;
        let mut samples = None;
        for (index, (info, id)) in rows.iter().enumerate() {
            let desc = self.images.contents(id)?.desc;
            if samples.replace(desc.samples).is_some_and(|previous| previous != desc.samples) {
                return Err(NC_E_INVALID_ARG);
            }
            let d = desc.texture;
            let [w, h, z] = d.level_extent(info.mip)?;
            if info.layer >= z {
                return Err(NC_E_OUT_OF_RANGE);
            }
            let format = d.format.info()?;
            let slot = match info.point {
                GpuAttachmentPoint::Color(n) if n < 4 && format.color_renderable => 1u8 << n,
                GpuAttachmentPoint::Depth if format.class == GpuTextureClass::Depth => 16,
                GpuAttachmentPoint::Stencil if format.class == GpuTextureClass::Stencil => 32,
                GpuAttachmentPoint::DepthStencil if format.class == GpuTextureClass::DepthStencil => 48,
                _ => return Err(NC_E_INVALID_ARG),
            };
            let extent = Size { width: w as i32, height: h as i32 };
            if slots & slot != 0
                || size.is_some_and(|v: Size| v != extent)
                || rows[..index]
                    .iter()
                    .any(|(other, key)| Rc::ptr_eq(key, id) && info.mip == other.mip && info.layer == other.layer)
            {
                return Err(NC_E_INVALID_ARG);
            }
            // All drivers bind one depth/stencil image. Two physically
            // separate storages cannot satisfy this target on every backend.
            if slots & 48 != 0 && slot & 48 != 0 {
                return Err(RENDER_E_UNSUPPORTED);
            }
            slots |= slot;
            size = Some(extent);
        }
        let mut info = color_info(size.ok_or(NC_E_INVALID_ARG)?);
        info.samples = samples.ok_or(NC_E_INVALID_ARG)?;
        info.colors = [ComOption::None; 4];
        let mut colors: [Option<Selection>; 4] = Default::default();
        let mut depth = None;
        for (selection, id) in rows {
            let storage = self.images.contents(&id)?;
            let format = ComOption::Some(GpuTargetFormat::Texture(storage.desc.texture.format));
            let plane = storage.plane(selection.mip, selection.layer)?;
            let selected = Some(Selection { storage: id, plane });
            match selection.point {
                GpuAttachmentPoint::Color(n) => {
                    info.colors[n as usize] = format;
                    colors[n as usize] = selected;
                }
                GpuAttachmentPoint::Depth | GpuAttachmentPoint::Stencil | GpuAttachmentPoint::DepthStencil => {
                    if selection.point != GpuAttachmentPoint::Stencil {
                        info.depth = format;
                    }
                    if selection.point != GpuAttachmentPoint::Depth {
                        info.stencil = format;
                    }
                    depth = selected;
                }
            }
        }
        Ok(Target { colors, depth, info })
    }
}

/// All mutable heads needed by a pass. Depth has a distinct format
/// and cannot alias any of the color storages.
pub(crate) struct Writes<'a, B: NativeResources> {
    /// One write per distinct color storage, with its selected planes.
    pub(crate) colors: [Option<Write<'a, B>>; 4],
    /// A single selected plane, independent of the color writes.
    pub(crate) depth: Option<Write<'a, B>>,
}

/// The same load rules apply to committed images and earlier stores in a batch.
pub(crate) trait Heads<B: NativeResources> {
    /// Require the original private generation even for a read-only source.
    fn contents(&self, id: &Attachment) -> Result<&Contents<B>, NcStatus>;

    /// Resolve one plane without retaining unrelated planes.
    fn image(&self, selection: &Selection) -> Result<Option<Rc<B::Image>>, NcStatus> {
        Ok(self.contents(&selection.storage)?.planes[selection.plane].image.clone())
    }
}

impl<B: NativeResources> Heads<B> for Table<ImageStorage, Contents<B>> {
    fn contents(&self, id: &Attachment) -> Result<&Contents<B>, NcStatus> {
        self.storage(id)
    }
}

impl<B: NativeResources> Table<ImageStorage, Contents<B>> {
    /// Revalidate private identity before an independent write or export.
    pub(crate) fn contents_mut(&mut self, id: &Attachment) -> Result<&mut Contents<B>, NcStatus> {
        self.storage(id)?;
        Ok(self.pinned_mut(id))
    }

    /// A standalone blit writes a single destination at location zero.
    pub(crate) fn blit_write(&mut self, selection: &Selection) -> Result<Write<'_, B>, NcStatus> {
        self.contents_mut(&selection.storage)?.write([Some(selection.plane), None, None, None])
    }
}

/// One transaction-local snapshot of a committed storage. Publishing
/// exchanges only the contents, leaving ownership and accounting here.
struct Staged<B: NativeResources> {
    /// Keeps the authenticated slot available through issue and publication.
    pin: Attachment,
    /// Private candidate, or the displaced head after a successful issue.
    contents: Contents<B>,
    /// Refund the snapshot after its pin and last native captures drop.
    _charge: crate::gpu::budget::PendingCharge,
}

/// Only touched storage participates. This transaction owns no release queue.
pub(crate) struct StagedHeads<B: NativeResources> {
    /// Committed stable slot to dense scratch row.
    by_slot: HashMap<u32, usize>,
    /// Dense rows allow simultaneous writes to disjoint selections.
    rows: Vec<Staged<B>>,
}

impl<B: NativeResources> Default for StagedHeads<B> {
    fn default() -> Self {
        Self {
            by_slot: HashMap::new(),
            rows: Vec::new(),
        }
    }
}

impl<B: NativeResources> Heads<B> for StagedHeads<B> {
    fn contents(&self, id: &Attachment) -> Result<&Contents<B>, NcStatus> {
        Ok(&self.rows[self.position(id)?].contents)
    }
}

impl<B: NativeResources> StagedHeads<B> {
    /// A matching integer from a different device must never alias a staged row.
    fn find(&self, id: &Attachment) -> Result<Option<usize>, NcStatus> {
        let Some(&i) = self.by_slot.get(&id.index()) else {
            return Ok(None);
        };
        if !Rc::ptr_eq(&self.rows[i].pin, id) {
            return Err(RENDER_E_OWNER);
        }
        Ok(Some(i))
    }

    /// Reading or writing requires a prior successful stage.
    fn position(&self, id: &Attachment) -> Result<usize, NcStatus> {
        self.find(id)?.ok_or(RENDER_E_OWNER)
    }

    /// Remap the selected plane to the private blit's only output.
    pub(crate) fn blit_write(&mut self, selection: &Selection) -> Result<Write<'_, B>, NcStatus> {
        let i = self.position(&selection.storage)?;
        self.rows[i].contents.write([Some(selection.plane), None, None, None])
    }

    /// Borrow each distinct storage once. Aliased color planes share the
    /// first descriptor but preserve their original fragment locations.
    pub(crate) fn writes(&mut self, target: &Target) -> Result<Writes<'_, B>, NcStatus> {
        let mut positions = [None; 5];
        let mut planes = [[None; 4]; 4];
        for (i, selection) in target.colors.iter().enumerate() {
            if let Some(selection) = selection {
                let row = self.position(&selection.storage)?;
                let first = positions[..i].iter().position(|&p| p == Some(row)).unwrap_or(i);
                positions[first] = Some(row);
                planes[first][i] = Some(selection.plane);
            }
        }
        if let Some(depth) = &target.depth {
            positions[4] = Some(self.position(&depth.storage)?);
        }
        // Empty slices cannot overlap any selected row. A depth/color
        // conflict still fails the disjointness check before any mutation.
        let end = self.rows.len();
        let spans = positions.map(|p| p.map_or(end..end, |i| i..i + 1));
        let [a, b, c, d, entry] = self.rows.get_disjoint_mut(spans).map_err(|_| RENDER_E_OWNER)?;
        let mut colors = [None, None, None, None];
        for (i, entry) in [a, b, c, d].into_iter().enumerate() {
            if let Some(row) = entry.first_mut() {
                colors[i] = Some(row.contents.write(planes[i])?);
            }
        }
        let depth = if let Some(selection) = &target.depth {
            let row = entry.first_mut().ok_or(RENDER_E_OWNER)?;
            Some(row.contents.write([Some(selection.plane), None, None, None])?)
        } else {
            None
        };
        Ok(Writes { colors, depth })
    }

    /// Snapshot each aliased storage once. Cloning metadata does not duplicate
    /// an image or make an occupied weak slot available.
    pub(crate) fn stage(
        &mut self,
        actual: &Table<ImageStorage, Contents<B>>,
        selected: &Selection,
        account: &Rc<Account>,
    ) -> Result<&mut Contents<B>, NcStatus> {
        let old = actual.contents(&selected.storage)?;
        if let Some(i) = self.find(&selected.storage)? {
            return Ok(&mut self.rows[i].contents);
        }
        // The quota covers the pin, head, index and planes. The receipt
        // tracking that quota is not itself part of the logical payload.
        let bytes = std::mem::size_of::<(Attachment, Contents<B>)>()
            .checked_add(std::mem::size_of::<(u32, usize)>())
            .and_then(|n| n.checked_add(std::mem::size_of_val(old.planes.as_slice())))
            .ok_or(NC_E_OUT_OF_RANGE)?;
        let charge = account.pending(bytes)?;
        self.by_slot.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.rows.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        let mut planes = Vec::new();
        planes.try_reserve_exact(old.planes.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        planes.extend(old.planes.iter().map(|p| Plane {
            size: p.size,
            offset: p.offset,
            image: p.image.clone(),
            stored: p.stored,
            slots: p.slots.clone(),
            planned: u8::from(p.image.is_some()),
        }));
        let i = self.rows.len();
        self.by_slot.insert(selected.storage.index(), i);
        self.rows.push(Staged {
            pin: selected.storage.clone(),
            contents: Contents {
                key: old.key,
                desc: old.desc,
                planes,
                snapshots: old.snapshots.clone(),
            },
            _charge: charge,
        });
        Ok(&mut self.rows[i].contents)
    }
    /// An issued failure keeps every private allocation occupied through
    /// retirement without changing the committed revision or readable pixels.
    pub(crate) fn retain_slots(&mut self, actual: &mut Table<ImageStorage, Contents<B>>) {
        for row in &mut self.rows {
            let old = actual.pinned_mut(&row.pin);
            for (committed, planned) in old.planes.iter_mut().zip(&mut row.contents.planes) {
                std::mem::swap(&mut committed.slots, &mut planned.slots);
            }
        }
    }
    /// No callbacks, allocations or new lookups of public handles are
    /// permitted here. The batch retains every registered storage identity.
    /// The caller keeps the displaced heads until the receipt is visible.
    pub(crate) fn publish(&mut self, actual: &mut Table<ImageStorage, Contents<B>>) {
        for row in &mut self.rows {
            std::mem::swap(actual.pinned_mut(&row.pin), &mut row.contents);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testing::{Backend, Core, Image};
    /// Only a selected blit plane consumes staging quota. An aliased read
    /// adds no charge and the transaction alone can keep the slot pinned.
    #[test]
    fn staged_blit_pins_only_selected_storage_and_validates_before_deduplication() {
        let size = Size { width: 2, height: 2 };
        let mut actual = Table::<ImageStorage, Contents<Backend>>::default();
        let mut foreign = Table::<ImageStorage, Contents<Backend>>::default();
        let create = |table: &mut Table<ImageStorage, Contents<Backend>>| {
            let pending = table.prepare_storage().unwrap();
            let state = Contents::new(GpuAttachmentDesc::color(size), ContentKey { storage: 1, revision: 0 }).unwrap();
            Selection {
                storage: table.commit(pending, state),
                plane: 0,
            }
        };
        let selected = create(&mut actual);
        let witness = Rc::downgrade(&selected.storage);
        let other = create(&mut foreign);
        let target = Target {
            info: color_info(size),
            colors: [Some(create(&mut actual)), None, Some(selected), None],
            depth: None,
        };
        let plane = target.blit_plane(GpuAttachmentPoint::Color(2)).unwrap();
        let account = Account::new(RenderBudget::default()).unwrap();
        let mut heads = StagedHeads::default();
        heads.stage(&actual, plane, &account).unwrap();
        let bytes = account.pending_bytes();
        assert!(bytes > 0);
        heads.stage(&actual, plane, &account).unwrap();
        assert_eq!(heads.stage(&actual, &other, &account).err(), Some(RENDER_E_OWNER));
        assert_eq!(heads.stage(&foreign, &other, &account).err(), Some(RENDER_E_OWNER));
        assert_eq!(account.pending_bytes(), bytes);
        assert_eq!(heads.rows.len(), 1);
        assert!(heads.contents(&target.colors[0].as_ref().unwrap().storage).is_err());
        drop(target);
        actual.drain();
        assert_eq!(witness.strong_count(), 1);
        assert_eq!(actual.occupied(), 1);
        drop(heads);
        assert_eq!(witness.strong_count(), 0);
        assert_eq!(account.pending_bytes(), 0);
        assert_eq!(actual.slot_count(), 2);
        assert!(actual.has_releases());
        actual.drain();
        assert_eq!(actual.occupied(), 0);
    }

    /// Two blits can touch both layers of the same storage. A read and
    /// two writes use the same snapshot, even with no room for a second row.
    #[test]
    fn staged_layers_share_exact_quota_and_rollback_after_a_later_failure() {
        let size = Size { width: 4, height: 2 };
        let mut desc = GpuAttachmentDesc::color(size);
        desc.texture.dimension = GpuTextureDimension::D2Array;
        desc.texture.depth_or_layers = 2;
        let mut actual = Table::<ImageStorage, Contents<Backend>>::default();
        let [pin, other] = [1, 2].map(|storage| {
            let pending = actual.prepare_storage().unwrap();
            actual.commit(pending, Contents::new(desc, ContentKey { storage, revision: 0 }).unwrap())
        });
        let selected = [0, 1].map(|plane| Selection { storage: pin.clone(), plane });
        let extra = Selection { storage: other, plane: 0 };
        let bytes =
            (std::mem::size_of::<(Attachment, Contents<Backend>)>() + std::mem::size_of::<(u32, usize)>() + 2 * std::mem::size_of::<Plane<Image>>()) as u64;
        let budget = |pending_bytes| Account::new(RenderBudget { pending_bytes, ..Default::default() }).unwrap();
        let short = budget(bytes - 1);
        let exact = budget(bytes);
        let mut staged = StagedHeads::default();
        let owners = Rc::strong_count(&pin);
        assert_eq!(staged.stage(&actual, &selected[0], &short).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!((short.pending_bytes(), Rc::strong_count(&pin)), (0, owners));
        let core = Core::new();
        for (i, dst) in selected.iter().enumerate() {
            staged.stage(&actual, &selected[1 - i], &exact).unwrap();
            let row = staged.stage(&actual, dst, &exact).unwrap();
            assert_eq!(row.key.revision, i as u64);
            let image = Image::ordinary(core.clone(), size, i);
            staged.blit_write(dst).unwrap().accept(&[Some(image), None, None, None], [GpuStore::Store; 4]);
            assert_eq!((exact.pending_bytes(), Rc::strong_count(&pin)), (bytes, owners + 1));
        }
        assert_eq!(staged.stage(&actual, &extra, &exact).err(), Some(NC_E_OUT_OF_RANGE));
        assert_eq!(staged.contents(&pin).unwrap().key.revision, 2);
        assert_eq!(staged.contents(&extra.storage).err(), Some(RENDER_E_OWNER));
        drop(staged);
        assert_eq!((exact.pending_bytes(), Rc::strong_count(&pin)), (0, owners));
        assert_eq!(actual.contents(&pin).unwrap().key.revision, 0);
        assert!(selected.iter().all(|plane| actual.image(plane).unwrap().is_none()));
        assert_eq!(core.destroyed(), 2);
    }

    /// Releasing the first replaced image may permanently lose the context.
    /// Both heads must already be installed before either callback runs.
    #[test]
    fn replacement_defers_both_releases_past_publication() {
        use crate::gpu::native::physical::Device;
        let size = Size { width: 2, height: 2 };
        let core = Core::new();
        let mut actual = Table::<ImageStorage, Contents<Backend>>::default();
        let mut planned = StagedHeads::default();
        let account = Account::new(RenderBudget::default()).unwrap();
        let targets = [1, 2].map(|storage| {
            let pending = actual.prepare_storage().unwrap();
            let id = actual.commit(
                pending,
                Contents::new(GpuAttachmentDesc::color(size), ContentKey { storage, revision: 0 }).unwrap(),
            );
            let target = Target {
                info: color_info(size),
                colors: [Some(Selection { storage: id, plane: 0 }), None, None, None],
                depth: None,
            };
            let plane = target.colors[0].as_ref().unwrap();
            let mut old = Image::ordinary(core.clone(), size, 1);
            Rc::get_mut(&mut old).unwrap().lose_on_release = storage == 1;
            actual.blit_write(plane).unwrap().accept(&[Some(old), None, None, None], [GpuStore::Store; 4]);
            planned.stage(&actual, plane, &account).unwrap();
            let new = Image::ordinary(core.clone(), size, 2);
            planned.blit_write(plane).unwrap().accept(&[Some(new), None, None, None], [GpuStore::Store; 4]);
            target
        });
        let charged = account.pending_bytes();
        assert!(charged > 0);
        planned.publish(&mut actual);
        assert_eq!(account.pending_bytes(), charged);
        assert_eq!(core.destroyed(), 0);
        core.storage_available().unwrap();
        drop(planned);
        assert_eq!(account.pending_bytes(), 0);
        assert_eq!(core.destroyed(), 2);
        assert!(core.storage_available().is_err());
        for target in targets {
            let plane = target.colors[0].as_ref().unwrap();
            assert_eq!(actual.contents(&plane.storage).unwrap().key.revision, 2);
            assert_eq!(actual.image(plane).unwrap().unwrap().origin(), Some(2));
        }
    }
    /// A failed batch with two private writes must still fill the three
    /// physical slots until the first of its private owners retires.
    #[test]
    fn failed_issue_keeps_only_occupancy() {
        let size = Size { width: 2, height: 2 };
        let core = Core::new();
        let mut actual = Table::<ImageStorage, Contents<Backend>>::default();
        let pending = actual.prepare_storage().unwrap();
        let id = actual.commit(
            pending,
            Contents::new(GpuAttachmentDesc::color(size), ContentKey { storage: 2, revision: 0 }).unwrap(),
        );
        let target = Target {
            info: color_info(size),
            colors: [Some(Selection { storage: id, plane: 0 }), None, None, None],
            depth: None,
        };
        let plane = target.colors[0].as_ref().unwrap();
        let original = Image::ordinary(core.clone(), size, 0);
        actual
            .blit_write(plane)
            .unwrap()
            .accept(&[Some(original.clone()), None, None, None], [GpuStore::Store; 4]);
        let mut planned = StagedHeads::default();
        let account = Account::new(RenderBudget::default()).unwrap();
        planned.stage(&actual, plane, &account).unwrap();
        // Staging pins the committed row until publication or cancellation.
        actual.drain();
        assert_eq!(actual.occupied(), 1);
        let mut retained = Vec::new();
        for i in 1..=2 {
            let image = Image::ordinary(core.clone(), size, i);
            planned
                .blit_write(plane)
                .unwrap()
                .accept(&[Some(image.clone()), None, None, None], [GpuStore::Store; 4]);
            retained.push(image);
        }
        planned.retain_slots(&mut actual);
        assert!(account.pending_bytes() > 0);
        // Release private candidates after registering the retained work.
        drop(planned);
        assert_eq!(account.pending_bytes(), 0);
        assert_eq!(actual.contents(&plane.storage).unwrap().key.revision, 1);
        assert!(Rc::ptr_eq(&actual.image(plane).unwrap().unwrap(), &original));
        assert_eq!(actual.blit_write(plane).err(), Some(RENDER_E_BUSY));
        retained.pop();
        assert_eq!(actual.blit_write(plane).unwrap().revision, 2);
    }
    /// A fresh candidate must never overwrite a captured version. A failed
    /// attempt keeps both readability and the previous revision number.
    #[test]
    fn held_exports_apply_backpressure_and_rejected_writes_keep_the_head() {
        let size = Size { width: 4, height: 2 };
        let selected = [Some(0), None, None, None];
        let mut contents = Contents::<Backend>::new(GpuAttachmentDesc::color(size), ContentKey { storage: 11, revision: 0 }).unwrap();
        let core = Core::new();
        let mut images = Vec::new();
        for index in 0..3 {
            let image = Image::ordinary(core.clone(), size, index);
            contents
                .write(selected)
                .unwrap()
                .accept(&[Some(image.clone()), None, None, None], [GpuStore::Store; 4]);
            images.push(image);
        }
        assert_eq!(contents.write(selected).err(), Some(RENDER_E_BUSY));
        assert_eq!(contents.key.revision, 3);
        assert!(Rc::ptr_eq(contents.planes[0].image.as_ref().unwrap(), &images[2]));
        images.remove(0);
        let rejected = contents.write(selected).unwrap();
        assert_eq!(rejected.revision, 4);
        assert_eq!(contents.key.revision, 3);
        assert!(Rc::ptr_eq(contents.planes[0].image.as_ref().unwrap(), &images[1]));
        let image = Image::ordinary(core, size, 3);
        contents
            .write(selected)
            .unwrap()
            .accept(&[Some(image.clone()), None, None, None], [GpuStore::Discard; 4]);
        assert_eq!(contents.key.revision, 4);
        assert!(contents.planes[0].image.is_none());
        assert_eq!(contents.write(selected).err(), Some(RENDER_E_BUSY));
        drop(image);
        contents.key.revision = u64::MAX;
        assert_eq!(contents.write(selected).err(), Some(NC_E_OUT_OF_RANGE));
    }
}
