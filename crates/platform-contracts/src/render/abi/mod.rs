//! Renderer-neutral COM contracts plus Rust-only validation conveniences.
//!
//! The generated ABI deliberately knows nothing about widgets, skins, fonts,
//! or theme catalogs. UI and GFX plugins submit typed bulk frame data while a
//! renderer plugin owns native textures, devices, and presentation.
//!
//! A stream lends a sealed block only while the stream itself is borrowed.
//! A renderer must finish inspecting the block before releasing the stream.
//!
//! ```compile_fail,E0505
//! use neocogi_com_sdk::ComArc;
//! use neocogi_platform_contracts::render::abi::IRenderStreamAbi;
//! fn release_too_early(stream: ComArc<IRenderStreamAbi>) {
//!     let block = stream.view(1, 0).into_result().unwrap();
//!     drop(stream);
//!     let _ = block.as_raw();
//! }
//! ```

#![deny(missing_docs)]

include!(env!("IDL_NEOCOGI_RENDERER"));

mod helpers;
pub use helpers::*;

mod budget;
pub use budget::*;

mod outcomes;
pub use outcomes::*;

/// Optional texture bytes borrowed for one synchronous upload. A missing source
/// selects initialized transparent black pixels.
pub type InitialGpuData<'a> = neocogi_com_sdk::ComOption<neocogi_com_sdk::ComRef<'a, IGpuDataSourceAbi>>;
