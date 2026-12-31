//! Immediate immutable buffer copies on the native queue. Creation can
//! progress without drawing, presenting or retaining a public receipt.
use super::*;
use crate::gpu::budget::Account;
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::sync::atomic::AtomicBool;

/// Independent of public receipts, graphics storage and mutable page maps.
const MAX_INITIALIZATIONS: usize = 64;

/// One copy, in issue order. Only the atomic flag escapes the UI thread.
pub(super) struct Initialization {
    /// Includes the physical byte receipt, even after public release.
    primary: Rc<Buffer>,
    /// Dropped after the copy, even if the primary remains live.
    _staging: wgpu::Buffer,
    /// A queue index alone does not establish acceptance.
    index: Option<wgpu::SubmissionIndex>,
    /// Set only after all submit scopes and the final health check succeed.
    accepted: bool,
    /// A callback can fire even for a failed submission.
    done: Arc<AtomicBool>,
}

#[cfg(test)]
#[derive(Default)]
/// Inject errors and hold completion independently of physical device speed.
pub(crate) struct CreationProbe {
    /// Keep real graphics work pending across a frame-end poll in lifetime tests.
    pub(crate) hold_graphics: bool,
    /// Actual queue calls, including uncertain submissions.
    pub(crate) submissions: usize,
    /// Selected creation waits, including injected failures.
    pub(crate) waits: usize,
    /// Suppress retirement through ordinary polls to force pressure.
    pub(crate) hold_until_wait: bool,
    /// Return an inconclusive observation.
    pub(crate) fail_wait: bool,
    /// Reject a fully encoded command without issuing it.
    pub(crate) fail_before_submit: bool,
    /// Lose the outcome after a real queue call.
    pub(crate) fail_after_submit: bool,
}

impl Executor {
    /// All actual mutation is serialized by the device call. Reserved vector
    /// space stays available across a source read, with no table borrow.
    pub(in crate::gpu::backends::wgpu) fn admit_creation(
        &mut self,
        account: &Rc<Account>,
        logical: usize,
        physical: usize,
        issue: bool,
    ) -> Result<(), NcStatus> {
        let logical = logical as u64;
        let physical = physical as u64;
        if logical > account.limits.live_bytes || physical > account.limits.linear_backing_bytes {
            return Err(NC_E_OUT_OF_RANGE);
        }
        if issue
            && logical
                .checked_next_multiple_of(4)
                .is_none_or(|size| size > self.core.device.limits().max_buffer_size)
        {
            return Err(NC_E_OUT_OF_RANGE);
        }
        self.core.check().map_err(|_| RENDER_E_BACKEND)?;
        let fits = |count: usize| (!issue || count < MAX_INITIALIZATIONS) && logical <= account.remaining_bytes() && physical <= account.remaining_linear();
        if !fits(self.initializations.len()) {
            // Poll only on pressure. Completed copies may release their primary.
            self.collect().map_err(|_| RENDER_E_BACKEND)?;
            while !fits(self.initializations.len()) {
                let need = (
                    logical.saturating_sub(account.remaining_bytes()),
                    physical.saturating_sub(account.remaining_linear()),
                );
                let target = self.wait_target(account, need).ok_or(NC_E_OUT_OF_RANGE)?;
                self.wait_initialization(target)?;
                self.drain_deletions().map_err(|_| RENDER_E_BACKEND)?;
            }
        }
        if issue {
            self.initializations.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        }
        Ok(())
    }

    /// Count pressure can wait on any accepted record. On byte pressure
    /// first prove that the available refunds suffice, then wait only for
    /// the oldest of those allocations. Public and graphics owners can
    /// prevent a refund even when the creation copy has completed.
    fn wait_target(&self, account: &Rc<Account>, mut need: (u64, u64)) -> Option<usize> {
        let mut first = None;
        for (position, record) in self.initializations.iter().enumerate() {
            if !record.accepted {
                continue;
            }
            if need == (0, 0) {
                return Some(position);
            }
            if Rc::strong_count(&record.primary) != 1 {
                continue;
            }
            let Some((logical, physical)) = record.primary._charge.releasable(account) else {
                continue;
            };
            first.get_or_insert(position);
            need = (need.0.saturating_sub(logical), need.1.saturating_sub(physical));
            if need == (0, 0) {
                return first;
            }
        }
        None
    }

