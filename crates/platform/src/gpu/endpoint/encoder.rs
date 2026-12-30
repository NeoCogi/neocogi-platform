//! Encoder methods keep all device access inside one exclusive call.
//! No table borrow or marker for a published handle crosses an application callback.
use super::*;
use crate::gpu::{
    record::DrawRequest,
    record::{ViewKey, Recorder, FrameCounters},
    resource::*,
};
use crate::gpu::native::NativeSlot;
use crate::render::shader;
use neocogi_com_sdk::{ComOption, ComMut, NcCopyFromBufferOffset, NcOutputWriter, NC_E_OUT_OF_RANGE};

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Encoder calls return a status. Keep the owned diagnostic on host operations only.
    #[inline(never)]
    fn select_storage(&mut self) -> Result<(), NcStatus> {
        self.select_resource_storage().map_err(|e| e.status)
    }

    /// No public registration exists while the physical slots are reserved.
    /// The caller drops every provisional owner before reclaiming expired registrations.
    fn reserve_slots(&mut self, slots: &[Rc<BufferVersion<B>>], initialize: bool) -> Result<(), NcStatus> {
        for slot in slots {
            let mut reserve = || {
                if initialize {
                    self.driver.initialize_immutable(slot)
                } else {
                    self.driver.reserve_buffer(slot)
                }
            };
            #[cfg(not(all(test, feature = "glow", target_os = "linux")))]
            let result = reserve();
            #[cfg(all(test, feature = "glow", target_os = "linux"))]
            let result = match self.next_reservation.take() {
                None => reserve(),
                Some(ReservationTest::Fail) => Err("injected buffer reservation failure".into()),
            };
            // A context provider can abandon the current recording during selection.
            let discarded = self.render.discard_dropped_frame();
            result.map_err(|_| RENDER_E_BACKEND)?;
            // A provider can release another buffer while reserving even
            // the last slot. Finish deletion before publishing the owner.
            // Immediate initialization already holds a publication permit
            // and cannot perform fallible cleanup after native issue.
            if !initialize && (discarded || self.resources.has_resource_releases()) {
                self.collect_storage()?;
            }
        }
        Ok(())
    }

    /// Authorize storage before allocating or reading data. The final check
    /// follows the last source callback and precedes registration of any bytes.
    pub(super) fn allocate_buffer(
        &mut self,
        account: &Rc<Account>,
        desc: GpuBufferDesc,
        source: Option<BufferSource<'_>>,
    ) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        desc.checked_len()?;
        self.select_storage()?;
        self.collect_storage()?;
        let key = self.resources.content_key()?;
        let mut pending = None;
        let immediate = D::IMMEDIATE_CREATION && Rc::ptr_eq(account, &self.account);
        let core = self.driver.core_ref().clone();
        let mut creation = Creation {
            account,
            admit: &mut |logical, physical, issue| {
                if immediate {
                    if issue {
                        pending = Some(self.resources.reserve_buffer_handle(self.identity.clone())?);
                    }
                    self.driver.admit_creation(account, logical, physical, issue)
                } else {
                    Ok(())
                }
            },
        };
        // A failed source read skips the second storage selection.
        let buffer = BufferObject::create(&core, &mut creation, key, desc, source).inspect_err(|_| {
            self.render.discard_dropped_frame();
        })?;
        if matches!(source, Some(BufferSource::Data(_))) {
            self.select_storage()?;
        }
        #[cfg(any(test, feature = "test-support"))]
        let event = (source.is_some() && desc.usage.contains(GpuBufferUsage::VERTEX)).then(|| crate::gpu::testing::VertexEvent::Buffer {
            storage: buffer.content_key().storage,
            bytes: desc.byte_len as usize,
            slots: buffer.slots().len(),
        });
        let registered = self.reserve_and_register_buffer(pending, buffer);
        #[cfg(any(test, feature = "test-support"))]
        if let (Ok(_), Some(event)) = (&registered, event) {
            crate::gpu::testing::vertex_event(event);
        }
        registered
    }

    /// Ordinary buffers and completed feedback both need native storage
    /// before the caller can receive a handle. The closure owns the candidate
    /// so failure releases it before the next storage admission.
    fn reserve_and_register_buffer(&mut self, pending: Option<Pending<IGpuBufferAbi>>, buffer: BufferObject<B>) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        (|| {
            self.reserve_slots(buffer.slots(), pending.is_some())?;
            let pending = match pending {
                Some(reserved) => reserved,
                None => self.resources.reserve_buffer_handle(self.identity.clone())?,
            };
            Ok(self.resources.buffers.commit(pending, buffer))
        })()
        .inspect_err(|_| self.collect())
    }

    /// Check the public registration before asking a provider to select storage.
    fn check_buffer(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> Result<(), NcStatus> {
        self.render.discard_dropped_frame();
        self.resources.buffer(buffer)?;
        self.select_storage()
    }

    /// Restrict closures to local validation and recording. Provider calls
    /// occur separately, before borrows of either field for a draw.
    fn command<T>(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        apply: impl FnOnce(&ResourceManager<B>, &mut FrameCounters, &mut Recorder<'_, B>) -> Result<T, NcStatus>,
    ) -> ComResult<T, NcStatus> {
        ComResult::from_fn(|| {
            let key = self.resources.views.observe(view.as_com_ref())?;
            self.render.can_record(&key)?;
            // Even a clear can charge command bytes. Return dead builder
            // and block capacity before the command, then recheck the view.
            self.resources.collect_recording_inputs();
            self.finish_selection(&key, Ok(()))?;
            let result = self.render.command(&key, |work, r| apply(&self.resources, work, r));
            if result.is_err() {
                self.render.discard_dropped_frame();
            }
            result
        })
    }

    /// Authenticate all inputs again after any external provider or collection.
    /// The only observable geometry is fully initialized and registered.
    fn make_geometry(
        &mut self,
        primitive: GpuPrimitiveState,
        inputs: VertexBuffers<'_>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        indices: Option<(u32, u64, IndexData<'_>)>,
    ) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        // All widths enter the same cleanup path before rejecting an offset.
        let indices = match indices {
            None => None,
            Some((update, 0, data)) => Some((update, data)),
            Some(_) => return Err(NC_E_INVALID_ARG),
        };
        if ranges.offset() != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        self.select_storage()?;
        self.collect_storage()?;
        if inputs.iter().skip(self.limits.streams as usize).any(Option::is_some) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let core = self.driver.core_ref().clone();
        let mut creation = Creation {
            account: &self.account,
            admit: &mut |logical, physical, issue| self.driver.admit_creation(&self.account, logical, physical, issue),
        };
        let mut geometry = Geometry::new(
            &mut self.resources,
            &core,
            &mut creation,
            primitive,
            VertexInputs { buffers: inputs, spans: streams },
            ranges.as_slice(),
            indices,
        )?;
        (|| {
            let immediate = D::IMMEDIATE_CREATION && geometry.index_slots().first().is_some_and(|slot| !slot.reusable());
            // The provisional shell is empty until all storage is ready.
            // Cancellation unlinks it without enqueuing work.
            let install = self.resources.geometries.prepare(self.identity.clone())?;
            self.reserve_slots(geometry.index_slots(), immediate)?;
            geometry.open_indices();
            let registered = install(geometry);
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::vertex_event(crate::gpu::testing::VertexEvent::Geometry);
            Ok(registered)
        })()
        .inspect_err(|_| {
            self.collect();
        })
    }

    /// Revalidate the live registration after selecting the owning context.
    fn geometry<T>(&mut self, handle: ComRef<'_, IGpuGeometryAbi>, apply: impl FnOnce(&mut Geometry<B>) -> Result<T, NcStatus>) -> Result<T, NcStatus> {
        self.render.discard_dropped_frame();
        self.resources.geometries.get(handle)?;
        self.select_storage()?;
        self.resources.geometries.get(handle)?.with(apply)
    }

    /// Complete-set validation and append are local to the selected mesh.
    fn update_indices(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, first: u64, data: IndexData<'_>) -> Result<(), NcStatus> {
        self.geometry(geometry, |mesh| mesh.append_indices(first, data))
    }

    /// Count the attempt exactly once, select storage, then revalidate
    /// the frame and resolve all weak bindings before appending a command.
    fn record_draw(&mut self, view: &ViewKey, request: DrawRequest<ComRef<'_, IGpuGeometryAbi>>) -> Result<(), NcStatus> {
        self.render
            .command(view, |work, r| {
                // A bad range or owner still consumes a draw attempt. Never
                // charge an untrusted count or let cancellation erase that debit.
                let (count, instances) = match &request {
                    DrawRequest::Procedural { count, instances, .. } => (Ok(*count), *instances),
                    DrawRequest::Geometry { geometry, range_index, instances } => {
                        let count = self
                            .resources
                            .geometries
                            .get(*geometry)
                            .and_then(|slot| slot.with(|mesh| mesh.count(*range_index)));
                        (count, *instances)
                    }
                };
                r.charge(work, u64::from(count.unwrap_or(0)) * u64::from(instances.max(1)))?;
                count?;
                Ok(())
            })
            .inspect_err(|_| {
                self.render.discard_dropped_frame();
            })?;
        let selection = self.check_storage().map_err(|error| error.status);
        // Selection can release registrations in any table. One guarded
        // sweep already follows cascaded releases until quiet.
        if self.resources.has_resource_releases() {
            let cleanup = self.collect_storage();
            self.finish_selection(view, selection.and(cleanup))?;
        } else {
            self.finish_selection(view, selection)?;
        }
        // Direct input leaves no native conversion or cache eviction
        // between feedback capture and raster emission.
        let result = self.render.command(view, |work, r| match request {
            DrawRequest::Procedural { first, count, instances } => r.draw(&mut self.resources, DrawRequest::Procedural { first, count, instances }, work),
            DrawRequest::Geometry { geometry, range_index, instances } => self
                .resources
                .geometries
                .get(geometry)?
                .with(|mesh| r.draw(&mut self.resources, DrawRequest::Geometry { geometry: mesh, range_index, instances }, work)),
        });
        if result.is_err() {
            self.render.discard_dropped_frame();
        }
        result
    }

    /// Complete provider work before resolving weak bindings. Rejection
    /// releases the view's commands, which can itself abandon the frame.
    fn finish_selection(&mut self, view: &ViewKey, result: Result<(), NcStatus>) -> Result<(), NcStatus> {
        self.finish_local(result).inspect_err(|&error| {
            self.render.reject_draw(view, error);
            self.render.discard_dropped_frame();
        })
    }

    /// Private blits and application samplers share the validated allocation path.
    pub(super) fn sampler_for(&mut self, account: &Rc<Account>, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            sampler_desc(desc)?;
            let owner = account.resource()?;
            let current = Rc::new(SamplerVersion {
                core: self.driver.core_ref().clone(),
                native: NativeSlot::default(),
                desc,
                _charge: Rc::new(account.bytes(std::mem::size_of::<GpuSamplerDesc>())?),
            });
            self.resources.register_sampler(self.identity.clone(), SamplerObject { current, _owner: owner })
        })
    }
    /// Keep provider and imported program charges on the same selected budget.
    pub(super) fn shader_for(
        &mut self,
        account: &Rc<Account>,
        stage: GpuShaderStage,
        code: ComRef<'_, IGpuDataSourceAbi>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        let source = code;
        let result = (|| -> Result<_, RenderError> {
            self.collect_storage()?;
            // Keep provider and consumer copies charged until their respective final releases.
            let imported = (|| -> Result<_, RenderError> {
                if entry.offset() != 0 {
                    return Err(NC_E_INVALID_ARG.into());
                }
                let entry = entry.as_slice();
                if entry.is_empty()
                    || entry.len() > 128
                    || std::str::from_utf8(entry).is_err()
                    || !matches!(stage, GpuShaderStage::Vertex | GpuShaderStage::Fragment)
                {
                    return Err(NC_E_INVALID_ARG.into());
                }
                let mut expected = [0u8; 128];
                expected[..entry.len()].copy_from_slice(entry);
                let len = usize::try_from(source.byte_count().into_result()?).map_err(|_| NC_E_OUT_OF_RANGE)?;
                self.collect_storage()?;
                if len == 0 || len > shader::MAX_SHADER_SOURCE_BYTES {
                    return Err(NC_E_OUT_OF_RANGE.into());
                }
                let owner = account.resource()?;
                let input_charge = account.bytes(len)?;
                let mut bytes = zeroed(len)?;
                read_bytes(source, &mut bytes)?;
                self.collect_storage()?;
                let cap = (account.remaining_bytes().min(shader::MAX_SHADER_ARTIFACT_BYTES as u64)) as usize;
                let mut provider_charge = account.bytes(cap)?;
                // Declare both reservations before the report so failed
                // imports release the provider before refunding its bytes.
                let program_charge;
                let target = B::shader_target(self.driver.core_ref());
                let result = self.compiler.compile_result(
                    neocogi_platform::render::abi::ShaderCompileRequest { stage, max_output_bytes: cap as u64 },
                    NcCopyFromBufferOffset::new(0, &bytes),
                    NcCopyFromBufferOffset::new(0, &expected[..entry.len()]),
                );
                drop(bytes);
                drop(input_charge);
                let report = result.into_result()?;
                shader::check_compilation(&report)?;
                let prepared = shader::PreparedShader::new(report, stage, target, &expected[..entry.len()], cap)?;
                self.collect_storage()?;
                provider_charge.shrink(prepared.byte_len())?;
                {
                    let bytes = prepared.program_bytes();
                    if bytes == 0 {
                        return Err(RENDER_E_UNSUPPORTED.into());
                    }
                    program_charge = account.bytes(bytes)?;
                }
                let charge = account.bytes(prepared.byte_len())?;
                let artifact = prepared.copy()?;
                // An offline compiler can accept more slots than the
                // physical device grants after private reservations.
                {
                    let limits = B::binding_limits(self.driver.core_ref());
                    if artifact.uniforms.iter().any(|u| u.slot >= limits.uniforms) || artifact.textures.iter().any(|t| t.slots().end > limits.textures) {
                        return Err(NC_E_OUT_OF_RANGE.into());
                    }
                }
                let compilation = ShaderCompilation {
                    header: prepared.header(),
                    report: prepared.into_compilation(),
                    // Successful admission already proved the entry fits.
                    max_code_bytes: cap - entry.len(),
                    _payload: provider_charge,
                    _program: program_charge,
                };
                let current = Rc::new(ShaderVersion {
                    core: self.driver.core_ref().clone(),
                    compilation,
                    artifact,
                    _charge: Rc::new(charge),
                });
                Ok((owner, current))
            })();
            // An export destructor can release an older shader whose report
            // calls the provider again. Finish both before publishing.
            self.resources.shaders.drain();
            let (owner, current) = self.finish_resource(imported)?;
            self.resources
                .register_shader(self.identity.clone(), ShaderObject { current, _owner: owner })
                .map_err(RenderError::from)
        })();
        // Rejection on loss or registration failure also drops the candidate's
        // report. Refund any frame it released without changing the first error.
        if result.is_err() {
            self.render.discard_dropped_frame();
        }
        ComResult::Ok(shader_creation_result(result.map_err(|error| error.context("create shader"))))
    }
    /// Only a trusted layout value enters the callback-heavy pipeline builder.
    pub(super) fn pipeline_for(
        &mut self,
        account: &Rc<Account>,
        layout: crate::gpu::target::PipelineTarget,
        desc: ComRef<'_, IGpuPipelineSourceAbi>,
        vertex: ComRef<'_, IGpuShaderAbi>,
        fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let pipeline = desc.info().into_result().and_then(|info| {
                self.collect_storage()?;
                crate::gpu::pipeline::create(
                    &self.resources,
                    self.driver.core_ref(),
                    account,
                    layout,
                    info,
                    &self.limits,
                    desc,
                    vertex,
                    fragment,
                )
            });
            // Even a failing descriptor read can release a native program.
            self.resources.pipelines.drain();
            let pipeline = self.finish_local(pipeline)?;
            self.resources.register_pipeline(self.identity.clone(), pipeline)
        })
    }
    /// Synthetic host blits and authenticated user views share recorder construction.
    pub(super) fn begin_view_on(
        &mut self,
        frame: ComMut<'_, IRenderRecordingFrameAbi>,
        root: RenderViewRoot,
        target: Rc<SurfaceTarget<B>>,
        account: &Rc<Account>,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // Recording can continue without presentation or maintenance.
            // Return pending bytes of released blocks before charging this view.
            let frame = self.resources.frames.observe(frame.as_com_ref())?;
            self.render.can_begin_view(&frame)?;
            self.resources.collect_recording_inputs();
            self.finish_local(Ok(()))?;
            let (handle, key) = self.resources.create_view_handle(account)?;
            self.render.begin_view(&frame, key, root, target, account)?;
            Ok(handle)
        })
    }
}

