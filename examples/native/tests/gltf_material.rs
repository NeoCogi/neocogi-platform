//! Material packing and AO contracts without a native display or downloaded assets.
#![cfg(not(target_arch = "wasm32"))]
#![allow(dead_code)]
#[path = "../../viewer/implementation/src/material.rs"]
mod material;
#[path = "../../viewer/implementation/src/scene.rs"]
mod scene;

/// Two small source buffers can require an oversized combined rectangle. Reject
/// that layout before allocating its pixels even when each image is admissible.
#[test]
fn oversized_material_is_rejected_by_layout_preflight() {
    let images = [
        scene::Image {
            width: 4096,
            height: 1,
            pixels: vec![0; 4096 * 4],
        },
        scene::Image {
            width: 1,
            height: 4096,
            pixels: vec![0; 4096 * 4],
        },
    ];
    use scene::ImageSlot::{Empty, Image};
    let material = scene::Material {
        double_sided: false,
        base: [1.; 4],
        emissive: [0.; 3],
        metal_rough: [1.; 2],
        normal_scale: 1.,
        images: [Image(0), Image(1), Empty, Empty],
        occlusion: Empty,
        occlusion_strength: 1.,
    };
    assert!(material::AtlasLayout::prepare(&material, &images).err().unwrap().contains("portable 64 MiB"));
}
