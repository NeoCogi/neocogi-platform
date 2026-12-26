//! A texture owns formatted storage. Linear transfers cannot acquire its registration.
use super::*;

/// One independently registered texture. Imports are immutable device images.
pub(crate) struct TextureObject<B: NativeResources> {
    /// Only the originating group can bind or modify this object.
    pub(crate) domain: Rc<ResourceGroup<B>>,
    /// All revisions share shape, format and access policy.
    storage: VersionedStorage<TextureVersion<B>>,
    /// Public registration quota independent of retained physical contents.
    _owner: ResourceCharge,
}

impl<B: NativeResources> TextureObject<B> {
    /// Validate format, usage and the entire payload before the first callback.
    pub(crate) fn validate(desc: GpuTextureDesc, supplied: bool) -> Result<usize, NcStatus> {
        if !desc.usage.valid()
            || desc.usage.contains(GpuTextureUsage::RENDER_ATTACHMENT)
            || desc.usage.contains(GpuTextureUsage::COPY_DST) != (desc.update == GpuBufferUpdate::Device)
            || desc.mip_count == 0
            || desc.width == 0
            || desc.height == 0
            || desc.depth_or_layers == 0
        {
            return Err(NC_E_INVALID_ARG);
        }
        if desc.mip_count != 1 || desc.dimension != GpuTextureDimension::D2 || desc.depth_or_layers != 1 {
            return Err(RENDER_E_UNSUPPORTED);
        }
        buffer::check_initial(desc.update, supplied)?;
        if desc.width > i32::MAX as u32 || desc.height > i32::MAX as u32 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        rgba_bytes(desc.size())
    }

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
        let storage = VersionedStorage::new(
            desc.update,
            len,
            || {
                let (bytes, charge) = buffer::initial_bytes(domain, len, desc.update, source)?;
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
            _owner: owner,
        })
    }

    /// No staging or writable CPU storage is created for an import.
    pub(super) fn imported(domain: Rc<ResourceGroup<B>>, value: Rc<TextureVersion<B>>, owner: ResourceCharge) -> Self {
        Self {
            domain,
            storage: VersionedStorage::immutable(value),
            _owner: owner,
        }
    }
    /// Capture a sampled or transferred revision while the group remains live.
    pub(crate) fn texture(&self) -> Result<&Rc<TextureVersion<B>>, NcStatus> {
        self.domain.ensure_open()?;
        Ok(self.storage.capture())
    }
    /// The staging owner remains charged during spare admission.
    pub(crate) fn upload(&mut self, upload: TextureUpload) -> Result<(), NcStatus> {
        self.domain.ensure_open()?;
        self.storage.patch(&self.domain.account, |dest| {
            for row in 0..upload.rows {
                let start = upload.first + row * upload.pitch;
                let target = upload.target + row * upload.target_pitch;
                dest[target..target + upload.width].copy_from_slice(&upload.bytes[start..start + upload.width]);
            }
        })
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
    /// Number of rows.
    rows: usize,
}
impl TextureUpload {
    /// Check complete rectangular extents and pitches in constant time. The
    /// last row needs only its active bytes. Trailing source bytes are legal.
    pub(crate) fn read<B: NativeResources>(
        domain: &ResourceGroup<B>,
        desc: GpuTextureDesc,
        region: GpuTextureRegion,
        layout: GpuImageLayout,
        source: ComRef<'_, IGpuDataSourceAbi>,
        collect: impl FnOnce(),
    ) -> Result<Self, NcStatus> {
        if !domain.permissions.write_resources || !matches!(desc.update, GpuBufferUpdate::Dynamic | GpuBufferUpdate::Streamed) {
            return Err(RENDER_E_PERMISSION);
        }
        if region.mip != 0 || region.z != 0 || region.depth != 1 || region.width == 0 || region.height == 0 {
            return Err(NC_E_INVALID_ARG);
        }
        if region.x.checked_add(region.width).is_none_or(|end| end > desc.width) || region.y.checked_add(region.height).is_none_or(|end| end > desc.height) {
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
        if end > MAX_BUFFER_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let size = source.byte_count().into_result()?;
        // Reclaim allocations released by the header callback before reserving scratch.
        collect();
        domain.ensure_open()?;
        if size < end || size > MAX_BUFFER_BYTES as u64 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let charge = domain.account.bytes(size as usize)?;
        let mut bytes = zeroed(size as usize)?;
        read_bytes(Some(domain), source, &mut bytes)?;
        let target_pitch = desc.width as usize * 4;
        Ok(Self {
            _charge: charge,
            bytes,
            first: layout.offset as usize,
            pitch: layout.row_bytes as usize,
            target: region.y as usize * target_pitch + region.x as usize * 4,
            target_pitch,
            width: width as usize,
            rows: rows as usize,
        })
    }
}
