//! Tentative uploads. No queue writes escape when a pass fails to compile.
use super::*;
use crate::gpu::budget::ByteCharge;
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_RANGE};
use std::sync::OnceLock;

/// One whole-buffer mapping generation. Never share a callback across retries.
pub(super) struct LinearCopy {
    /// Destination owns the original backing charge and any reusable page.
    buffer: Rc<Buffer>,
    /// Taken on a successful write remap, otherwise disposed with this use.
    staging: Option<wgpu::Buffer>,
    /// Word-aligned source and destination interval.
    span: std::ops::Range<u64>,
    /// One-use copies do not request a remap.
    remap: Option<Arc<OnceLock<Result<(), wgpu::BufferAsyncError>>>>,
}
impl LinearCopy {
    /// Issue only after the last GPU copy or after discarding an unsubmitted encoder.
    fn remap(&self) {
        if let Some(progress) = &self.remap {
            let progress = progress.clone();
            self.source().map_async(wgpu::MapMode::Write, .., move |outcome| {
                let _ = progress.set(outcome);
            });
        }
    }

    /// A failed callback disposes the page. The next edit allocates a replacement.
    fn pending(&self) -> bool {
        self.remap.as_ref().is_some_and(|map| map.get().is_none())
    }

    /// The staging buffer lives until this generation can be dropped.
    fn source(&self) -> &wgpu::Buffer {
        self.staging.as_ref().expect("live page copy")
    }
}

impl Drop for LinearCopy {
    fn drop(&mut self) {
        if matches!(self.remap.as_ref().and_then(|state| state.get()), Some(Ok(()))) {
            self.buffer.staging.as_ref().expect("reusable page").set(self.staging.take());
        }
    }
}

/// Region in an aligned, dedicated staging buffer, using block units for rows.
#[derive(Clone, Copy, Debug)]
struct Region {
    /// Destination mip in the actual allocation, including hidden prefixes.
    mip: u32,
    /// Aligned destination texel origin.
    origin: wgpu::Origin3d,
    /// Includes the complete physical blocks on compressed mip edges.
    extent: wgpu::Extent3d,
    /// Starting byte in the complete, tight input payload.
    offset: usize,
    /// Tight pitches of the original payload.
    row: usize,
    /// Distance between consecutive unpadded source layers.
    slice: usize,
    /// Bytes copied per row, excluding alignment padding.
    active: usize,
    /// Aligned bytes per row and block rows per staging slice.
    pitch: u32,
    /// Number of complete block rows per staging slice.
    rows: u32,
    /// Includes the final padded row.
    size: usize,
}

/// Split only if necessary, by layers, then block rows and finally block columns.
/// The iterator is replayable for exact admission before the first allocation.
fn regions(desc: GpuTextureDesc, limit: u64, mut visit: impl FnMut(Region) -> Result<(), NcStatus>) -> Result<(), NcStatus> {
    let alignment = u64::from(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let address = |value| usize::try_from(value).map_err(|_| NC_E_OUT_OF_RANGE);
    let dimension = |value| u32::try_from(value).map_err(|_| NC_E_OUT_OF_RANGE);
    for (mip, level) in desc.levels()?.enumerate() {
        let [width, height, layers] = level.extent;
        let [bw, bh] = level.info.block;
        let unit = u64::from(level.info.bytes);
        let columns = width.div_ceil(bw);
        let rows = height.div_ceil(bh);
        let max_columns = dimension((limit / alignment * alignment / unit).min(u64::from(columns)))?;
        if max_columns == 0 {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // Depth transfers must cover a complete plane in X and Y.
        if desc.format == GpuTextureFormat::Depth16Unorm
            && level
                .row
                .checked_next_multiple_of(alignment)
                .and_then(|pitch| pitch.checked_mul(u64::from(rows)))
                .is_none_or(|size| size > limit)
        {
            return Err(NC_E_OUT_OF_RANGE);
        }
        // Guard all later source address arithmetic by validating the complete payload.
        address(level.total)?;
        let mut x = 0;
        while x < columns {
            let n = max_columns.min(columns - x);
            let active = u64::from(n) * unit;
            let pitch = active.checked_next_multiple_of(alignment).ok_or(NC_E_OUT_OF_RANGE)?;
            let max_rows = dimension((limit / pitch).min(u64::from(rows)))?;
            let mut y = 0;
            while y < rows {
                let h = max_rows.min(rows - y);
                let stride = pitch.checked_mul(u64::from(h)).ok_or(NC_E_OUT_OF_RANGE)?;
                let max_layers = dimension((limit / stride).min(u64::from(layers)))?;
                let mut z = 0;
                while z < layers {
                    let depth = max_layers.min(layers - z);
                    // All offsets are inside this checked canonical mip.
                    let offset = level.offset + level.slice * u64::from(z) + level.row * u64::from(y) + unit * u64::from(x);
                    visit(Region {
                        mip: mip as u32,
                        origin: wgpu::Origin3d {
                            x: x.checked_mul(bw).ok_or(NC_E_OUT_OF_RANGE)?,
                            y: y.checked_mul(bh).ok_or(NC_E_OUT_OF_RANGE)?,
                            z,
                        },
                        extent: wgpu::Extent3d {
                            width: n.checked_mul(bw).ok_or(NC_E_OUT_OF_RANGE)?,
                            height: h.checked_mul(bh).ok_or(NC_E_OUT_OF_RANGE)?,
                            depth_or_array_layers: depth,
                        },
                        offset: address(offset)?,
                        row: address(level.row)?,
                        slice: address(level.slice)?,
                        active: address(active)?,
                        pitch: dimension(pitch)?,
                        rows: h,
                        size: address(stride * u64::from(depth))?,
                    })?;
                    z += depth;
                }
                y += h;
            }
            x += n;
        }
    }
    Ok(())
}

/// wgpu-hal's GL adapter uses the row pitch to compute the size passed
/// to glCompressedTexSubImage. A padded buffer copy gives GL the wrong
/// compressed byte count. Keep checked tight regions until queue issue.
pub(super) struct CompressedCopy {
    /// One contiguous payload for all bands and layers.
    data: Vec<u8>,
    /// Offsets index the tight payload. Rows are adjacent.
    regions: Vec<Region>,
    /// The destination stays alive through queue completion.
    image: Rc<Image>,
    /// Both the tight CPU storage and the queue staging allowance.
    _charge: Option<ByteCharge>,
}

impl CompressedCopy {
    /// Called inside the submission error scopes after installing all owners.
    /// No validation or retryable failure may intervene before queue.submit.
    pub(super) fn write(&self, queue: &wgpu::Queue) {
        for region in &self.regions {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.image._texture,
                    mip_level: region.mip,
                    origin: region.origin,
                    aspect: wgpu::TextureAspect::All,
                },
                &self.data[region.offset..region.offset + region.size],
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(region.active as u32),
                    rows_per_image: Some(region.rows),
                },
                region.extent,
            );
        }
    }
}

