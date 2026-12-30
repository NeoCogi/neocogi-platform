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

/// Host result, separate from the source, driver, context and application handles.
pub(super) enum Readback {
    /// A transfer is charged through the lifetime of its receipt.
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
    /// Drop the driver proof first on teardown. An uncertain native
    /// issue without a proof quarantines every input until shutdown.
    fence: Option<F>,
    /// Release the exact inputs and any copy reservation after the driver proof.
    _inputs: Inputs<B>,
}
/// Keep impossible combinations of payload and charge out of the queue.
enum Inputs<B: NativeResources> {
    /// Every intermediate image and replay charge survives early receipt drop.
    Batch {
        /// Includes discarded outputs and resolved planes.
        _outputs: batch::ChargedList<PassImages<B::Image>>,
        /// The consumed entries keep the replay reservations and target
        /// references. Their logical block lists moved to the native compiler.
        _operations: batch::ChargedList<crate::gpu::resource::batch::Entry<B>>,
    },
    /// A pass may discard its result or lose all public owners immediately.
    Render { _images: PassImages<B::Image> },
    /// A standalone fence retains no transfer data.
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
        /// Published destination awaiting this proof.
        written: Rc<BufferVersion<B>>,
        /// The completed immutable prefix.
        _data: Rc<crate::gpu::feedback::Data>,
        /// Prior contents supplying any untouched bytes.
        _previous: Rc<BufferVersion<B>>,
        /// Charged until the new fence retires.
        _transfer: TransferCharge,
    },
    /// The previous destination supplies all bytes outside the edited interval.
    Copy {
        /// Only linear destinations publish an asynchronous page generation.
        written: Capture<B>,
        /// May be the previous destination for a self-copy.
        _source: Capture<B>,
        /// Prior destination, retained independently of public handle expiry.
        _previous: Capture<B>,
        /// Charged until retirement, including early receipt release.
        _transfer: TransferCharge,
    },
}

