//! Ordered, byte-exact buffer and image transfers. Physical buffer writes
//! preserve untouched intervals on the GPU. The native command and queue
//! proof must both succeed before changing the logical destination.
use super::*;
use crate::gpu::{
    native::Fence,
    resource::{BufferVersion, zeroed},
};
use neocogi_com_sdk::{ComMut, NcOutputWriter, NC_E_OUT_OF_RANGE};
use std::ops::Range;

/// An explicit readback belongs to its receipt after the native map resolves.
pub(super) struct Readback(pub(super) Vec<u8>);
impl Readback {
    /// Validate even empty reads at the end before writing to the caller.
    pub(super) fn read(&self, mut out: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let start = usize::try_from(out.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let end = start.checked_add(out.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
        let bytes = &self.0;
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
                Inputs::Copy { written: Capture::Buffer(written, _), .. } => {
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
    /// Bytes written, excluding row and allocation padding.
    pub(crate) len: usize,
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

/// Only exact single-level color images have a common native copy encoding.
fn image_end<B: NativeResources>(capture: &Capture<B>, region: GpuTextureRegion, layout: GpuImageLayout) -> Result<u64, NcStatus> {
    let Capture::Texture(version) = capture else { return Err(NC_E_INVALID_ARG) };
    let foot = version.desc.footprint(region, layout)?;
    if version.desc.format != GpuTextureFormat::Rgba8Unorm {
        return Err(RENDER_E_UNSUPPORTED);
    }
    Ok(foot.image_end)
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

    /// Return physical offsets, the active byte count and any image rectangle.
    /// The checked footprint includes intervening row gaps but leaves them unwritten.
    fn layout<B: NativeResources>(
        &self, source: &Capture<B>, target: &Capture<B>, alignment: usize,
    ) -> Result<(usize, usize, usize, Option<ImageArea>), NcStatus> {
        let mut offset = 0;
        let mut to = 0;
        let mut src = [0, 0];
        let mut dst = [0, 0];
        let (r, pitch) = match (self, source, target) {
            (Self::Copy(distinct, _, r), Capture::Buffer(_, input), Capture::Buffer(_, output)) => {
                let a = interval(r.src_offset, r.byte_len, input.len() as u64)?;
                let b = interval(r.dst_offset, r.byte_len, output.len() as u64)?;
                if distinct.is_none() && a.start < b.end && b.start < a.end {
                    return Err(NC_E_INVALID_ARG);
                }
                offset = input.start + a.start;
                if ![offset, b.start, a.len()].into_iter().all(|v| v.is_multiple_of(alignment)) {
                    return Err(RENDER_E_UNSUPPORTED);
                }
                return Ok((offset, b.start, a.len(), None));
            }
            (Self::Texture(distinct, _, r), _, _) => {
                let (a, b) = (r.src, r.dst);
                if source.desc()?.format != target.desc()?.format || [a.width, a.height, a.depth] != [b.width, b.height, b.depth] {
                    return Err(NC_E_INVALID_ARG);
                }
                let pitch = u64::from(a.width) * 4;
                let tight = GpuImageLayout::tightly_packed(pitch, a.height)?;
                image_end(source, a, tight)?;
                image_end(target, b, tight)?;
                if distinct.is_none() && a.x.abs_diff(b.x) < a.width && a.y.abs_diff(b.y) < a.height {
                    return Err(NC_E_INVALID_ARG);
                }
                src = [a.x, a.y];
                dst = [b.x, b.y];
                (a, pitch)
            }
            (Self::Pack(_, r, _, layout), _, Capture::Buffer(_, span)) => {
                if image_end(source, *r, *layout)? > span.len() as u64 {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                to = layout.offset as usize;
                src = [r.x, r.y];
                (*r, layout.row_bytes)
            }
            (Self::Unpack(_, layout, _, r), Capture::Buffer(_, span), _) => {
                if image_end(target, *r, *layout)? > span.len() as u64 {
                    return Err(NC_E_OUT_OF_RANGE);
                }
                offset = span.start + layout.offset as usize;
                dst = [r.x, r.y];
                (*r, layout.row_bytes)
            }
            _ => unreachable!("copy endpoints match the authorized operation"),
        };
        let pitch = if r.height == 1 { r.width * 4 } else { u32::try_from(pitch).map_err(|_| NC_E_OUT_OF_RANGE)? };
        if !offset.is_multiple_of(4) || !to.is_multiple_of(4) || !pitch.is_multiple_of(4) {
            return Err(RENDER_E_UNSUPPORTED);
        }
        let size = Size { width: r.width as i32, height: r.height as i32 };
        Ok((offset, to, r.width as usize * r.height as usize * 4, Some(ImageArea { src, dst, size, pitch })))
    }
}

/// Both endpoints must register on the issuing device.
enum Access {
    /// Export a version to another resource or to the host.
    Read,
    /// Preserve unrelated bytes on a device-authored destination.
    Write,
}

impl Handle<'_> {
    /// Check usage against this exact registration before capturing any input.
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
                true
            }
            Self::Texture(handle) => {
                let desc = resources.get(handle)?.borrow().texture()?.desc;
                match access {
                    Access::Read => desc.usage.contains(GpuTextureUsage::COPY_SRC),
                    Access::Write => desc.update == GpuTextureUpdate::Device && desc.usage.contains(GpuTextureUsage::COPY_DST),
                }
            }
        };
        if allowed { Ok(()) } else { Err(RENDER_E_PERMISSION) }
    }
    /// Lookup occurs after storage selection and retirement callbacks.
    fn capture<B: NativeResources>(self, resources: &ResourceManager<B>) -> Result<Capture<B>, NcStatus> {
        Ok(match self {
            Self::Input(b) => Capture::buffer(resources.input(b)?),
            Self::Writable(b) => Capture::buffer(resources.get(b)?),
            Self::Immutable(b) => Capture::buffer(resources.get(b)?),
            Self::Texture(t) => Capture::Texture(resources.get(t)?.borrow().texture()?.clone()),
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
/// Retain a pixel source and its staging through a late failure.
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
        dst: ComMut<'_, IWritableGpuBufferAbi>,
        offset: u64,
    ) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let output = self.work.feedback(work, index, slot)?;
            let info = self.resources.get(dst.as_com_ref())?.desc;
            if !offset.is_multiple_of(4) {
                return Err(NC_E_INVALID_ARG.into());
            }
            let end = offset
                .checked_add(output.info.byte_len)
                .filter(|v| *v <= info.byte_len)
                .ok_or(NC_E_OUT_OF_RANGE)?;

            self.select_resource_storage()?;
            let source = (offset != end).then(|| self.captured_buffer(output)).transpose()?;
            Ok((source, offset as usize..end as usize))
        })();
        self.work
            .issue_result(&self.success, |failed| {
                let (source, range) = authorization?;

                self.driver.retire().map_err(failure)?;
                crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(failure)?;
                let Some(source) = source else {
                    let proof = issue(failed, &mut self.driver, |d, state| d.fence(state).map_err(failure))?;
                    return Ok((SubmissionFence::standalone(proof), None));
                };
                let input = source.current;
                let target = self.resources.writable(dst)?;
                let previous = target.current.clone();
                let candidate = target.replacement(range.len())?;
                let copy = DirectCopy {
                    src: CopyStorage::Buffer(&input),
                    dst: CopyStorage::Buffer(&candidate),
                    offset: 0, target: range.start, len: range.len(), area: None,
                    previous: (range.len() != previous.byte_len()).then_some(previous.as_ref()),
                    previous_image: None,
                };
                let fence = issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy));
                if fence.is_ok() {
                    target.install_copy(candidate.clone());
                }
                let len = previous.byte_len();
                let inputs = Inputs::Copy {
                    written: Capture::Buffer(candidate, 0..len),
                    _source: Capture::Buffer(input, 0..range.len()),
                    _previous: Capture::Buffer(previous, 0..len),
                };
                finish(failed, fence, inputs, None)
            })
            .into()
    }
    /// A copy is installed only after the native upload and queue fence
    /// both succeed. An unpublished candidate can be dropped on any failure.
    fn transfer(&mut self, op: Operation<'_>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let (from, to) = op.endpoints();
            from.check(&self.resources, Access::Read)?;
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
                let (from, to) = op.endpoints();
                let source = from.capture(&self.resources)?;
                if let Capture::Buffer(version, _) = &source {
                    version.ready()?;
                }
                let Some(dst) = to else {
                    let (proof, result) = match (&op, &source) {
                        (Operation::Read(_, start, len), Capture::Buffer(buffer, span)) => {
                            let range = interval(*start, *len, span.len() as u64)?;
                            let bytes = zeroed(range.len())?;
                            let proof = issue(failed, &mut self.driver, |driver, state| {
                                driver.read_linear(state, buffer, span.start + range.start, range.len())
                            });
                            (proof, Readback(bytes))
                        }
                        (Operation::ReadTexture(_, region, layout), Capture::Texture(version)) => {
                            version.desc.footprint(*region, *layout)?;
                            let rect = Rect { x: region.x as i32, y: region.y as i32, width: region.width as i32, height: region.height as i32 };
                            let read = crate::gpu::readback::PixelRead::color(version.desc.size(), version.desc.format, rect, *layout)?;
                            let result = Readback(zeroed(read.len)?);
                            let proof = issue(failed, &mut self.driver, |driver, state| {
                                if let Some(image) = version.imported_image() {
                                    return driver.read_pixels(state, image, read).map_err(failure);
                                }
                                driver.prepare_image(state, version.clone())?;
                                driver.read_pixels(state, &version.physical().map_err(failure)?, read).map_err(failure)
                            });
                            (proof, result)
                        }
                        _ => unreachable!("read operation matches the registered source"),
                    };
                    return finish(failed, proof, Inputs::Read { _source: source }, Some(result));
                };
                let previous = dst.capture(&self.resources)?;
                let (offset, target, len, area) = op.layout(&source, &previous, D::LINEAR_ALIGNMENT)?;
                let preserve = len != previous.len()?;
                // Resolve the exclusive destination and construct its new
                // revision before sealing the source or issuing any work.
                let mut copy = |dst: CopyStorage<'_, B>| {
                    if let Capture::Buffer(input, _) = &source {
                        input.seal();
                    }
                    let copy = DirectCopy {
                        src: source.storage(), dst, offset, target, len, area,
                        previous: match &previous { Capture::Buffer(old, _) if preserve => Some(old), _ => None },
                        previous_image: match &previous { Capture::Texture(old) if preserve => Some(old), _ => None },
                    };
                    issue(failed, &mut self.driver, |d, state| d.direct_copy(state, copy))
                };
                let (written, proof) = match op {
                    Operation::Texture(_, handle, _) | Operation::Unpack(_, _, handle, _) => {
                        let mut head = self.resources.get(handle.as_com_ref())?.borrow_mut();
                        let next = head.replacement()?;
                        let proof = copy(CopyStorage::Image(&next));
                        if proof.is_ok() { head.install_copy(next.clone()); }
                        (Capture::Texture(next), proof)
                    }
                    Operation::Copy(_, handle, _) | Operation::Pack(_, _, handle, _) => {
                        let head = self.resources.writable(handle)?;
                        let next = head.replacement(len)?;
                        let extent = next.byte_len();
                        let proof = copy(CopyStorage::Buffer(&next));
                        if proof.is_ok() { head.install_copy(next.clone()); }
                        (Capture::Buffer(next, 0..extent), proof)
                    }
                    _ => unreachable!("authorized write"),
                };
                finish(failed, proof, Inputs::Copy { written, _source: source, _previous: previous }, None)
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
    fn generate_mipmaps_result(&mut self, _: ComMut<'_, IGpuTextureAbi>, _: u32, _: u32) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        self.work.issue_result(&self.success, |_| Err(RENDER_E_UNSUPPORTED.into())).into()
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
#[path = "transfer_tests.rs"]
mod tests;
