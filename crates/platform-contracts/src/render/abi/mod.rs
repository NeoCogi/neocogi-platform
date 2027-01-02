//! Renderer-neutral COM contracts plus Rust-only validation conveniences.
//!
//! The generated ABI deliberately knows nothing about widgets, skins, fonts,
//! or theme catalogs. UI and GFX plugins submit typed bulk frame data while a
//! renderer plugin owns native textures, devices, and presentation.
//!
//! Record one exclusive pass. Lend the encoder and pass to widgets in order.
//! Finish by rendering, submitting or moving the pass into a batch.
//!
//! A mutable borrow of `IImmutableGpuBufferAbi` cannot receive a device write.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::ComMut;
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut queue: ComMut<'_, IRenderTransferAbi>, dst: ComMut<'_, IImmutableGpuBufferAbi>, region: GpuBufferCopy) {
//!     queue.copy_within_buffer_result(dst, region);
//! }
//! ```
//!
//! A mutable borrow of `ITransientGpuBufferAbi` cannot receive a device write.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::ComMut;
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut queue: ComMut<'_, IRenderTransferAbi>, dst: ComMut<'_, ITransientGpuBufferAbi>, region: GpuBufferCopy) {
//!     queue.copy_within_buffer_result(dst, region);
//! }
//! ```
//!
//! A mutable borrow of `IGpuBufferAbi` cannot receive a device write.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::ComMut;
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut queue: ComMut<'_, IRenderTransferAbi>, dst: ComMut<'_, IGpuBufferAbi>, region: GpuBufferCopy) {
//!     queue.copy_within_buffer_result(dst, region);
//! }
//! ```
//!
//! A shared `ITransientGpuBufferAbi` has no host readback authority.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::{ComRef, ComMut};
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut queue: ComMut<'_, IRenderTransferAbi>, src: ComRef<'_, ITransientGpuBufferAbi>, range: GpuBufferRange) {
//!     queue.read_immutable_buffer_result(src, range);
//! }
//! ```
//!
//! A shared `IGpuBufferAbi` has no host readback authority.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::{ComRef, ComMut};
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut queue: ComMut<'_, IRenderTransferAbi>, src: ComRef<'_, IGpuBufferAbi>, range: GpuBufferRange) {
//!     queue.read_immutable_buffer_result(src, range);
//! }
//! ```
//!
//! Captured feedback can be stored only in writable storage.
//! ```compile_fail,E0308
//! use neocogi_com_sdk::{ComRef, ComMut};
//! use neocogi_platform_contracts::render::abi::*;
//! fn invalid(mut c: ComMut<'_, IRenderCompletionAbi>, work: ComRef<'_, IGpuSubmissionAbi>, at: GpuResultIndex,
//!            dst: ComMut<'_, IImmutableGpuBufferAbi>) {
//!     c.store_feedback_result(work, at, 0, dst, 0);
//! }
//! ```
//!
//! A result needs both typed indices returned by the same recording.
//! ```compile_fail,E0308
//! use neocogi_platform_contracts::render::abi::*;
//! fn swapped(pass: PassIndex, op: PassOperationIndex) {
//!     let _ = GpuResultIndex { pass_index: op, operation: pass };
//! }
//! ```
//!
//! ```compile_fail,E0308
//! use neocogi_platform_contracts::render::abi::*;
//! let _ = GpuResultIndex { pass_index: 0, operation: 1 };
//! ```
//!
//! While the encoder is borrowed, the owner cannot submit or start another pass.
//!
//! ```compile_fail,E0499
//! use neocogi_com_sdk::ComBox;
//! use neocogi_platform_contracts::render::abi::*;
//! fn overlap(device: &mut ComBox<IRenderDeviceAbi>) {
//!     let mut encoder = device.query_mut::<IRenderEncoderAbi>().unwrap();
//!     let _ = device.create_batch();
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

//! Mapping is part of the exclusive encoder borrow. It cannot overlap
//! a second borrow from the device for host operations.
//!
//! ```compile_fail,E0499
//! use neocogi_com_sdk::ComBox;
//! use neocogi_platform_contracts::render::abi::*;
//! fn overlap(device: &mut ComBox<IRenderDeviceAbi>) {
//!     let mut encoder = device.query_mut::<IRenderEncoderAbi>().unwrap();
//!     let _ = device.query_mut::<IRenderHostAbi>();
//!     let _ = encoder.capabilities();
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

mod outcomes;
pub use outcomes::*;

/// Optional texture bytes borrowed for one synchronous upload. A missing source
/// selects initialized transparent black pixels.
pub type InitialGpuData<'a> = neocogi_com_sdk::ComOption<neocogi_com_sdk::ComRef<'a, IGpuDataSourceAbi>>;