impl<B: NativeResources, F> SubmissionFence<B, F> {
    /// Either an exact native proof or terminal quarantine after uncertain issue.
    pub(super) fn batch(
        fence: Option<F>,
        outputs: batch::ChargedList<PassImages<B::Image>>,
        operations: batch::ChargedList<crate::gpu::resource::batch::Entry<B>>,
    ) -> Self {
        Self {
            fence,
            _inputs: Inputs::Batch {
                _outputs: outputs,
                _operations: operations,
            },
        }
    }
    /// The native fence already identifies the device and ordered queue.
    pub(super) fn standalone(fence: F) -> Self {
        Self {
            fence: Some(fence),
            _inputs: Inputs::Fence,
        }
    }
}
impl<B: NativeResources, F: Fence> Fence for SubmissionFence<B, F> {
    fn resolve_pixels(&mut self, bytes: &mut [u8]) -> Result<(), String> {
        self.fence.as_mut().ok_or("unproven issue")?.resolve_pixels(bytes)
    }
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        let Some(fence) = &mut self.fence else { return Ok(false) };
        let result = fence.wait(timeout_ns);
        if !matches!(result, Ok(false)) {
            match &self._inputs {
                Inputs::Feedback { written, .. } | Inputs::Copy { written: Capture::Buffer(written), .. } => {
                    written.complete_write(result.as_ref().map(|_| ()).map_err(|_| RENDER_E_BACKEND))
                }
                _ => {}
            }
        }
        result
    }
    fn wait_gpu(&self) -> Result<(), String> {
        self.fence.as_ref().ok_or("unproven issue")?.wait_gpu()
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
    Read(ComRef<'a, IGpuBufferPageAbi>, u64, u64),
    /// A distinct buffer or the same destination's old contents.
    Copy(Option<ComRef<'a, IGpuBufferPageAbi>>, ComMut<'a, IGpuBufferAbi>, GpuBufferCopy),
    /// A canonical region with explicit output pitches.
    ReadTexture(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, GpuImageLayout),
    /// Equal boxes in the same format, with independent origins and mips.
    Texture(Option<ComRef<'a, IGpuTextureAbi>>, ComMut<'a, IGpuTextureAbi>, GpuTextureCopy),
    /// Write only active block rows of a destination buffer.
    Pack(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, ComMut<'a, IGpuBufferAbi>, GpuImageLayout),
    /// Consume only active bytes in a source buffer.
    Unpack(ComRef<'a, IGpuBufferPageAbi>, GpuImageLayout, ComMut<'a, IGpuTextureAbi>, GpuTextureRegion),
    /// Read the base mip internally without authorizing export.
    Generate(ComMut<'a, IGpuTextureAbi>, u32, u32),
}

/// An authenticated registration can be looked up again after driver
/// callbacks without holding a reference into the device tables.
#[derive(Clone, Copy)]
enum Handle<'a> {
    /// An exclusive destination or self-copy.
    Buffer(ComRef<'a, IGpuBufferAbi>),
    /// One pinned source epoch.
    Page(ComRef<'a, IGpuBufferPageAbi>),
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
        use Handle::{Buffer, Texture, Page};
        match self {
            Self::Read(b, ..) => (Page(*b), None),
            Self::ReadTexture(t, ..) => (Texture(*t), None),
            Self::Copy(source, dst, _) => {
                let to = dst.as_com_ref();
                (source.map_or(Buffer(to), Page), Some(Buffer(to)))
            }
            Self::Texture(source, dst, _) => {
                let to = dst.as_com_ref();
                (Texture(source.unwrap_or(to)), Some(Texture(to)))
            }
            Self::Pack(t, _, b, _) => (Texture(*t), Some(Buffer(b.as_com_ref()))),
            Self::Unpack(b, _, t, _) => (Page(*b), Some(Texture(t.as_com_ref()))),
            Self::Generate(t, ..) => (Texture(t.as_com_ref()), Some(Texture(t.as_com_ref()))),
        }
    }
    /// Distinct-root entry points must never stand in for self-copy.
    fn aliases<B: NativeResources>(&self, resources: &ResourceManager<B>) -> Result<bool, NcStatus> {
        Ok(match self {
            Self::Copy(Some(src), dst, _) => resources.pages.get(*src)?.version.key.storage == resources.buffer(dst.as_com_ref())?.content_key().storage,
            Self::Texture(Some(src), dst, _) => src.as_raw().object == dst.as_com_ref().as_raw().object,
            _ => false,
        })
    }
}

/// Source reads need explicit export rights. A mip reduction has
/// internal read access only. Both endpoints must register on the issuing device.
enum Access {
    /// Export a version to another resource or to the host.
    Read,
    /// Filter one sampled texture without exposing its contents.
    Generate,
    /// Preserve unrelated bytes on a device-authored destination.
    Write,
}

impl Handle<'_> {
    /// Check the usage against this exact registration. Mip generation
    /// reads a sampled level internally and cannot export bytes.
    fn check<B: NativeResources>(self, resources: &ResourceManager<B>, access: Access) -> Result<(), NcStatus> {
        let allowed = match self {
            Self::Page(handle) => resources.pages.get(handle)?.desc.usage.contains(GpuBufferUsage::COPY_SRC),
            Self::Buffer(handle) => {
                let desc = resources.buffer(handle)?.info();
                match access {
                    Access::Read => desc.usage.contains(GpuBufferUsage::COPY_SRC),
                    Access::Generate => false,
                    Access::Write => desc.usage.contains(GpuBufferUsage::COPY_DST),
                }
            }
            Self::Texture(handle) => {
                let desc = resources.gpu_textures.get(handle)?.texture()?.desc;
                match access {
                    Access::Read => desc.usage.contains(GpuTextureUsage::COPY_SRC),
                    Access::Generate => desc.usage.contains(GpuTextureUsage::SAMPLED),
                    Access::Write => desc.update == GpuTextureUpdate::Device && desc.usage.contains(GpuTextureUsage::COPY_DST),
                }
            }
        };
        if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) }
    }
    /// Lookup occurs after storage selection and retirement callbacks.
    fn capture<B: NativeResources>(self, resources: &mut ResourceManager<B>) -> Result<Capture<B>, NcStatus> {
        Ok(match self {
            Self::Page(handle) => {
                let version = resources.pages.get(handle)?.version.clone();
                resources.writers.seal(&version);
                Capture::Buffer(version)
            }
            Self::Buffer(b) => Capture::Buffer(resources.buffer_mut(b)?.linear()?.clone()),
            Self::Texture(t) => Capture::Texture(resources.gpu_textures.get(t)?.texture()?.clone()),
        })
    }
}

/// Cross a native issue boundary after validating all arguments. Drivers
/// retain actual allocations before their first command. A second marker can
/// retire partial work, otherwise the device quarantines the failed operation.
pub(super) fn issue<B: NativeResources, D: Driver<B>, T>(
    failed: &mut Option<completion::Payload<SubmissionFence<B, D::Fence>>>,
    driver: &mut D,
    operation: impl FnOnce(&mut D, &mut IssueState) -> Result<T, RenderError>,
) -> Result<T, RenderError> {
    let mut state = IssueState::default();
    operation(driver, &mut state).inspect_err(|_| {
        if state.attempted() {
            *failed = Some((
                SubmissionFence {
                    fence: driver.fence(&mut state).ok(),
                    _inputs: Inputs::Fence,
                },
                None,
            ));
        }
    })
}

