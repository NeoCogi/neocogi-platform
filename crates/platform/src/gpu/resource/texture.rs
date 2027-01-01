//! A texture owns formatted storage. Linear transfers cannot acquire its registration.
use super::*;
pub(crate) mod depth;
pub(crate) mod mip;

/// One independently registered texture. Imports are immutable device images.
pub(crate) struct TextureObject<B: NativeResources> {
    /// All revisions share shape, format and access policy.
    current: Rc<TextureVersion<B>>,
    /// Non-owning lookup for simultaneously captured intervals of this head. Never pins a slot.
    views: Vec<LevelSelection<B>>,
}

/// Three-component arrays use four native lanes on every backend.
/// The suffix is the exact encoded value of one, including for sRGB
/// (where alpha is linear). Packed color already has a native layout.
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
pub(crate) fn physical_format(format: GpuTextureFormat) -> GpuTextureFormat {
    expanded(format).map_or(format, |(physical, _)| physical)
}

/// Check the native upload representation as well as canonical storage before
/// asking a provider to supply any bytes. RGB widens to RGBA. Vulkan may need
/// separate aligned planes for depth and stencil.
pub(super) fn validate_upload(desc: GpuTextureDesc, _len: usize) -> Result<(), NcStatus> {
    if expanded(desc.format).is_some() {
        GpuTextureDesc {
            format: physical_format(desc.format),
            ..desc
        }
        .texture_bytes(MAX_IMAGE_BYTES as u64)?;
    }
    #[cfg(feature = "vulkan")]
    depth::split_size(desc, _len)?;
    Ok(())
}

/// Report the selected implementation's expansion even if native RGB is also available.
pub(crate) fn sampled_support(_format: GpuTextureFormat) -> GpuSupport {
    if expanded(_format).is_some() {
        return GpuSupport::Emulated;
    }
    GpuSupport::Native
}

impl<B: NativeResources> TextureVersion<B> {
    /// Exact native copies are legal only for admitted physical roots.
    pub(crate) fn fixed(&self) -> bool {
        matches!(self.contents, TextureContents::Fixed(_))
    }

    /// A materialized zero revision remains immutable.
    pub(crate) fn zero_image(&self) -> bool {
        matches!(self.contents, TextureContents::Fixed(FixedImage::Zero))
    }

    /// The upload transaction can pin the input without retaining the version.
    pub(crate) fn initial(&self) -> Option<&InitialData> {
        match &self.contents {
            TextureContents::Fixed(FixedImage::Initial(input)) => Some(input),
            _ => None,
        }
    }

    /// Return the initialized slot after successful native preparation.
    pub(crate) fn physical(&self) -> Result<Rc<B::Image>, String> {
        self.native.inspect(false)?.ok_or_else(|| "missing physical image".into())
    }

    /// Produce the descriptor and bytes together, so native pitches and
    /// mip boundaries always use the same representation. Called only for
    /// initial realization and idle refresh. Never mutates the CPU source.
    pub(crate) fn upload_pixels(&self) -> Result<(GpuTextureDesc, InputBytes<'_>), String> {
        if let TextureContents::Fixed(fixed) = &self.contents {
            let pixels = match fixed {
                FixedImage::Zero => {
                    let len = self.desc.texture_bytes(MAX_IMAGE_BYTES as u64).map_err(|e| e.to_string())?;
                    Rc::new(zeroed(len as usize).map_err(|e| e.to_string())?)
                }
                FixedImage::Initial(data) => data.pin().ok_or("image initialization already consumed")?,
                FixedImage::Copy => return Err("unpublished image cannot be sampled".into()),
            };
            return Ok((self.desc, InputBytes::Pinned(pixels)));
        }
        let pixels = self.pixels().ok_or("imported image has no upload bytes")?;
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
            return Ok((desc, InputBytes::Pinned(Rc::new(bytes))));
        }
        #[cfg(any(feature = "glow", feature = "webgl"))]
        if self.desc.format == GpuTextureFormat::Depth24Unorm {
            return Ok((self.desc, InputBytes::Pinned(Rc::new(depth::normalized_words(pixels)?))));
        }
        #[cfg(feature = "vulkan")]
        {
            let size = depth::split_size(self.desc, pixels.len()).map_err(|e| e.to_string())?;
            if size > 0 {
                return Ok((self.desc, InputBytes::Pinned(Rc::new(depth::split(self.desc, pixels, size)?))));
            }
        }
        Ok((self.desc, InputBytes::Borrowed(pixels)))
    }
}