impl<B: NativeResources, D: Driver<B>> IRenderEncoder for Device<B, D> {
    fn capabilities(&self) -> ComResult<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
        capabilities::export(self.limits, self.sampled_formats.clone()).into()
    }
    fn create_buffer(&mut self, desc: GpuBufferDesc, initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        self.allocate_buffer(&self.account.clone(), desc, Option::from(initial_data).map(BufferSource::Data))
            .into()
    }
    fn create_texture(&mut self, desc: GpuTextureDesc, initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>) -> ComResult<ComBox<IGpuTextureAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let source = Option::from(initial_data);
            let len = crate::gpu::resource::texture_bytes(desc, source.is_some())?;
            capabilities::check_texture_extent(&self.limits, desc)?;
            if !self.sampled_formats.supports(desc) {
                return Err(RENDER_E_UNSUPPORTED);
            }
            self.select_storage()?;
            self.collect_storage()?;
            let value = TextureObject::create(self.driver.core_ref(), &self.account, self.resources.content_key()?, desc, len, source).inspect_err(|_| {
                self.render.discard_dropped_frame();
            })?;
            if source.is_some() {
                self.select_storage()?;
            }
            self.resources.register_gpu_texture(self.identity.clone(), value)
        })
    }
    fn texture_info(&mut self, texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::from_fn(|| {
            self.resources.gpu_textures.get(texture)?;
            self.select_storage()?;
            Ok(self.resources.gpu_textures.get(texture)?.texture()?.desc())
        })
    }
    fn upload_texture(
        &mut self,
        texture: ComMut<'_, IGpuTextureAbi>,
        region: GpuTextureRegion,
        layout: GpuImageLayout,
        data: ComRef<'_, IGpuDataSourceAbi>,
    ) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let handle = texture.as_com_ref();
            let entry = self.resources.gpu_textures.get(handle)?;
            let account = self.account.clone();
            let desc = entry.texture()?.desc();
            self.select_storage()?;
            let upload = TextureUpload::read(&account, desc, region, layout, data, || self.collect_storage()).inspect_err(|_| {
                self.render.discard_dropped_frame();
            })?;
            self.select_storage()?;
            self.collect_storage()?;
            self.resources.gpu_textures.get_mut(handle)?.upload(upload)
        })
    }
    fn create_sampler(&mut self, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        self.sampler_for(&self.account.clone(), desc)
    }
    fn create_shader_result(
        &mut self,
        stage: GpuShaderStage,
        code: ComRef<'_, IGpuDataSourceAbi>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        self.shader_for(&self.account.clone(), stage, code, entry)
    }
    fn create_pipeline(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        desc: ComRef<'_, IGpuPipelineSourceAbi>,
        vertex: ComRef<'_, IGpuShaderAbi>,
        fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let layout = self.resources.surfaces.get(surface)?.target.pipeline_target()?;
            self.pipeline_for(&self.account.clone(), layout, desc, vertex, fragment).into_result()
        })
    }
    fn buffer_info(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<GpuBufferDesc, NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            Ok(self.resources.buffer(buffer)?.info())
        })
    }
    fn acquire_upload_page(&mut self, buffer: ComMut<'_, IGpuBufferAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer.as_com_ref())?;
            self.resources.register_page(self.identity.clone(), &self.account, buffer.as_com_ref(), true)
        })
    }
    fn current_buffer_page(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<ComBox<IGpuBufferPageAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            self.resources.register_page(self.identity.clone(), &self.account, buffer, false)
        })
    }
    fn check_buffer_page(&mut self, buffer: ComRef<'_, IGpuBufferAbi>, page: ComRef<'_, IGpuBufferPageAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            if self.resources.buffer(buffer)?.content_key().storage != self.resources.pages.get(page)?.version.key.storage {
                return Err(RENDER_E_OWNER);
            }
            Ok(())
        })
    }
    fn page_info(&mut self, page: ComRef<'_, IGpuBufferPageAbi>) -> ComResult<GpuPageInfo, NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            Ok(self.resources.pages.get(page)?.info())
        })
    }
    fn append_buffer(&mut self, page: ComMut<'_, IGpuBufferPageAbi>, data: NcCopyFromBufferOffset<'_, u8>) -> ComResult<GpuBufferRange, NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            if data.offset() != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            self.resources.pages.get_mut(page.as_com_ref())?.append(data.as_slice())
        })
    }
    fn seal_upload_page(&mut self, page: ComMut<'_, IGpuBufferPageAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            let page = self.resources.pages.get(page.as_com_ref())?;
            if page.desc.memory != GpuMemory::Upload {
                return Err(RENDER_E_PERMISSION);
            }
            page.version.seal();
            Ok(())
        })
    }
    fn read_page(&mut self, page: ComRef<'_, IGpuBufferPageAbi>, range: GpuBufferRange, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            self.resources.pages.get(page)?.read(range, output)
        })
    }
    fn set_geometry_stream(
        &mut self,
        geometry: ComMut<'_, IGpuGeometryAbi>,
        slot: u32,
        page: ComRef<'_, IGpuBufferPageAbi>,
        stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            let page = self.resources.pages.get(page)?;
            let previous = self
                .resources
                .geometries
                .get(geometry.as_com_ref())?
                .with(|mesh| mesh.set_stream(slot, page, stream))?;
            // The edit is committed. Release the old stream outside both
            // borrows, then settle any nested destruction before returning.
            drop(previous);
            self.collect_storage()
        })
    }
    fn create_geometry(
        &mut self,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7].map(Option::from);
        self.make_geometry(primitive, inputs, streams, ranges, None).into()
    }
    fn create_indexed_geometry_u8(
        &mut self,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: u32,
        indices: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7].map(Option::from);
        let data = IndexData::U8(indices.as_slice());
        self.make_geometry(primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn create_indexed_geometry_u16(
        &mut self,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: u32,
        indices: NcCopyFromBufferOffset<'_, u16>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7].map(Option::from);
        let data = IndexData::U16(indices.as_slice());
        self.make_geometry(primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn create_indexed_geometry_u32(
        &mut self,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferPageAbi>>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: u32,
        indices: NcCopyFromBufferOffset<'_, u32>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7].map(Option::from);
        let data = IndexData::U32(indices.as_slice());
        self.make_geometry(primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn geometry_info(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>) -> ComResult<GpuGeometryInfo, NcStatus> {
        self.geometry(geometry, |mesh| Ok(mesh.info())).into()
    }
    fn geometry_stream(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, slot: u32) -> ComResult<GpuVertexStreamInfo, NcStatus> {
        self.geometry(geometry, |mesh| mesh.stream(slot)).into()
    }
    fn geometry_range(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, ordinal: u32) -> ComResult<GpuDrawRange, NcStatus> {
        self.geometry(geometry, |mesh| mesh.range(ordinal)).into()
    }
    fn append_indices_u8(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U8(indices.as_slice()))
            .into()
    }
    fn append_indices_u16(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u16>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U16(indices.as_slice()))
            .into()
    }
    fn append_indices_u32(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u32>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U32(indices.as_slice()))
            .into()
    }
    fn begin_view(
        &mut self,
        frame: ComMut<'_, IRenderRecordingFrameAbi>,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        root: RenderViewRoot,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let target = self.resources.surfaces.get(surface)?.target.clone();
            self.begin_view_on(frame, root, target, &self.account.clone()).into_result()
        })
    }
    fn view_state(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<RenderViewState, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.observe(frame.as_com_ref())?;
            self.render.view_state(&key)
        })
    }
    fn take_block(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<ComBox<IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.observe(frame.as_com_ref())?;
            self.render.can_take_block(&key)?;
            self.resources.collect_recording_inputs();
            self.finish_local(Ok(()))?;
            self.render.take_block(&key, &mut self.resources)
        })
    }
    fn expire_view(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.observe(frame.as_com_ref())?;
            let result = self.render.expire_view(&key);
            self.finish_local(result)
        })
    }
    fn end_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.observe(frame.as_com_ref())?;
            self.render.end_frame(&key)
        })
    }
    fn abort_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.observe(frame.as_com_ref())?;
            let result = self.render.abort_frame(&key);
            self.finish_local(result)
        })
    }
    fn view_info(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<RenderViewInfo, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.observe(view.as_com_ref())?;
            self.render.view_info(&key)
        })
    }
    fn push_view(&mut self, view: ComMut<'_, IRenderViewAbi>, local: Rect) -> ComResult<RenderViewInfo, NcStatus> {
        self.command(view, |_, _, r| r.push_view(local))
    }
    fn push_clip(&mut self, view: ComMut<'_, IRenderViewAbi>, local: Rect) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.push_clip(local))
    }
    fn pop(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.pop())
    }
    fn reset(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.reset())
    }
    fn bind_pipeline(&mut self, view: ComMut<'_, IRenderViewAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_pipeline(resources, pipeline))
    }
    fn bind_instance_buffer(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferPageAbi>,
        stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        let streams = self.limits.streams;
        self.command(view, |resources, _, r| {
            if slot >= streams {
                return Err(NC_E_INVALID_ARG);
            }
            r.bind_instance_buffer(resources, slot, buffer, stream)
        })
    }
    fn bind_pass_texture(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        stage: GpuShaderStage,
        slot: u32,
        producer: u32,
        point: GpuAttachmentPoint,
        attachment: ComRef<'_, IRenderAttachmentAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| {
            r.bind_pass_texture(resources, stage, slot, producer, point, attachment, selection, sampler)
        })
    }
    fn bind_texture(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        stage: GpuShaderStage,
        slot: u32,
        texture: ComRef<'_, IGpuTextureAbi>,
        selection: GpuTextureView,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_texture(resources, stage, slot, texture, selection, sampler))
    }
    fn bind_uniform_buffer(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        stage: GpuShaderStage,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferPageAbi>,
        range: GpuBufferRange,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| {
            r.bind_uniform_buffer(resources, stage, slot, buffer, range.offset, range.byte_len)
        })
    }
    fn draw(&mut self, view: ComMut<'_, IRenderViewAbi>, vertices: u32, instances: u32, first_vertex: u32) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.observe(view.as_com_ref())?;
            self.record_draw(
                &key,
                DrawRequest::Procedural {
                    count: vertices,
                    instances,
                    first: first_vertex,
                },
            )
        })
    }
    fn draw_geometry(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        geometry: ComRef<'_, IGpuGeometryAbi>,
        range_index: u32,
        instances: u32,
    ) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.observe(view.as_com_ref())?;
            self.record_draw(&key, DrawRequest::Geometry { geometry, range_index, instances })
        })
    }
    fn clear_color(&mut self, view: ComMut<'_, IRenderViewAbi>, rgba: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, work, r| r.clear_color(work, rgba))
    }
    fn clear_depth(&mut self, view: ComMut<'_, IRenderViewAbi>, depth: f32) -> ComResult<(), NcStatus> {
        self.command(view, |_, work, r| r.clear_depth(work, depth))
    }
    fn clear_stencil(&mut self, view: ComMut<'_, IRenderViewAbi>, value: u32, mask: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, work, r| r.clear_stencil(work, value, mask))
    }
    fn begin_query(&mut self, view: ComMut<'_, IRenderViewAbi>, kind: GpuQuery) -> ComResult<u32, NcStatus> {
        self.command(view, |_, _, r| r.begin_query(kind))
    }
    fn end_query(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.end_query(operation))
    }
    fn begin_transform_feedback(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        primitive: GpuFeedbackPrimitive,
        capacities: NcCopyFromBufferOffset<'_, u64>,
    ) -> ComResult<u32, NcStatus> {
        self.command(view, |resources, _, r| {
            if capacities.offset() != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            r.begin_capture(resources, primitive, capacities.as_slice())
        })
    }
    fn pause_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.pause_capture())
    }
    fn resume_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.resume_capture())
    }
    fn end_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, _, r| r.end_capture(operation))
    }
    fn end_view(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.observe(view.as_com_ref())?;
            // A failed seal rejects the view and may release the final
            // native capture. Preserve that failure if the frame also goes.
            self.render.end_view(&key).inspect_err(|_| {
                self.render.discard_dropped_frame();
            })
        })
    }
    fn cancel_view(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.observe(view.as_com_ref())?;
            let result = self.render.cancel_view(&key);
            self.finish_local(result)
        })
    }
}
