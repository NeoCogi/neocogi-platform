//! A texture owns formatted storage. Linear transfers cannot acquire its registration.
use super::*;
#[cfg(feature = "extended-rendering")]
pub(crate) mod depth;
#[cfg(feature = "extended-rendering")]
pub(crate) mod mip;

/// One independently registered texture. Imports are immutable device images.
pub(crate) struct TextureObject<B: NativeResources> {
    /// Only the originating group can bind or modify this object.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// All revisions share shape, format and access policy.
    storage: VersionedStorage<TextureVersion<B>>,
    /// Non-owning lookup for simultaneously captured intervals of
    /// this exact head. Never pins a slot or retains a quota charge.
    #[cfg(feature = "extended-rendering")]
    views: Vec<LevelSelection<B>>,
    /// Public registration quota independent of retained physical contents.
    _owner: ResourceCharge,
}

/// Three-component arrays use four native lanes on every backend.
/// The suffix is the exact encoded value of one, including for sRGB
/// (where alpha is linear). Packed color already has a native layout.
#[cfg(feature = "extended-rendering")]
fn expanded(format: GpuTextureFormat) -> Option<(GpuTextureFormat, &'static [u8])> {
    use GpuTextureFormat as F;
    Some(match format {
        F::Rgb8Sint => (F::Rgba8Sint, &[1]),
        F::Rgb8Uint => (F::Rgba8Uint, &[1]),
        F::Rgb16Sint => (F::Rgba16Sint, &[1, 0]),
        F::Rgb16Uint => (F::Rgba16Uint, &[1, 0]),
        F::Rgb32Sint => (F::Rgba32Sint, &[1, 0, 0, 0]),
        F::Rgb32Uint => (F::Rgba32Uint, &[1, 0, 0, 0]),
        F::Rgb8Unorm => (F::Rgba8Unorm, &[255]),
        F::Rgb8Srgb => (F::Rgba8Srgb, &[255]),
        F::Rgb8Snorm => (F::Rgba8Snorm, &[127]),
        F::Rgb16Float => (F::Rgba16Float, &[0, 60]),
        F::Rgb32Float => (F::Rgba32Float, &[0, 0, 128, 63]),
        _ => return None,
    })
}

/// The device probes the physical encoding used by the upload path.
#[cfg(feature = "extended-rendering")]
pub(crate) fn physical_format(format: GpuTextureFormat) -> GpuTextureFormat {
    expanded(format).map_or(format, |(physical, _)| physical)
}

/// Report expansion even when the device also supports an RGB format
/// directly. The group pays for the selected implementation.
pub(crate) fn sampled_support(_format: GpuTextureFormat) -> GpuSupport {
    #[cfg(feature = "extended-rendering")]
    if expanded(_format).is_some() {
        return GpuSupport::Emulated;
    }
    GpuSupport::Native
}

/// A direct upload reuses the ordinary backing reservation. For RGB,
/// cover the canonical payload and the complete expanded upload in one
/// receipt, pinned through physical retirement. Each has its own limit.
pub(super) fn slot_bytes(_desc: GpuTextureDesc, len: usize) -> Result<usize, NcStatus> {
    #[cfg(feature = "extended-rendering")]
    if expanded(_desc.format).is_some() {
        // The canonical length is a whole number of RGB texels, each
        // containing three equally sized components.
        let physical = len.checked_add(len / 3).filter(|&n| n <= MAX_IMAGE_BYTES).ok_or(NC_E_OUT_OF_RANGE)?;
        return len.checked_add(physical).ok_or(NC_E_OUT_OF_RANGE);
    }
    #[cfg(feature = "extended-rendering")]
    let len = len.checked_add(depth::extra(_desc, len)?).ok_or(NC_E_OUT_OF_RANGE)?;
    Ok(len)
}