/// Validate format, usage and the entire payload before the first callback.
pub(crate) fn texture_bytes(desc: GpuTextureDesc, supplied: bool) -> Result<usize, NcStatus> {
    if !desc.usage.valid()
        || desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT)
        || desc.usage.contains(GpuTextureUsage::COPY_DST) != (desc.update == GpuTextureUpdate::Device)
    {
        return Err(NC_E_INVALID_ARG);
    }
    let bytes = desc.texture_bytes(MAX_IMAGE_BYTES as u64)?;
    validate_upload(desc, bytes as usize)?;
    // Wider encodings and shapes have a checked CPU representation,
    // but need matching storage and shader support before sampling.
    if !sampled_format(desc.format, desc.dimension, 1) {
        return Err(RENDER_E_UNSUPPORTED);
    }

    if desc.update == GpuTextureUpdate::Device {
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
    if samples != 1 {
        return false;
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
pub(crate) fn partial_blocks(desc: GpuTextureDesc) -> bool {
    desc.format
        .info()
        .is_ok_and(|info| !desc.width.is_multiple_of(info.block[0]) || !desc.height.is_multiple_of(info.block[1]))
}

#[cfg(feature = "wgpu")]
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
        core: &Rc<B::Core>,

        key: ContentKey,
        desc: GpuTextureDesc,
        len: usize,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
        fixed: bool,
    ) -> Result<Self, NcStatus> {
        let contents = if fixed && source.is_none() {
            TextureContents::Fixed(FixedImage::Zero)
        } else {
            let bytes = buffer::initial_bytes(len, desc.update, source)?;
            depth::validate(desc.format, bytes.as_slice())?;
            match bytes {
                VersionBytes::Owned(data) if fixed => TextureContents::Fixed(FixedImage::Initial(InitialData::new(data))),
                bytes => TextureContents::Pixels(bytes),
            }
        };
        Ok(Self::imported(Rc::new(TextureVersion {
            core: core.clone(),
            key,
            desc,
            contents,
            native: NativeSlot::default(),
            dirty: Cell::new(false),
        })))
    }

    /// A single head owns exactly the selected version, including for imports.
    pub(super) fn imported(current: Rc<TextureVersion<B>>) -> Self {
        Self { current, views: Vec::new() }
    }
    /// Capture a sampled or transferred revision.
    pub(crate) fn texture(&self) -> Result<&Rc<TextureVersion<B>>, NcStatus> {
        Ok(&self.current)
    }
    /// An exact replacement carries only the descriptor and identity.
    /// Native initialization and acceptance must precede publication.
    pub(crate) fn replacement(&self) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let previous = &self.current;
        if !previous.fixed() || previous.desc.update != GpuTextureUpdate::Device || !previous.desc.usage.contains(GpuTextureUsage::COPY_DST) {
            return Err(RENDER_E_PERMISSION);
        }
        Ok(Rc::new(TextureVersion {
            core: previous.core.clone(), key: previous.key.next()?, desc: previous.desc,
            dirty: Cell::new(false), contents: TextureContents::Fixed(FixedImage::Copy), native: NativeSlot::default(),
        }))
    }

    /// A device write builds an isolated canonical version first. Only
    /// storage whose complete contents are known can use this path.
    pub(crate) fn copy_candidate(&self, write: impl FnOnce(&mut [u8]) -> Result<(), NcStatus>) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let previous = &self.current;
        if previous.desc.update != GpuTextureUpdate::Device || !previous.desc.usage.contains(GpuTextureUsage::COPY_DST) {
            return Err(RENDER_E_PERMISSION);
        }
        let key = previous.key.next()?;
        let pixels = previous.pixels().ok_or(RENDER_E_UNSUPPORTED)?;

        let mut bytes = zeroed(pixels.len())?;
        bytes.copy_from_slice(pixels);
        write(&mut bytes)?;
        Ok(Rc::new(TextureVersion {
            core: previous.core.clone(),
            key,
            desc: previous.desc,
            dirty: Cell::new(false),
            contents: TextureContents::Pixels(VersionBytes::Owned(bytes)),
            native: NativeSlot::default(),
        }))
    }

    /// Publish only after queue acceptance. Existing captures keep the old version alive.
    pub(crate) fn install_copy(&mut self, value: Rc<TextureVersion<B>>) {
        self.current = value;
        self.views.clear();
    }

    /// Retain staging until the candidate is ready.
    pub(crate) fn upload(&mut self, upload: TextureUpload) -> Result<(), NcStatus> {
        let key = self.current.key.next()?;
        let clear = match self.current.desc.update {
            GpuTextureUpdate::Dynamic => false,
            GpuTextureUpdate::Streamed => true,
            _ => return Err(RENDER_E_PERMISSION),
        };
        // A native use and a recorded draw can each independently pin the old
        // contents. Never edit those bytes, even when no public handle remains.
        if self.current.native.idle()
            && let Some(head) = Rc::get_mut(&mut self.current)
        {
            let TextureContents::Pixels(bytes) = &mut head.contents else {
                return Err(RENDER_E_PERMISSION);
            };
            let dest = bytes.writable()?;
            if clear {
                dest.fill(0);
            }
            upload.apply(dest);
            head.key = key;
            head.dirty.set(true);
        } else {
            let old = self.current.pixels().ok_or(RENDER_E_PERMISSION)?;
            let mut bytes = buffer::UploadBytes::new(old.len())?;
            if !clear {
                bytes.bytes_mut().copy_from_slice(old);
            }
            upload.apply(bytes.bytes_mut());
            self.current = Rc::new(TextureVersion {
                core: self.current.core.clone(),
                key,
                desc: self.current.desc,
                contents: TextureContents::Pixels(VersionBytes::Upload(bytes)),
                native: NativeSlot::default(),
                dirty: Cell::new(false),
            });
        }
        // Only a successful mutation replaces the head. Recorded selections own their original version.
        self.views.clear();
        Ok(())
    }
}

