//! Lists retain only fixed draw selections. Dynamic data enters ordinary
//! pass storage at execution, so no backend has to replay a second format.
use super::*;
use std::cell::RefCell;

/// One validated draw. A shared geometry can be edited through its original
/// handle between executions. No borrow spans a call to a provider.
pub(crate) struct ListDraw<B: NativeResources> {
    /// Linked state, independent of the lifetime of the public pipeline.
    pub(crate) pipeline: Rc<PipelineVersion<B>>,
    /// Logical ordinal, or a fixed range of procedural vertex IDs.
    pub(crate) request: DrawRequest<Rc<RefCell<Geometry<B>>>>,
}

impl<B: NativeResources> ListDraw<B> {
    /// Borrow the current mesh only for validation or capture.
    fn with_request(&self, apply: impl FnOnce(DrawRequest<&Geometry<B>>) -> Result<(), NcStatus>) -> Result<(), NcStatus> {
        match &self.request {
            DrawRequest::Procedural { first, count, instances } => apply(DrawRequest::Procedural {
                first: *first,
                count: *count,
                instances: *instances,
            }),
            DrawRequest::Geometry { geometry, range_index, instances } => {
                let mesh = geometry.try_borrow().map_err(|_| RENDER_E_BUSY)?;
                apply(DrawRequest::Geometry {
                    geometry: &mesh,
                    range_index: *range_index,
                    instances: *instances,
                })
            }
        }
    }

    /// A failed add leaves every previously accepted entry available.
    pub(crate) fn append(self, draws: &mut Vec<Self>) -> Result<(), NcStatus> {
        if draws.first().is_some_and(|first| first.pipeline.target_layout != self.pipeline.target_layout) {
            return Err(NC_E_INVALID_ARG);
        }
        self.with_request(|request| request.validate(&self.pipeline))?;
        if let DrawRequest::Procedural { first, count, instances } = self.request
            && count > 0
            && instances > 0
            && self.pipeline.procedural_indices
        {
            Ramp::<B>::validate(&self.pipeline.core, self.pipeline.info().primitive.topology, GpuDrawRange { first, count })?;
        }
        #[cfg(test)]
        crate::gpu::testing::reservation()?;
        draws.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        draws.push(self);
        Ok(())
    }
}

/// Only a nonempty sequence with one layout and satisfiable bindings can
/// escape the builder. The first pipeline identifies the device and layout.
pub(crate) struct CommandList<B: NativeResources>(Vec<ListDraw<B>>);

impl<B: NativeResources> CommandList<B> {
    /// All draws see the same bindings. Compare requirements once per
    /// logical slot, separating uniform and texture namespaces at each stage.
    pub(crate) fn finish(draws: Vec<ListDraw<B>>) -> Result<Self, NcStatus> {
        if draws.is_empty() {
            return Err(NC_E_INVALID_ARG);
        }
        let mut bindings = Vec::<GpuShaderBinding>::new();
        let mut strides = [0; MAX_VERTEX_STREAMS];
        for draw in &draws {
            for binding in &draw.pipeline.bindings {
                if let Some(prev) = bindings
                    .iter()
                    .find(|b| b.stage == binding.stage && b.slot == binding.slot && std::mem::discriminant(&b.kind) == std::mem::discriminant(&binding.kind))
                {
                    if prev.kind != binding.kind {
                        return Err(NC_E_INVALID_ARG);
                    }
                } else {
                    #[cfg(test)]
                    crate::gpu::testing::reservation()?;
                    bindings.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
                    bindings.push(*binding);
                }
            }
            for stream in draw.pipeline.vertex_buffers().iter().filter(|s| s.step == GpuStepMode::Instance) {
                let stride = &mut strides[stream.slot as usize];
                if *stride != 0 && *stride != stream.stride {
                    return Err(NC_E_INVALID_ARG);
                }
                *stride = stream.stride;
            }
        }
        Ok(Self(draws))
    }

    /// Authentication uses the first retained pipeline, even after its public handle drops.
    pub(crate) fn pipeline(&self) -> &PipelineVersion<B> {
        &self.0[0].pipeline
    }
}

impl<B: NativeResources> Recorder<'_, B> {
    /// Emit the same commands as direct draws without touching pass bindings.
    /// Any failure rejects the pass through the ordinary command boundary.
    pub(crate) fn execute_list(&mut self, resources: &mut ResourceManager<B>, list: &CommandList<B>) -> Result<(), NcStatus> {
        if list.pipeline().target_layout != self.data.layout {
            return Err(NC_E_INVALID_ARG);
        }
        self.data.scopes.check_binding(None)?;
        for draw in &list.0 {
            draw.with_request(|request| self.emit_draw(resources, &draw.pipeline, request, None))?;
        }
        Ok(())
    }
}
