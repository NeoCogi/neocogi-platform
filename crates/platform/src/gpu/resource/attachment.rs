//! Attachment identity is independent of the COM handle, surface and individual images.
//! Only the issuing device can advance a storage revision.
use super::*;
use neocogi_com_sdk::ComOption;

#[com_object(persist = false, interfaces(IRenderAttachment))]
/// A public token grants host access and keeps its registration live.
struct Handle {
    /// Stable physical device identity.
    identity: DriverIdentity,
    /// Released independently of the target's storage reference.
    _lifetime: Rc<Registration>,
}
impl IRenderDriverBound for Handle {
    fn driver_identity(&self) -> ComResult<DriverIdentity, NcStatus> {
        ComResult::Ok(self.identity.clone())
    }
}
impl IRenderAttachment for Handle {}

/// A private storage generation. Used only as a device-local lookup key.
#[derive(Clone)]
pub(crate) struct Attachment(Rc<Registration>);

/// Mutable per-storage state. Only the latest stored revision is exportable.
pub(crate) struct Contents<B: NativeResources> {
    /// Immutable allocation and export contract.
    pub(crate) desc: GpuAttachmentDesc,
    /// Monotonically advances even on a successful discard.
    key: ContentKey,
    /// None before initialization and after discard.
    pub(crate) image: Option<Rc<B::Image>>,
    /// Bound outstanding immutable images, including exports and submitted work.
    slots: [Weak<B::Image>; 3],
}
/// Preflight for a distinct unpublished destination. Hold the device borrow
/// through issue so that slot selection and acceptance cannot be interleaved.
pub(crate) struct Write<'a, B: NativeResources> {
    /// Exclusively borrowed head and selected destination slot.
    contents: &'a mut Contents<B>,
    /// Previously unoccupied position among the live versions.
    slot: usize,
    /// Checked before any native command can run.
    revision: u64,
}
impl<B: NativeResources> Contents<B> {
    /// Reserve capacity without changing readability on a failed submit.
    pub(crate) fn write(&mut self) -> Result<Write<'_, B>, NcStatus> {
        let revision = self.key.revision.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
        let slot = self.slots.iter().position(|v| v.strong_count() == 0).ok_or(RENDER_E_BUSY)?;
        Ok(Write { contents: self, slot, revision })
    }
}
impl<B: NativeResources> Write<'_, B> {
    /// Only called after the queue fence has been accepted. No allocation,
    /// callback or fallible driver call remains before the new head is visible.
    pub(crate) fn accept(self, image: &Rc<B::Image>, store: GpuStore) {
        self.contents.slots[self.slot] = Rc::downgrade(image);
        self.contents.image = (store == GpuStore::Store).then(|| image.clone());
        self.contents.key.revision = self.revision;
    }
}

/// Validated target identity. A surface and all its groups share this
/// immutable selection without keeping the source provider alive.
pub(crate) struct Target {
    /// Selected extent, occupied slots and physical attachment formats.
    pub(crate) info: GpuTargetInfo,
    /// Physical storages indexed by shader location, including holes.
    pub(crate) colors: [Option<Attachment>; 4],
}
impl Target {
    /// Validate a transfer selector before touching any version or queue.
    pub(crate) fn color(&self, point: GpuAttachmentPoint) -> Result<&Attachment, NcStatus> {
        let GpuAttachmentPoint::Color(slot) = point else {
            return Err(NC_E_INVALID_ARG);
        };
        self.colors.get(slot as usize).and_then(Option::as_ref).ok_or(NC_E_INVALID_ARG)
    }
    /// Holes do not authorize drawing or creating groups for other slots.
    pub(crate) fn mask(&self) -> u8 {
        crate::gpu::blit::color_mask(&self.colors)
    }
}
/// RGBA8 is renderable and blendable by every native image driver.
pub(crate) fn renderable(format: GpuTextureFormat, dimension: GpuTextureDimension, samples: u32) -> bool {
    format == GpuTextureFormat::Rgba8Unorm && dimension == GpuTextureDimension::D2 && samples == 1
}
/// Shared descriptor validation for host creation and capability queries.
/// Only known writers can create an allocation with transfer destinations.
pub(crate) fn validate(desc: GpuAttachmentDesc, limits: &GpuLimits) -> Result<(), NcStatus> {
    let d = desc.texture;
    if desc.samples == 0 || !d.usage.valid() || d.update != GpuBufferUpdate::Device || !d.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT) {
        return Err(NC_E_INVALID_ARG);
    }
    d.texture_bytes(limits.max_texture_bytes)?;
    if d.width > limits.max_render_width
        || d.height > limits.max_render_height
        || d.width > limits.max_2d
        || d.height > limits.max_2d
        || d.mip_count != 1
        || !renderable(d.format, d.dimension, desc.samples)
        || d.usage.contains(GpuTextureUsage::COPY_SRC)
        || d.usage.contains(GpuTextureUsage::COPY_DST)
    {
        return Err(RENDER_E_UNSUPPORTED);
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
    /// Install both registrations only after validating the descriptor and
    /// reserving both tables. The first render pass realizes native storage.
    pub(crate) fn attachment(
        &mut self,
        identity: DriverIdentity,
        desc: GpuAttachmentDesc,
        limits: &GpuLimits,
    ) -> Result<ComArc<IRenderAttachmentAbi>, NcStatus> {
        validate(desc, limits)?;
        let key = self.content_key()?;
        let lifetime = self.attachments.registration();
        let marker = Rc::downgrade(&lifetime);
        let handle: ComArc<IRenderAttachmentAbi> = ComArc::try_new(Handle { identity, _lifetime: lifetime })?;
        self.attachments.reserve()?;
        self.images.reserve()?;
        let storage = self.images.registration();
        let state = Contents {
            desc,
            key,
            image: None,
            slots: Default::default(),
        };
        self.images.install(Rc::as_ptr(&storage) as usize, Rc::downgrade(&storage), state);
        self.attachments.install(handle.as_raw().object as usize, marker, Attachment(storage));
        Ok(handle)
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
        for (index, (info, id)) in rows.iter().enumerate() {
            let d = self.images.contents(id)?.desc.texture;
            let [w, h, z] = d.level_extent(info.mip)?;
            if info.layer >= z {
                return Err(NC_E_OUT_OF_RANGE);
            }
            let slot = match info.point {
                GpuAttachmentPoint::Color(n) if n < 4 => 1u8 << n,
                _ => return Err(NC_E_INVALID_ARG),
            };
            let extent = Size { width: w as i32, height: h as i32 };
            if slots & slot != 0
                || size.is_some_and(|v: Size| v != extent)
                || rows[..index]
                    .iter()
                    .any(|(other, key)| Rc::ptr_eq(&key.0, &id.0) && info.mip == other.mip && info.layer == other.layer)
            {
                return Err(NC_E_INVALID_ARG);
            }
            slots |= slot;
            size = Some(extent);
        }
        let mut info = color_info(size.ok_or(NC_E_INVALID_ARG)?);
        info.colors = [ComOption::None; 4];
        let mut colors: [Option<Attachment>; 4] = Default::default();
        for (selection, id) in rows {
            let GpuAttachmentPoint::Color(n) = selection.point else {
                return Err(NC_E_INVALID_ARG);
            };
            info.colors[n as usize] = ComOption::Some(GpuTargetFormat::Texture(self.images.contents(&id)?.desc.texture.format));
            colors[n as usize] = Some(id);
        }
        Ok(Target { colors, info })
    }
}