/// Fully staged, bounds-checked input for one write. No source borrow survives.
pub(crate) struct TextureUpload {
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
    slices: usize,
    /// Strides between consecutive slices in the source and destination.
    slice_pitches: (usize, usize),
}
impl TextureUpload {
    /// Footprint and source validation have proved every row before mutation.
    fn apply(&self, dest: &mut [u8]) {
        for z in 0..self.slices {
            let (first, target) = self.offsets(z);
            for row in 0..self.rows {
                let start = first + row * self.pitch;
                let target = target + row * self.target_pitch;
                dest[target..target + self.width].copy_from_slice(&self.bytes[start..start + self.width]);
            }
        }
    }

    /// Both spans fit checked allocations. A row or slice pitch can
    /// exceed usize only when there is no advance along that axis.
    fn offsets(&self, _z: usize) -> (usize, usize) {
        (self.first + _z * self.slice_pitches.0, self.target + _z * self.slice_pitches.1)
    }

    /// Check complete rectangular extents and pitches in constant time. The
    /// last row needs only its active bytes. Trailing source bytes are legal.
    pub(crate) fn read(
        desc: GpuTextureDesc,
        region: GpuTextureRegion,
        layout: GpuImageLayout,
        source: ComRef<'_, IGpuDataSourceAbi>,
        after_header: impl FnOnce() -> Result<(), NcStatus>,
    ) -> Result<Self, NcStatus> {
        if !matches!(desc.update, GpuTextureUpdate::Dynamic | GpuTextureUpdate::Streamed) {
            return Err(RENDER_E_PERMISSION);
        }
        let footprint = desc.footprint(region, layout)?;
        let (width, rows, end, target, target_pitch) = (
            footprint.row_data,
            u64::from(footprint.rows),
            footprint.image_end,
            footprint.texture_offset as usize,
            footprint.texture_row_bytes as usize,
        );
        if end > MAX_IMAGE_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let size = source.byte_count().into_result()?;
        if size < end || size > MAX_IMAGE_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // Settle any frame abandoned by the header callback before copying.
        after_header()?;

        let mut bytes = zeroed(size as usize)?;
        read_bytes(source, &mut bytes)?;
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
            bytes,
            first: layout.offset as usize,
            pitch: layout.row_bytes as usize,
            target,
            slices: region.depth as usize,
            slice_pitches: (layout.slice_bytes as usize, footprint.texture_slice_bytes as usize),
            target_pitch,
            width: width as usize,
            rows: rows as usize,
        })
    }
}

