//! Ordered, byte-exact buffer and image transfers. Physical buffer writes
//! preserve untouched intervals on the GPU. The native command and queue
//! proof must both succeed before changing the logical destination.
use super::*;
mod import;
mod layout;
mod linear;
pub(super) use import::Staging;
use crate::gpu::{
    native::Fence,
    resource::{BufferVersion, zeroed},
};
use neocogi_com_sdk::{ComMut, NcOutputWriter, NC_E_OUT_OF_RANGE};
use std::ops::Range;

/// Ordered snapshots of native buffers and imported images are resolved
/// only after queue completion. Fixture and authored reads own ready bytes.
pub(super) enum Readback {
    /// Canonical payload from immutable staging.
    Ready(Vec<u8>),
    /// Zeroed destination for native transfer resolution.
    Native(Vec<u8>),
}

impl Readback {
    /// Resolve only transfers backed by a native copy.
    pub(super) fn staging(&mut self) -> Option<&mut [u8]> {
        match self {
            Self::Native(bytes) => Some(bytes),
            Self::Ready(_) => None,
        }
    }
    /// Validate even empty reads at the end before writing to the caller.
    pub(super) fn read(&self, mut out: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let start = usize::try_from(out.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let end = start.checked_add(out.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
        let bytes = match self {
            Self::Ready(bytes) | Self::Native(bytes) => bytes,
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
    /// Release the exact inputs after the driver proof.
    _inputs: Inputs<B>,
}
/// Inputs that must remain alive through native execution.
enum Inputs<B: NativeResources> {
    /// Intermediate images survive early receipt release.
    Batch {
        /// Includes discarded outputs and resolved planes.
        _outputs: Vec<PassImages<B::Image>>,
        /// The consumed entries keep target
        /// references. Their logical block lists moved to the native compiler.
        _operations: Vec<crate::gpu::resource::batch::Op<B>>,
    },
    /// A pass may discard its result or lose all public owners immediately.
    Render { _images: PassImages<B::Image> },
    /// A standalone fence retains no transfer data.
    Fence,
    /// The result retains its own storage.
    Read {
        /// Exact submitted revision.
        _source: Capture<B>,
    },
    /// Both sides of an accepted feedback export survive early handle release.
    Feedback {
        /// Published destination awaiting this proof.
        written: Rc<BufferVersion<B>>,
        /// The completed immutable prefix.
        _data: Rc<crate::gpu::feedback::Data>,
        /// Prior contents supplying any untouched bytes.
        _previous: Rc<BufferVersion<B>>,
    },
    /// The previous destination supplies all bytes outside the edited interval.
    Copy {
        /// Only linear destinations publish an asynchronous page generation.
        written: Capture<B>,
        /// May be the previous destination for a self-copy.
        _source: Capture<B>,
        /// Prior destination, retained independently of public handle expiry.
        _previous: Capture<B>,
    },
}

impl<B: NativeResources, F> SubmissionFence<B, F> {
    /// Either an exact native proof or terminal quarantine after uncertain issue.
    pub(super) fn batch(fence: Option<F>, outputs: Vec<PassImages<B::Image>>, operations: Vec<crate::gpu::resource::batch::Op<B>>) -> Self {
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
                Inputs::Feedback { written, .. } | Inputs::Copy { written: Capture::Buffer(written, _), .. } => {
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
    Read(Handle<'a>, u64, u64),
    /// A distinct buffer or the same destination's old contents.
    Copy(Option<ComRef<'a, IGpuBufferAbi>>, ComMut<'a, IWritableGpuBufferAbi>, GpuBufferCopy),
    /// A canonical region with explicit output pitches.
    ReadTexture(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, GpuImageLayout),
    /// Equal boxes in the same format, with independent origins and mips.
    Texture(Option<ComRef<'a, IGpuTextureAbi>>, ComMut<'a, IGpuTextureAbi>, GpuTextureCopy),
    /// Write only active block rows of a destination buffer.
    Pack(ComRef<'a, IGpuTextureAbi>, GpuTextureRegion, ComMut<'a, IWritableGpuBufferAbi>, GpuImageLayout),
    /// Consume only active bytes in a source buffer.
    Unpack(ComRef<'a, IGpuBufferAbi>, GpuImageLayout, ComMut<'a, IGpuTextureAbi>, GpuTextureRegion),
    /// Read the base mip internally without authorizing export.
    Generate(ComMut<'a, IGpuTextureAbi>, u32, u32),
}

/// An authenticated registration can be looked up again after driver
/// callbacks without holding a reference into the device tables.
#[derive(Clone, Copy)]
enum Handle<'a> {
    /// An exclusive destination or self-copy.
    Writable(ComRef<'a, IWritableGpuBufferAbi>),
    /// Persistent immutable readback.
    Immutable(ComRef<'a, IImmutableGpuBufferAbi>),
    /// Common source for a copy.
    Input(ComRef<'a, IGpuBufferAbi>),
    /// A texture registration, never a public image handle.
    Texture(ComRef<'a, IGpuTextureAbi>),
}

/// A direct operation always writes a fresh, complete version. The same
/// submission retains both versions through completion or uncertain failure.
pub(crate) enum CopyStorage<'a, B: NativeResources> {
    /// A public buffer, excluding private index storage.
    Buffer(&'a BufferVersion<B>),
    /// A single-level, device-owned RGBA8 image.
    Image(&'a TextureVersion<B>),
}

/// Physical D2 rectangle for either texture endpoint. Coordinates are
/// measured from logical row zero. Byte offsets are carried separately.
#[derive(Clone, Copy)]
pub(crate) struct ImageArea {
    /// Image input coordinates, zero for a linear input.
    pub(crate) src: [u32; 2],
    /// Image destination coordinates, zero for a linear output.
    pub(crate) dst: [u32; 2],
    /// Positive extent in texels.
    pub(crate) size: Size,
    /// Row stride in the linear endpoint, always a whole number of texels.
    pub(crate) pitch: u32,
}

/// Validated operation. Native alignment and usage restrictions are
/// checked before preparing either endpoint.
pub(crate) struct DirectCopy<'a, B: NativeResources> {
    /// Frozen input, possibly a slice of an append backing.
    pub(crate) src: CopyStorage<'a, B>,
    /// Unpublished replacement, with no existing native allocation.
    pub(crate) dst: CopyStorage<'a, B>,
    /// Physical source byte offset including the logical slice origin.
    pub(crate) offset: usize,
    /// Physical start of the new bytes in the private destination.
    pub(crate) target: usize,
    /// Active byte count. wgpu includes a final, explicitly zeroed partial word.
    pub(crate) len: usize,
    /// Matching wgpu residues can bypass staging for all interior words.
    #[cfg(feature = "wgpu")]
    pub(crate) middle: Option<(&'a BufferVersion<B>, usize, Range<usize>)>,
    /// None for a pure buffer copy.
    pub(crate) area: Option<ImageArea>,
    /// Read the old level only when there are untouched texels.
    pub(crate) previous_image: Option<&'a TextureVersion<B>>,
    /// A partial linear update preserves every byte outside the patch.
    pub(crate) previous: Option<&'a BufferVersion<B>>,
}

#[cfg(test)]
thread_local! {
    /// Successful direct submissions on this device test thread.
    pub(crate) static DIRECT_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// Private host conversion bytes, excluding requested public reads.
    pub(crate) static CONVERSION_BYTES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Pin exactly the submitted version until the queue proof retires.
enum Capture<B: NativeResources> {
    /// Linear bytes in the submitted allocation.
    Buffer(Rc<BufferVersion<B>>, Range<usize>),
    /// All levels of one image version.
    Texture(Rc<TextureVersion<B>>),
}
impl<B: NativeResources> Capture<B> {
    /// Borrow only the typed version after addressing and authorization.
    fn storage(&self) -> CopyStorage<'_, B> {
        match self {
            Self::Buffer(version, _) => CopyStorage::Buffer(version),
            Self::Texture(version) => CopyStorage::Image(version),
        }
    }
    /// Retain the selected revision without retaining public write access.
    fn retain(&self) -> Self {
        match self {
            Self::Buffer(version, span) => Self::Buffer(version.clone(), span.clone()),
            Self::Texture(version) => Self::Texture(version.clone()),
        }
    }
    /// Pin a logical interval without closing the append cursor.
    fn buffer(input: &crate::gpu::resource::BufferObject<B>) -> Self {
        let start = input.base as usize;
        Self::Buffer(input.current.clone(), start..start + input.desc.byte_len as usize)
    }
    /// Layout checks see only the declared input or output interval.
    fn len(&self) -> Result<usize, NcStatus> {
        match self {
            Self::Buffer(_, range) => Ok(range.len()),
            Self::Texture(t) => Ok(t.desc.texture_bytes(usize::MAX as u64)? as usize),
        }
    }
    /// Image operations need the admitted shape and format.
    fn desc(&self) -> Result<GpuTextureDesc, NcStatus> {
        match self {
            Self::Texture(t) => Ok(t.desc),
            Self::Buffer(..) => Err(NC_E_INVALID_ARG),
        }
    }
}

impl Operation<'_> {
    /// Read and write roots for authorization and late capture.
    fn endpoints(&self) -> (Handle<'_>, Option<Handle<'_>>) {
        use Handle::{Writable, Texture, Input};
        match self {
            Self::Read(b, ..) => (*b, None),
            Self::ReadTexture(t, ..) => (Texture(*t), None),
            Self::Copy(source, dst, _) => {
                let to = dst.as_com_ref();
                (source.map_or(Writable(to), Input), Some(Writable(to)))
            }
            Self::Texture(source, dst, _) => {
                let to = dst.as_com_ref();
                (Texture(source.unwrap_or(to)), Some(Texture(to)))
            }
            Self::Pack(t, _, b, _) => (Texture(*t), Some(Writable(b.as_com_ref()))),
            Self::Unpack(b, _, t, _) => (Input(*b), Some(Texture(t.as_com_ref()))),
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
            Self::Input(handle) => {
                resources.input(handle)?;
                matches!(access, Access::Read)
            }
            Self::Immutable(handle) => {
                resources.get(handle)?;
                matches!(access, Access::Read)
            }
            Self::Writable(handle) => {
                resources.get(handle)?;
                !matches!(access, Access::Generate)
            }
            Self::Texture(handle) => {
                let desc = resources.get(handle)?.read().texture()?.desc;
                match access {
                    Access::Read => desc.usage.contains(GpuTextureUsage::COPY_SRC),
                    Access::Generate => desc.usage.contains(GpuTextureUsage::SAMPLED),
                    Access::Write => desc.update == GpuTextureUpdate::Device && desc.usage.contains(GpuTextureUsage::COPY_DST),
                }
            }
        };
        if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) }
    }
    /// Reauthorize after external work. A private read conveys no right
    /// to apply its stale contents to a newer public revision.
    fn verify<B: NativeResources>(self, resources: &mut ResourceManager<B>, expected: &Capture<B>, access: Access) -> Result<(), NcStatus> {
        self.check(resources, access)?;
        let unchanged = match (expected, self.capture(resources)?) {
            (Capture::Buffer(a, left), Capture::Buffer(b, right)) => Rc::ptr_eq(a, &b) && *left == right,
            (Capture::Texture(a), Capture::Texture(b)) => Rc::ptr_eq(a, &b),
            _ => false,
        };
        if unchanged { Ok(()) } else { Err(RENDER_E_BUSY) }
    }

    /// Lookup occurs after storage selection and retirement callbacks.
    fn capture<B: NativeResources>(self, resources: &mut ResourceManager<B>) -> Result<Capture<B>, NcStatus> {
        Ok(match self {
            Self::Input(b) => Capture::buffer(&resources.input(b)?.read()),
            Self::Writable(b) => Capture::buffer(&resources.get(b)?.read()),
            Self::Immutable(b) => Capture::buffer(&resources.get(b)?.read()),
            Self::Texture(t) => Capture::Texture(resources.get(t)?.read().texture()?.clone()),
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

/// On either outcome the submitted allocations follow the proof.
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
    /// Copy the completed prefix into an exclusively borrowed writable buffer.
    pub(super) fn store_feedback(
        &mut self,
        work: ComRef<'_, IGpuSubmissionAbi>,
        index: GpuResultIndex,
        slot: u32,
        dst: ComRef<'_, IWritableGpuBufferAbi>,
        offset: u64,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let data = self.work.feedback(work, index, slot)?.data.clone();
            let target = self.resources.get(dst)?;
            let info = target.read().desc;
            if !offset.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG.into());
            }
            let end = offset
                .checked_add(data.bytes.len() as u64)
                .filter(|v| *v <= info.byte_len)
                .ok_or(NC_E_OUT_OF_RANGE)?;

            self.select_resource_storage()?;
            Ok((data, offset as usize..end as usize))
        })();
        self.work
            .issue_result(&self.success, |failed| {
                let (data, range) = authorization?;

                self.driver.retire().map_err(failure)?;
                crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)?;
                let target = self.resources.get(dst)?;
                let mut target = target.edit();
                let previous = target.current.clone();
                if range.is_empty() {
                    let proof = issue(failed, &mut self.driver, |d, state| d.fence(state).map_err(failure))?;
                    return Ok((SubmissionFence::standalone(proof), None));
                }

                let (candidate, fence) = if D::DEVICE_STORAGE {
                    let candidate = target.replacement(range.len())?;
                    // Feedback is already on the host and consists of complete
                    // words. Only the completed output needs to be staged.
                    let mut patch = zeroed(range.len())?;
                    patch.copy_from_slice(&data.bytes);
                    let input = target.patch(patch);
                    let copy = linear::request(&input, 0, &previous, &candidate, range);
                    let proof = issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy));
                    (candidate, proof)
                } else {
                    let candidate = target.copy_candidate(range.len(), None, |bytes| {
                        bytes[range].copy_from_slice(&data.bytes);
                        Ok(())
                    })?;
                    let proof = issue(failed, &mut self.driver, |d, state| {
                        d.prepare_buffer(state, &candidate)?;
                        d.fence(state).map_err(failure)
                    });
                    (candidate, proof)
                };
                if fence.is_ok() {
                    target.install_copy(candidate.clone());
                }
                let inputs = Inputs::Feedback {
                    written: candidate,
                    _data: data,
                    _previous: previous,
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
            from.check(&self.resources, access)?;
            if let Some(dest) = to {
                dest.check(&self.resources, Access::Write)?;
                if op.aliases() {
                    return Err(NC_E_INVALID_ARG.into());
                }
            }

            self.select_resource_storage()
        })();
        self.work
            .issue_result(&self.success, |failed| {
                authorization?;
                // An older proof may have released the last pinned version.
                // Observe completed uploads before reserving a new allocation.
                self.driver.retire().map_err(failure)?;
                crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)?;
                Staging::collect(&mut self.staging);
                let source = from.capture(&mut self.resources)?;
                if let Capture::Buffer(version, _) = &source {
                    version.ready()?;
                }
                let previous = to.map(|target| target.capture(&mut self.resources)).transpose()?;
                let mut edit = op.edit(&source, previous.as_ref())?;
                // Native snapshots have no canonical shadow. Issue a normal
                // asynchronous readback for a host read. For a staged device
                // copy fetch only the selected source rectangle.
                let mut staged = None;
                if let Capture::Texture(version) = &source
                    && let Some(image) = version.imported_image()
                {
                    let read = op.import_read(version.desc, &mut edit)?;
                    if to.is_none() {
                        let result = Readback::Native(zeroed(edit.read_len()?)?);
                        let fence = issue(failed, &mut self.driver, |d, state| d.read_pixels(state, image, read).map_err(failure));
                        return finish(failed, fence, Inputs::Read { _source: source }, Some(result));
                    }
                    let Handle::Texture(handle) = from else {
                        return Err(RENDER_E_PERMISSION.into());
                    };
                    let binding = self.resources.observe(handle)?;
                    staged = Some(Staging::copy(&mut self.staging, &mut self.driver, version, binding, read)?);
                }
                // Native linear writes never allocate a host destination.
                // Materialize only an unrepresentable patch and its edge bytes.
                if D::DEVICE_STORAGE && let (
                    Operation::Copy(_, _, region), Capture::Buffer(input, span),
                    Some(Handle::Writable(handle)), Some(Capture::Buffer(old, _)),
                ) = (&op, &source, to, &previous) {
                    let offset = span.start + region.src_offset as usize;
                    let first = region.dst_offset as usize;
                    let range = first..first + region.byte_len as usize;
                    let candidate = self.resources.get(handle)?.read().replacement(range.len())?;
                    let patch = linear::patch(&mut self.staging, &mut self.driver, input, offset, old, range.clone())?;
                    from.verify(&mut self.resources, &source, Access::Read)?;
                    let target = self.resources.get(handle)?;
                    let mut target = target.edit();
                    if !Rc::ptr_eq(old, &target.current) {
                        return Err(RENDER_E_BUSY.into());
                    }
                    #[cfg(feature = "wgpu")]
                    let middle = patch.as_ref().and_then(|p| p.middle.clone());
                    let patch = patch.map(|p| (p.span, target.patch(p.bytes)));
                    let copy = match &patch {
                        Some((range, bytes)) => linear::request(bytes, 0, old, &candidate, range.clone()),
                        None => linear::request(input, offset, old, &candidate, range),
                    };
                    #[cfg(feature = "wgpu")]
                    let copy = DirectCopy { middle: middle.map(|(at, span)| (input.as_ref(), at, span)), ..copy };
                    input.seal();
                    let proof = issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy));
                    if proof.is_ok() {
                        target.install_copy(candidate.clone());
                    }
                    let inputs = Inputs::Copy {
                        written: Capture::Buffer(candidate, 0..old.byte_len()),
                        _source: source,
                        _previous: previous.expect("captured previous version"),
                    };
                    return finish(failed, proof, inputs, None);
                }
                // A read of a physical revision owns the native staging and
                // receipt independently of the private conversion slot.
                if let Capture::Texture(version) = &source && version.fixed() && to.is_none() {
                    let read = op.import_read(version.desc, &mut edit)?;
                    let result = Readback::Native(zeroed(read.len)?);
                    let proof = issue(failed, &mut self.driver, |driver, state| {
                        driver.prepare_image(state, version.clone())?;
                        let image = version.physical().map_err(failure)?;
                        driver.read_pixels(state, &image, read).map_err(failure)
                    });
                    return finish(failed, proof, Inputs::Read { _source: source }, Some(result));
                }
                // Decide before encoding. A legal pitched copy must never
                // build the CPU destination just to test driver eligibility.
                let direct = previous.as_ref().and_then(|dst| edit.area(&source, dst));
                if direct.is_none() && let Capture::Texture(version) = &source && version.fixed() {
                    let read = op.import_read(version.desc, &mut edit)?;
                    staged = Some(Staging::pixels(&mut self.staging, &mut self.driver, version, read)?);
                }
                // A legacy texture conversion consumes just the selected source
                // interval. Validate depth before freezing an open append.
                let mut converted = None;
                let mut conversion = edit;
                if direct.is_none() && D::DEVICE_STORAGE && matches!(op, Operation::Unpack(..))
                    && let Capture::Buffer(buffer, span) = &source
                {
                    let interval = conversion.rebase_linear(span.start)?;
                    converted = Some(Staging::linear(&mut self.staging, &mut self.driver, buffer, interval)?);
                }
                let mut preserve = None;
                if direct.is_none() && D::DEVICE_STORAGE && let Some(Capture::Buffer(old, span)) = &previous
                    && edit.buffer_write_len()? != span.len()
                {
                    old.ready()?;
                    preserve = Some(Staging::linear(&mut self.staging, &mut self.driver, old, span.clone())?);
                }
                if converted.is_some() || preserve.is_some() || staged.is_some() {
                    from.verify(&mut self.resources, &source, Access::Read)?;
                    if let (Some(handle), Some(capture)) = (to, &previous) {
                        handle.verify(&mut self.resources, capture, Access::Write)?;
                    }
                }
                if let (Some(dst), Some(previous)) = (to, previous.as_ref())
                    && (direct.is_some() || matches!(previous, Capture::Texture(t) if t.fixed()))
                {
                    let patch;
                    let (input, area, offset, target) = if let Some((area, offset, target)) = direct {
                        (source.storage(), area, offset, target)
                    } else {
                        let Capture::Texture(old) = previous else { unreachable!("fixed image") };
                        let bytes = converted.as_deref()
                            .or_else(|| staged.as_ref().map(|s| s.bytes.as_slice()))
                            .or_else(|| match &source { Capture::Texture(t) => t.pixels(), _ => None })
                            .ok_or(RENDER_E_UNSUPPORTED)?;
                        let (area, bytes) = conversion.image_patch(old.desc, bytes)?;
                        patch = BufferVersion::patch(&old.core, old.key, bytes);
                        (CopyStorage::Buffer(&patch), area, 0, 0)
                    };
                    let preserve = !edit.complete(previous)?;
                    let len = edit.buffer_write_len()?;
                    let written = match dst {
                        Handle::Texture(handle) => Capture::Texture(self.resources.get(handle)?.read().replacement()?),
                        Handle::Writable(handle) => {
                            let next = self.resources.get(handle)?.read().replacement(len)?;
                            let extent = next.byte_len();
                            Capture::Buffer(next, 0..extent)
                        }
                        _ => unreachable!("authorized write"),
                    };
                    let copy = DirectCopy {
                        src: input, dst: written.storage(), offset, target, len, area: Some(area),
                        previous: match previous { Capture::Buffer(old, _) if preserve => Some(old), _ => None },
                        previous_image: match previous { Capture::Texture(old) if preserve => Some(old), _ => None },
                        #[cfg(feature = "wgpu")]
                        middle: None,
                    };
                    if let Capture::Buffer(input, _) = &source {
                        input.seal();
                    }
                    // Secure the destination before the first effect. No
                    // registration or other fallible work follows acceptance.
                    let proof = match (dst, &written) {
                        (Handle::Texture(handle), Capture::Texture(next)) => {
                            let record = self.resources.get(handle)?;
                            let mut head = record.edit();
                            let result = issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy));
                            if result.is_ok() { head.install_copy(next.clone()); }
                            result
                        }
                        (Handle::Writable(handle), Capture::Buffer(next, _)) => {
                            let record = self.resources.get(handle)?;
                            let mut head = record.edit();
                            let result = issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy));
                            if result.is_ok() { head.install_copy(next.clone()); }
                            result
                        }
                        _ => unreachable!("same destination kind"),
                    };
                    return finish(failed, proof, Inputs::Copy { written, _source: source, _previous: previous.retain() }, None);
                }
                // Depth validation may still reject the copy. Read open bytes
                // in a scoped borrow and freeze only once preparation begins.
                let write = |target: &mut [u8]| match &source {
                    Capture::Buffer(version, range) => match &converted {
                        Some(bytes) => conversion.apply(bytes, target),
                        None => version.with_prefix(|bytes| edit.apply(&bytes[range.clone()], target)),
                    },
                    Capture::Texture(version) => {
                        let bytes = staged.as_ref().map(|s| s.bytes.as_slice()).or_else(|| version.pixels()).ok_or(RENDER_E_UNSUPPORTED)?;
                        edit.apply(bytes, target)
                    }
                };
                let fence = |driver: &mut D, state: &mut IssueState| driver.fence(state).map_err(failure);
                let (accepted, written) = match (to, &previous) {
                    (None, None) => {
                        let mut bytes = zeroed(edit.read_len()?)?;
                        let native = match (&op, &source) {
                            (Operation::Read(_, start, _), Capture::Buffer(buffer, _)) => {
                                issue(failed, &mut self.driver, |d, state| d.read_linear(state, buffer, *start as usize, bytes.len()))
                            }
                            _ => Ok(None),
                        };
                        let (proof, result) = match native {
                            Ok(None) => {
                                write(&mut bytes)?;
                                (issue(failed, &mut self.driver, fence), Readback::Ready(bytes))
                            }
                            Ok(Some(proof)) => (Ok(proof), Readback::Native(bytes)),
                            Err(error) => (Err(error), Readback::Native(bytes)),
                        };
                        return finish(failed, proof, Inputs::Read { _source: source }, Some(result));
                    }
                    (Some(Handle::Writable(handle)), Some(Capture::Buffer(..))) => {
                        let target = self.resources.get(handle)?;
                        let mut target = target.edit();
                        let candidate = target.copy_candidate(edit.buffer_write_len()?, preserve, write)?;
                        if let Capture::Buffer(input, _) = &source {
                            input.seal();
                        }
                        let proof = issue(failed, &mut self.driver, |d, state| {
                            d.prepare_buffer(state, &candidate)?;
                            fence(d, state)
                        });
                        if proof.is_ok() {
                            target.install_copy(candidate.clone());
                        }
                        (proof, Capture::Buffer(candidate, 0..target.desc.byte_len as usize))
                    }
                    (Some(Handle::Texture(handle)), Some(Capture::Texture(_))) => {
                        let target = self.resources.get(handle)?;
                        let mut target = target.edit();
                        let candidate = target.copy_candidate(write)?;
                        if let Capture::Buffer(input, _) = &source {
                            input.seal();
                        }
                        let proof = issue(failed, &mut self.driver, |d, state| {
                            d.prepare_image(state, candidate.clone())?;
                            fence(d, state)
                        });
                        if proof.is_ok() {
                            target.install_copy(candidate.clone());
                        }
                        (proof, Capture::Texture(candidate))
                    }
                    _ => unreachable!("capture uses the exact destination handle"),
                };
                let inputs = Inputs::Copy {
                    written,
                    _source: source,
                    _previous: previous.expect("accepted copy has a destination"),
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
        dst: ComMut<'_, IWritableGpuBufferAbi>,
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
        dst: ComMut<'_, IWritableGpuBufferAbi>,
        region: GpuBufferCopy,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(Some(src), dst, region))
    }
    fn copy_within_buffer_result(&mut self, buffer: ComMut<'_, IWritableGpuBufferAbi>, region: GpuBufferCopy) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Copy(None, buffer, region))
    }
    fn read_immutable_buffer_result(&mut self, src: ComRef<'_, IImmutableGpuBufferAbi>, range: GpuBufferRange) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Read(Handle::Immutable(src), range.offset, range.byte_len))
    }
    fn read_writable_buffer_result(&mut self, src: ComRef<'_, IWritableGpuBufferAbi>, range: GpuBufferRange) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.transfer(Operation::Read(Handle::Writable(src), range.offset, range.byte_len))
    }
}

#[cfg(test)]
mod tests;
