//! Renderer-neutral COM contracts plus Rust-only validation conveniences.
//!
//! The generated ABI deliberately knows nothing about widgets, skins, fonts,
//! or theme catalogs. UI and GFX plugins submit typed bulk frame data while a
//! renderer plugin owns native textures, devices, and presentation.
//!
//! `IRenderStream::view` returns a sealed block borrowed from the stream.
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

//! While the encoder is borrowed, the owner cannot submit or start another frame.
//!
//! ```compile_fail,E0499
//! use neocogi_com_sdk::ComBox;
//! use neocogi_platform_contracts::render::abi::*;
//! fn overlap(device: &mut ComBox<IRenderDeviceAbi>) {
//!     let mut encoder = device.query_mut::<IRenderEncoderAbi>().unwrap();
//!     let _ = device.begin_frame();
//!     let _ = encoder.as_com_mut();
//! }
//! ```
//!
//! A borrowed encoder cannot regain host authority.
//!
//! ```compile_fail,E0599
//! use neocogi_com_sdk::ComMut;
//! use neocogi_platform_contracts::render::abi::*;
//! fn widen(mut encoder: ComMut<'_, IRenderEncoderAbi>) {
//!     let _ = encoder.query_mut::<IRenderHostAbi>();
//! }
//! ```

//! The optional CPU mapping interface is another exclusive projection. A
//! borrowed encoder cannot widen itself, and both cannot be used at once.
//!
//! ```compile_fail,E0599
//! use neocogi_com_sdk::ComMut;
//! use neocogi_platform_contracts::render::abi::*;
//! fn widen(mut encoder: ComMut<'_, IRenderEncoderAbi>) {
//!     let _ = encoder.query_mut::<IRenderMappingAbi>();
//! }
//! ```
//!
//! ```compile_fail,E0499
//! use neocogi_com_sdk::ComBox;
//! use neocogi_platform_contracts::render::abi::*;
//! fn overlap(device: &mut ComBox<IRenderDeviceAbi>) {
//!     let mut mapping = device.query_mut::<IRenderMappingAbi>().unwrap();
//!     let _ = device.query_mut::<IRenderEncoderAbi>();
//!     let _ = mapping.as_com_mut();
//! }
//! ```

#![deny(missing_docs)]

include!(env!("IDL_NEOCOGI_RENDERER"));

mod format;
pub use format::*;

mod pixels;
pub use pixels::*;

mod helpers;
pub use helpers::*;

mod budget;
pub use budget::*;

mod outcomes;
pub use outcomes::*;

/// Optional texture bytes borrowed for one synchronous upload. A missing source
/// selects initialized transparent black pixels.
pub type InitialGpuData<'a> = neocogi_com_sdk::ComOption<neocogi_com_sdk::ComRef<'a, IGpuDataSourceAbi>>;
