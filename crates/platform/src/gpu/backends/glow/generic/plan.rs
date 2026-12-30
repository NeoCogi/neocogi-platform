//! One provisional upload plan for all occurrences in the ordered execution.
//! Keep exact sources pinned only through initialization. The submitted ledger
//! retains native objects and receipts, never a source slot or a public handle.
use super::*;
use crate::gpu::native::{IssueState, UniformCopy};
use neocogi_com_sdk::{NcStatus, NC_E_OUT_OF_MEMORY, NC_E_OUT_OF_RANGE};
use std::{collections::HashMap, ops::Range};

/// Pointer identity is valid because the matching step owns the exact Rc.
#[derive(Eq, PartialEq, Hash)]
enum Key {
    /// Ordinary buffer content, independent of its uses in different roles.
    Buffer(*const BufferVersion),
    /// Private zero-padded copy of the indicated logical interval.
    Uniform(*const BufferVersion, Range<usize>),
    /// Sampled texture content, including any expanded representation.
    Image(*const TextureVersion),
}

/// A fully allocated, unpublished write or refresh of a proven-idle store.
enum Step {
    /// A full first write or the dirty interval of a subsequent write.
    Buffer {
        /// Preserves the exact CPU bytes until initialization succeeds.
        source: Rc<BufferVersion>,
        /// An idle existing store or the unpublished candidate.
        native: Rc<Buffer>,
        /// Byte interval and private zero extension for this upload.
        span: Range<usize>,
        /// Only the final interval of a padded store writes the zero tail.
        padding: usize,
    },
    /// An isolated std140 binding must not expose adjacent source bytes.
    Uniform {
        /// Content revision held during the actual write.
        source: Rc<BufferVersion>,
        /// The charged allocation, private until the copy succeeds.
        native: Rc<Buffer>,
        /// Exact logical interval, with no neighboring bytes.
        span: Range<usize>,
        /// Extension to the checked native size.
        padding: usize,
    },
    /// All expansions, level boundaries and typed views were checked up front.
    Image {
        /// Preserves either the original bytes or their accounting owner.
        source: Rc<TextureVersion>,
        /// Physical image with immutable storage.
        native: Rc<Image>,
        /// Physical layout after any format conversion.
        desc: GpuTextureDesc,
        /// Matches every level of the physical layout.
        encoding: Encoding,
        /// None borrows the pinned version without another pixel allocation.
        expanded: Option<Vec<u8>>,
    },
}

/// Attach typed quota errors to the enclosing operation, through the common
/// backend lowering hook which otherwise reports only driver diagnostics.
#[derive(Default)]
pub(super) struct Plan {
    /// First definite failure during planning, if any.
    status: Option<NcStatus>,
    /// Deduplicate across every occurrence, including more than 16 copies.
    indices: HashMap<Key, usize>,
    /// Upload each exact source once, in first-use order.
    steps: Vec<Step>,
    /// At most one set of weak cache slots per exact source.
    spare: HashMap<*const BufferVersion, Vec<UniformCopy<Buffer>>>,
    /// Preserve the logical capacity of blocks which require a native upload.
    charges: Vec<PendingCharge>,
    /// Reserve all pending native uses up front.
    blocks: usize,
}

impl Plan {
    /// Preserve recoverable allocation and quota statuses until the outer hook.
    pub(super) fn reject(&mut self, status: NcStatus) -> String {
        self.status.get_or_insert(status);
        status.to_string()
    }

    /// Reserve one actual step, not one record per draw binding occurrence.
    fn push(&mut self, key: Key, step: Step) -> Result<(), String> {
        self.indices.try_reserve(1).map_err(|_| self.reject(NC_E_OUT_OF_MEMORY))?;
        self.steps.try_reserve(1).map_err(|_| self.reject(NC_E_OUT_OF_MEMORY))?;
        self.indices.insert(key, self.steps.len());
        self.steps.push(step);
        Ok(())
    }

    /// Retain the charge only if this occurrence introduced work.
    pub(super) fn count_block(&mut self, block: &Block, before: usize, replay: Option<&PendingCharge>) -> Result<(), String> {
        self.blocks = self.blocks.checked_add(1).ok_or_else(|| self.reject(NC_E_OUT_OF_RANGE))?;
        if self.steps.len() != before {
            // An upload can fail after a real write but before the first
            // draw retains its prepared block. Keep both reservations
            // with that upload until its own completion is observed.
            self.charges
                .try_reserve(1 + usize::from(replay.is_some()))
                .map_err(|_| self.reject(NC_E_OUT_OF_MEMORY))?;
            self.charges.push(block.retain_capacity());
            self.charges.extend(replay.cloned());
        }
        Ok(())
    }

