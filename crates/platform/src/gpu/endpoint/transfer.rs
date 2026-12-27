//! Ordered, byte-exact buffer and image transfers. All current writers can construct
//! the complete destination before issue. Keep that immutable staging image
//! for unaligned copies, GL padding and readback. The native upload and
//! queue fence must both succeed before changing the logical destination.
use super::*;
mod import;
mod layout;
pub(super) use import::Staging;
use crate::gpu::{
    budget::{ByteCharge, TransferCharge},
    native::Fence,
    resource::{BufferVersion, zeroed},
};
use neocogi_com_sdk::{ComMut, NcOutputWriter, NC_E_OUT_OF_RANGE};
use std::ops::Range;

/// The CPU path finishes the copy before publication. An imported
/// native image fills its result only after queue completion.
pub(super) enum TransferBytes {
    /// Canonical payload from immutable staging.
    Ready(Vec<u8>),
    /// Zeroed destination for native pixel resolution.
    Native(Vec<u8>),
}

/// Host result, separate from the source, driver, context and group authority.
pub(super) enum Readback {
    /// A group transfer is charged through the lifetime of its receipt.
    Transfer {
        /// Exact requested interval with offset zero relative to the result.
        bytes: TransferBytes,
        /// The result consumes both the global storage and explicit transfer quotas.
        _storage: ByteCharge,
        /// Retain transfer admission through all repeated reads.
        _transfer: TransferCharge,
    },
    /// Host results occupy the device pixel budget. Resolve native bytes
    /// into this zeroed allocation only after the fence signals.
    Pixels(Vec<u8>),
}
impl Readback {
    /// Resolve only transfers backed by a real native pixel copy.
    pub(super) fn staging(&mut self) -> Option<&mut [u8]> {
        match self {
            Self::Pixels(bytes) | Self::Transfer { bytes: TransferBytes::Native(bytes), .. } => Some(bytes),
            Self::Transfer { bytes: TransferBytes::Ready(_), .. } => None,
        }
    }
    /// Validate even empty reads at the end before writing to the caller.
    pub(super) fn read(&self, mut out: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let start = usize::try_from(out.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let end = start.checked_add(out.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
        let bytes = match self {
            Self::Transfer {
                bytes: TransferBytes::Ready(bytes) | TransferBytes::Native(bytes),
                ..
            }
            | Self::Pixels(bytes) => bytes,
        };
        out.extend_from_slice(bytes.get(start..end).ok_or(NC_E_OUT_OF_RANGE)?)
    }
}

/// Exact inputs remain pinned until the proof is retired. Native upload
/// tracking additionally protects any issue that fails before the fence.
pub(super) struct SubmissionFence<B: NativeResources, F> {
    /// Drop the driver proof first on teardown.
    fence: F,
    /// Release the exact inputs and any copy reservation after the driver proof.
    _inputs: Inputs<B, F>,
}
/// Keep impossible combinations of payload and charge out of the queue.
enum Inputs<B: NativeResources, F> {
    /// An offscreen read followed by one additional presentation draw.
    Present {
        /// The submission after the read must complete as well.
        present: F,
        /// The private read source lives until both proofs retire.
        _source: Rc<B::Image>,
    },
    /// A pass may discard its result or lose all public owners immediately.
    Render { _images: PassImages<B::Image> },
    /// A standalone fence has no resource group.
    Fence,
    /// The readback result retains its own storage and transfer charge.
    Read {
        /// Exact submitted revision.
        _source: Capture<B>,
        /// Native readback storage retires with the proof, independently
        /// of the canonical bytes retained for repeated result access.
        _staging: Option<ByteCharge>,
    },
    /// Both sides of an accepted feedback export survive early handle release.
    Feedback {
        /// The completed immutable prefix.
        _data: Rc<crate::gpu::feedback::Data>,
        /// Prior contents supplying any untouched bytes.
        _previous: Rc<BufferVersion<B>>,
        /// Charged until the new fence retires.
        _transfer: TransferCharge,
    },
    /// The previous destination supplies all bytes outside the edited interval.
    Copy {
        /// May be the previous destination for a self-copy.
        _source: Capture<B>,
        /// Prior destination, retained independently of public handle expiry.
        _previous: Capture<B>,
        /// Charged until retirement, including early receipt release.
        _transfer: TransferCharge,
    },
}

impl<B: NativeResources, F> SubmissionFence<B, F> {
    /// Hold a submitted allocation until completion even after a discard.
    pub(super) fn rendered(fence: F, image: Rc<B::Image>) -> Self {
        Self::rendered_pass(
            fence,
            PassImages {
                colors: [Some(image), None, None, None],
                depth: None,
            },
        )
    }

    /// Each color, including discarded slots, belongs to the same issue.
    pub(super) fn rendered_pass(fence: F, images: PassImages<B::Image>) -> Self {
        Self {
            fence,
            _inputs: Inputs::Render { _images: images },
        }
    }
    /// Direct copies use a single proof. A render-only surface requires
    /// an extra proof after drawing the intermediate into the swapchain.
    pub(super) fn presented(fence: F, present: F, source: Rc<B::Image>) -> Self {
        Self {
            fence,
            _inputs: Inputs::Present { present, _source: source },
        }
    }
    /// The native fence already identifies the device and ordered queue.
    pub(super) fn standalone(fence: F) -> Self {
        Self { fence, _inputs: Inputs::Fence }
    }
}
impl<B: NativeResources, F: Fence> Fence for SubmissionFence<B, F> {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        self.fence.resolve_pixels(bytes)
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        if let Inputs::Present { present, .. } = &mut self._inputs {
            // The second fence is ordered after the copy on this queue.
            // Polling the copy also observes any deferred mapping callback.
            return Ok(present.wait(timeout_ns)? && self.fence.wait(0)?);
        }
        self.fence.wait(timeout_ns)
    }
    fn wait_gpu(&self) -> Result<(), String> {
        if let Inputs::Present { present, .. } = &self._inputs {
            return present.wait_gpu();
        }
        self.fence.wait_gpu()
    }
}

/// Byte arithmetic stays wide until the full interval fits admitted storage.
fn interval(offset: u64, len: u64, capacity: u64) -> Result<Range<usize>, NcStatus> {
    if len == 0 {
        return Err(NC_E_INVALID_ARG);
    }
    let end = offset.checked_add(len).filter(|n| *n <= capacity).ok_or(NC_E_OUT_OF_RANGE)?;
    Ok(usize::try_from(offset).map_err(|_| NC_E_OUT_OF_RANGE)?..usize::try_from(end).map_err(|_| NC_E_OUT_OF_RANGE)?)
}

/// A destination has a single exclusive public root. A self-copy
/// supplies it once and reads the immutable previous revision.
enum Operation<'a> {
    /// Stage one contiguous buffer interval.
    Read(ComRef<'a, IGpuBufferAbi>, u64, u64),
    /// A distinct buffer or the same destination's old contents.
    Copy(Option<ComRef<'a, IGpuBufferAbi>>, ComMut<'a, IGpuBufferAbi>, GpuBufferCopy),
    /// A canonical region with explicit output pitches.
    ReadTexture(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, GpuImageLayout),
    /// Equal boxes in the same format, with independent origins and mips.
    Texture(Option<ComRef<'a, IGpuTextureAbi>>, ComMut<'a, IGpuTextureAbi>, GpuTextureCopy),
    /// Write only active block rows of a destination buffer.
    Pack(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, ComMut<'a, IGpuBufferAbi>, GpuImageLayout),
    /// Consume only active bytes in a source buffer.
    Unpack(ComRef<'a, IGpuBufferAbi>, GpuImageLayout, ComMut<'a, IGpuTextureAbi>, GpuTextureRegion),
    /// Read the base mip internally without authorizing export.
    Generate(ComMut<'a, IGpuTextureAbi>, u32, u32),
}

/// An authenticated registration can be looked up again after driver
/// callbacks without holding a reference into the device tables.
#[derive(Clone, Copy)]
enum Handle<'a> {
    /// Direct buffer access also rejects mapped vertex streams.
    Buffer(ComRef<'a, IGpuBufferAbi>),
    /// A texture registration, never a public image handle.
    Texture(ComRef<'a, IGpuTextureAbi>),
}

/// Pin exactly the submitted version until the queue proof retires.
enum Capture<B: NativeResources> {
    /// Linear bytes in the submitted allocation.
    Buffer(Rc<BufferVersion<B>>),
    /// All levels of one image version.
    Texture(Rc<TextureVersion<B>>),
}
impl<B: NativeResources> Capture<B> {
    /// Native-only imports have no canonical byte source.
    fn bytes(&self) -> Result<&[u8], NcStatus> {
        match self {
            Self::Buffer(b) => Ok(b.bytes.as_slice()),
            Self::Texture(t) => t.pixels().ok_or(RENDER_E_UNSUPPORTED),
        }
    }
    /// Image operations need the admitted shape and format.
    fn desc(&self) -> Result<GpuTextureDesc, NcStatus> {
        match self {
            Self::Texture(t) => Ok(t.desc),
            Self::Buffer(_) => Err(NC_E_INVALID_ARG),
        }
    }
}

impl Operation<'_> {
    /// Read and write roots for authorization and late capture.
    fn endpoints(&self) -> (Handle<'_>, Option<Handle<'_>>) {
        use Handle::{Buffer, Texture};
        match self {
            Self::Read(b, ..) => (Buffer(*b), None),
            Self::ReadTexture(t, ..) => (Texture(*t), None),
            Self::Copy(source, dst, _) => {
                let to = dst.as_com_ref();
                (Buffer(source.unwrap_or(to)), Some(Buffer(to)))
            }
            Self::Texture(source, dst, _) => {
                let to = dst.as_com_ref();
                (Texture(source.unwrap_or(to)), Some(Texture(to)))
            }
            Self::Pack(t, _, b, _) => (Texture(*t), Some(Buffer(b.as_com_ref()))),
            Self::Unpack(b, _, t, _) => (Buffer(*b), Some(Texture(t.as_com_ref()))),
            Self::Generate(t, ..) => (Texture(t.as_com_ref()), Some(Texture(t.as_com_ref()))),
        }
    }
    /// Distinct-root entry points must never stand in for self-copy.
    fn aliases(&self) -> bool {
        match self {
            Self::Copy(Some(src), dst, _) => src.as_raw().object == dst.as_com_ref().as_raw().object,
            Self::Texture(Some(src), dst, _) => src.as_raw().object == dst.as_com_ref().as_raw().object,
            _ => false,
        }
    }
}

/// Source reads need explicit export rights. A mip reduction has
/// internal read access only. A destination must match the source group.
enum Access<'a, B: NativeResources> {
    /// Export a version to another resource or to the host.
    Read,
    /// Filter one sampled texture without exposing its contents.
    Generate,
    /// Preserve owner validation even if the other group denies writes.
    Write(&'a Rc<ResourceGroup<B>>),
}

impl Handle<'_> {
    /// Check the usage against this exact registration. Mip generation
    /// reads a sampled level internally and cannot export bytes.
    fn domain<B: NativeResources>(self, resources: &ResourceManager<B>, access: Access<'_, B>) -> Result<Rc<ResourceGroup<B>>, NcStatus> {
        let write = matches!(access, Access::Write(_));
        let (domain, allowed) = match self {
            Self::Buffer(handle) => {
                let buffer = resources.buffer(handle)?;
                let desc = buffer.info();
                (
                    &buffer.domain,
                    if write {
                        desc.update == GpuBufferUpdate::Device && desc.usage.contains(GpuBufferUsage::COPY_DST)
                    } else {
                        desc.usage.contains(GpuBufferUsage::COPY_SRC)
                    },
                )
            }
            Self::Texture(handle) => {
                let texture = resources.gpu_textures.get(handle)?;
                let desc = texture.texture()?.desc;
                (
                    &texture.domain,
                    if write {
                        desc.update == GpuBufferUpdate::Device && desc.usage.contains(GpuTextureUsage::COPY_DST)
                    } else if matches!(access, Access::Generate) {
                        desc.usage.contains(GpuTextureUsage::SAMPLED)
                    } else {
                        desc.usage.contains(GpuTextureUsage::COPY_SRC)
                    },
                )
            }
        };
        if let Access::Write(owner) = access {
            same_domain(owner, domain)?;
        }
        if !allowed || !domain.permissions.allow_transfers || (write && !domain.permissions.write_resources) {
            return Err(RENDER_E_PERMISSION);
        }
        Ok(domain.clone())
    }
    /// Lookup occurs after storage selection and retirement callbacks.
    fn capture<B: NativeResources>(self, resources: &mut ResourceManager<B>) -> Result<Capture<B>, NcStatus> {
        Ok(match self {
            Self::Buffer(b) => Capture::Buffer(resources.buffer_mut(b)?.linear()?.clone()),
            Self::Texture(t) => Capture::Texture(resources.gpu_textures.get(t)?.texture()?.clone()),
        })
    }
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Feedback stores require their own usage bit. Ordinary copy rights
    /// cannot authorize them and they do not grant ordinary copy rights.
    pub(super) fn store_feedback(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
        dst: ComRef<'_, IGpuBufferAbi>,
        offset: u64,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let data = self.work.feedback(work, index, slot)?.data.clone();
            let target = self.resources.buffer(dst)?;
            let group = target.domain.clone();
            data.authorize(&group)?;
            let info = target.info();
            if !group.permissions.write_resources
                || !group.permissions.allow_transfers
                || info.update != GpuBufferUpdate::Device
                || !info.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK)
            {
                return Err(RENDER_E_PERMISSION.into());
            }
            if !offset.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG.into());
            }
            let end = offset
                .checked_add(data.bytes.len() as u64)
                .filter(|v| *v <= info.byte_len)
                .ok_or(NC_E_OUT_OF_RANGE)?;
            self.select_resource_storage(&group)?;
            group.ensure_open()?;
            Ok((group, data, offset as usize..end as usize))
        })();
        self.work
            .issue_result(&self.success, |_| {
                let (group, data, range) = authorization?;
                self.resources.remove_dropped_handles();
                self.driver.retire().map_err(failure)?;
                Self::reclaim(&mut self.resources, &mut self.driver)?;
                group.ensure_open()?;
                let target = self.resources.buffer_mut(dst)?;
                let previous = target.linear()?.clone();
                if range.is_empty() {
                    let proof = self.driver.fence().map_err(failure)?;
                    group.ensure_open()?;
                    return Ok((SubmissionFence::standalone(proof), None));
                }
                let transfer = group.account.transfer(range.len())?;
                let (slot, candidate) = target.copy_candidate(range.len(), |bytes| {
                    bytes[range].copy_from_slice(&data.bytes);
                    Ok(())
                })?;
                self.driver.prepare_buffer(&candidate).map_err(failure)?;
                group.ensure_open()?;
                let fence = self.driver.fence().map_err(failure)?;
                group.ensure_open()?;
                target.install_copy(slot, &previous, candidate);
                self.resources.invalidate_vertices(previous.key);
                let inputs = Inputs::Feedback {
                    _data: data,
                    _previous: previous,
                    _transfer: transfer,
                };
                Ok((SubmissionFence { fence, _inputs: inputs }, None))
            })
            .into()
    }
    /// A copy is installed only after the native upload and queue fence
    /// both succeed and the resource group is still open. During either
    /// native call an external provider can revoke the group.
    fn transfer(&mut self, op: Operation<'_>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let (from, to) = op.endpoints();
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let access = if matches!(op, Operation::Generate(..)) {
                Access::Generate
            } else {
                Access::Read
            };
            let domain = from.domain(&self.resources, access)?;
            if let Some(dest) = to {
                dest.domain(&self.resources, Access::Write(&domain))?;
                if op.aliases() {
                    return Err(NC_E_INVALID_ARG.into());
                }
            }
            self.select_resource_storage(&domain)?;
            domain.ensure_open()?;
            Ok(domain)
        })();
        self.work
            .issue_result(&self.success, |_| {
                let domain = authorization?;
                domain.ensure_open()?;
                // An older proof may have released the last pinned version.
                // Drain native retirement before reserving a new allocation.
                self.resources.remove_dropped_handles();
                self.driver.retire().map_err(failure)?;
                Self::reclaim(&mut self.resources, &mut self.driver)?;
                Staging::collect(&mut self.staging);
                domain.ensure_open()?;
                let source = from.capture(&mut self.resources)?;
                let previous = to.map(|target| target.capture(&mut self.resources)).transpose()?;
                let mut edit = op.edit(&source, previous.as_ref())?;
                let count = edit.count(to.is_none());
                // Native snapshots have no canonical shadow. Issue a normal
                // asynchronous readback for a host read. For a staged device
                // copy fetch only the selected source rectangle.
                let staged;
                let (bytes, transfer) = if let Capture::Texture(version) = &source
                    && let Some(image) = version.imported_image()
                {
                    let read = op.import_read(version.desc, &mut edit)?;
                    if to.is_none() {
                        let staging = domain.account.bytes(D::readback_bytes(read)?)?;
                        let result = Readback::Transfer {
                            _storage: domain.account.bytes(count)?,
                            _transfer: domain.account.transfer(count)?,
                            bytes: TransferBytes::Native(zeroed(count)?),
                        };
                        let fence = self.driver.read_pixels(image, read).map_err(failure)?;
                        domain.ensure_open()?;
                        return Ok((
                            SubmissionFence {
                                fence,
                                _inputs: Inputs::Read { _source: source, _staging: Some(staging) },
                            },
                            Some(result),
                        ));
                    }
                    let Handle::Texture(handle) = from else {
                        return Err(RENDER_E_PERMISSION.into());
                    };
                    let binding = self.resources.gpu_textures.binding(handle)?;
                    staged = Staging::copy(&mut self.staging, &mut self.driver, &domain, version, binding, read)?;
                    domain.ensure_open()?;
                    (staged.bytes.as_slice(), staged.transfer)
                } else {
                    (source.bytes()?, domain.account.transfer(count)?)
                };
                let write = |target: &mut [u8]| edit.apply(bytes, target);
                let fence = |driver: &mut D| -> Result<D::Fence, RenderError> {
                    domain.ensure_open()?;
                    let fence = driver.fence().map_err(failure)?;
                    domain.ensure_open()?;
                    Ok(fence)
                };
                let accepted = match (to, &previous) {
                    (None, None) => {
                        let storage = domain.account.bytes(count)?;
                        let mut bytes = zeroed(count)?;
                        write(&mut bytes)?;
                        let result = Readback::Transfer {
                            bytes: TransferBytes::Ready(bytes),
                            _transfer: transfer,
                            _storage: storage,
                        };
                        let fence = fence(&mut self.driver)?;
                        return Ok((
                            SubmissionFence {
                                fence,
                                _inputs: Inputs::Read { _source: source, _staging: None },
                            },
                            Some(result),
                        ));
                    }
                    (Some(Handle::Buffer(handle)), Some(Capture::Buffer(old))) => {
                        let target = self.resources.buffer_mut(handle)?;
                        let (slot, candidate) = target.copy_candidate(count, write)?;
                        self.driver.prepare_buffer(&candidate).map_err(failure)?;
                        let proof = fence(&mut self.driver)?;
                        target.install_copy(slot, old, candidate);
                        self.resources.invalidate_vertices(old.key);
                        proof
                    }
                    (Some(Handle::Texture(handle)), Some(Capture::Texture(old))) => {
                        let target = self.resources.gpu_textures.get_mut(handle)?;
                        let (slot, candidate) = target.copy_candidate(write)?;
                        self.driver.prepare_image(candidate.clone()).map_err(failure)?;
                        let proof = fence(&mut self.driver)?;
                        target.install_copy(slot, old, candidate);
                        proof
                    }
                    _ => unreachable!("capture uses the exact destination handle"),
                };
                let inputs = Inputs::Copy {
                    _source: source,
                    _previous: previous.expect("accepted copy has a destination"),
                    _transfer: transfer,
                };
                Ok((SubmissionFence { fence: accepted, _inputs: inputs }, None))
            })
            .into()
    }
}

