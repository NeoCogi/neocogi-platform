//! Encoder methods keep all device access inside one exclusive call.
//! No table borrow or strong handle marker crosses an application callback.
use super::*;
use crate::gpu::{
    command::DrawRange,
    record::{ViewKey, Recorder, FrameCounters},
    resource::*,
};
use crate::gpu::native::NativeSlot;
use crate::render::shader;
use neocogi_com_sdk::{ComMut, NcCopyFromBufferOffset, NcOutputWriter, NC_E_OUT_OF_RANGE};

impl<B: NativeResources, D: Driver<B>> Device<B, D> {
    /// Authorize storage before allocating or reading data. The final check
    /// follows the last source callback and precedes registration of any bytes.
    fn create_buffer(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: GpuBufferDesc,
        usage: GpuBufferUsage,
        source: Option<ComRef<'_, IGpuDataSourceAbi>>,
    ) -> Result<ComBox<IGpuBufferAbi>, NcStatus> {
        self.render.discard_dropped_frame();
        let group = self.resources.resource_group(resources)?;
        desc.byte_len()?;
        self.check_group_and_storage(&group).map_err(|e| e.status)?;
        self.collect();
        group.ensure_open()?;
        let buffer = BufferObject::create(&group, desc, usage, source)?;
        if source.is_some() {
            self.check_group_and_storage(&group).map_err(|e| e.status)?;
            self.render.discard_dropped_frame();
        }
        group.ensure_open()?;
        self.resources.register_buffer(self.identity.clone(), buffer)
    }

