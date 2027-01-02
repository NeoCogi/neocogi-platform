//! Shader compilation, graphics admission and the platform's selected renderer backend.
//!
//! Semantic geometry, cameras and material shaders belong to callers. Public
//! resources have exclusive COM owners; commands retain immutable private data.
#![deny(missing_docs)]

// Opt-in acceptance fixtures use this same typed library API from native and browser callers.

#[cfg(all(test, not(target_arch = "wasm32"), any(feature = "glow", feature = "vulkan", feature = "wgpu")))]
use crate::gpu::testing::{derivatives as derivative_fixture, sampled as sampled_fixture};

pub mod backends;

/// Every driver checks this offset contract before advertising uniform pages.
pub(crate) const UNIFORM_ALIGNMENT: u32 = 256;

// Only one legal native family may instantiate the device.
#[cfg(any(
    all(not(target_arch = "wasm32"), feature = "glow", not(any(feature = "vulkan", feature = "wgpu", feature = "webgl"))),
    all(not(target_arch = "wasm32"), feature = "vulkan", not(any(feature = "glow", feature = "wgpu", feature = "webgl"))),
    all(not(target_arch = "wasm32"), feature = "wgpu", not(any(feature = "glow", feature = "vulkan", feature = "webgl"))),
    all(target_arch = "wasm32", feature = "webgl", not(any(feature = "glow", feature = "vulkan", feature = "wgpu"))),
))]
pub(crate) mod device;

pub(crate) mod open_error;
mod blit;

pub mod command;
pub mod compiler;
mod replay;
mod feedback;
pub mod native;
#[cfg(all(not(target_arch = "wasm32"), any(feature = "vulkan", feature = "wgpu")))]
pub(crate) mod native_window;
mod pipeline;
mod query;
mod readback;
mod semantics;
mod vertex;
pub mod record;
pub mod resource;
// Only completed resources escape native construction.
#[cfg(any(test, feature = "glow", feature = "webgl", feature = "vulkan"))]
mod construction_guard;
pub mod scope;
pub mod target;
/// Opt-in concrete probe family for CPU ownership tests; never selected by production activation.
#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// Canonical generated graphics contracts, without duplicated ABI definitions.
pub use neocogi_platform::render::abi;
/// Canonical upload producers live beside the contracts, independently of resource realization.
pub use neocogi_platform::render::source;

/// Admitted storage stays immutable even after the exclusive COM owner is gone.
/// Read-only access remains available if an Rc becomes uniquely owned or is unwrapped.
///
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::resource::TextureVersion;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(mut snapshot: Rc<TextureVersion<B>>) {
///     Rc::get_mut(&mut snapshot).unwrap().desc.size.width = 64;
/// }
/// ```
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::resource::BufferVersion;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(snapshot: Rc<BufferVersion<B>>) {
///     let mut owned = Rc::try_unwrap(snapshot).ok().unwrap();
///     owned.bytes.clear();
/// }
/// ```
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::resource::ShaderVersion;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(mut snapshot: Rc<ShaderVersion<B>>) {
///     Rc::get_mut(&mut snapshot).unwrap().artifact.code = neocogi_platform::render::shader::ShaderCode::Wgsl(String::new());
/// }
/// ```
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::resource::PipelineVersion;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(mut snapshot: Rc<PipelineVersion<B>>) {
///     Rc::get_mut(&mut snapshot).unwrap().info.blend.color_write = 0;
/// }
/// ```
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::record::PassCommands;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(mut snapshot: Rc<PassCommands<B>>) {
///     Rc::get_mut(&mut snapshot).unwrap().commands.clear();
/// }
/// ```
/// ```compile_fail
/// use std::rc::Rc;
/// use neocogi_platform::gpu::record::PassCommands;
/// fn corrupt<B:neocogi_platform::gpu::native::NativeResources>(mut snapshot: Rc<PassCommands<B>>) {
///     Rc::get_mut(&mut snapshot).unwrap().root.target.width = 4096;
/// }
/// ```
/// ```compile_fail,E0616
/// use neocogi_platform::gpu::{command::UniformData, native::NativeResources};
/// fn corrupt<B: NativeResources>(data: &mut UniformData<B>) {
///     data.offset = 0;
/// }
/// ```
/// ```
/// use neocogi_platform::gpu::{command::UniformData, native::NativeResources};
/// fn inspect_range<B: NativeResources>(data: &UniformData<B>) {
///     assert_eq!(data.offset() % 256, 0);
///     assert!(data.byte_len() > 0);
/// }
/// ```
/// ```compile_fail
/// use neocogi_platform::gpu::{resource::BufferVersion, native::NativeResources};
/// fn inspect<B: NativeResources>(data: &BufferVersion<B>) {
///     let _ = data.bytes();
/// }
/// ```
/// ```
/// use neocogi_platform::gpu::{record::PassCommands, resource::TextureVersion};
/// fn inspect<B:neocogi_platform::gpu::native::NativeResources>(block: &PassCommands<B>, image: &TextureVersion<B>) {
///     let _ = (block.root(), block.commands(), image.desc());
///     for draw in block.draws() {
///         let _ = (draw.vertex_buffers, draw.textures, draw.uniforms, draw.clip);
///     }
/// }
/// ```
/// ```compile_fail,E0594
/// use neocogi_platform::gpu::{native::NativeResources, record::PassCommands};
/// fn corrupt<B: NativeResources>(block: &PassCommands<B>) {
///     block.draw_at(0).unwrap().vertex_buffers[0].offset = 1;
/// }
/// ```
pub mod immutable_storage_contract {}
