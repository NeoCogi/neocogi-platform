//! Ordered, byte-exact linear transfers. All current writers can construct
//! the complete destination before issue. Keep that immutable staging image
//! for unaligned copies, GL padding and readback. The native upload and
//! queue fence must both succeed before changing the logical destination.
use super::*;
use crate::gpu::{
    budget::{ByteCharge, TransferCharge},
    native::Fence,
    resource::{BufferVersion, zeroed},
};
use neocogi_com_sdk::{ComMut, NcOutputWriter, NC_E_OUT_OF_RANGE};
use std::ops::Range;

/// Host result, separate from the source, driver, context and group authority.
pub(super) struct Readback {
    /// Exact requested interval with offset zero relative to the result.
    bytes: Vec<u8>,
    /// The result consumes both the global storage and explicit transfer quotas.
    _storage: ByteCharge,
    /// Retain transfer admission through all repeated reads.
    _transfer: TransferCharge,
}
impl Readback {
    /// Validate even empty reads at the end before writing to the caller.
    pub(super) fn read(&self, mut out: NcOutputWriter<'_, u8>) -> Result<(), NcStatus> {
        let start = usize::try_from(out.offset()).map_err(|_| NC_E_OUT_OF_RANGE)?;
        let end = start.checked_add(out.capacity()).ok_or(NC_E_OUT_OF_RANGE)?;
        out.extend_from_slice(self.bytes.get(start..end).ok_or(NC_E_OUT_OF_RANGE)?)
    }
}

/// Exact inputs remain pinned until the proof is retired. Native upload
/// tracking additionally protects any issue that fails before the fence.
pub(super) struct SubmissionFence<B: NativeResources, F> {
    /// Drop the driver proof first on teardown.
    fence: F,
    /// Release the exact inputs and any copy reservation after the driver proof.
    _inputs: Inputs<B>,
}
/// Keep impossible combinations of payload and charge out of the queue.
enum Inputs<B: NativeResources> {
    /// A standalone fence has no resource group.
    Fence,
    /// The readback result retains its own storage and transfer charge.
    Read {
        /// Exact submitted revision.
        _source: Rc<BufferVersion<B>>,
    },
    /// The previous destination supplies all bytes outside the edited interval.
    Copy {
        /// May be the previous destination for a self-copy.
        _source: Rc<BufferVersion<B>>,
        /// Prior destination, retained independently of public handle expiry.
        _previous: Rc<BufferVersion<B>>,
        /// Charged until retirement, including early receipt release.
        _transfer: TransferCharge,
    },
}