    /// The first lookup retains only group settings. A provider can drop
    /// the frame holding the last busy slot, or close the group itself.
    fn check_buffer(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> Result<(), NcStatus> {
        self.render.discard_dropped_frame();
        let group = self.resources.buffers.get(buffer)?.domain.clone();
        self.check_group_and_storage(&group).map_err(|e| e.status)?;
        self.render.discard_dropped_frame();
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

    /// Count the attempt exactly once, select storage, then revalidate
    /// the frame and resolve all weak bindings before appending a command.
    fn record_draw(&mut self, view: &ViewKey, range: DrawRange) -> Result<(), NcStatus> {
        let group = self.render.command(view, |work, r| {
            let (count, instances) = match range {
                DrawRange::Vertices { count, instances, .. } | DrawRange::Indices { count, instances, .. } => (count, instances),
            };
            work.charge(&r.domain.account, u64::from(count) * u64::from(instances.max(1)))?;
            Ok(r.domain.clone())
        })?;
        let result = self.check_group_and_storage(&group);
        if let Err(error) = result {
            self.render.reject_draw(view, error.status);
            return Err(error.status);
        }
        self.render.command(view, |_, r| r.draw(&self.resources, range))
    }
}

impl<B: NativeResources, D: Driver<B>> IRenderEncoder for Device<B, D> {
    fn create_static_buffer(
        &mut self,
        resources: ComRef<'_, IRenderResourcesAbi>,
        desc: GpuBufferDesc,
        data: ComRef<'_, IGpuDataSourceAbi>,
    ) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        self.create_buffer(resources, desc, GpuBufferUsage::Static, Some(data)).into()
    }
    fn create_dynamic_buffer(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, desc: GpuBufferDesc) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        self.create_buffer(resources, desc, GpuBufferUsage::Dynamic, None).into()
    }
    fn create_streamed_buffer(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, desc: GpuBufferDesc) -> ComResult<ComBox<IGpuBufferAbi>, NcStatus> {
        self.create_buffer(resources, desc, GpuBufferUsage::Streamed, None).into()
    }
    fn create_sampler(&mut self, resources: ComRef<'_, IRenderResourcesAbi>, desc: GpuSamplerDesc) -> ComResult<ComBox<IGpuSamplerAbi>, NcStatus> {
        ComResult::from_fn(|| {
            self.collect();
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
            self.collect();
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
                self.collect();
                domain.ensure_open()?;
                if len == 0 || len > shader::MAX_SHADER_SOURCE_BYTES {
                    return Err(NC_E_OUT_OF_RANGE.into());
                }
                let owner = domain.account.resource()?;
                let input_charge = domain.account.bytes(len)?;
                let mut bytes = zeroed(len)?;
                read_bytes(&domain, source, len, |offset, chunk| bytes[offset..offset + chunk.len()].copy_from_slice(chunk))?;
                self.collect();
                domain.ensure_open()?;
                let cap = (domain.account.remaining_bytes().min(shader::MAX_SHADER_ARTIFACT_BYTES as u64)) as usize;
                let mut provider_charge = domain.account.bytes(cap)?;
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
                let prepared = shader::PreparedShader::new(report, stage, target, &expected[..entry.len()], cap)?;
                self.collect();
                domain.ensure_open()?;
                provider_charge.shrink(prepared.byte_len())?;
                let charge = domain.account.bytes(prepared.byte_len())?;
                let artifact = prepared.copy()?;
                drop(prepared);
                drop(provider_charge);
                domain.ensure_open()?;
                Ok((owner, charge, artifact))
            })();
            let (owner, charge, artifact) = imported?;
            let current = Rc::new(ShaderVersion {
                core: domain.target.core.clone(),
                artifact,
                _charge: Rc::new(charge),
            });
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
            self.collect();
            let group = self.resources.resource_group(resources)?;
            let info = desc.info().into_result()?;
            self.collect();
            let pipeline = crate::gpu::pipeline::create(&self.resources, &group, info, desc, vertex, fragment)?;
            self.render.discard_dropped_frame();
            group.ensure_open()?;
            self.resources.register_pipeline(self.identity.clone(), pipeline)
        })
    }
    fn buffer_info(&mut self, buffer: ComRef<'_, IGpuBufferAbi>) -> ComResult<GpuBufferInfo, NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            Ok(self.resources.buffers.get(buffer)?.info())
        })
    }
    fn read(&mut self, buffer: ComRef<'_, IGpuBufferAbi>, output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer)?;
            self.resources.buffers.get(buffer)?.read_bytes(output)
        })
    }
    fn upload(&mut self, buffer: ComMut<'_, IGpuBufferAbi>, data: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.check_buffer(buffer.as_com_ref())?;
            self.resources.buffers.get_mut(buffer.as_com_ref())?.write_bytes(data.offset(), data.as_slice())
        })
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
    fn bind_vertex_buffer(&mut self, view: ComMut<'_, IRenderViewAbi>, slot: u32, buffer: ComRef<'_, IGpuBufferAbi>, offset: u64) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_vertex_buffer(resources, slot, buffer, offset))
    }
    fn bind_index_buffer(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        buffer: ComRef<'_, IGpuBufferAbi>,
        format: GpuIndexFormat,
        offset: u64,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_index_buffer(resources, buffer, format, offset))
    }
    fn bind_texture(
        &mut self,
        view: ComMut<'_, IRenderViewAbi>,
        stage: GpuShaderStage,
        slot: u32,
        texture: ComRef<'_, IGpuBufferAbi>,
        sampler: ComRef<'_, IGpuSamplerAbi>,
    ) -> ComResult<(), NcStatus> {
        self.command(view, |resources, _, r| r.bind_texture(resources, stage, slot, texture, sampler))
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
                DrawRange::Vertices {
                    count: vertices,
                    instances,
                    first: first_vertex,
                },
            )
        })
    }
    fn draw_indexed(&mut self, view: ComMut<'_, IRenderViewAbi>, indices: u32, instances: u32, first_index: u32) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            self.render.discard_dropped_frame();
            let key = self.resources.views.binding(view.as_com_ref())?;
            self.record_draw(
                &key,
                DrawRange::Indices {
                    count: indices,
                    instances,
                    first: first_index,
                },
            )
        })
    }
    fn clear_color(&mut self, view: ComMut<'_, IRenderViewAbi>, rgba: u32) -> ComResult<(), NcStatus> {
        self.command(view, |_, work, r| r.clear_color(work, rgba))
    }
    fn clear_depth(&mut self, view: ComMut<'_, IRenderViewAbi>, depth: f32) -> ComResult<(), NcStatus> {
        self.command(view, |_, work, r| r.clear_depth(work, depth))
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
}
