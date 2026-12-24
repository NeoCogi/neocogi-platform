//! Renderer-independent native-window, normalized-input, and IME contracts.
//!
//! The generated ABI exposes no SDL, DOM, raw-window-handle, graphics-device,
//! widget, skin, or asset-catalog representation. Platform implementations
//! translate native events into copied logical input. Window creation takes
//! a title and size.

#![deny(missing_docs)]

extern crate std;

include!(env!("IDL_NEOCOGI_PLATFORM"));

/// Trusted host assembly lives in an independent NCIDL namespace so additions
/// cannot change the application-facing Platform interface digests.
pub mod assembly {
    include!(env!("IDL_NEOCOGI_ASSEMBLY"));
}

mod helpers;
pub use helpers::*;
pub mod path;
