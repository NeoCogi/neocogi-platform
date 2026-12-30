//! Per-stage state shared by all selected shaders. Private blocks are
//! independent of the caller's binding order and never enter reflection.

use super::*;
use crate::gpu::command::{SampledBinding, UniformBinding, UniformData};
use crate::render::shader::ShaderTarget;

/// Reserved in groups one and three, outside the public range 0..12.
pub(crate) const SLOT: u32 = 12;
/// Nine 16-byte vectors. Each private buffer starts at aligned offset zero.
pub(crate) const BYTES: usize = 144;

/// Pack the four source selectors in RGBA output order, low lane first.
pub(crate) fn pack(lanes: [GpuSwizzle; 4]) -> u32 {
    lanes.into_iter().rev().fold(0, |bits, lane| (bits << 3) | u32::from(lane.0))
}

/// Identical vector numbering for GLSL uniforms, WGSL and SPIR-V blocks.
/// Slots occupy successive lanes of the first and second four vectors.
#[repr(C, align(16))]
#[derive(Default)]
pub(crate) struct StageMetadata {
    /// Number of levels legal for an integer query or fetch.
    pub(crate) levels: [u32; 16],
    /// Component selection, including constants zero and one.
    pub(crate) swizzle: [u32; 16],
    /// Viewport near, far, difference and zero padding.
    pub(crate) depth_range: [f32; 4],
}
const _: () = {
    assert!(size_of::<StageMetadata>() == BYTES);
    assert!(std::mem::offset_of!(StageMetadata, swizzle) == 64);
    assert!(std::mem::offset_of!(StageMetadata, depth_range) == 128);
};

impl<B: NativeResources> PipelineVersion<B> {
    /// GL exposes gl_DepthRange directly. Vulkan image views carry the
    /// sampling state. Only WGSL needs both tables in a private block.
    pub(crate) fn metadata_stages(&self) -> impl Iterator<Item = GpuShaderStage> {
        let target = B::shader_target(&self.core);
        [&self.vertex, &self.fragment]
            .into_iter()
            .filter(move |s| {
                (target != ShaderTarget::SpirV && !s.artifact.textures.is_empty()) || (target != ShaderTarget::GlslEs300 && s.artifact.reads_depth_range)
            })
            .map(|s| s.artifact.stage)
    }

    /// GL uses ordinary uniforms, leaving all public blocks available.
    pub(crate) fn metadata_bindings(&self) -> impl Iterator<Item = GpuShaderBinding> {
        let block = B::shader_target(&self.core) != ShaderTarget::GlslEs300;
        self.metadata_stages().filter(move |_| block).map(|stage| GpuShaderBinding {
            stage,
            slot: SLOT,
            kind: GpuBindingKind::Uniform(BYTES as u32),
        })
    }
}

impl StageMetadata {
    /// Resolve only captured pairs. The hardware view is already based at
    /// relative level zero. Filtering LOD limits do not restrict raw reads.
    pub(crate) fn capture<B: NativeResources>(stage: GpuShaderStage, pairs: &[SampledBinding<B>], pipeline: &PipelineVersion<B>) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        crate::gpu::testing::derived::record(|work| work.metadata_records += 1);
        let depth = pipeline.info().depth;
        let mut state = Self {
            depth_range: [depth.near, depth.far, depth.far - depth.near, 0.],
            ..Self::default()
        };
        // A depth-only Vulkan block stays identical across view changes.
        if B::shader_target(&pipeline.core) == ShaderTarget::SpirV {
            return state;
        }
        for pair in pairs.iter().filter(|p| p.stage == stage) {
            let slot = pair.slot as usize;
            state.levels[slot] = if pair.sampler.desc().mipmap_filter == GpuMipmapFilter::None {
                1
            } else {
                pair.texture.desc().mip_count
            };
            state.swizzle[slot] = pack(pair.swizzle);
        }
        state
    }

    /// Encode each word explicitly, without relying on struct padding.
    fn bytes(&self) -> [u8; BYTES] {
        let mut out = [0; BYTES];
        let words = self.levels.into_iter().chain(self.swizzle).chain(self.depth_range.map(f32::to_bits));
        for (dst, value) in out.as_chunks_mut::<4>().0.iter_mut().zip(words) {
            *dst = value.to_ne_bytes();
        }
        out
    }

    /// Share identical consecutive metadata captures even across pipelines.
    /// The weak reference cannot keep a failed or cancelled draw charged.
    pub(crate) fn bind<B: NativeResources>(
        &self,
        resources: &mut ResourceManager<B>,
        core: &Rc<B::Core>,
        account: &Rc<Account>,
        stage: GpuShaderStage,
        last: &mut Weak<BufferVersion<B>>,
    ) -> Result<UniformBinding<B>, NcStatus> {
        let bytes = self.bytes();
        let buffer = if let Some(buffer) = last.upgrade().filter(|old| old.bytes().as_slice() == bytes) {
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| work.metadata_hits += 1);
            buffer
        } else {
            let charge = account.linear(BYTES, true, false)?;
            let mut owned = zeroed(BYTES)?;
            owned.copy_from_slice(&bytes);
            let buffer = Rc::new(BufferVersion::linear(
                core,
                resources.content_key()?,
                LinearRole::Buffer(GpuBufferUsage::UNIFORM),
                false,
                VersionBytes::Owned(owned),
                charge,
            ));
            #[cfg(any(test, feature = "test-support"))]
            crate::gpu::testing::derived::record(|work| work.metadata_bytes += BYTES as u64);
            *last = Rc::downgrade(&buffer);
            buffer
        };
        Ok(UniformBinding {
            stage,
            slot: SLOT,
            data: UniformData { buffer, offset: 0, len: BYTES },
        })
    }
}

/// Uniform names are stage-specific in a linked GL program. Only text
/// writers and the GLES family of drivers need this spelling.
#[cfg(any(test, feature = "test-support", feature = "wgpu", feature = "glow", feature = "webgl"))]
pub(crate) fn gl_name(stage: GpuShaderStage, row: u32) -> String {
    let stage = if stage == GpuShaderStage::Vertex { "vs" } else { "fs" };
    format!("nc_{stage}_metadata_{row}")
}
