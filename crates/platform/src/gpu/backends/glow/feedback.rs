//! Canonical transform feedback for GLES 3 and WebGL 2. Every capture
//! segment is a complete native scope. A paused logical scope therefore
//! leaves no program, query or destination bound across unrelated commands.
use super::{
    Core,
    bindings::{TransferBuffer, save_feedback},
};
use crate::gpu::{
    abi::*,
    feedback::{Batch, Layout, Output},
};
use glow::HasContext;
use std::{io, rc::Rc};

/// A pre-link declaration and the exact types expected after linking.
pub(super) struct Varyings {
    /// GLSL identifiers and expected scalar/vector GL enums in capture order.
    fields: Vec<(String, u32)>,
    /// Same order for separate and interleaved layouts.
    mode: u32,
}
impl Varyings {
    /// Logical location names are stable across stage-local packing choices.
    pub(super) fn new(layout: &Layout, shader: &crate::render::shader::Shader) -> Result<Self, String> {
        let mut fields = Vec::new();
        for selector in &layout.selectors {
            fields.push(match selector {
                GpuFeedbackVarying::Position => ("gl_Position".into(), glow::FLOAT_VEC4),
                GpuFeedbackVarying::PointSize => ("gl_PointSize".into(), glow::FLOAT),
                GpuFeedbackVarying::Location(id) => {
                    let shape = shader.outputs.iter().find(|l| l.location == *id).ok_or("missing feedback output")?.shape;
                    let types = match shape.kind {
                        ShaderScalar::Float32 => [glow::FLOAT, glow::FLOAT_VEC2, glow::FLOAT_VEC3, glow::FLOAT_VEC4],
                        ShaderScalar::Sint32 => [glow::INT, glow::INT_VEC2, glow::INT_VEC3, glow::INT_VEC4],
                        ShaderScalar::Uint32 => [glow::UNSIGNED_INT, glow::UNSIGNED_INT_VEC2, glow::UNSIGNED_INT_VEC3, glow::UNSIGNED_INT_VEC4],
                        _ => return Err("invalid feedback scalar".into()),
                    };
                    (format!("nc_varying_{id}"), types[shape.components as usize - 1])
                }
            });
        }
        Ok(Self {
            fields,
            mode: if layout.mode == GpuFeedbackMode::Separate {
                glow::SEPARATE_ATTRIBS
            } else {
                glow::INTERLEAVED_ATTRIBS
            },
        })
    }
    /// Select outputs before the single link of this new program.
    pub(super) fn bind(&self, gl: &glow::Context, program: glow::Program) {
        let names: Vec<_> = self.fields.iter().map(|(name, _)| name.as_str()).collect();
        // SAFETY: the context owns this unlinked program. All names are generated ASCII.
        unsafe {
            gl.transform_feedback_varyings(program, &names, self.mode);
        }
    }
    /// Exact order, shape and scalar width imply the validated byte strides.
    pub(super) fn verify(&self, gl: &glow::Context, program: glow::Program) -> io::Result<()> {
        // SAFETY: link succeeded and the driver owns this program until verification completes.
        unsafe {
            if gl.get_program_parameter_i32(program, glow::TRANSFORM_FEEDBACK_VARYINGS) != self.fields.len() as i32
                || gl.get_program_parameter_i32(program, glow::TRANSFORM_FEEDBACK_BUFFER_MODE) != self.mode as i32
            {
                return Err(io::Error::other("incorrect linked feedback layout"));
            }
            for (i, (name, ty)) in self.fields.iter().enumerate() {
                let field = gl
                    .get_transform_feedback_varying(program, i as u32)
                    .ok_or_else(|| io::Error::other("missing linked feedback varying"))?;
                if field.name != *name || field.size != 1 || field.tftype != *ty {
                    return Err(io::Error::other(format!("incorrect linked feedback varying {name}")));
                }
            }
        }
        Ok(())
    }
}