impl<B: NativeResources> TextureVersion<B> {
    /// Produce the descriptor and bytes together, so native pitches and
    /// mip boundaries always use the same representation. Called only for
    /// initial realization and idle refresh. Never mutates the CPU source.
    pub(crate) fn upload_pixels(&self) -> Result<(GpuTextureDesc, std::borrow::Cow<'_, [u8]>), String> {
        use std::borrow::Cow;
        let pixels = self.pixels().ok_or("imported image has no upload bytes")?;
        #[cfg(feature = "extended-rendering")]
        if let Some((format, alpha)) = expanded(self.desc.format) {
            let desc = GpuTextureDesc { format, ..self.desc };
            let width = 3 * alpha.len();
            let size = desc.texture_bytes(MAX_IMAGE_BYTES as u64).map_err(|e| e.to_string())? as usize;
            let mut bytes = Vec::new();
            bytes.try_reserve_exact(size).map_err(|e| e.to_string())?;
            for rgb in pixels.chunks_exact(width) {
                bytes.extend_from_slice(rgb);
                bytes.extend_from_slice(alpha);
            }
            debug_assert_eq!(bytes.len(), size);
            return Ok((desc, Cow::Owned(bytes)));
        }
        #[cfg(all(feature = "extended-rendering", any(feature = "glow", feature = "webgl")))]
        if self.desc.format == GpuTextureFormat::Depth24Unorm {
            return Ok((self.desc, Cow::Owned(depth::normalized_words(pixels)?)));
        }
        #[cfg(all(feature = "extended-rendering", feature = "vulkan"))]
        {
            let size = depth::extra(self.desc, pixels.len()).map_err(|e| e.to_string())?;
            if size > 0 {
                return Ok((self.desc, Cow::Owned(depth::split(self.desc, pixels, size)?)));
            }
        }
        Ok((self.desc, Cow::Borrowed(pixels)))
    }
}

/// Validate format, usage and the entire payload before the first callback.
pub(crate) fn texture_bytes(desc: GpuTextureDesc, supplied: bool) -> Result<usize, NcStatus> {
    if !desc.usage.valid()
        || desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT)
        || desc.usage.contains(GpuTextureUsage::COPY_DST) != (desc.update == GpuBufferUpdate::Device)
    {
        return Err(NC_E_INVALID_ARG);
    }
    let bytes = desc.texture_bytes(MAX_IMAGE_BYTES as u64)?;
    // Wider encodings and shapes have a checked CPU representation,
    // but need matching storage and shader support before sampling.
    if !sampled_format(desc.format, desc.dimension, 1)
        || (!cfg!(feature = "extended-rendering") && desc.usage != GpuTextureUsage::SAMPLED)
        || (!cfg!(feature = "extended-rendering") && desc.mip_count != 1)
    {
        return Err(RENDER_E_UNSUPPORTED);
    }
    slot_bytes(desc, bytes as usize)?;
    if cfg!(feature = "extended-rendering") && desc.update == GpuBufferUpdate::Device {
        if supplied {
            return Err(NC_E_INVALID_ARG);
        }
    } else {
        buffer::check_initial(desc.update, supplied)?;
    }
    // The complete chain fits MAX_IMAGE_BYTES, which also bounds
    // every admitted color dimension below i32::MAX.
    Ok(bytes as usize)
}

/// Color encodings use either canonical texels or complete ETC2/EAC blocks.
/// A specific device must also pass the native encoding probe. Multibyte
/// and packed components require a little-endian host.
pub(crate) fn sampled_format(format: GpuTextureFormat, dimension: GpuTextureDimension, samples: u32) -> bool {
    if samples != 1 || (!cfg!(feature = "extended-rendering") && dimension != GpuTextureDimension::D2) {
        return false;
    }
    if !cfg!(feature = "extended-rendering") {
        return matches!(format, GpuTextureFormat::Rgba8Unorm | GpuTextureFormat::Rgba8Srgb);
    }
    let Ok(info) = format.info() else { return false };
    if dimension.0 > GpuTextureDimension::D2Array.0 || (dimension == GpuTextureDimension::D3 && info.compressed()) {
        return false;
    }
    if matches!(info.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil) {
        return cfg!(target_endian = "little") && dimension != GpuTextureDimension::D3;
    }
    let byte_channels = info.bytes == info.components && !matches!(format, GpuTextureFormat::Rgb10A2Unorm | GpuTextureFormat::Rgb10A2Uint);
    matches!(info.class, GpuTextureClass::Float | GpuTextureClass::Sint | GpuTextureClass::Uint)
        && (info.compressed() || cfg!(target_endian = "little") || byte_channels)
}
/// True only for a valid compressed image whose last block is partial.
/// Such extents can occur at any mip, including a strict subrange base.
#[cfg(feature = "extended-rendering")]
pub(crate) fn partial_blocks(desc: GpuTextureDesc) -> bool {
    desc.format
        .info()
        .is_ok_and(|info| !desc.width.is_multiple_of(info.block[0]) || !desc.height.is_multiple_of(info.block[1]))
}

