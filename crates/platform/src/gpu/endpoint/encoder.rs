//! Encoder methods keep all device access inside one exclusive call.
//! No table borrow or strong handle marker crosses an application callback.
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
    fn select_storage(&mut self, group: &ResourceGroup<B>) -> Result<(), NcStatus> {
        self.select_resource_storage(group).map_err(|e| e.status)
    }

    /// A dropped registration can enqueue its final native byte receipt.
    /// Drain completed owners before testing the next creation against quota.
    fn reclaim_for_buffer(&mut self, group: &ResourceGroup<B>) -> Result<(), NcStatus> {
        self.collect_storage()?;
        group.ensure_open()
    }

    /// No public registration exists while the physical slots are reserved.
    /// The caller drops every provisional owner before draining on failure.
    fn reserve_slots(&mut self, group: &ResourceGroup<B>, slots: &[Rc<BufferVersion<B>>]) -> Result<(), NcStatus> {
        for slot in slots {
            let result = self.driver.reserve_buffer(slot);
            // A native context provider may have abandoned recording or
            // closed the group. Never start another allocation in that case.
            self.render.discard_dropped_frame();
            result.map_err(|_| RENDER_E_BACKEND)?;
            group.ensure_open()?;
        }
        Ok(())
    }

    /// Authorize storage before allocating or reading data. The final check
    /// follows the last source callback and precedes registration of any bytes.
    fn allocate_buffer(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: GpuBufferDesc,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        let group = self.resources.resource_group(resources)?;
        desc.checked_len()?;
        self.select_storage(&group)?;
        self.reclaim_for_buffer(&group)?;
        // A failed source read skips the second storage selection.
        let buffer = BufferObject::create(&group, self.resources.content_key()?, desc, source).inspect_err(|_| self.render.discard_dropped_frame())?;
        if source.is_some() {
            self.select_storage(&group)?;
        }
        group.ensure_open()?;
        (|| {
            self.reserve_slots(&group, buffer.slots())?;
            self.resources.register_buffer(self.identity.clone(), buffer)
        })()
        .inspect_err(|_| {
            self.collect();
        })
    }

    /// The first lookup retains only group settings. A provider can drop
    /// the frame holding the last busy slot, or close the group itself.
    fn check_buffer(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> Result<(), NcStatus> {
        self.render.discard_dropped_frame();
        let group = self.resources.buffer(buffer)?.domain.clone();
        self.select_storage(&group)?;
        group.ensure_open()
    }

    /// Restrict closures to local validation and recording. Provider calls
    /// occur separately, before borrows of either field for a draw.
    fn command<T>(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        apply: impl FnOnce(&ResourceManager<B>, &mut FrameCounters, &mut Recorder<B>) -> Result<T, NcStatus>,
    ) -> ComResult<T, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
            self.render.command(&key, |work, r| apply(&self.resources, work, r))
        })
    }

    /// Authenticate all inputs again after any external provider or collection.
    /// The only observable geometry is fully initialized and registered.
    fn make_geometry(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        primitive: GpuPrimitiveState,
        inputs: VertexInputs<'_>,
        streams: [GpuVertexStreamInfo; 16],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        indices: Option<(GpuBufferUpdate, u64, IndexData<'_>)>,
    ) -> Result<ComBox<IGpuGeometryAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        // All widths enter the same cleanup path before rejecting an offset.
        // Retain the original index-offset error precedence over group lookup.
        let indices = match indices {
            None => None,
            Some((update, 0, data)) => Some((update, data)),
            Some(_) => return Err(NC_E_INVALID_ARG),
        };
        let group = self.resources.resource_group(resources)?;
        if ranges.offset() != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        self.select_storage(&group)?;
        self.reclaim_for_buffer(&group)?;
        if inputs.iter().skip(self.limits.streams as usize).any(Option::is_some) {
            return Err(NC_E_OUT_OF_RANGE);
        }
        let geometry = Geometry::new(&mut self.resources, group, primitive, inputs, streams, ranges.as_slice(), indices)?;
        (|| {
            self.reserve_slots(&geometry.domain, geometry.index_slots())?;
            self.resources.register_geometry(self.identity.clone(), geometry)
        })()
        .inspect_err(|_| {
            self.collect();
        })
    }

    /// Recheck group authority after selecting the owning context, as for buffer metadata.
    fn geometry(&mut self, handle: ComRef<'_, IGpuGeometryAbi>) -> Result<&Geometry<B>, NcStatus> {
        let group = self.resources.geometries.get(handle)?.domain.clone();
        self.select_storage(&group)?;
        group.ensure_open()?;
        self.resources.geometries.get(handle)
    }

    /// Never hold a mutable storage borrow across the selection callback.
    fn update_indices(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, first: u64, data: IndexData<'_>) -> Result<(), NcStatus> {
        self.render.discard_dropped_frame();
        let group = self.resources.geometries.get(geometry)?.domain.clone();
        self.select_storage(&group)?;
        self.resources.geometries.get_mut(geometry)?.update_indices(first, data)
    }

    /// Count the attempt exactly once, select storage, then revalidate
    /// the frame and resolve all weak bindings before appending a command.
    fn record_draw(&mut self, view: &ViewKey, request: DrawRequest<'_>) -> Result<(), NcStatus> {
        let group = self.render.command(view, |work, r| {
            // A bad range or owner still consumes a draw attempt. Never
            // charge an untrusted count or let cancellation erase that debit.
            let (count, instances) = match &request {
                DrawRequest::Procedural { count, instances, .. } => (Ok(*count), *instances),
                DrawRequest::Geometry { geometry, range_index, instances } => {
                    let count = self.resources.geometries.get(*geometry).and_then(|mesh| {
                        same_domain(&r.domain, &mesh.domain)?;
                        mesh.count(*range_index)
                    });
                    (count, *instances)
                }
            };
            r.charge(work, u64::from(count.unwrap_or(0)) * u64::from(instances.max(1)))?;
            count?;
            Ok(r.domain.clone())
        })?;
        let result = self.check_group_and_storage(&group);
        if let Err(error) = result {
            self.render.reject_draw(view, error.status);
            return Err(error.status);
        }
        // Storage selection can release handles. Run destructors before
        // the final frame, permission and binding checks. A destructor
        // can also release a resource from a table already visited.
        #[cfg(feature = "extended-rendering")]
        while self.resources.has_dropped_resources() {
            if let Err(error) = self.reclaim_recording() {
                self.render.reject_draw(view, error.status);
                return Err(error.status);
            }
        }
        self.render.command(view, |work, r| r.draw(&mut self.resources, request, work))
    }
}