/// A staged image is installed only after every region has been filled.
pub(super) struct ImageCopy {
    /// Private staging per region, submitted in order.
    copies: Vec<(Region, wgpu::Buffer)>,
    /// Logical image lifetime includes its existing texture charge.
    image: Rc<Image>,
    /// Aggregate temporary physical capacity, including every byte of padding.
    _charge: Option<ByteCharge>,
}

impl ImageCopy {
    /// Per-mip origins refer to the actual native allocation.
    fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        for (r, staging) in &self.copies {
            encoder.copy_buffer_to_texture(
                wgpu::TexelCopyBufferInfo {
                    buffer: staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(r.pitch),
                        rows_per_image: Some(r.rows),
                    },
                },
                wgpu::TexelCopyTextureInfo {
                    texture: &self.image._texture,
                    mip_level: r.mip,
                    origin: r.origin,
                    aspect: if self.image.format == GpuTextureFormat::Depth16Unorm {
                        wgpu::TextureAspect::DepthOnly
                    } else {
                        wgpu::TextureAspect::All
                    },
                },
                r.extent,
            );
        }
    }
}

impl Executor {
    /// Recover the original application status at the endpoint boundary.
    pub(super) fn admission<T>(&mut self, value: Result<T, NcStatus>) -> Result<T, String> {
        value.map_err(|status| {
            self.upload_status.get_or_insert(status);
            status.to_string()
        })
    }