impl<B: NativeResources, F> SubmissionFence<B, F> {
    /// The native fence already identifies the device and ordered queue.
    pub(super) fn standalone(fence: F) -> Self {
        Self { fence, _inputs: Inputs::Fence }
    }
}
impl<B: NativeResources, F: Fence> Fence for SubmissionFence<B, F> {
    fn wait(&mut self, timeout_ns: u64) -> Result<bool, String> {
        self.fence.wait(timeout_ns)
    }
    fn wait_gpu(&self) -> Result<(), String> {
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

/// The destination is an exclusive public root. A self-copy passes that
/// root exactly once. Neither form stores caller pointers after dispatch.
enum Operation<'a> {
    /// No destination buffer, only a private retained result.
    Read(ComRef<'a, IGpuBufferAbi>, u64, u64),
    /// A distinct source or the destination's own previous revision.
    Copy(Option<ComRef<'a, IGpuBufferAbi>>, ComMut<'a, IGpuBufferAbi>, GpuBufferCopy),
}

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Prepare through the same exclusive device as frame execution. The
    /// group may close or release another resource during storage selection.
    fn transfer(&mut self, op: Operation<'_>) -> ComResult<ComBox<IGpuSubmissionAbi>, NcStatus> {
        let authorization = (|| -> Result<_, RenderError> {
            self.render.require_idle()?;
            let src = match &op {
                Operation::Read(src, ..) | Operation::Copy(Some(src), ..) => *src,
                Operation::Copy(None, dst, _) => dst.as_com_ref(),
            };
            let source = self.resources.buffer(src)?;
            let domain = source.domain.clone();
            if !domain.permissions.allow_transfers || !source.info().usage.contains(GpuBufferUsage::COPY_SRC) {
                return Err(RENDER_E_PERMISSION.into());
            }
            if let Operation::Copy(distinct, dst, _) = &op {
                let destination = self.resources.buffer(dst.as_com_ref())?;
                same_domain(&domain, &destination.domain)?;
                if distinct.is_some() && src.as_raw().object == dst.as_com_ref().as_raw().object {
                    return Err(NC_E_INVALID_ARG.into());
                }
                if !domain.permissions.write_resources
                    || !destination.info().usage.contains(GpuBufferUsage::COPY_DST)
                    || destination.info().update != GpuBufferUpdate::Device
                {
                    return Err(RENDER_E_PERMISSION.into());
                }
            }
            self.select_resource_storage(&domain)?;
            domain.ensure_open()?;
            Ok(domain)
        })();
        self.work
            .issue_result(&self.success, || {
                let domain = authorization?;
                domain.ensure_open()?;
                // Polling an older fence may release the last reference to an
                // allocation. First collect expired public owners, then drain
                // native retirement. Context selection during draining can
                // itself close the group or release further public owners.
                self.resources.remove_dropped_handles();
                self.driver.retire().map_err(failure)?;
                self.resources.remove_dropped_handles();
                domain.ensure_open()?;
                let (src, start, len) = match &op {
                    Operation::Read(src, offset, len) => (*src, *offset, *len),
                    Operation::Copy(source, dst, region) => (source.unwrap_or_else(|| dst.as_com_ref()), region.src_offset, region.byte_len),
                };
                let source = self.resources.buffer(src)?.linear()?.clone();
                let range = interval(start, len, source.bytes.len() as u64)?;
                match op {
                    Operation::Read(..) => {
                        let transfer = domain.account.transfer(range.len())?;
                        let storage = domain.account.bytes(range.len())?;
                        let mut bytes = zeroed(range.len())?;
                        bytes.copy_from_slice(&source.bytes.as_slice()[range]);
                        let result = Readback {
                            bytes,
                            _transfer: transfer,
                            _storage: storage,
                        };
                        let fence = self.driver.fence().map_err(failure)?;
                        // Fence insertion can select an external context. A provider
                        // can revoke the group during this last native call.
                        domain.ensure_open()?;
                        Ok((
                            SubmissionFence {
                                fence,
                                _inputs: Inputs::Read { _source: source },
                            },
                            Some(result),
                        ))
                    }
                    Operation::Copy(distinct, dst, region) => {
                        let target = self.resources.buffer_mut(dst.as_com_ref())?;
                        let to = interval(region.dst_offset, len, target.info().byte_len)?;
                        if distinct.is_none() && range.start < to.end && to.start < range.end {
                            return Err(NC_E_INVALID_ARG.into());
                        }
                        let transfer = domain.account.transfer(range.len())?;
                        let previous = target.linear()?.clone();
                        let (slot, candidate) = target.copy_candidate(to.start, &source.bytes.as_slice()[range])?;
                        self.driver.prepare_buffer(&candidate).map_err(failure)?;
                        domain.ensure_open()?;
                        let fence = self.driver.fence().map_err(failure)?;
                        // Fence insertion can select an external context. A provider
                        // can revoke the group during this last native call.
                        domain.ensure_open()?;
                        target.install_copy(slot, &previous, candidate);
                        self.resources.invalidate_vertices(previous.key);
                        Ok((
                            SubmissionFence {
                                fence,
                                _inputs: Inputs::Copy {
                                    _source: source,
                                    _previous: previous,
                                    _transfer: transfer,
                                },
                            },
                            None,
                        ))
                    }
                }
            })
            .into()
    }
}

impl<B: NativeResources, D: Driver<B>> IRenderTransfer for Device<B, D> {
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