#[cfg(all(feature = "extended-rendering", feature = "wgpu"))]
impl<B: NativeResources> TextureVersion<B> {
    /// A restricted interval starting on a partial block cannot become
    /// its own wgpu allocation. Upload the original aligned prefix through
    /// the last requested level, then expose only the selected native view.
    /// The private copy keeps simultaneous intervals independent on GL.
    pub(crate) fn prefixed_upload(&self) -> Option<(GpuTextureDesc, u32, &[u8])> {
        let TextureContents::Levels { source, bytes, base_mip } = &self.contents else {
            return None;
        };
        if *base_mip == 0 {
            return None;
        }
        let desc = GpuTextureDesc {
            mip_count: *base_mip + self.desc.mip_count,
            usage: self.desc.usage,
            update: self.desc.update,
            ..source.desc
        };
        Some((desc, *base_mip, &source.pixels().expect("selected CPU chain")[..bytes.end]))
    }
}

/// Classify the admitted storage and sampler once, before replacing a
/// binding. Neither descriptor changes across uploads. This is independent
/// of the eventual pipeline and its stage-local expected type.
pub(crate) fn sampled_type(desc: GpuTextureDesc, view: GpuTextureView, state: GpuSamplerDesc) -> Result<GpuSampledType, NcStatus> {
    let compare = matches!(state.compare, neocogi_com_sdk::ComOption::Some(_));
    if !cfg!(feature = "extended-rendering") {
        // Creation and import only admit RGBA8 2D color in this profile.
        if compare {
            return Err(NC_E_INVALID_ARG);
        }
        return Ok(GpuSampledType::FLOAT_2D);
    }
    use GpuTextureClass as Class;
    let info = desc.format.info()?;
    let sample = match (info.class, compare) {
        (Class::Float, false) => GpuSampleType::Float,
        (Class::Sint, false) => GpuSampleType::Sint,
        (Class::Uint, false) => GpuSampleType::Uint,
        (Class::Depth | Class::DepthStencil, _) => {
            // A scalar sample has no color channels to remap.
            if view.swizzle != GpuTextureView::IDENTITY {
                return Err(NC_E_INVALID_ARG);
            }
            if compare { GpuSampleType::Shadow } else { GpuSampleType::Depth }
        }
        (Class::Stencil, _) | (_, true) => return Err(NC_E_INVALID_ARG),
    };
    if !info.filterable
        && !compare
        && (state.min_filter != GpuFilter::Nearest || state.mag_filter != GpuFilter::Nearest || state.mipmap_filter == GpuMipmapFilter::Linear)
    {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(GpuSampledType { dimension: desc.dimension, sample })
}

impl<B: NativeResources> TextureObject<B> {
    /// A complete provider is read only for the initial version.
    pub(crate) fn create(
        domain: &Rc<ResourceGroup<B>>,
        key: ContentKey,
        desc: GpuTextureDesc,
        len: usize,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> Result<Self, NcStatus> {
        domain.ensure_open()?;
        let owner = domain.account.resource()?;
        let reservation = slot_bytes(desc, len)?;
        let storage = VersionedStorage::new(
            desc.update,
            reservation,
            || {
                let (bytes, charge) = buffer::initial_bytes(domain, len, reservation, desc.update, source)?;
                #[cfg(feature = "extended-rendering")]
                depth::validate(desc.format, bytes.as_slice())?;
                Ok(TextureVersion {
                    core: domain.target.core.clone(),
                    key,
                    desc,
                    contents: TextureContents::Pixels(bytes),
                    native: NativeSlot::default(),
                    charge,
                    dirty: Cell::new(false),
                })
            },
            &domain.account,
        )?;
        Ok(Self {
            domain: domain.clone(),
            storage,
            #[cfg(feature = "extended-rendering")]
            views: Vec::new(),
            _owner: owner,
        })
    }

    /// No staging or writable CPU storage is created for an import.
    pub(super) fn imported(domain: Rc<ResourceGroup<B>>, value: Rc<TextureVersion<B>>, owner: ResourceCharge) -> Self {
        Self {
            domain,
            storage: VersionedStorage::immutable(value),
            #[cfg(feature = "extended-rendering")]
            views: Vec::new(),
            _owner: owner,
        }
    }
    /// Capture a sampled or transferred revision while the group remains live.
    pub(crate) fn texture(&self) -> Result<&Rc<TextureVersion<B>>, NcStatus> {
        self.domain.ensure_open()?;
        Ok(self.storage.capture())
    }
    /// A device write builds an isolated canonical version first. Only
    /// storage whose complete contents are known can use this path.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn copy_candidate(&self, write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>) -> Result<(usize, Rc<TextureVersion<B>>), NcStatus> {
        let (slot, key) = self.storage.reserve_device()?;
        let previous = self.texture()?;
        let pixels = previous.pixels().ok_or(RENDER_E_UNSUPPORTED)?;
        let charge = Rc::new(self.domain.account.bytes(slot_bytes(previous.desc, pixels.len())?)?);
        let mut bytes = zeroed(pixels.len())?;
        bytes.copy_from_slice(pixels);
        write(&mut bytes)?;
        Ok((
            slot,
            Rc::new(TextureVersion {
                core: previous.core.clone(),
                key,
                desc: previous.desc,
                dirty: Cell::new(false),
                contents: TextureContents::Pixels(VersionBytes::Owned(bytes)),
                native: NativeSlot::default(),
                charge,
            }),
        ))
    }

    /// Change the visible revision only after queue acceptance. Existing
    /// views still pin the old charge independently of this weak lookup.
    #[cfg(feature = "extended-rendering")]
    pub(crate) fn install_copy(&mut self, slot: usize, previous: &TextureVersion<B>, value: Rc<TextureVersion<B>>) {
        self.storage.install_device(slot, &previous.charge, value);
        self.views.clear();
    }

    /// The staging owner remains charged during spare admission.
    pub(crate) fn upload(&mut self, upload: TextureUpload) -> Result<(), NcStatus> {
        self.domain.ensure_open()?;
        self.storage.patch(&self.domain.account, |dest| {
            #[cfg(feature = "extended-rendering")]
            let slices = upload.slices;
            #[cfg(not(feature = "extended-rendering"))]
            let slices = 1;
            for z in 0..slices {
                let (first, target) = upload.offsets(z);
                for row in 0..upload.rows {
                    let start = first + row * upload.pitch;
                    let target = target + row * upload.target_pitch;
                    dest[target..target + upload.width].copy_from_slice(&upload.bytes[start..start + upload.width]);
                }
            }
        })?;
        // Only a successful mutation replaces the head. Live recorded
        // selections still own their original version and its charge.
        #[cfg(feature = "extended-rendering")]
        self.views.clear();
        Ok(())
    }
}

/// Fully staged, bounds-checked input for one write. No source borrow survives.
pub(crate) struct TextureUpload {
    /// Reservation covering the actual input span, including padding.
    _charge: ByteCharge,
    /// Input bytes acquired once before the commit boundary.
    bytes: Vec<u8>,
    /// Offset of the first supplied texel.
    first: usize,
    /// Input byte stride.
    pitch: usize,
    /// First byte of the texture patch.
    target: usize,
    /// Tight byte stride of the existing texture.
    target_pitch: usize,
    /// Active bytes per row.
    width: usize,
    /// Number of block rows per slice.
    rows: usize,
    /// Number of adjacent volume slices or image layers.
    #[cfg(feature = "extended-rendering")]
    slices: usize,
    /// Strides between consecutive slices in the source and destination.
    #[cfg(feature = "extended-rendering")]
    slice_pitches: (usize, usize),
}
impl TextureUpload {
    /// Both spans fit checked allocations. A row or slice pitch can
    /// exceed usize only when there is no advance along that axis.
    fn offsets(&self, _z: usize) -> (usize, usize) {
        #[cfg(feature = "extended-rendering")]
        return (self.first + _z * self.slice_pitches.0, self.target + _z * self.slice_pitches.1);
        #[cfg(not(feature = "extended-rendering"))]
        (self.first, self.target)
    }

    /// Check complete rectangular extents and pitches in constant time. The
    /// last row needs only its active bytes. Trailing source bytes are legal.
    pub(crate) fn read<B: NativeResources>(
        domain: &ResourceGroup<B>,
        desc: GpuTextureDesc,
        region: GpuTextureRegion,
        layout: GpuImageLayout,
        source: ComRef<'_, IGpuDataSourceAbi>,
        collect: impl FnOnce() -> Result<(), NcStatus>,
    ) -> Result<Self, NcStatus> {
        if !domain.permissions.write_resources || !matches!(desc.update, GpuBufferUpdate::Dynamic | GpuBufferUpdate::Streamed) {
            return Err(RENDER_E_PERMISSION);
        }
        #[cfg(feature = "extended-rendering")]
        let footprint = desc.footprint(region, layout)?;
        #[cfg(feature = "extended-rendering")]
        let (width, rows, end, target, target_pitch) = (
            footprint.row_data,
            u64::from(footprint.rows),
            footprint.image_end,
            footprint.texture_offset as usize,
            footprint.texture_row_bytes as usize,
        );
        // The compact provider admits one uncompressed two-dimensional
        // RGBA8 level. Keep the full format table out of this build.
        #[cfg(not(feature = "extended-rendering"))]
        let (width, rows, end, target, target_pitch) = {
            if region.mip != 0 || region.z != 0 || region.depth != 1 || region.width == 0 || region.height == 0 {
                return Err(NC_E_INVALID_ARG);
            }
            if region.x.checked_add(region.width).is_none_or(|end| end > desc.width) || region.y.checked_add(region.height).is_none_or(|end| end > desc.height)
            {
                return Err(NC_E_OUT_OF_RANGE);
            }
            let width = u64::from(region.width) * 4;
            let rows = u64::from(region.height);
            let full = layout.row_bytes.checked_mul(rows).ok_or(NC_E_OUT_OF_RANGE)?;
            if layout.row_bytes < width || layout.slice_bytes < full {
                return Err(NC_E_INVALID_ARG);
            }
            let end = layout
                .offset
                .checked_add(full - layout.row_bytes)
                .and_then(|n| n.checked_add(width))
                .ok_or(NC_E_OUT_OF_RANGE)?;
            let pitch = desc.width as usize * 4;
            (width, rows, end, region.y as usize * pitch + region.x as usize * 4, pitch)
        };
        if end > MAX_BUFFER_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let size = source.byte_count().into_result()?;
        // Reclaim allocations released by the header callback before reserving scratch.
        collect()?;
        domain.ensure_open()?;
        if size < end || size > MAX_BUFFER_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let charge = domain.account.bytes(size as usize)?;
        let mut bytes = zeroed(size as usize)?;
        read_bytes(Some(domain), source, &mut bytes)?;
        #[cfg(feature = "extended-rendering")]
        if matches!(desc.format.info()?.class, GpuTextureClass::Depth | GpuTextureClass::DepthStencil) {
            // Pitched padding belongs to the source, not to the image.
            // Validate all active texels before storage selection.
            for z in 0..region.depth as u64 {
                for y in 0..rows {
                    let start = (layout.offset + z * layout.slice_bytes + y * layout.row_bytes) as usize;
                    depth::validate(desc.format, &bytes[start..start + width as usize])?;
                }
            }
        }
        Ok(Self {
            _charge: charge,
            bytes,
            first: layout.offset as usize,
            pitch: layout.row_bytes as usize,
            target,
            #[cfg(feature = "extended-rendering")]
            slices: region.depth as usize,
            #[cfg(feature = "extended-rendering")]
            slice_pitches: (layout.slice_bytes as usize, footprint.texture_slice_bytes as usize),
            target_pitch,
            width: width as usize,
            rows: rows as usize,
        })
    }
}

/// Weak cache entry for a subrange. Its native allocation is shared
/// across slots, stages and blocks while any capture is still live.
#[cfg(feature = "extended-rendering")]
struct LevelSelection<B: NativeResources> {
    /// First logical storage level. Combined with the selected count
    /// this uniquely identifies the contiguous mip payload.
    base: u32,
    /// The selection owns no registration and disappears with its
    /// final logical capture. Physical retirement retains its receipt.
    version: Weak<TextureVersion<B>>,
}

#[cfg(feature = "extended-rendering")]
impl<B: NativeResources> ResourceManager<B> {
    /// Capture the exact current revision with levels relative to a new
    /// base. Native drivers reupload only this interval from the shared
    /// canonical payload. No GL object parameters on the root are changed.
    pub(crate) fn select_mips(&mut self, handle: &Binding<IGpuTextureAbi>, selection: GpuTextureView) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let texture = self.gpu_textures.resolve(handle)?;
        let source = texture.texture()?;
        let desc = source.desc();
        selection.validate(desc)?;
        if let Some(v) = texture
            .views
            .iter()
            .filter(|e| e.base == selection.base_mip)
            .filter_map(|e| e.version.upgrade())
            .find(|v| v.desc().mip_count == selection.mip_count)
        {
            return Ok(v);
        }
        let first = desc.level(selection.base_mip)?;
        let [width, height, depth_or_layers] = first.extent;
        let selected = GpuTextureDesc {
            width,
            height,
            depth_or_layers,
            mip_count: selection.mip_count,
            update: GpuBufferUpdate::Static,
            usage: GpuTextureUsage::SAMPLED,
            ..desc
        };
        let len = selected.texture_bytes(first.total - first.offset)? as usize;
        let bytes = first.offset as usize..first.offset as usize + len;
        if source.pixels().and_then(|data| data.get(bytes.clone())).is_none() {
            return Err(RENDER_E_UNSUPPORTED);
        }
        // An independent native allocation can start on the first
        // selected mip unless the driver would reject its block extent.
        // In that case reserve the actual uploaded prefix up front.
        let prefixed = B::BLOCK_ALIGNED_TEXTURES && partial_blocks(selected);
        let capacity = if prefixed { bytes.end } else { len };
        let charge = Rc::new(texture.domain.account.bytes(slot_bytes(selected, capacity)?)?);
        let source = source.clone();
        let current = Rc::new(TextureVersion {
            core: source.core.clone(),
            key: self.content_key()?,
            desc: selected,
            dirty: Cell::new(false),
            contents: TextureContents::Levels {
                source,
                bytes,
                #[cfg(feature = "wgpu")]
                base_mip: if prefixed { selection.base_mip } else { 0 },
            },
            native: NativeSlot::default(),
            charge,
        });
        let views = &mut self.gpu_textures.resolve_mut(handle)?.views;
        // At most one live entry per distinct interval. Prune expired
        // entries before reserving, so repeated failed draws cannot grow it.
        views.retain(|e| e.version.strong_count() > 0);
        views.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        views.push(LevelSelection {
            base: selection.base_mip,
            version: Rc::downgrade(&current),
        });
        Ok(current)
    }
}
