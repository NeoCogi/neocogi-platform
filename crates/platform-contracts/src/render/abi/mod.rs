//! Renderer-neutral COM contracts plus Rust-only validation conveniences.
//!
//! The generated ABI deliberately knows nothing about widgets, skins, fonts,
//! or theme catalogs. UI and GFX plugins submit typed bulk frame data while a
//! renderer plugin owns native textures, devices, and presentation.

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
