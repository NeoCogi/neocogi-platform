//! Encoder methods keep all device access inside one exclusive call.
//! Never hold a payload borrow across a provider callback.
use super::*;
use crate::gpu::{
    record::DrawRequest,
    record::{ViewKey, Recorder},
    resource::*,
};
use crate::gpu::native::NativeSlot;
use crate::render::shader;
use neocogi_com_sdk::{ComOption, ComMut, NcCopyFromBufferOffset, NC_E_OUT_OF_RANGE};

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Encoder calls return a status. Keep the owned diagnostic on host operations only.
    #[inline(never)]
    fn select_storage(&mut self) -> Result<(), NcStatus> {
        self.select_resource_storage().map_err(|e| e.status)
    }

    /// Reserve all physical backings before publishing the handle.
    fn reserve_slots(&mut self, slots: &[Rc<BufferVersion<B>>]) -> Result<(), NcStatus> {
        for slot in slots {
            #[cfg(not(all(test, feature = "glow", target_os = "linux")))]
            let result = self.driver.reserve_buffer(slot);
            #[cfg(all(test, feature = "glow", target_os = "linux"))]
            let result = match self.next_reservation.take() {
                None => self.driver.reserve_buffer(slot),
                Some(ReservationTest::Fail) => Err("injected buffer reservation failure".into()),
            };
            // A context provider can abandon the current recording during selection.
            self.finish_local(result.map_err(|_| RENDER_E_BACKEND))?;
        }
        Ok(())
    }

    /// Authorize storage before allocating or reading data. The final check
    /// follows the last source callback and precedes registration of any bytes.
    pub(super) fn allocate_buffer<I>(&mut self, desc: GpuBufferDesc, source: Option<BufferSource<'_>>) -> Result<ComBox<I>, NcStatus>
    where I: handle::Class<B, Data = BufferObject<B>, Metadata = (DriverIdentity, GpuBufferDesc), Object = ComBox<I>> {
        self.render.discard_dropped_frame();
        desc.checked_len()?;
        self.select_storage()?;
        self.collect_storage()?;
        let key = self.resources.content_key()?;
        let core = self.driver.core_ref().clone();
        // A failed source read skips the second storage selection.
        let buffer = BufferObject::create(&core, key, desc, source, D::DEVICE_STORAGE).inspect_err(|_| {
            self.render.discard_dropped_frame();
        })?;
        if matches!(source, Some(BufferSource::Data(_))) {
            self.select_storage()?;
        }
        #[cfg(any(test, feature = "test-support"))]
        let event = (source.is_some() && desc.usage.contains(GpuBufferUsage::VERTEX)).then(|| crate::gpu::testing::VertexEvent::Buffer {
            storage: buffer.current.key.storage,
            bytes: desc.byte_len as usize,
            slots: 1,
        });
        let registered = (|| {
            self.reserve_slots(std::slice::from_ref(&buffer.current))?;
            let pending = self.resources.prepare::<I>((self.identity.clone(), desc))?;
            Ok(pending.commit(buffer))
        })().inspect_err(|_| self.collect());
        #[cfg(any(test, feature = "test-support"))]
        if let (Ok(_), Some(event)) = (&registered, event) {
            crate::gpu::testing::vertex_event(event);
        }
        registered
    }

    /// Restrict closures to local validation and recording. Provider calls
    /// occur separately, before borrows of either field for a draw.
    fn command<T>(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        apply: impl FnOnce(&ResourceManager<B>, &mut Recorder<'_, B>) -> Result<T, NcStatus>,
    ) -> ComResult<T, NcStatus> {
        ComResult::from_fn(|| {
            let key = self.resources.observe(view.as_com_ref())?;
            // Passive health never calls the provider. Check the view once
            // and preserve its first rejection even on a lost device.
            self.render.command(&key, |r| {
                crate::gpu::native::physical::Device::health(&**self.driver.core_ref()).map_err(|_| RENDER_E_BACKEND)?;
                apply(&self.resources, r)
            })
        })
    }

    /// Authenticate all inputs again after any external provider or collection.
    /// The only observable geometry is fully initialized and registered.
    fn make_geometry(
        &mut self,
        primitive: GpuPrimitiveState,
        inputs: [ComOption<ComRef<'_, IGpuBufferAbi>>; MAX_VERTEX_STREAMS],
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        indices: Option<(bool, u64, IndexData<'_>)>,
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
        let inputs = inputs.map(Option::from);
        if inputs.iter().skip(self.limits.streams as usize).any(Option::is_some) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let core = self.driver.core_ref().clone();
        let geometry = Geometry::new(
            &mut self.resources,
            &core,
            primitive,
            VertexInputs { buffers: inputs, spans: streams },
            ranges.as_slice(),
            indices,
        );
        let geometry = self.finish_local(geometry)?;
        (|| {
            // The provisional shell is empty until all storage is ready.
            // Cancellation drops it without issuing work.
            let pending = self.resources.prepare::<IGpuGeometryAbi>(self.identity.clone())?;
            self.reserve_slots(geometry.index_slots())?;
            let registered = pending.commit(geometry);
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::vertex_event(crate::gpu::testing::VertexEvent::Geometry);
            Ok(registered)
        })()
        .inspect_err(|_| {
            self.collect();
        })
    }

    /// Delay the mesh borrow until the owning context is selected.
    fn geometry<T>(&mut self, handle: ComRef<'_, IGpuGeometryAbi>, apply: impl FnOnce(&mut Geometry<B>) -> Result<T, NcStatus>) -> Result<T, NcStatus> {
        self.render.discard_dropped_frame();
        let owner = self.resources.get(handle)?;
        self.select_storage()?;
        owner.with(apply)
    }

    /// Select storage and revalidate
    /// the frame and resolve all weak bindings before appending a command.
    fn record_draw(&mut self, view: &ViewKey, request: DrawRequest<ComRef<'_, IGpuGeometryAbi>>) -> Result<(), NcStatus> {
        // Validate the live frame and range before selecting a provider.
        self.render.command(view, |_| {
            if let DrawRequest::Geometry { geometry, range_index, .. } = &request {
                self.resources.get(*geometry)?.with(|mesh| mesh.count(*range_index))?;
            }
            Ok(())
        })?;
        let selection = self.check_storage().map_err(|error| error.status);
        self.finish_local(selection).inspect_err(|&error| self.render.reject_command(view, error))?;
        // Direct input leaves no native conversion or cache eviction
        // between feedback capture and raster emission.
        self.render.command(view, |r| match request {
            DrawRequest::Procedural { first, count, instances } => r.draw(&mut self.resources, DrawRequest::Procedural { first, count, instances }),
            DrawRequest::Geometry { geometry, range_index, instances } => self
                .resources
                .get(geometry)?
                .with(|mesh| r.draw(&mut self.resources, DrawRequest::Geometry { geometry: mesh, range_index, instances })),
        })
    }

    /// Private blits and application samplers share the validated allocation path.
    pub(super) fn sampler_for(&mut self, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            sampler_desc(desc)?;

            let current = Rc::new(SamplerVersion {
                core: self.driver.core_ref().clone(),
                native: NativeSlot::default(),
                desc,
            });
            self.resources.register_sampler(self.identity.clone(), SamplerObject { current })
        })
    }
    /// Validate compiler output and physical binding limits before registration.
    pub(super) fn shader_for(
        &mut self,

        stage: GpuShaderStage,
        code: ComRef<'_, IGpuDataSourceAbi>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        let source = code;
        let result = (|| -> Result<_, RenderError> {
            self.collect_storage()?;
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

                let mut bytes = zeroed(len)?;
                read_bytes(source, &mut bytes)?;
                self.collect_storage()?;
                let cap = shader::MAX_SHADER_ARTIFACT_BYTES;
                let target = B::shader_target(self.driver.core_ref());
                let result = self.compiler.compile_result(
                    neocogi_platform::render::abi::ShaderCompileRequest { stage, max_output_bytes: cap as u64 },
                    NcCopyFromBufferOffset::new(0, &bytes),
                    NcCopyFromBufferOffset::new(0, &expected[..entry.len()]),
                );
                drop(bytes);

                let report = result.into_result()?;
                shader::check_compilation(&report)?;
                let prepared = shader::PreparedShader::new(report, stage, target, &expected[..entry.len()], cap)?;
                self.collect_storage()?;
                if prepared.program_bytes() == 0 {
                    return Err(RENDER_E_UNSUPPORTED.into());
                }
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
                };
                let current = Rc::new(ShaderVersion {
                    core: self.driver.core_ref().clone(),
                    compilation,
                    artifact,
                });
                Ok(current)
            })();
            // An export destructor can release an older shader whose report
            // calls the provider again. Finish both before publishing.

            let current = self.finish_resource(imported)?;
            self.resources
                .register_shader(self.identity.clone(), ShaderObject { current })
                .map_err(RenderError::from)
        })();
        // Rejection on loss or registration failure drops the candidate.
        if result.is_err() {
            self.render.discard_dropped_frame();
        }
        ComResult::Ok(shader_creation_result(result.map_err(|error| error.context("create shader"))))
    }
    /// Only a trusted layout value enters the callback-heavy pipeline builder.
    pub(super) fn pipeline_for(
        &mut self,

        layout: crate::gpu::target::PipelineTarget,
        desc: ComRef<'_, IGpuPipelineSourceAbi>,
        vertex: ComRef<'_, IGpuShaderAbi>,
        fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let pipeline = desc.info().into_result().and_then(|info| {
                self.collect_storage()?;
                crate::gpu::pipeline::create(&self.resources, self.driver.core_ref(), layout, info, &self.limits, desc, vertex, fragment)
            });
            // Even a failing descriptor read can release a native program.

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
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::from_fn(|| {
            // Recording can continue without presentation. Retire completed work before recording again.
            let frame = self.resources.observe(frame.as_com_ref())?;
            self.render.can_begin_view(&frame)?;

            self.finish_local(Ok(()))?;
            let (handle, key) = self.resources.create_view_handle()?;
            self.render.begin_view(&frame, key, root, target)?;
            Ok(handle)
        })
    }
}