impl<B: NativeResources, D: Driver<B>> IRenderTransfer for Device<B, D> {
    fn copy_texture_result(
        &mut self,
        src: ComRef<'_, IGpuTextureAbi>,
        dst: ComMut<'_, IGpuTextureAbi>,
        region: GpuTextureCopy,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Texture(Some(src), dst, region))
    }
    fn copy_within_texture_result(&mut self, texture: ComMut<'_, IGpuTextureAbi>, region: GpuTextureCopy) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Texture(None, texture, region))
    }
    fn copy_texture_to_buffer_result(
        &mut self,
        src: ComRef<'_, IGpuTextureAbi>,
        region: GpuTextureRegion,
        dst: ComMut<'_, IGpuBufferAbi>,
        layout: GpuImageLayout,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Pack(src, region, dst, layout))
    }
    fn copy_buffer_to_texture_result(
        &mut self,
        src: ComRef<'_, IGpuBufferAbi>,
        layout: GpuImageLayout,
        dst: ComMut<'_, IGpuTextureAbi>,
        region: GpuTextureRegion,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Unpack(src, layout, dst, region))
    }
    fn read_texture_result(
        &mut self,
        src: ComRef<'_, IGpuTextureAbi>,
        region: GpuTextureRegion,
        layout: GpuImageLayout,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::ReadTexture(src, region, layout))
    }
    fn generate_mipmaps_result(&mut self, texture: ComMut<'_, IGpuTextureAbi>, base_mip: u32, last_mip: u32) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Generate(texture, base_mip, last_mip))
    }
    fn copy_buffer_result(
        &mut self,
        src: ComRef<'_, IGpuBufferAbi>,
        dst: ComMut<'_, IGpuBufferAbi>,
        region: GpuBufferCopy,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(Some(src), dst, region))
    }
    fn copy_within_buffer_result(&mut self, buffer: ComMut<'_, IGpuBufferAbi>, region: GpuBufferCopy) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(None, buffer, region))
    }
    fn read_buffer_result(&mut self, src: ComRef<'_, IGpuBufferAbi>, offset: u64, byte_len: u64) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Read(src, offset, byte_len))
    }
}

#[cfg(test)]
mod tests;