    /// Number of distinct writes, including unpublished isolated bindings.
    pub(super) fn len(&self) -> usize {
        self.steps.len()
    }

    /// Check source ownership and exclusivity once, before cloning the candidate.
    pub(super) fn buffer(&mut self, executor: &mut Executor, source: &Rc<BufferVersion>) -> Result<Rc<Buffer>, String> {
        let key = Key::Buffer(Rc::as_ptr(source));
        if let Some(&index) = self.indices.get(&key) {
            let Step::Buffer { native, .. } = &self.steps[index] else { unreachable!() };
            return Ok(native.clone());
        }
        if !Rc::ptr_eq(&executor.core, &source.core) {
            return Err("incompatible buffer driver".into());
        }
        let (existing, dirty) = source.plan_native()?;
        let (target, hint, size) = buffer_layout(source)?;
        let bytes = source.bytes().as_slice();
        let (native, span) = match existing {
            Some(native) if !dirty => return Ok(native),
            Some(native) => (native, source.dirty_range()),
            None => {
                executor.core.current()?;
                (executor.allocate_buffer(None, target, hint, size, source.receipt())?, 0..bytes.len())
            }
        };
        let padding = if span.end == bytes.len() { size as usize - bytes.len() } else { 0 };
        self.push(
            key,
            Step::Buffer {
                source: source.clone(),
                native: native.clone(),
                span,
                padding,
            },
        )?;
        Ok(native)
    }

    /// The ordinary store is already safe when all visible extra bytes are
    /// zero. Otherwise reserve independent storage before any upload can run.
    pub(super) fn uniform(&mut self, executor: &mut Executor, data: &crate::gpu::command::UniformData<Backend>) -> Result<(Rc<Buffer>, u64, i32), String> {
        let source = &data.buffer;
        let native = self.buffer(executor, source)?;
        let len = uniform_extent(data.byte_len())?;
        let span = data.offset..data.offset + data.len;
        let bytes = source.bytes().as_slice();
        let tail = (data.offset + len as usize).min(bytes.len());
        if bytes[span.end..tail].iter().all(|&v| v == 0) {
            return Ok((native, data.offset(), len));
        }
        let ptr = Rc::as_ptr(source);
        let key = Key::Uniform(ptr, span.clone());
        if let Some(&index) = self.indices.get(&key) {
            let Step::Uniform { native, .. } = &self.steps[index] else { unreachable!() };
            return Ok((native.clone(), 0, len));
        }
        if let Some(hit) = source.native.uniform_copy(source.key, span.clone())? {
            return Ok((hit, 0, len));
        }
        let charge = source.uniform_charge(len as usize).map_err(|status| self.reject(status))?;
        if !self.spare.contains_key(&ptr) {
            self.spare.try_reserve(1).map_err(|_| self.reject(NC_E_OUT_OF_MEMORY))?;
            let mut spare = Vec::new();
            spare.try_reserve_exact(16).map_err(|_| self.reject(NC_E_OUT_OF_MEMORY))?;
            self.spare.insert(ptr, spare);
        }
        executor.core.current()?;
        let native = executor.allocate_buffer(None, glow::UNIFORM_BUFFER, glow::STATIC_DRAW, len, charge)?;
        self.push(
            key,
            Step::Uniform {
                source: source.clone(),
                native: native.clone(),
                span,
                padding: len as usize - data.len,
            },
        )?;
        Ok((native, 0, len))
    }

