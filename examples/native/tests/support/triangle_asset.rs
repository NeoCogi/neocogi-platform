//! Minimal glTF asset shared by file and presentation tests.
/// Author a real multi-file asset for rendering and headless conversion.
pub(crate) fn write_triangle(
    root: &std::path::Path,
    factor: Option<[f32; 3]>,
    pixel: Option<[u8; 4]>,
    customize: impl FnOnce(&std::path::Path, &mut serde_json::Value, &mut Vec<u8>),
) -> std::path::PathBuf {
    use serde_json::json;
    let mut bytes = Vec::new();
    bytes.extend([-1., -1., 0., 1., -1., 0., 0., 1., 0.].into_iter().flat_map(f32::to_le_bytes));
    bytes.extend([0., 0., 1.].repeat(3).into_iter().flat_map(f32::to_le_bytes));
    bytes.extend([0u16, 1, 2].into_iter().flat_map(u16::to_le_bytes));
    let mut document = json!({
        "asset":{"version":"2.0"}, "scene":0, "scenes":[{"nodes":[0]}], "nodes":[{"mesh":0}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":0,"NORMAL":1},"indices":2,"material":0}]}],
        "materials":[{}], "buffers":[{"uri":"mesh.bin","byteLength":bytes.len()}],
        "bufferViews":[{"buffer":0,"byteOffset":0,"byteLength":36}, {"buffer":0,"byteOffset":36,"byteLength":36}, {"buffer":0,"byteOffset":72,"byteLength":6}],
        "accessors":[
            {"bufferView":0,"componentType":5126,"count":3,"type":"VEC3","min":[-1,-1,0],"max":[1,1,0]},
            {"bufferView":1,"componentType":5126,"count":3,"type":"VEC3"},
            {"bufferView":2,"componentType":5123,"count":3,"type":"SCALAR"}
        ]
    });
    if let Some(factor) = factor {
        document["materials"][0]["emissiveFactor"] = json!(factor);
    }
    if let Some(pixel) = pixel {
        image::RgbaImage::from_pixel(1, 1, image::Rgba(pixel)).save(root.join("emissive.png")).unwrap();
        document["images"] = json!([{"uri":"emissive.png"}]);
        document["textures"] = json!([{"source":0}]);
        document["materials"][0]["emissiveTexture"] = json!({"index":0});
    }
    customize(root, &mut document, &mut bytes);
    document["buffers"][0]["byteLength"] = json!(bytes.len());
    std::fs::write(root.join("mesh.bin"), &bytes).unwrap();
    let path = root.join("scene.gltf");
    std::fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
    path
}