impl<B: NativeResources, D: Driver<B>> IRenderEncoder for Device<B, D> {
    fn capabilities(&self) -> ComResult<ComArc<IGpuCapabilitiesAbi>, NcStatus> {
        capabilities::export(self.limits, self.sampled_formats.clone()).into()
    }
    fn create_buffer(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: GpuBufferDesc,
        initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        self.allocate_buffer(resources, desc, initial_data.into()).into()
    }
    fn create_texture(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: GpuTextureDesc,
        initial_data: ComOption<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> ComResult<ComBox<IGpuTextureAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let domain = self.resources.resource_group(resources)?;
            let source = Option::from(initial_data);
            let len = crate::gpu::resource::texture_bytes(desc, source.is_some())?;
            capabilities::check_texture_extent(&self.limits, desc)?;
            if !self.sampled_formats.supports(desc) {
                return Err(RENDER_E_UNSUPPORTED);
            }
            self.select_storage(&domain)?;
            self.collect_storage()?;
            domain.ensure_open()?;
            let value =
                TextureObject::create(&domain, self.resources.content_key()?, desc, len, source).inspect_err(|_| self.render.discard_dropped_frame())?;
            if source.is_some() {
                self.select_storage(&domain)?;
            }
            self.resources.register_gpu_texture(self.identity.clone(), value)
        })
    }
    fn texture_info(&mut self, texture: ComRef<'_, IGpuTextureAbi>) -> ComResult<GpuTextureDesc, NcStatus> {
        ComResult::from_fn(|| {
            let group = self.resources.gpu_textures.get(texture)?.domain.clone();
            self.select_storage(&group)?;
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
            let domain = entry.domain.clone();
            let desc = entry.texture()?.desc();
            self.select_storage(&domain)?;
            let upload =
                TextureUpload::read(&domain, desc, region, layout, data, || self.collect_storage()).inspect_err(|_| self.render.discard_dropped_frame())?;
            self.select_storage(&domain)?;
            self.collect_storage()?;
            domain.ensure_open()?;
            self.resources.gpu_textures.get_mut(handle)?.upload(upload)
        })
    }
    fn create_sampler(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let domain = self.resources.resource_group(resources)?;
            sampler_desc(desc)?;
            let owner = domain.account.resource()?;
            let current = Rc::new(SamplerVersion {
                core: self.driver.core_ref().clone(),
                native: NativeSlot::default(),
                desc,
                _charge: Rc::new(domain.account.bytes(std::mem::size_of::<GpuSamplerDesc>())?),
            });
            self.resources
                .register_sampler(self.identity.clone(), SamplerObject { domain, current, _owner: owner })
        })
    }
    fn create_shader_result(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        stage: GpuShaderStage,
        code: ComRef<'_, IGpuDataSourceAbi>,
        entry: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IShaderCreationResultAbi>, NcStatus> {
        let source = code;
        let result = (|| -> Result<_, RenderError> {
            self.collect_storage()?;
            let domain = self.resources.resource_group(resources)?;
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
                domain.ensure_open()?;
                if len == 0 || len > shader::MAX_SHADER_SOURCE_BYTES {
                    return Err(NC_E_OUT_OF_RANGE.into());
                }
                let owner = domain.account.resource()?;
                let input_charge = domain.account.bytes(len)?;
                let mut bytes = zeroed(len)?;
                read_bytes(Some(&domain), source, &mut bytes)?;
                self.collect_storage()?;
                domain.ensure_open()?;
                let cap = (domain.account.remaining_bytes().min(shader::MAX_SHADER_ARTIFACT_BYTES as u64)) as usize;
                let mut provider_charge = domain.account.bytes(cap)?;
                // Declare both reservations before the report so failed
                // imports release the provider before refunding its bytes.
                #[cfg(feature = "extended-rendering")]
                let program_charge;
                let target = B::shader_target(&domain.target.core);
                let result = self.compiler.compile_result(
                    neocogi_platform::render::abi::ShaderCompileRequest { stage, max_output_bytes: cap as u64 },
                    NcCopyFromBufferOffset::new(0, &bytes),
                    NcCopyFromBufferOffset::new(0, &expected[..entry.len()]),
                );
                drop(bytes);
                drop(input_charge);
                let report = result.into_result()?;
                shader::check_compilation(&report)?;
                let prepared = shader::ShaderReader::<{ cfg!(feature = "extended-rendering") }>::new(report, stage, target, &expected[..entry.len()], cap)?;
                self.collect_storage()?;
                domain.ensure_open()?;
                provider_charge.shrink(prepared.byte_len())?;
                #[cfg(feature = "extended-rendering")]
                {
                    let bytes = prepared.program_bytes();
                    if bytes == 0 {
                        return Err(RENDER_E_UNSUPPORTED.into());
                    }
                    program_charge = domain.account.bytes(bytes)?;
                }
                let charge = domain.account.bytes(prepared.byte_len())?;
                let artifact = prepared.copy()?;
                // An offline compiler can accept more slots than the
                // physical device grants after private reservations.
                #[cfg(feature = "extended-rendering")]
                {
                    let limits = B::binding_limits(&domain.target.core);
                    if artifact.uniforms.iter().any(|u| u.slot >= limits.uniforms) || artifact.textures.iter().any(|t| t.slots().end > limits.textures) {
                        return Err(NC_E_OUT_OF_RANGE.into());
                    }
                }
                #[cfg(feature = "extended-rendering")]
                let compilation = ShaderCompilation {
                    header: prepared.header(),
                    report: prepared.into_compilation(),
                    // Successful admission already proved the entry fits.
                    max_code_bytes: cap - entry.len(),
                    _payload: provider_charge,
                    _program: program_charge,
                };
                #[cfg(not(feature = "extended-rendering"))]
                {
                    drop(prepared);
                    drop(provider_charge);
                }
                // Releasing temporary exports may close the resource group.
                domain.ensure_open()?;
                let current = Rc::new(ShaderVersion {
                    core: domain.target.core.clone(),
                    #[cfg(feature = "extended-rendering")]
                    compilation,
                    artifact,
                    _charge: Rc::new(charge),
                });
                Ok((owner, current))
            })();
            let (owner, current) = imported?;
            self.render.discard_dropped_frame();
            domain.ensure_open()?;
            self.resources
                .register_shader(self.identity.clone(), ShaderObject { domain, current, _owner: owner })
                .map_err(RenderError::from)
        })();
        ComResult::Ok(shader_creation_result(result.map_err(|error| error.context("create shader"))))
    }
    fn create_pipeline(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: ComRef<'_, IGpuPipelineSourceAbi>,
        vertex: ComRef<'_, IGpuShaderAbi>,
        fragment: ComRef<'_, IGpuShaderAbi>,
    ) -> ComResult<ComBox<IGpuPipelineAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect_storage()?;
            let group = self.resources.resource_group(resources)?;
            let info = desc.info().into_result()?;
            self.collect_storage()?;
            let pipeline = crate::gpu::pipeline::create(&self.resources, &group, info, &self.limits, desc, vertex, fragment)?;
            self.render.discard_dropped_frame();
            group.ensure_open()?;
            self.resources.register_pipeline(self.identity.clone(), pipeline)
        })
    }
    fn buffer_info(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<GpuBufferDesc, NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            Ok(self.resources.buffer(buffer)?.info())
        })
    }
    fn read_buffer(&mut self, buffer: ComRef<'_, IGpuBufferAbi>, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            self.resources.buffer(buffer)?.read_bytes(output)
        })
    }
    fn upload_buffer(&mut self, buffer: ComMut<'_, IGpuBufferAbi>, data: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer.as_com_ref())?;
            let storage = self.resources.buffer_mut(buffer.as_com_ref())?;
            storage.domain.ensure_open()?;
            #[cfg(feature = "extended-rendering")]
            let old = storage.content_key();
            storage.write_bytes(data.offset(), data.as_slice())?;
            #[cfg(feature = "extended-rendering")]
            if storage.content_key() != old {
                self.resources.invalidate_vertices(old);
            }
            Ok(())
        })
    }
    fn create_geometry(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot8: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot9: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot10: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot11: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot12: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot13: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot14: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot15: ComOption<ComRef<'_, IGpuBufferAbi>>,
        streams: [GpuVertexStreamInfo; 16],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [
            slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7, slot8, slot9, slot10, slot11, slot12, slot13, slot14, slot15,
        ]
        .map(Option::from);
        self.make_geometry(resources, primitive, inputs, streams, ranges, None).into()
    }
    fn create_indexed_geometry_u8(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot8: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot9: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot10: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot11: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot12: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot13: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot14: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot15: ComOption<ComRef<'_, IGpuBufferAbi>>,
        streams: [GpuVertexStreamInfo; 16],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: GpuBufferUpdate,
        indices: NcCopyFromBufferOffset<'_, u8>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [
            slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7, slot8, slot9, slot10, slot11, slot12, slot13, slot14, slot15,
        ]
        .map(Option::from);
        let data = IndexData::U8(indices.as_slice());
        self.make_geometry(resources, primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn create_indexed_geometry_u16(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot8: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot9: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot10: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot11: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot12: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot13: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot14: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot15: ComOption<ComRef<'_, IGpuBufferAbi>>,
        streams: [GpuVertexStreamInfo; 16],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: GpuBufferUpdate,
        indices: NcCopyFromBufferOffset<'_, u16>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [
            slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7, slot8, slot9, slot10, slot11, slot12, slot13, slot14, slot15,
        ]
        .map(Option::from);
        let data = IndexData::U16(indices.as_slice());
        self.make_geometry(resources, primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn create_indexed_geometry_u32(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        primitive: GpuPrimitiveState,
        slot0: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot1: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot2: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot3: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot4: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot5: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot6: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot7: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot8: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot9: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot10: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot11: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot12: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot13: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot14: ComOption<ComRef<'_, IGpuBufferAbi>>,
        slot15: ComOption<ComRef<'_, IGpuBufferAbi>>,
        streams: [GpuVertexStreamInfo; 16],
        ranges: NcCopyFromBufferOffset<'_, GpuDrawRange>,
        update: GpuBufferUpdate,
        indices: NcCopyFromBufferOffset<'_, u32>,
    ) -> ComResult<ComBox<IGpuGeometryAbi>, NcStatus> {
        let inputs = [
            slot0, slot1, slot2, slot3, slot4, slot5, slot6, slot7, slot8, slot9, slot10, slot11, slot12, slot13, slot14, slot15,
        ]
        .map(Option::from);
        let data = IndexData::U32(indices.as_slice());
        self.make_geometry(resources, primitive, inputs, streams, ranges, Some((update, indices.offset(), data)))
            .into()
    }
    fn geometry_info(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>) -> ComResult<GpuGeometryInfo, NcStatus> {
        self.geometry(geometry).map(Geometry::info).into()
    }
    fn geometry_stream(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, slot: u32) -> ComResult<GpuVertexStreamInfo, NcStatus> {
        self.geometry(geometry).and_then(|mesh| mesh.stream(slot)).into()
    }
    fn geometry_range(&mut self, geometry: ComRef<'_, IGpuGeometryAbi>, ordinal: u32) -> ComResult<GpuDrawRange, NcStatus> {
        self.geometry(geometry).and_then(|mesh| mesh.range(ordinal)).into()
    }
    fn update_indices_u8(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U8(indices.as_slice()))
            .into()
    }
    fn update_indices_u16(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u16>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U16(indices.as_slice()))
            .into()
    }
    fn update_indices_u32(&mut self, geometry: ComMut<'_, IGpuGeometryAbi>, indices: NcCopyFromBufferOffset<'_, u32>) -> ComResult<(), NcStatus> {
        self.update_indices(geometry.as_com_ref(), indices.offset(), IndexData::U32(indices.as_slice()))
            .into()
    }
    fn begin_view(
        &mut self,
        frame: ComMut<'_, IRenderRecordingFrameAbi>,
        root: RenderViewRoot,
        resources: ComRef<'_, IRenderResourcesAbi>,
    ) -> ComResult<ComBox<IRenderViewAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let frame = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.can_begin_view(&frame)?;
            let group = self.resources.resource_group(resources)?;
            let (handle, key) = self.resources.create_view_handle(&group)?;
            self.render.begin_view(&frame, key, root, group)?;
            Ok(handle)
        })
    }
    fn view_state(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<RenderViewState, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.view_state(&key)
        })
    }
    fn take_block(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<ComBox<IRenderViewBlockAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.take_block(&key, &mut self.resources)
        })
    }
    fn expire_view(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.expire_view(&key)
        })
    }
    fn end_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.end_frame(&key)
        })
    }
    fn abort_frame(&mut self, frame: ComMut<'_, IRenderRecordingFrameAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.frames.binding(frame.as_com_ref())?;
            self.render.abort_frame(&key)
        })
    }
    fn view_info(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<RenderViewInfo, NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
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
        buffer: ComRef<'_, IGpuBufferAbi>,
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
        buffer: ComRef<'_, IGpuBufferAbi>,
        offset: u64,
        byte_len: u64,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_uniform_buffer(resources, stage, slot, buffer, offset, byte_len))
    }
    fn draw(&mut self, view: ComMut<'_, IRenderViewAbi>, vertices: u32, instances: u32, first_vertex: u32) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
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
            let key = self.resources.views.binding(view.as_com_ref())?;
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
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, work, r| r.clear_stencil(work, value, mask));
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (value, mask);
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn begin_query(&mut self, view: ComMut<'_, IRenderViewAbi>, kind: GpuQuery) -> ComResult<u32, NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, _, r| r.begin_query(kind));
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = kind;
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn end_query(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, _, r| r.end_query(operation));
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = operation;
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn begin_transform_feedback(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        primitive: GpuFeedbackPrimitive,
        capacities: NcCopyFromBufferOffset<'_, u64>,
    ) -> ComResult<u32, NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |resources, _, r| {
            if capacities.offset() != 0 {
                return Err(NC_E_INVALID_ARG);
            }
            r.begin_capture(resources, primitive, capacities.as_slice())
        });
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (primitive, capacities);
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn pause_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, _, r| r.pause_capture());
        #[cfg(not(feature = "extended-rendering"))]
        {
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn resume_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, _, r| r.resume_capture());
        #[cfg(not(feature = "extended-rendering"))]
        {
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn end_transform_feedback(&mut self, view: ComMut<'_, IRenderViewAbi>, operation: u32) -> ComResult<(), NcStatus> {
        #[cfg(feature = "extended-rendering")]
        return self.command(view, |_, _, r| r.end_capture(operation));
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = operation;
            self.command(view, |_, _, _| Err(RENDER_E_UNSUPPORTED))
        }
    }
    fn end_view(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
            self.render.end_view(&key)
        })
    }
    fn cancel_view(&mut self, view: ComMut<'_, IRenderViewAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
            self.render.cancel_view(&key)
        })
    }
    fn begin_map(&mut self, buffer: ComMut<'_, IGpuBufferAbi>, info: GpuMapInfo) -> ComResult<ComBox<IGpuMappingAbi>, NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (buffer, info);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| {
            let source = buffer.as_com_ref();
            self.check_buffer(source)?;
            self.collect_storage()?;
            self.resources.begin_map(self.identity.clone(), source, info)
        })
    }
    fn read_map(&mut self, map: ComRef<'_, IGpuMappingAbi>, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (map, output);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| self.resources.mapping(map)?.read(output))
    }
    fn write_map(&mut self, map: ComMut<'_, IGpuMappingAbi>, input: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (map, input);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| self.resources.mapping(map.as_com_ref())?.write(input))
    }
    fn flush_map(&mut self, map: ComMut<'_, IGpuMappingAbi>, offset: u64, byte_len: u64) -> ComResult<(), NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (map, offset, byte_len);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| self.resources.mapping(map.as_com_ref())?.flush(offset, byte_len))
    }
    fn end_map(&mut self, map: ComMut<'_, IGpuMappingAbi>) -> ComResult<(), NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (map,);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| {
            // Expire the token before any fallible selection or version admission.
            let mapping = self.resources.take_mapping(map.as_com_ref())?;
            self.select_storage(mapping.group())?;
            self.resources.commit_mapping(mapping)
        })
    }
    fn cancel_map(&mut self, map: ComMut<'_, IGpuMappingAbi>) -> ComResult<(), NcStatus> {
        #[cfg(not(feature = "extended-rendering"))]
        {
            let _ = (map,);
            ComResult::Err(RENDER_E_UNSUPPORTED)
        }
        #[cfg(feature = "extended-rendering")]
        ComResult::from_fn(|| self.resources.take_mapping(map.as_com_ref()).map(drop))
    }
}