/// A private read has no public submission. If the read itself fails after
/// issue, an independent marker can retire the source, never deliver pixels.
pub(super) fn private_read<B: NativeResources, D: Driver<B>>(
    driver: &mut D,
    image: &Rc<B::Image>,
    read: crate::gpu::readback::PixelRead,
) -> batch::Issue<D::Fence> {
    let mut state = IssueState::default();
    match driver.read_pixels(&mut state, image, read) {
        Ok(proof) => batch::Issue::Submitted(proof),
        Err(e) if state.attempted() => batch::Issue::Failed(failure(e), driver.fence(&mut state).ok()),
        Err(e) => batch::Issue::Rejected(failure(e)),
    }
}

/// On either outcome the submitted allocations and quota follow the proof.
/// A failure before issue has no fallback marker and drops its guards here.
fn finish<B: NativeResources, F>(
    failed: &mut Option<completion::Payload<SubmissionFence<B, F>>>,
    proof: Result<F, RenderError>,
    inputs: Inputs<B>,
    result: Option<Readback>,
) -> Result<completion::Payload<SubmissionFence<B, F>>, RenderError> {
    match proof {
        Ok(fence) => Ok((SubmissionFence { fence: Some(fence), _inputs: inputs }, result)),
        Err(error) => {
            if let Some((partial, held)) = failed {
                partial._inputs = inputs;
                *held = result;
            }
            Err(error)
        }
    }
}
/// Retain a pixel source and its counted staging through a late failure.
pub(super) fn finish_read<B: NativeResources, F>(
    failed: &mut Option<completion::Payload<SubmissionFence<B, F>>>,
    proof: Result<F, RenderError>,
    image: Rc<B::Image>,
    result: Readback,
) -> Result<completion::Payload<SubmissionFence<B, F>>, RenderError> {
    let images = PassImages {
        colors: [Some(image), None, None, None],
        depth: None,
    };
    finish(failed, proof, Inputs::Render { _images: images }, Some(result))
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
            let info = target.info();
            if info.memory != GpuMemory::Device || !info.usage.contains(GpuBufferUsage::TRANSFORM_FEEDBACK) {
                return Err(RENDER_E_PERMISSION.into());
            }
            if !offset.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG.into());
            }
            let end = offset
                .checked_add(data.bytes.len() as u64)
                .filter(|v| *v <= info.byte_len)
                .ok_or(NC_E_OUT_OF_RANGE)?;
            // Even an empty store orders a fence, so reject disabled transfers first.
            if self.account.limits.transfer_bytes == 0 {
                return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE.into());
            }
            self.select_resource_storage()?;
            Ok((data, offset as usize..end as usize))
        })();
        self.work
            .issue_result(&self.success, |_, failed| {
                let (data, range) = authorization?;
                self.resources.remove_dropped_handles();
                self.driver.retire().map_err(failure)?;
                Self::reclaim(&mut self.resources, &mut self.driver)?;
                let target = self.resources.buffer_mut(dst)?;
                let previous = target.linear()?.clone();
                if range.is_empty() {
                    let proof = issue(failed, &mut self.driver, |d, state| d.fence(state).map_err(failure))?;
                    return Ok((SubmissionFence::standalone(proof), None));
                }
                let transfer = self.account.transfer(range.len())?;
                let (slot, candidate) = target.copy_candidate(range.len(), |bytes| {
                    bytes[range].copy_from_slice(&data.bytes);
                    Ok(())
                })?;
                let fence = issue(failed, &mut self.driver, |d, state| {
                    d.prepare_buffer(state, &candidate)?;
                    d.fence(state).map_err(failure)
                });
                if fence.is_ok() {
                    target.install_copy(slot, &previous, candidate.clone());
                    self.resources.invalidate_vertices(previous.key);
                }
                let inputs = Inputs::Feedback {
                    written: candidate,
                    _data: data,
                    _previous: previous,
                    _transfer: transfer,
                };
                finish(failed, fence, inputs, None)
            })
            .into()
    }
    /// A copy is installed only after the native upload and queue fence
    /// both succeed. An unpublished candidate can be dropped on any failure.
    fn transfer(&mut self, op: Operation<'_>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let (from, to) = op.endpoints();
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let access = if matches!(op, Operation::Generate(..)) {
                Access::Generate
            } else {
                Access::Read
            };
            if !matches!(&op, Operation::Read(page,..) if self.resources.pages.get(*page)?.desc.memory==GpuMemory::Readback) {
                from.check(&self.resources, access)?;
            }
            if let Some(dest) = to {
                dest.check(&self.resources, Access::Write)?;
                if op.aliases(&self.resources)? {
                    return Err(NC_E_INVALID_ARG.into());
                }
            }
            if self.account.limits.transfer_bytes == 0 {
                return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE.into());
            }
            self.select_resource_storage()
        })();
        self.work
            .issue_result(&self.success, |_, failed| {
                authorization?;
                // An older proof may have released the last pinned version.
                // Drain native retirement before reserving a new allocation.
                self.resources.remove_dropped_handles();
                self.driver.retire().map_err(failure)?;
                Self::reclaim(&mut self.resources, &mut self.driver)?;
                Staging::collect(&mut self.staging);
                let source = from.capture(&mut self.resources)?;
                if let Capture::Buffer(version) = &source {
                    version.ready()?;
                }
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
                        let staging = self.account.bytes(D::readback_bytes(read)?)?;
                        let result = Readback::Transfer {
                            _storage: self.account.bytes(count)?,
                            _transfer: self.account.transfer(count)?,
                            bytes: TransferBytes::Native(zeroed(count)?),
                        };
                        let fence = issue(failed, &mut self.driver, |d, state| d.read_pixels(state, image, read).map_err(failure));
                        return finish(failed, fence, Inputs::Read { _source: source, _staging: Some(staging) }, Some(result));
                    }
                    let Handle::Texture(handle) = from else {
                        return Err(RENDER_E_PERMISSION.into());
                    };
                    let binding = self.resources.gpu_textures.binding(handle)?;
                    staged = Staging::copy(&mut self.staging, &mut self.driver, &self.account, version, binding, read)?;
                    (staged.bytes.as_slice(), staged.transfer)
                } else {
                    (source.bytes()?, self.account.transfer(count)?)
                };
                let write = |target: &mut [u8]| edit.apply(bytes, target);
                let fence = |driver: &mut D, state: &mut IssueState| driver.fence(state).map_err(failure);
                let (accepted, written) = match (to, &previous) {
                    (None, None) => {
                        let storage = self.account.bytes(count)?;
                        let mut bytes = zeroed(count)?;
                        let native = match (&op, &source) {
                            (Operation::Read(_, start, _), Capture::Buffer(page)) if matches!(page.role(), crate::gpu::resource::LinearRole::Readback) => {
                                issue(failed, &mut self.driver, |d, state| d.read_linear(state, page, *start as usize))
                            }
                            _ => Ok(None),
                        };
                        let (proof, bytes) = match native {
                            Ok(None) => {
                                write(&mut bytes)?;
                                (issue(failed, &mut self.driver, fence), TransferBytes::Ready(bytes))
                            }
                            Ok(Some(proof)) => (Ok(proof), TransferBytes::Native(bytes)),
                            Err(error) => (Err(error), TransferBytes::Native(bytes)),
                        };
                        let result = Readback::Transfer {
                            bytes,
                            _storage: storage,
                            _transfer: transfer,
                        };
                        return finish(failed, proof, Inputs::Read { _source: source, _staging: None }, Some(result));
                    }
                    (Some(Handle::Buffer(handle)), Some(Capture::Buffer(old))) => {
                        let target = self.resources.buffer_mut(handle)?;
                        let (slot, candidate) = target.copy_candidate(count, write)?;
                        let proof = issue(failed, &mut self.driver, |d, state| {
                            d.prepare_buffer(state, &candidate)?;
                            fence(d, state)
                        });
                        if proof.is_ok() {
                            target.install_copy(slot, old, candidate.clone());
                            self.resources.invalidate_vertices(old.key);
                        }
                        (proof, Capture::Buffer(candidate))
                    }
                    (Some(Handle::Texture(handle)), Some(Capture::Texture(old))) => {
                        let target = self.resources.gpu_textures.get_mut(handle)?;
                        let (slot, candidate) = target.copy_candidate(write)?;
                        let proof = issue(failed, &mut self.driver, |d, state| {
                            d.prepare_image(state, candidate.clone())?;
                            fence(d, state)
                        });
                        if proof.is_ok() {
                            target.install_copy(slot, old, candidate.clone());
                        } else if failed.is_some() {
                            target.retain_copy(slot, &candidate);
                        }
                        (proof, Capture::Texture(candidate))
                    }
                    _ => unreachable!("capture uses the exact destination handle"),
                };
                let inputs = Inputs::Copy {
                    written,
                    _source: source,
                    _previous: previous.expect("accepted copy has a destination"),
                    _transfer: transfer,
                };
                finish(failed, accepted, inputs, None)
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
        src: ComRef<'_, IGpuBufferPageAbi>,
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
        src: ComRef<'_, IGpuBufferPageAbi>,
        dst: ComMut<'_, IGpuBufferAbi>,
        region: GpuBufferCopy,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(Some(src), dst, region))
    }
    fn copy_within_buffer_result(&mut self, buffer: ComMut<'_, IGpuBufferAbi>, region: GpuBufferCopy) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(None, buffer, region))
    }
    fn read_buffer_result(&mut self, src: ComRef<'_, IGpuBufferPageAbi>, range: GpuBufferRange) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Read(src, range.offset, range.byte_len))
    }
}

#[cfg(test)]
mod tests;
