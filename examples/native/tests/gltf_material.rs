//! Material packing and AO contracts without a native display or downloaded assets.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "../../viewer/implementation/src/material.rs"]
mod material;
#[path = "../../viewer/implementation/src/scene.rs"]
mod scene;