/// Weak cache entry for a subrange. Its native allocation is shared
/// across slots, stages and blocks while any capture is still live.
struct LevelSelection<B: NativeResources> {
    /// First logical storage level. Combined with the selected count
    /// this uniquely identifies the contiguous mip payload.
    base: u32,
    /// The selection owns no registration and disappears with its
    /// final logical capture. Physical retirement retains its receipt.
    version: Weak<TextureVersion<B>>,
}

impl<B: NativeResources> ResourceManager<B> {
    /// Capture the exact current revision with levels relative to a new
    /// base. Native drivers reupload only this interval from the shared
    /// canonical payload. Complete views and cache hits require no new
    /// identity. No GL object parameters on the root are changed.
    pub(crate) fn select_mips(
        &mut self,
        handle: &Weak<Payload<crate::gpu::resource::TextureObject<B>>>,
        selection: GpuTextureView,
    ) -> Result<Rc<TextureVersion<B>>, NcStatus> {
        let texture = handle.upgrade().ok_or(NC_E_DROPPED)?;
        let mut texture = texture.edit();
        let source = texture.texture()?;
        let desc = source.desc();
        selection.validate(desc)?;
        if selection.base_mip == 0 && selection.mip_count == desc.mip_count {
            return Ok(source.clone());
        }
        if let Some(v) = texture
            .views
            .iter()
            .filter(|e| e.base == selection.base_mip)
            .filter_map(|e| e.version.upgrade())
            .find(|v| v.desc().mip_count == selection.mip_count)
        {
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| work.mip_hits += 1);
            return Ok(v);
        }
        let first = desc.level(selection.base_mip)?;
        let [width, height, depth_or_layers] = first.extent;
        let selected = GpuTextureDesc {
            width,
            height,
            depth_or_layers,
            mip_count: selection.mip_count,
            update: GpuTextureUpdate::Static,
            usage: GpuTextureUsage::SAMPLED,
            ..desc
        };
        let len = selected.texture_bytes(first.total - first.offset)? as usize;
        let bytes = first.offset as usize..first.offset as usize + len;
        if source.pixels().and_then(|data| data.get(bytes.clone())).is_none() {
            return Err(RENDER_E_UNSUPPORTED);
        }
        // wgpu requires block-aligned roots, so a partial block can require the original prefix.
        #[cfg(feature = "wgpu")]
        let prefixed = B::BLOCK_ALIGNED_TEXTURES && partial_blocks(selected);
        let source = source.clone();
        let current = Rc::new(TextureVersion {
            core: source.core.clone(),
            key: next_content_key(&mut self.last_storage)?,
            desc: selected,
            dirty: Cell::new(false),
            contents: TextureContents::Levels {
                source,
                bytes,
                #[cfg(feature = "wgpu")]
                base_mip: if prefixed { selection.base_mip } else { 0 },
            },
            native: NativeSlot::default(),
        });
        let views = &mut texture.views;
        // At most one live entry per distinct interval. Prune expired
        // entries before reserving, so repeated failed draws cannot grow it.
        views.retain(|e| e.version.strong_count() > 0);
        views.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        views.push(LevelSelection {
            base: selection.base_mip,
            version: Rc::downgrade(&current),
        });
        #[cfg(any(test, feature = "test-support"))]
        crate::gpu::testing::derived::record(|work| {
            work.mip_selections += 1;
            work.mip_visible_bytes += len as u64;
        });
        Ok(current)
    }
}
