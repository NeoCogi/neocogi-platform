//! Real COM pipeline, camera and optional native-pixel acceptance for the glTF applications.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "support/assembly.rs"]
mod assembly;
#[path = "support/binary.rs"]
mod binary;
#[path = "../../viewer/implementation/src/camera.rs"]
mod camera;
#[path = "../../viewer/implementation/src/environment.rs"]
mod environment;
#[path = "../src/launch.rs"]
mod launch;
#[path = "../../viewer/implementation/src/material.rs"]
mod material;
#[cfg(feature = "test-support")]
#[path = "support/device.rs"]
mod observer;
#[path = "../../viewer/implementation/src/scene.rs"]
mod scene;
#[path = "../../viewer/implementation/src/shaders.rs"]
mod shaders;
#[path = "support/snapshot.rs"]
mod snapshot;
#[path = "support/triangle_asset.rs"]
mod triangle_asset;
use std::{cell::Cell, rc::Rc};
include!("../../viewer/implementation/src/presentation.rs");
#[path = "support/session.rs"]
mod session;
#[path = "support/viewer_tests.rs"]
mod tests;
