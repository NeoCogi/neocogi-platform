//! CPU scene interchange for example loaders and viewers. No format or renderer dependency.
#![deny(missing_docs)]
extern crate self as neocogi_scene_contracts;

/// Generated, format-independent types shared by the plugin and the viewer.
pub mod abi {
    include!(env!("SCENE_BINDINGS"));
}

/// One primitive can reference at most this many joint transforms.
pub const MAX_JOINTS: usize = 64;
