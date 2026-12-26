//! Specialization is a new writer invocation against the original immutable
//! program. No compiler session, application source or device is retained.
use super::*;

/// Inputs for checking a later emission without consulting public exports.
pub(super) struct Retained {
    /// Exact program and limit passed to the first emission.
    selected: Selected,
    /// The original CPU writer may belong to a separately supplied backend.
    writer: ComArc<IShaderWriterV2Abi>,
    /// Source entry retained alongside the program for artifact agreement.
    entry: String,
    /// Original linkage including previously accepted native binding names.
    reflection: Reflection,
}
impl Retained {
    /// Capture metadata only after validating the complete standalone output.
    pub(super) fn new(selected: Selected, writer: ComArc<IShaderWriterV2Abi>, shader: &Shader) -> Box<Self> {
        Box::new(Self {
            selected,
            writer,
            entry: shader.entry.clone(),
            reflection: Reflection {
                inputs: shader.inputs.clone(),
                outputs: shader.outputs.clone(),
                uniforms: shader.uniforms.clone(),
                textures: shader.textures.clone(),
                // Pruning affects emission only. Every writer recomputes it from the program.
                wrapper: false,
                fragment_position: shader.fragment_position,
                front_facing: shader.front_facing,
                uses_discard: shader.uses_discard,
                writes_depth: shader.writes_depth,
                writes_point_size: shader.writes_point_size,
                reads_point_coord: shader.reads_point_coord,
                reads_depth_range: shader.reads_depth_range,
            },
        })
    }

    /// Charge the logical decoded rows of this one immutable program.
    pub(super) fn program_bytes(&self) -> u32 {
        self.selected.program_bytes
    }

    /// Validate before any further calls into a potentially foreign provider.
    /// Emitted bindings retain the exact names already exposed to the caller.
    pub(super) fn specialize(&self, target: ShaderTarget, request: Request<'_>, limit: usize) -> Result<ComArc<IShaderVariantAbi>, NcStatus> {
        request.validate_link(target, self.selected.stage, &self.reflection)?;
        // Reuse the original binding. emit checks its profile again before
        // sharing the frozen program with the writer.
        let compiler = CompilerObject {
            #[cfg(any(test, feature = "test-support"))]
            target,
            writer: self.writer.clone(),
        };
        let mut reflection = self.reflection.clone();
        for u in &mut reflection.uniforms {
            u.gl_block = None;
        }
        for t in &mut reflection.textures {
            t.gl_name = None;
        }
        let result = match compiler.emit(&self.selected, reflection, &self.entry, request, limit) {
            Ok(shader) => {
                if shader.uniforms != self.reflection.uniforms || shader.textures != self.reflection.textures {
                    return Err(NC_E_INVALID_ARG);
                }
                Ok(export_code(shader.code)?)
            }
            Err(Failure::Transport(status)) => return Err(status),
            Err(Failure::Rejected(error)) => Err(error),
        };
        ComArc::try_new(Variant { result })
    }
}

/// Independent owned output. A rejected operation exposes no code.
#[com_object(persist = false, interfaces(IShaderVariant))]
struct Variant {
    /// Immutable encoded bytes or the writer's bounded diagnostic.
    result: Result<ComArc<INcBytesAbi>, RenderError>,
}
impl IRenderOutcome for Variant {
    fn status(&self) -> ComResult<i32, NcStatus> {
        ComResult::Ok(self.result.as_ref().map_or_else(|e| e.status, |_| NC_OK).code())
    }
    fn message(&self) -> ComResult<ComArc<INcStringAbi>, NcStatus> {
        ComResult::Ok(NcString::from_utf8_str(self.result.as_ref().err().map_or("", |e| e.message.as_str())))
    }
}
impl IShaderVariant for Variant {
    fn code(&self) -> ComResult<ComArc<INcBytesAbi>, NcStatus> {
        match &self.result {
            Ok(code) => ComResult::Ok(code.clone()),
            Err(error) => ComResult::Err(error.status),
        }
    }
}