    /// Import receipts travel in the sampled row. No upload is needed for
    /// already initialized images or a pass-local output.
    pub(super) fn image(&mut self, executor: &mut Executor, source: &Rc<TextureVersion>) -> Result<Rc<Image>, String> {
        let key = Key::Image(Rc::as_ptr(source));
        if let Some(&index) = self.indices.get(&key) {
            let Step::Image { native, .. } = &self.steps[index] else { unreachable!() };
            return Ok(native.clone());
        }
        if !Rc::ptr_eq(&executor.core, &source.core) {
            return Err("incompatible texture driver".into());
        }
        if let Some(image) = source.imported_image() {
            return Ok(image.clone());
        }
        let (existing, dirty) = source.plan_native()?;
        if let Some(native) = &existing
            && !dirty
        {
            return Ok(native.clone());
        }
        let (desc, bytes) = source.upload_pixels()?;
        let encoding = sampled_format(desc.format).ok_or("unsupported sampled texture encoding")?;
        for level in desc.levels().map_err(|e| e.to_string())? {
            let data = level.bytes(&bytes).map_err(|e| e.to_string())?;
            if let Encoding::Texels(_, _, element) = encoding {
                for slice in data.chunks_exact(level.slice as usize) {
                    unpack_slice(slice, element)?;
                }
            }
        }
        let expanded = match bytes {
            std::borrow::Cow::Borrowed(_) => None,
            std::borrow::Cow::Owned(bytes) => Some(bytes),
        };
        let native = match existing {
            Some(native) => native,
            None => executor.create_texture(desc, encoding, None, Some(source.receipt()), false)?,
        };
        self.push(
            key,
            Step::Image {
                source: source.clone(),
                native: native.clone(),
                desc,
                encoding,
                expanded,
            },
        )?;
        Ok(native)
    }

    /// Complete aggregate reservations before touching even the first payload.
    fn reserve(&self, executor: &mut Executor, account: Option<&Rc<crate::gpu::budget::Account>>, passes: usize) -> Result<(), RenderError> {
        executor.uploads.try_reserve_exact(self.steps.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        executor.upload_capacity.try_reserve_exact(self.charges.len()).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        // begin_plan has already transferred all older work to fences.
        // Reserve both lists before changing the executor or touching bytes.
        if !executor.pending.items.is_empty() || !executor.pending_targets.items.is_empty() {
            return Err(super::super::FrameError::new("unsealed GL commands before preparation").into());
        }
        let blocks = ChargedList::frame(account, self.blocks)?;
        let targets = ChargedList::frame(account, passes)?;
        executor.submitted.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        executor.reserve_arrays(passes).map_err(super::super::FrameError::new)?;
        executor.pending = blocks;
        executor.pending_targets = targets;
        Ok(())
    }

    /// Publish each write only after diagnostics and mandatory restoration.
    fn issue(&mut self, executor: &mut Executor) -> Result<(), String> {
        for step in &self.steps {
            match step {
                Step::Buffer { source, native, span, padding } => {
                    let bytes = source.bytes().as_slice();
                    executor
                        .write_buffer(native, span.start as i32, &bytes[span.clone()], *padding)
                        .inspect_err(|_| source.mark_dirty(0..bytes.len()))?;
                    source.publish_native(native)?;
                }
                Step::Uniform { source, native, span, padding } => {
                    executor.write_buffer(native, 0, &source.bytes().as_slice()[span.clone()], *padding)?;
                    let spare = self.spare.get_mut(&Rc::as_ptr(source)).expect("reserved cache");
                    source.native.cache_uniform(source.key, span.clone(), native, spare)?;
                }
                Step::Image { source, native, desc, encoding, expanded } => {
                    let bytes = expanded.as_deref().or_else(|| source.pixels()).ok_or("missing pinned pixels")?;
                    executor.write_image(native, *desc, *encoding, bytes, source.receipt())?;
                    source.publish_native(native)?;
                }
            }
            #[cfg(all(test, feature = "glow"))]
            if std::mem::take(&mut executor.fail_after_write) {
                return Err("injected failure after first GL upload".into());
            }
        }
        Ok(())
    }
}

impl Executor {
    /// Reset after the preceding plan, including unused arrays.
    pub(in crate::gpu::backends::glow) fn begin_plan(&mut self) -> Result<(), String> {
        if self.plan.is_some() {
            return Err("nested graphics preparation".into());
        }
        self.upload_state = IssueState::default();
        self.discard_arrays()?;
        self.collect()?;
        self.plan = Some(Plan::default());
        Ok(())
    }

