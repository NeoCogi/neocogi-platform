//! Offline HDR, convolution and persistent-cache contracts used by the native examples.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "../../viewer/implementation/src/environment.rs"]
mod environment;
#[path = "../../viewer/implementation/src/shaders.rs"]
mod shaders;