/// Creation and updates must agree on the element width and preserve the
/// original offset. Only the typed input slice differs between ABI methods.
macro_rules! indexed_geometry {
    ($create:ident, $append:ident, $ty:ty, $variant:ident) => {
        fn $create(
            &mut self,
            primitive: GpuPrimitiveState,
            slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
            slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
            streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
            ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
            update: bool,
            indices: NcCopyFromBufferOffset<'_, $ty>,
        ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
            let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7];
            let data = IndexData::$variant(indices.as_slice());
            self.make_geometry(primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
                .into()
        }

        fn $append(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, $ty>) -> ComResult<(), NcStatus> {
            let data = IndexData::$variant(indices.as_slice());
            ComResult::from_fn(|| {
                let previous = self.geometry(geometry.as_com_ref(), |mesh| mesh.append_indices(indices.offset(), data))?;
                // Final release may enter the context provider. The mesh edit
                // must be over and the new immutable set already visible.
                drop(previous);
                self.collect_storage()
            })
        }
    };
}

impl<B: NativeResources, D: Driver<B>> IRenderEncoder for Device<B, D> {
    fn capabilities(&self) -> ComResult<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
        capabilities::export(self.limits, self.sampled_formats.clone()).into()
    }
    fn create_immutable_buffer(&mut self, desc: GpuBufferDesc, source: ComRef<'_, IGpuDataSourceAbi>) -> ComResult<ComBox<IImmutableGpuBufferAbi>, NcStatus> {
        self.allocate_buffer(desc, Some(BufferSource::Data(source))).into()
    }
    fn create_writable_buffer(&mut self, desc: GpuBufferDesc) -> ComResult<ComBox<IWritableGpuBufferAbi>, NcStatus> {
        self.allocate_buffer(desc, None).into()
    }
    fn append_buffer(&mut self, usage: GpuBufferUsage, data: NcCopyFromBufferOffset<'_, u8>) -> ComResult<ComBox<ITransientGpuBufferAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            self.select_storage()?;
            if data.offset() != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            let bytes = data.as_slice();
            let desc = GpuBufferDesc { usage, byte_len: bytes.len() as u64 };
            desc.checked_len()?;
            let pending = self.resources.prepare::<ITransientGpuBufferAbi>((self.identity.clone(), desc))?;
            // Growth reserves the replacement before releasing the old store.
            // Either operation can select a GL context and run a provider.
            let input = self.resources.append(desc, bytes, |slot| self.driver.reserve_buffer(slot).map_err(|_| RENDER_E_BACKEND));
            let input = self.finish_local(input)?;
            #[cfg(any(test, feature = "test-support"))]
            if usage.contains(GpuBufferUsage::UNIFORM) {
                crate::gpu::testing::uniform_uploaded(bytes.len());
            }
            Ok(pending.commit(input))
        })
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
            let fixed = matches!(desc.update, GpuTextureUpdate::Static | GpuTextureUpdate::Device)
                && desc.dimension == GpuTextureDimension::D2 && desc.depth_or_layers == 1 && desc.mip_count == 1
                && desc.format == GpuTextureFormat::Rgba8Unorm && self.driver.exact_rgba(desc);
            let value = TextureObject::create(self.driver.core_ref(), self.resources.content_key()?, desc, len, source, fixed).inspect_err(|_| {
                self.render.discard_dropped_frame();
            })?;
            if source.is_some() {
                self.select_storage()?;
            }
            self.resources.register_gpu_texture(self.identity.clone(), value)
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
            let entry = self.resources.get(handle)?;

            let desc = entry.read().texture()?.desc();
            self.select_storage()?;
            let upload = TextureUpload::read(desc, region, layout, data, || self.finish_local(Ok(()))).inspect_err(|_| {
                self.render.discard_dropped_frame();
            })?;
            self.select_storage()?;
            self.collect_storage()?;
            entry.edit().upload(upload)
        })
    }
    fn create_sampler(&mut self, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        self.sampler_for(desc)
    }
    fn create_shader_result(
        &mut self,
        stage: GpuShaderStage,
        code: ComRef<'_, IGpuDataSourceAbi>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        self.shader_for(stage, code, entry)
    }
    fn create_pipeline(
        &mut self,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        desc: ComRef<'_, IGpuPipelineSourceAbi>,
        vertex: ComRef<'_, IGpuShaderAbi>,
        fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let layout = self.resources.get(surface)?.read().target.pipeline_target()?;
            self.pipeline_for(layout, desc, vertex, fragment).into_result()
        })
    }
    fn set_geometry_stream(
        &mut self,
        geometry: ComMut<'_, IGpuGeometryAbi>,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.select_storage()?;
            let input = self.resources.input(buffer)?;
            let previous = self
                .resources
                .get(geometry.as_com_ref())?
                .with(|mesh| mesh.set_stream(slot, &input.read(), stream))?;
            // The edit is committed. Release the old stream outside both
            // borrows, then settle any nested destruction before returning.
            drop(previous);
            self.collect_storage()
        })
    }
    fn create_geometry(
        &mut self,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
        streams: [GpuVertexStreamInfo; MAX_VERTEX_STREAMS],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7];
        self.make_geometry(primitive, inputs, streams, ranges, None).into()
    }
    indexed_geometry!(create_indexed_geometry_u8, append_indices_u8, u8, U8);
    indexed_geometry!(create_indexed_geometry_u16, append_indices_u16, u16, U16);
    indexed_geometry!(create_indexed_geometry_u32, append_indices_u32, u32, U32);

    fn geometry_info(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>) -> ComResult<GpuGeometryInfo, NcStatus> {
        self.geometry(geometry, |mesh| Ok(mesh.info())).into()
    }
    fn geometry_stream(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, slot: u32) -> ComResult<GpuVertexStreamInfo, NcStatus> {
        self.geometry(geometry, |mesh| mesh.stream(slot)).into()
    }
    fn geometry_range(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, ordinal: u32) -> ComResult<GpuDrawRange, NcStatus> {
        self.geometry(geometry, |mesh| mesh.range(ordinal)).into()
    }
    fn begin_view(
        &mut self,
        frame: ComMut<'_, IRenderRecordingFrameAbi>,
        surface: ComRef<'_, IRenderSurfaceAbi>,
        root: RenderViewRoot,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let target = self.resources.get(surface)?.read().target.clone();
            self.begin_view_on(frame, root, target).into_result()
        })
    }
    fn view_state(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<RenderViewState, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(frame.as_com_ref())?;
            self.render.view_state(&key)
        })
    }
    fn take_block(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<ComBox<IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(frame.as_com_ref())?;
            self.render.can_take_block(&key)?;

            self.finish_local(Ok(()))?;
            self.render.take_block(&key, &mut self.resources)
        })
    }
    fn expire_view(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(frame.as_com_ref())?;
            let result = self.render.expire_view(&key);
            self.finish_local(result)
        })
    }
    fn end_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(frame.as_com_ref())?;
            self.render.end_frame(&key)
        })
    }
    fn abort_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(frame.as_com_ref())?;
            let result = self.render.abort_frame(&key);
            self.finish_local(result)
        })
    }
    fn view_info(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<RenderViewInfo, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(view.as_com_ref())?;
            self.render.view_info(&key)
        })
    }
    fn push_view(&mut self, view: ComMut<'_, IRenderViewAbi>, local: Rect) -> ComResult<RenderViewInfo, NcStatus> {
        self.command(view, |_, r| r.push_view(local))
    }
    fn push_clip(&mut self, view: ComMut<'_, IRenderViewAbi>, local: Rect) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.push_clip(local))
    }
    fn pop(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.pop())
    }
    fn reset(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.reset())
    }
    fn bind_pipeline(&mut self, view: ComMut<'_, IRenderViewAbi>, pipeline: ComRef<'_, IGpuPipelineAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |resources, r| r.bind_pipeline(resources, pipeline))
    }
    fn bind_instance_buffer(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        stream: GpuVertexStreamInfo,
    ) -> ComResult<(), NcStatus> {
        let streams = self.limits.streams;
        self.command(view, |resources, r| {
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
        self.command(view, |resources, r| {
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
        self.command(view, |resources, r| r.bind_texture(resources, stage, slot, texture, selection, sampler))
    }
    fn bind_uniform_buffer(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        stage: GpuShaderStage,
        slot: u32,
        buffer: ComRef<'_, IGpuBufferAbi>,
        range: GpuBufferRange,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, r| {
            r.bind_uniform_buffer(resources, stage, slot, buffer, range.offset, range.byte_len)
        })
    }
    fn draw(&mut self, view: ComMut<'_, IRenderViewAbi>, vertices: u32, instances: u32, first_vertex: u32) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(view.as_com_ref())?;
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
            let key = self.resources.observe(view.as_com_ref())?;
            self.record_draw(&key, DrawRequest::Geometry { geometry, range_index, instances })
        })
    }
    fn clear_color(&mut self, view: ComMut<'_, IRenderViewAbi>, rgba: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.clear_color(rgba))
    }
    fn clear_depth(&mut self, view: ComMut<'_, IRenderViewAbi>, depth: f32) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.clear_depth(depth))
    }
    fn clear_stencil(&mut self, view: ComMut<'_, IRenderViewAbi>, value: u32, mask: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.clear_stencil(value, mask))
    }
    fn begin_query(&mut self, view: ComMut<'_, IRenderViewAbi>, kind: GpuQuery) -> ComResult<u32, NcStatus> {
        self.command(view, |_, r| r.begin_query(kind))
    }
    fn end_query(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.end_query(operation))
    }
    fn begin_transform_feedback(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        primitive: GpuFeedbackPrimitive,
        capacities: NcCopyFromBufferOffset<'_, u64>,
    ) -> ComResult<u32, NcStatus> {
        self.command(view, |_, r| {
            if capacities.offset() != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            r.begin_capture(primitive, capacities.as_slice())
        })
    }
    fn pause_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.pause_capture())
    }
    fn resume_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.resume_capture())
    }
    fn end_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, r| r.end_capture(operation))
    }
    fn end_view(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.observe(view.as_com_ref())?;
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
            let key = self.resources.observe(view.as_com_ref())?;
            let result = self.render.cancel_view(&key);
            self.finish_local(result)
        })
    }
}