/// One private feedback object per issued pass, one independent buffer
/// per output slot, and one primitive counter per actual capture draw.
pub(super) struct Buffers {
    /// Original context including the mapping dispatch.
    core: Rc<Core>,
    /// Never created for ordinary visibility queries.
    object: Option<glow::TransformFeedback>,
    /// Buffers in the same order as the submission result table.
    buffers: Vec<glow::Buffer>,
    /// Segment counters in command order.
    counters: Vec<glow::Query>,
    /// Fixed ranges and native storage charges.
    batch: Batch,
}
impl Buffers {
    /// A partially allocated pass is fully released on error.
    pub(super) fn new(core: Rc<Core>, batch: Batch) -> Result<Self, String> {
        let mut result = Self {
            core,
            object: None,
            buffers: Vec::new(),
            counters: Vec::new(),
            batch,
        };
        if result.batch.writes.is_empty() {
            return Ok(result);
        }
        result.buffers.try_reserve_exact(result.batch.slots.len()).map_err(|e| e.to_string())?;
        result.counters.try_reserve_exact(result.batch.writes.len()).map_err(|e| e.to_string())?;
        let gl = result.core.dispatch();
        // SAFETY: current generation. All capacities are bounded positive
        // GLsizei values. COPY_WRITE_BUFFER avoids browser index typing.
        unsafe {
            result.object = Some(gl.create_transform_feedback()?);
            for slot in &result.batch.slots {
                let buffer = gl.create_buffer()?;
                result.buffers.push(buffer);
                let restore = TransferBuffer::CopyWrite.save(&result.core)?;
                gl.bind_buffer(glow::COPY_WRITE_BUFFER, Some(buffer));
                gl.buffer_data_size(glow::COPY_WRITE_BUFFER, slot.capacity as i32, glow::STREAM_READ);
                restore();
                result.core.check_error("allocate transform feedback buffer")?;
            }
            for _ in &result.batch.writes {
                result.counters.push(gl.create_query()?);
            }
        }
        result.core.check_error("allocate transform feedback objects")?;
        Ok(result)
    }
    /// The capture program and immutable inputs are already installed.
    /// Unwind every successfully begun native scope in reverse order.
    pub(super) fn draw(&self, index: usize, mode: u32, issue: impl FnOnce()) -> Result<(), String> {
        let gl = self.core.dispatch();
        let write = &self.batch.writes[index];
        let target = glow::TRANSFORM_FEEDBACK_BUFFER;
        self.core.check_error("prepare transform feedback draw")?;
        let restore = save_feedback(&self.core)?;
        // SAFETY: a private object with disjoint, validated, four-byte
        // aligned intervals. The only enclosed draw uses DrawArraysInstanced.
        unsafe {
            gl.bind_transform_feedback(glow::TRANSFORM_FEEDBACK, self.object);
            self.core.check_error("bind transform feedback")?;
            let result = (|| {
                for (i, n) in write.slots.clone().enumerate() {
                    let stride = self.batch.slots[n].stride;
                    gl.bind_buffer_range(
                        target,
                        i as u32,
                        Some(self.buffers[n]),
                        (write.segment.first * stride) as i32,
                        (write.segment.records * stride) as i32,
                    );
                }
                self.core.check_error("bind transform feedback ranges")?;
                gl.begin_query(glow::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, self.counters[index]);
                self.core.check_error("begin primitive query")?;
                gl.begin_transform_feedback(mode);
                let begun = self.core.check_error("begin transform feedback");
                if begun.is_ok() {
                    issue();
                    self.core.ensure_live()?;
                    gl.end_transform_feedback();
                }
                let cleanup = self.core.ensure_live().and_then(|()| {
                    gl.end_query(glow::TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN);
                    self.core.check_error("capture vertices")
                });
                begun.and(cleanup)
            })();
            let cleanup = self.core.ensure_live().and_then(|()| {
                for i in 0..write.slots.len() {
                    gl.bind_buffer_base(target, i as u32, None);
                }
                restore();
                self.core.check_error("detach transform feedback buffers")
            });
            result.and(cleanup)
        }
    }
    /// WebGL may expose the counters later than the fence. No partial
    /// output is visible until all counters and all copies have succeeded.
    pub(super) fn read(&self, outputs: &mut [Output]) -> Result<bool, String> {
        if self.batch.writes.is_empty() {
            return Ok(true);
        }
        // Results can be observed on a later poll after another context
        // has run. No preceding fence selection is guaranteed here.
        self.core.current()?;
        let gl = self.core.dispatch();
        for (&query, write) in self.counters.iter().zip(&self.batch.writes) {
            // SAFETY: all draws and queries are covered by the signalled fence.
            unsafe {
                if gl.get_query_parameter_u32(query, glow::QUERY_RESULT_AVAILABLE) == 0 {
                    self.core.check_error("poll transform feedback counter")?;
                    return Ok(false);
                }
                if gl.get_query_parameter_u32(query, glow::QUERY_RESULT) != write.segment.primitives {
                    return Err("unexpected transform feedback primitive count".into());
                }
            }
        }
        self.core.check_error("check transform feedback counts")?;
        for (output, &buffer) in outputs.iter_mut().zip(&self.buffers) {
            let bytes = &mut Rc::get_mut(&mut output.data).ok_or("feedback output already shared")?.bytes;
            if bytes.is_empty() {
                continue;
            }
            // SAFETY: this completed buffer is detached from every active
            // feedback binding. Copy only the validated written prefix.
            unsafe {
                let restore = TransferBuffer::CopyRead.save(&self.core)?;
                gl.bind_buffer(glow::COPY_READ_BUFFER, Some(buffer));
                let result = self.copy(bytes);
                let cleanup = self.core.ensure_live().and_then(|()| {
                    restore();
                    self.core.check_error("read transform feedback")
                });
                result.and(cleanup)?;
            }
        }
        Ok(true)
    }
    /// Native mappings expose validity on unmap.
    #[cfg(not(target_arch = "wasm32"))]
    fn copy(&self, bytes: &mut [u8]) -> Result<(), String> {
        // SAFETY: the signalled buffer contains at least bytes.len() bytes.
        unsafe {
            let ptr = self
                .core
                .dispatch()
                .map_buffer_range(glow::COPY_READ_BUFFER, 0, bytes.len() as i32, glow::MAP_READ_BIT);
            if ptr.is_null() {
                return Err("could not map transform feedback".into());
            }
            bytes.copy_from_slice(std::slice::from_raw_parts(ptr, bytes.len()));
            if (self.core.unmap_buffer)(glow::COPY_READ_BUFFER) == 0 {
                return Err("invalidated transform feedback".into());
            }
        }
        Ok(())
    }
    /// Browser contexts copy the completed range through WebGL 2.
    #[cfg(target_arch = "wasm32")]
    fn copy(&self, bytes: &mut [u8]) -> Result<(), String> {
        // SAFETY: this range is entirely within the currently bound buffer.
        unsafe {
            self.core.dispatch().get_buffer_sub_data(glow::COPY_READ_BUFFER, 0, bytes);
        }
        Ok(())
    }
}
impl Drop for Buffers {
    fn drop(&mut self) {
        if self.object.is_some() && self.core.for_drop() {
            let gl = self.core.dispatch();
            // SAFETY: each name has one owner on this live generation.
            unsafe {
                if let Some(object) = self.object.take() {
                    gl.delete_transform_feedback(object);
                }
                for query in self.counters.drain(..) {
                    if self.core.ensure_live().is_err() {
                        return;
                    }
                    gl.delete_query(query);
                }
                for buffer in self.buffers.drain(..) {
                    if self.core.ensure_live().is_err() {
                        return;
                    }
                    gl.delete_buffer(buffer);
                }
            }
        }
    }
}
