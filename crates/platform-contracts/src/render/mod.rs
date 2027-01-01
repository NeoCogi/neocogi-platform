//! Backend-neutral Rust integration shared by the UI runtime and renderer plugins.
//!
//! This crate has no plugin entry point. It owns the shared contracts, upload producers,
//! frame values and traits. Renderer implementations depend on these contracts without contributing native code.
#![deny(missing_docs)]

extern crate alloc;
/// Standalone window ownership, close decisions and cooperative completion.
pub mod app;
/// Frame traits and generated backend construction interfaces.
pub mod backend;
mod color;
mod image;
/// Application-side filtering of texture mip chains.
pub mod mip;
mod texture;

pub use backend::{FrameError, FrameInfo, FrameInfoError, RendererBackend, RendererFrame};
pub use color::{Color, color};
pub use image::{ImageSource, ImageValidationError, MAX_IMAGE_BYTES, checked_rgba_len};
pub use texture::{TextureError};

/// Convenient imports for concrete backend implementations.
pub mod prelude {
    pub use crate::render::{Color, FrameError, FrameInfo, FrameInfoError, ImageSource, ImageValidationError, RendererBackend, RendererFrame, TextureError, color};
    pub use rs_math3d::{
        Box3f, Color4b, CrossProduct, Dimension, Dimensioni, RealVector, Mat4f, Quat, Quatf, Rect, Recti, Vec2f, Vec2i, Vec3f, Vec4f, Vector, Vector3, color4b,
        ortho4,
    };
}

/// Shared IDL bindings and their Rust conveniences.
#[allow(clippy::len_without_is_empty, reason = "IDL collections use len/get; checking zero needs no extra ABI call")]
#[expect(
    clippy::too_many_arguments,
    reason = "generated geometry constructors pass the eight optional vertex stream handles separately"
)]
pub mod abi;
/// Typed factories and page-based element access above the untyped resource driver.
pub mod buffer;
/// Construction of vertex streams and privately indexed geometry.
pub mod geometry;
/// Shared IDL bindings and their Rust conveniences.
pub mod platform;
/// Owned upload producers shared by callers and GFX without linking renderer implementation.
pub mod source;

/// Portable shader snapshots, reflection and bounded compiler artifact readers.
pub mod shader;
