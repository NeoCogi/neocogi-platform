//! Arcball regressions exercise normalized platform input with no window or GPU.
#![cfg(not(target_arch = "wasm32"))]
#[path = "../../viewer/implementation/src/camera.rs"]
mod camera;