    /// Observe creation scopes before touching the mapped range.
    fn staging(&self, size: u64) -> Result<wgpu::Buffer, String> {
        self.core.scoped(|| {
            Ok(self.core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("neocogi.pending.upload"),
                size,
                usage: wgpu::BufferUsages::MAP_WRITE | wgpu::BufferUsages::COPY_SRC,
                mapped_at_creation: true,
            }))
        })
    }

    /// Calculate and charge the whole padded payload before allocating a region.
    pub(super) fn stage_image(&mut self, image: &Rc<Image>, desc: GpuTextureDesc, pixels: &[u8]) -> Result<(), String> {
        let limit = self.core.device.limits().max_buffer_size;
        #[cfg(test)]
        let limit = limit.min(self.upload_limit);
        let mut total = 0usize;
        let mut count = 0usize;
        self.admission(regions(desc, limit, |region| {
            total = total.checked_add(region.size).ok_or(NC_E_OUT_OF_RANGE)?;
            count = count.checked_add(1).ok_or(NC_E_OUT_OF_RANGE)?;
            Ok(())
        }))?;
        let tight = image._texture.format().is_compressed() && self.core.device.adapter_info().backend == wgpu::Backend::Gl;
        if tight {
            total = self.admission(total.checked_add(pixels.len()).ok_or(NC_E_OUT_OF_RANGE))?;
        }
        let charge = self.admission(image._charge.as_ref().map(|charge| charge.staging(total)).transpose())?;
        self.reserve_uploads(1)?;
        let mut pending = Vec::new();
        self.admission(pending.try_reserve_exact(count).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY))?;
        self.admission(regions(desc, limit, |region| {
            pending.push(region);
            Ok(())
        }))?;
        if tight {
            let mut data = Vec::new();
            self.admission(data.try_reserve_exact(pixels.len()).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY))?;
            for region in &mut pending {
                let offset = data.len();
                for z in 0..region.extent.depth_or_array_layers as usize {
                    let layer = region.offset + z * region.slice;
                    for row in 0..region.rows as usize {
                        let start = layer + row * region.row;
                        data.extend_from_slice(pixels.get(start..start + region.active).ok_or("short compressed payload")?);
                    }
                }
                region.offset = offset;
                region.size = data.len() - offset;
            }
            self.uploads.push(Upload::Compressed(CompressedCopy {
                data,
                regions: pending,
                image: image.clone(),
                _charge: charge,
            }));
            image.retry.set(false);
            return Ok(());
        }
        let mut copies = Vec::new();
        self.admission(copies.try_reserve_exact(count).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY))?;
        for region in pending {
            let staging = self.staging(region.size as u64)?;
            {
                let mut mapped = staging.get_mapped_range_mut(..).map_err(|e| e.to_string())?;
                let pitch = region.pitch as usize;
                let padding = [0; wgpu::COPY_BYTES_PER_ROW_ALIGNMENT as usize];
                for z in 0..region.extent.depth_or_array_layers as usize {
                    let layer = region.offset + z * region.slice;
                    for row in 0..region.rows as usize {
                        let start = layer + row * region.row;
                        let dst = (z * region.rows as usize + row) * pitch;
                        let data = pixels.get(start..start + region.active).ok_or("short texture payload")?;
                        mapped.slice(dst..dst + region.active).copy_from_slice(data);
                        if pitch > region.active {
                            mapped
                                .slice(dst + region.active..dst + pitch)
                                .copy_from_slice(&padding[..pitch - region.active]);
                        }
                    }
                }
            }
            staging.unmap();
            copies.push((region, staging));
        }
        self.uploads.push(Upload::Image(ImageCopy {
            copies,
            image: image.clone(),
            _charge: charge,
        }));
        image.retry.set(false);
        Ok(())
    }

    /// An immutable private input uses a one-use page. A mutable linear page
    /// reuses its mapping after both the queue and the map callback complete.
    pub(super) fn fill_buffer(&mut self, buffer: &Rc<Buffer>, bytes: &[u8], dirty: std::ops::Range<usize>) -> Result<(), String> {
        self.reserve_uploads(1)?;
        let staging = match buffer.staging.as_ref().and_then(std::cell::Cell::take) {
            Some(staging) => staging,
            None => self.staging(buffer.raw.size())?,
        };
        let span = Self::write_mapped(&staging, bytes, dirty)?;
        let remap = buffer.staging.as_ref().map(|_| Arc::default());
        self.uploads.push(Upload::Copy(LinearCopy {
            buffer: buffer.clone(),
            staging: Some(staging),
            span,
            remap,
        }));
        buffer.retry.set(false);
        Ok(())
    }

    /// A 32-byte clear uniform is encoded with its pass. A failed plan
    /// drops both handles without relying on a later queue submission.
    pub(super) fn clear_buffer(&mut self, block: &Block, bytes: &[u8; 32]) -> Result<wgpu::Buffer, String> {
        self.reserve_uploads(1)?;
        let charge = self.admission(block.retain_capacity().staging(bytes.len()))?;
        let raw = self.core.scoped(|| {
            Ok(self.core.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("neocogi.gpu.clear.value"),
                size: 32,
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }))
        })?;
        let staging = self.staging(32)?;
        Self::write_mapped(&staging, bytes, 0..32)?;
        self.uploads.push(Upload::Clear {
            raw: raw.clone(),
            staging,
            _charge: charge,
        });
        Ok(raw)
    }

    /// Finish and validate all copies before establishing the issue boundary.
    pub(super) fn encode_uploads(&self) -> Result<Option<wgpu::CommandBuffer>, String> {
        self.core.scoped(|| {
            let mut copies = None;
            for upload in &self.uploads {
                if matches!(upload, Upload::Read(_) | Upload::Buffer { .. } | Upload::Compressed(_)) {
                    continue;
                }
                let encoder = copies.get_or_insert_with(|| {
                    self.core
                        .device
                        .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("neocogi.uploads") })
                });
                match upload {
                    Upload::Copy(copy) => {
                        let span = &copy.span;
                        encoder.copy_buffer_to_buffer(copy.source(), span.start, &copy.buffer.raw, span.start, span.end - span.start);
                    }
                    Upload::Image(copy) => copy.encode(encoder),
                    Upload::Clear { raw, staging, .. } => encoder.copy_buffer_to_buffer(staging, 0, raw, 0, raw.size()),
                    _ => unreachable!("copy operation"),
                }
            }
            Ok(copies.map(wgpu::CommandEncoder::finish))
        })
    }

    /// Discard every tentative upload. Unmapped reusable pages need a real
    /// remap even though the encoder was never submitted. No dummy queue call.
    pub(in crate::gpu::backends::wgpu) fn cancel_batch(&mut self) {
        self.batch = false;
        self.uploads.retain(|upload| match upload {
            Upload::Copy(copy) => {
                copy.buffer.retry.set(true);
                copy.remap.is_some()
            }
            Upload::Compressed(copy) => {
                copy.image.retry.set(true);
                false
            }
            Upload::Image(copy) => {
                copy.image.retry.set(true);
                false
            }
            _ => false,
        });
        if self.uploads.is_empty() {
            // There is no separately budgeted idle cache for upload records.
            self.uploads = Vec::new();
            return;
        }
        self.submitted.push(Submitted {
            completion: Completion::Cancelled,
            _blocks: super::ChargedList::empty(),
            _uploads: std::mem::take(&mut self.uploads),
            _capacity: Vec::new(),
            _attachments: super::ChargedList::empty(),
        });
        for upload in &self.submitted.last().expect("installed remaps")._uploads {
            upload.start();
        }
    }
}

