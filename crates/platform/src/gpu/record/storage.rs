//! A recording is the sole writer of four typed arrays. Growth is geometric while
//! both replacement and compaction fit. Only the sealed block can lend their slices.
use super::*;

/// Bindings in recorded command order. Each version is owned once per captured use.
pub(super) struct Bindings<B: NativeResources> {
    /// Direct vertex and instance streams captured in pipeline declaration order.
    pub(super) vertices: Vec<VertexBinding<B>>,
    /// Exact source and sampler, in shader binding order.
    pub(super) textures: Vec<SampledBinding<B>>,
    /// Includes backend metadata after the public ranges.
    pub(super) uniforms: Vec<UniformBinding<B>>,
}

impl<B: NativeResources> Bindings<B> {
    /// Independent recordings allocate only the binding kinds they actually use.
    pub(super) fn new() -> Self {
        Self {
            vertices: Vec::new(),
            textures: Vec::new(),
            uniforms: Vec::new(),
        }
    }

    /// Elements consumed so far, in the same order as the range header.
    pub(super) fn lengths(&self) -> [usize; 3] {
        [self.vertices.len(), self.textures.len(), self.uniforms.len()]
    }
}

impl<B: NativeResources> ViewData<B> {
    /// Grow each column before appending a command. A failed reservation leaves
    /// all initialized lengths unchanged. A clipped draw stores no bindings.
    pub(super) fn reserve_command(&mut self, [vertices, textures, uniforms]: [usize; 3], empty: bool) -> Result<(), NcStatus> {
        if empty {
            return Ok(());
        }
        #[cfg(test)]
        if self.commands.len() == self.commands.capacity() {
            crate::gpu::testing::reservation()?;
        }
        self.commands.try_reserve(1).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.vertices.try_reserve(vertices).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.textures.try_reserve(textures).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        self.bindings.uniforms.try_reserve(uniforms).map_err(|_| NC_E_OUT_OF_MEMORY)?;
        Ok(())
    }
}