    /// A wait must retire its selected record. The caller's loop therefore
    /// runs at most once per previously accepted initialization.
    fn wait_initialization(&mut self, position: usize) -> Result<(), NcStatus> {
        #[cfg(test)]
        {
            self.creation_probe.waits += 1;
            if self.creation_probe.fail_wait {
                return Err(RENDER_E_BACKEND);
            }
        }
        let target = &self.initializations[position];
        let index = target.index.clone().ok_or(RENDER_E_BACKEND)?;
        let status = self
            .core
            .device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(index),
                timeout: None,
            })
            .map_err(|_| RENDER_E_BACKEND)?;
        self.core.check().map_err(|_| RENDER_E_BACKEND)?;
        if !status.wait_finished() || !target.done.load(Ordering::Acquire) {
            return Err(RENDER_E_BACKEND);
        }
        self.release_initializations();
        Ok(())
    }

    /// Loss or uncertainty cannot promote a callback into proof of success.
    pub(super) fn collect_initializations(&mut self) {
        #[cfg(test)]
        if self.creation_probe.hold_until_wait {
            return;
        }
        if self.core.check().is_ok() {
            self.release_initializations();
        }
    }

    /// Keep uncertain records even after an ordered callback fires.
    fn release_initializations(&mut self) {
        self.initializations.retain(|entry| !entry.accepted || !entry.done.load(Ordering::Acquire));
    }

    /// A Ready alias observes the original copy through queue ordering.
    pub(in crate::gpu::backends::wgpu) fn initialize_immutable(&mut self, source: &BufferVersion) -> Result<(), String> {
        if self.closed {
            return Err("renderer closed".into());
        }
        self.core.check()?;
        source.native.realize(|| {
            if source.reusable() || self.initializations.len() >= self.initializations.capacity().min(MAX_INITIALIZATIONS) {
                return Err("unreserved immutable initialization".into());
            }
            let (primary, staging) = self.storage(source, true)?;
            let staging = staging.expect("one-use staging");
            let core = &self.core;
            let command = core.scoped(|| {
                let bytes = source.bytes().as_slice();
                let span = Self::write_mapped(&staging, bytes, 0..bytes.len())?;
                let mut encoder = core
                    .device
                    .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("neocogi.initialize") });
                encoder.copy_buffer_to_buffer(&staging, 0, &primary.raw, 0, span.end);
                Ok(encoder.finish())
            })?;
            #[cfg(test)]
            if self.creation_probe.fail_before_submit {
                return Err("injected initialization encoding error".into());
            }
            let done = Arc::new(AtomicBool::new(false));
            self.initializations.push(Initialization {
                primary: primary.clone(),
                _staging: staging,
                index: None,
                accepted: false,
                done: done.clone(),
            });
            let entry = self.initializations.last_mut().expect("installed initialization");
            let result = core.scoped(|| {
                #[cfg(feature = "test-support")]
                crate::gpu::testing::submitting();
                entry.index = Some(self.queue.submit([command]));
                self.queue.on_submitted_work_done(move || done.store(true, Ordering::Release));
                #[cfg(test)]
                {
                    self.creation_probe.submissions += 1;
                    if self.creation_probe.fail_after_submit {
                        return Err("injected initialization submit error".into());
                    }
                }
                Ok(())
            });
            if let Err(first) = result {
                if entry.index.is_some() {
                    core.fail_submission();
                } else {
                    self.initializations.pop();
                }
                return Err(first);
            }
            entry.accepted = true;
            Ok(primary)
        })?;
        Ok(())
    }
}