impl Upload {
    /// Each use schedules at most one mapping request, after issue or on cancellation.
    pub(super) fn start(&self) {
        match self {
            Self::Copy(copy) => copy.remap(),
            Self::Read(read) => read.start(),
            _ => {}
        }
    }

    /// Queue completion alone cannot release a delayed map generation.
    pub(super) fn pending(&self) -> bool {
        match self {
            Self::Copy(copy) => copy.pending(),
            Self::Read(read) => read.pending(),
            _ => false,
        }
    }
}

/// Exercise the 512 MiB footprint arithmetically, without allocating it.
#[test]
fn pitch_limits_include_padding_and_split_at_legal_boundaries() {
    let desc = GpuTextureDesc {
        dimension: GpuTextureDimension::D2Array,
        depth_or_layers: 256,
        ..GpuTextureDesc::sampled_2d(Size { width: 1, height: 8192 }, GpuTextureFormat::R8Unorm, GpuTextureUpdate::Static)
    };
    let mut total = 0;
    let mut count = 0;
    regions(desc, 256 << 20, |r| {
        assert_eq!(r.origin.z, count * 128);
        assert_eq!(r.extent.depth_or_array_layers, 128);
        assert_eq!(r.pitch, 256);
        assert_eq!(r.rows, 8192);
        assert_eq!(r.size, 256 << 20);
        count += 1;
        total += r.size;
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 2);
    assert_eq!(total, 512 << 20);
    assert_eq!(total - 256 + 1, 536_870_657);
    assert_eq!(regions(desc, 255, |_| Ok(())), Err(NC_E_OUT_OF_RANGE));
    let wide = GpuTextureDesc::sampled_2d(Size { width: 129, height: 2 }, GpuTextureFormat::Rgba8Unorm, GpuTextureUpdate::Static);
    let mut runs = Vec::new();
    regions(wide, 256, |r| {
        runs.push((r.offset, r.active));
        assert_eq!(r.size, 256);
        Ok(())
    })
    .unwrap();
    assert_eq!(runs, [(0, 256), (516, 256), (256, 256), (772, 256), (512, 4), (1028, 4)]);
    let depth = GpuTextureDesc {
        format: GpuTextureFormat::Depth16Unorm,
        ..wide
    };
    assert_eq!(regions(depth, 256, |_| Ok(())), Err(NC_E_OUT_OF_RANGE));
}

/// A selected partial compressed mip copies complete edge blocks from its prefix.
#[test]
fn compressed_prefix_uses_physical_blocks_per_level() {
    let desc = GpuTextureDesc {
        mip_count: 3,
        ..GpuTextureDesc::sampled_2d(Size { width: 12, height: 8 }, GpuTextureFormat::Etc2Rgb8Unorm, GpuTextureUpdate::Static)
    };
    let mut extents = Vec::new();
    regions(desc, 1024, |r| {
        extents.push((r.mip, r.extent.width, r.extent.height, r.offset, r.active, r.size));
        Ok(())
    })
    .unwrap();
    assert_eq!(extents, [(0, 12, 8, 0, 24, 512), (1, 8, 4, 48, 16, 256), (2, 4, 4, 64, 8, 256)]);
}