impl<B: NativeResources> Table<Attachment, Contents<B>> {
    /// Live private references keep the address reserved independently of public handles.
    pub(crate) fn contents(&self, id: &Attachment) -> Result<&Contents<B>, NcStatus> {
        let ptr = Rc::as_ptr(&id.0);
        self.entries
            .get(&(ptr as usize))
            .filter(|(m, _)| m.as_ptr() == ptr)
            .map(|(_, v)| v)
            .ok_or(RENDER_E_OWNER)
    }
    /// Borrow the entire write set before issue. Selection rejected duplicate
    /// storages and these D2 attachments have just one writable subresource.
    /// The four distinct hole keys are null or unaligned, so none can
    /// name a live Registration. They never enter the table.
    pub(crate) fn writes(&mut self, target: &Target) -> Result<[Option<Write<'_, B>>; 4], NcStatus> {
        const { assert!(std::mem::align_of::<Registration>() >= 4) };
        let keys: [usize; 4] = std::array::from_fn(|i| target.colors[i].as_ref().map_or(i, |id| Rc::as_ptr(&id.0) as usize));
        let mut writes: [Option<Write<'_, B>>; 4] = Default::default();
        let entries = self.entries.get_disjoint_mut(keys.each_ref());
        for (i, entry) in entries.into_iter().enumerate() {
            if let Some(id) = &target.colors[i] {
                let (_, contents) = entry.filter(|(m, _)| m.as_ptr() == Rc::as_ptr(&id.0)).ok_or(RENDER_E_OWNER)?;
                writes[i] = Some(contents.write()?);
            }
        }
        Ok(writes)
    }

    /// Only the device can advance a head after resolving the exact same generation.
    pub(crate) fn contents_mut(&mut self, id: &Attachment) -> Result<&mut Contents<B>, NcStatus> {
        let ptr = Rc::as_ptr(&id.0);
        self.entries
            .get_mut(&(ptr as usize))
            .filter(|(m, _)| m.as_ptr() == ptr)
            .map(|(_, v)| v)
            .ok_or(RENDER_E_OWNER)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testing::{Backend, Core, Image};
    /// A fresh candidate must never overwrite a captured version. A failed
    /// attempt keeps both readability and the previous revision number.
    #[test]
    fn held_exports_apply_backpressure_and_rejected_writes_keep_the_head() {
        let size = Size { width: 4, height: 2 };
        let mut contents = Contents::<Backend> {
            desc: GpuAttachmentDesc::color(size),
            key: ContentKey { storage: 11, revision: 0 },
            image: None,
            slots: Default::default(),
        };
        let core = Core::new();
        let mut images = Vec::new();
        for index in 0..3 {
            let image = Image::ordinary(core.clone(), size, index);
            contents.write().unwrap().accept(&image, GpuStore::Store);
            images.push(image);
        }
        assert_eq!(contents.write().err(), Some(RENDER_E_BUSY));
        assert_eq!(contents.key.revision, 3);
        assert!(Rc::ptr_eq(contents.image.as_ref().unwrap(), &images[2]));
        images.remove(0);
        let rejected = contents.write().unwrap();
        assert_eq!(rejected.revision, 4);
        assert_eq!(contents.key.revision, 3);
        assert!(Rc::ptr_eq(contents.image.as_ref().unwrap(), &images[1]));
        let image = Image::ordinary(core, size, 3);
        contents.write().unwrap().accept(&image, GpuStore::Discard);
        assert_eq!(contents.key.revision, 4);
        assert!(contents.image.is_none());
        assert_eq!(contents.write().err(), Some(RENDER_E_BUSY));
        drop(image);
        contents.key.revision = u64::MAX;
        assert_eq!(contents.write().err(), Some(NC_E_OUT_OF_RANGE));
    }
}