    /// Drop all provisional owners on rejection, including failures in the last pass.
    pub(in crate::gpu::backends::glow) fn end_plan<T>(
        &mut self,
        account: Option<&Rc<crate::gpu::budget::Account>>,
        passes: usize,
        state: &mut IssueState,
        compiled: Result<T, RenderError>,
    ) -> Result<T, RenderError> {
        let mut plan = self.plan.take().expect("active rendering plan");
        let result = (|| -> Result<_, RenderError> {
            let prepared = compiled.map_err(|error| match plan.status {
                Some(status) => RenderError::from(status),
                None => error,
            })?;
            plan.reserve(self, account, passes)?;
            let before = self.uploads.len();
            let result = plan.issue(self);
            if self.upload_state.attempted() {
                state.begin();
                self.upload_capacity.append(&mut plan.charges);
            } else {
                self.uploads.truncate(before);
            }
            result.map_err(super::super::FrameError::new)?;
            Ok(prepared)
        })();
        drop(plan);
        if result.is_err() {
            let _ = self.discard_arrays();
        }
        result.and_then(|value| self.core.ensure_live().map(|()| value).map_err(|e| super::super::FrameError::new(e).into()))
    }

    /// Reserve every frame array before the first upload.
    fn reserve_arrays(&mut self, passes: usize) -> Result<(), String> {
        self.arrays.try_reserve_exact(passes).map_err(|e| e.to_string())?;
        self.core.current()?;
        for _ in 0..passes {
            // SAFETY: the selected generation owns each unused VAO.
            self.arrays.push(unsafe { self.gl.create_vertex_array()? });
            self.check()?;
        }
        Ok(())
    }

    /// A failed pass can strand unbound arrays for later passes.
    pub(in crate::gpu::backends::glow) fn discard_arrays(&mut self) -> Result<(), String> {
        if self.arrays.is_empty() {
            return Ok(());
        }
        self.core.current()?;
        for array in self.arrays.drain(..) {
            self.core.ensure_live()?;
            // SAFETY: uniquely owned in the selected generation.
            unsafe { self.gl.delete_vertex_array(array) };
        }
        self.check()
    }

    /// Never map or write through an unchecked bind. Record the native owner
    /// immediately before the first possible effect and retain it on uncertainty.
    pub(super) fn write_buffer(&mut self, native: &Rc<Buffer>, offset: i32, bytes: &[u8], padding: usize) -> Result<(), String> {
        self.core.current()?;
        let restore = super::super::bindings::TransferBuffer::CopyWrite.save(&self.core)?;
        // SAFETY: the selected generation owns this exact idle or fresh store.
        unsafe { self.gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(native.raw)) };
        let result = self.core.check_error("bind upload buffer").and_then(|()| {
            self.uploads.push(Upload::Buffer { _resource: native.clone() });
            self.upload_state.begin();
            write_range(&self.core, offset, bytes, padding)
        });
        let cleanup = self.core.ensure_live().and_then(|()| {
            restore();
            self.core.check_error("restore upload binding")
        });
        result.and(cleanup)
    }

    /// Preserve the external unpack configuration across success and errors.
    pub(super) fn write_image(
        &mut self,
        native: &Rc<Image>,
        desc: GpuTextureDesc,
        encoding: Encoding,
        bytes: &[u8],
        receipt: BackingCharge,
    ) -> Result<(), String> {
        self.core.current()?;
        let restore = super::super::bindings::save_unpack(&self.core)?;
        let texture = super::super::bindings::save_texture(&self.core, native.target)?;
        super::super::GLRenderer::prepare_upload(&self.gl);
        // SAFETY: checked context, texture and physical layout.
        unsafe { self.gl.bind_texture(native.target, Some(native.raw)) };
        let result = (|| -> Result<(), String> {
            self.core.check_error("bind texture for upload")?;
            self.uploads.push(Upload::Image {
                _image: native.clone(),
                _receipt: Some(receipt),
            });
            for (mip, level) in desc.levels().map_err(|e| e.to_string())?.enumerate() {
                let data = level.bytes(bytes).map_err(|e| e.to_string())?;
                // SAFETY: complete canonical level and tightly packed CPU bytes.
                unsafe { encoding.write_level(&self.gl, native.target, mip as i32, level, data, &mut self.upload_state)? };
                self.core.check_error("upload texture level")?;
            }
            Ok(())
        })();
        let cleanup = self.core.ensure_live().and_then(|()| {
            texture();
            restore();
            self.core.check_error("restore texture upload state")
        });
        result.and(cleanup)
    }
}
