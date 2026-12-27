//! Adversarial source declarations exercise the same staged importer and converter.
use crate::{assembly, launch, triangle_asset::write_triangle};
use neocogi_com_sdk::{ComArc, ComStringExt, NcCopyFromBufferOffset, NcOutputBuffer};
use neocogi_platform_examples::{Files, Source};
use neocogi_scene_contracts::abi::ISceneAbi;
use serde_json::{Value, json};
use std::process::Command;

/// Append an aligned view of exactly the requested bytes.
fn view(document: &mut Value, bytes: &mut Vec<u8>, data: &[u8]) -> usize {
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let views = document["bufferViews"].as_array_mut().unwrap();
    let index = views.len();
    views.push(json!({"buffer":0, "byteOffset":bytes.len(), "byteLength":data.len()}));
    bytes.extend_from_slice(data);
    index
}

/// Return the declaration index separately from the storage, including for sparse data.
fn accessor(document: &mut Value, declaration: Value) -> usize {
    let accessors = document["accessors"].as_array_mut().unwrap();
    let index = accessors.len();
    accessors.push(declaration);
    index
}

/// Three vertices share each test attribute.
fn attribute(document: &mut Value, name: &str, declaration: Value) -> usize {
    let index = accessor(document, declaration);
    document["meshes"][0]["primitives"][0]["attributes"][name] = json!(index);
    index
}

/// Reproduce the fifth translating joint separately from the four stored indices.
fn skin(doc: &mut Value, bytes: &mut Vec<u8>, weights: [f32; 4]) {
    doc["nodes"] = json!([{"mesh":0,"skin":0},{},{},{},{},{"translation":[10.,0.,0.]}]);
    doc["scenes"][0]["nodes"] = json!([0, 1, 2, 3, 4, 5]);
    doc["skins"] = json!([{"joints":[1,2,3,4,5]}]);
    let joints = view(doc, bytes, &[0, 1, 2, 3].repeat(3));
    let weights = view(doc, bytes, &weights.repeat(3).into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>());
    attribute(doc, "JOINTS_0", json!({"bufferView":joints, "type":"VEC4", "componentType":5121,"count":3}));
    attribute(doc, "WEIGHTS_0", json!({"bufferView":weights, "type":"VEC4", "componentType":5126,"count":3}));
}

/// The last matrix may be readable, omitted or truncated independently of the joint count.
fn binds(doc: &mut Value, bytes: &mut Vec<u8>, matrices: usize) -> usize {
    let identity = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];
    let storage = view(
        doc,
        bytes,
        &identity.repeat(matrices).into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>(),
    );
    let index = accessor(doc, json!({"bufferView":storage, "type":"MAT4", "componentType":5126, "count":5}));
    doc["skins"][0]["inverseBindMatrices"] = json!(index);
    index
}

/// No base view means zero coordinates except for the explicit replacements.
fn sparse_uv(doc: &mut Value, bytes: &mut Vec<u8>, indices: &[u8], count: usize) -> usize {
    let indices = view(doc, bytes, indices);
    let values = view(doc, bytes, &[255, 0, 0, 255]);
    attribute(
        doc,
        "TEXCOORD_0",
        json!({
            "count":3, "type":"VEC2", "componentType":5121, "normalized":true,
            "sparse":{"count":count,"indices":{"bufferView":indices,"componentType":5121},"values":{"bufferView":values}}
        }),
    )
}

/// Require the same owned file diagnostic across the generated ABI and CLI before publication.
fn rejected(reason: &str, change: impl FnOnce(&mut Value, &mut Vec<u8>)) {
    let temp = tempfile::tempdir().unwrap();
    let path = write_triangle(temp.path(), None, None, |_, doc, bytes| change(doc, bytes));
    let loader = assembly::staged().files(Files::Load(Source::Gltf)).unwrap();
    let report = loader
        .load(NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes()))
        .into_result()
        .unwrap();
    let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().unwrap().into();
    assert!(scene.is_none(), "published scene for {reason}");
    let diagnostic = report.diagnostic().into_result().unwrap().to_string_bounded(4096).unwrap();
    assert!(diagnostic.contains(reason), "expected {reason}: {diagnostic}");
    let output = path.with_extension("ncb");
    let conversion = Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
        .arg(&path)
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&conversion.stderr);
    assert!(!conversion.status.success() && error.contains(&diagnostic), "{error}");
    assert!(!output.exists(), "published archive for {reason}");
    std::fs::write(&output, b"previous").unwrap();
    assert!(
        !Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
            .arg(&path)
            .output()
            .unwrap()
            .status
            .success()
    );
    assert_eq!(std::fs::read(output).unwrap(), b"previous");
}

/// A real fifth influence or a later declaration across a gap must never disappear on import.
#[test]
fn rejects_extra_and_incomplete_skin_sets() {
    rejected("only JOINTS_0 and WEIGHTS_0", |doc, bytes| {
        skin(doc, bytes, [0.125; 4]);
        let joints = view(doc, bytes, &[4, 0, 0, 0].repeat(3));
        let weights = view(
            doc,
            bytes,
            &[0.5, 0., 0., 0.].repeat(3).into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>(),
        );
        attribute(doc, "JOINTS_1", json!({"bufferView":joints,"type":"VEC4","componentType":5121,"count":3}));
        attribute(doc, "WEIGHTS_1", json!({"bufferView":weights,"type":"VEC4","componentType":5126,"count":3}));
    });
    for extra in ["JOINTS_2", "WEIGHTS_3"] {
        rejected(extra, |doc, bytes| {
            skin(doc, bytes, [0.25; 4]);
            let storage = view(doc, bytes, &[0; 12]);
            attribute(
                doc,
                extra,
                json!({"bufferView":storage,"type":"VEC4","componentType":5121,"count":3,"normalized":extra.starts_with("WEIGHTS")}),
            );
        });
    }
    rejected("expected one paired JOINTS_0 and WEIGHTS_0", |doc, bytes| {
        skin(doc, bytes, [0.25; 4]);
        let attributes = doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap();
        attributes.remove("JOINTS_0");
        attributes.remove("WEIGHTS_0");
    });
    for rigid in [true, false] {
        for missing in ["JOINTS_0", "WEIGHTS_0"] {
            rejected("mesh 0 primitive 0: expected one paired JOINTS_0 and WEIGHTS_0", |doc, bytes| {
                skin(doc, bytes, [0.25; 4]);
                if rigid {
                    doc["nodes"][0].as_object_mut().unwrap().remove("skin");
                }
                doc["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove(missing);
            });
        }
    }
}

/// The selected primitive and the material can independently require an unsupported set.
/// Both services must identify the set before opening the destination for writing.
#[test]
fn alternate_uv_sets_are_diagnosed_before_conversion() {
    use neocogi_com_sdk::INcStringAbi;
    use neocogi_scene_contracts::abi::ISceneConverterAbi;

    for (set, uv0, declared, referenced) in [
        (1, true, true, false),
        (1, false, true, false),
        (3, true, true, false),
        (1, true, true, true),
        (2, true, false, true),
    ] {
        let temp = tempfile::tempdir().unwrap();
        let path = write_triangle(temp.path(), None, Some([255; 4]), |_, doc, bytes| {
            if uv0 {
                sparse_uv(doc, bytes, &[0, 2], 2);
            }
            if declared {
                let values = [1., 1., 0., 0., 0., 0.].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>();
                let storage = view(doc, bytes, &values);
                attribute(
                    doc,
                    &format!("TEXCOORD_{set}"),
                    json!({"bufferView":storage,"count":3,"type":"VEC2","componentType":5126}),
                );
            }
            if referenced {
                doc["materials"][0]["emissiveTexture"]["texCoord"] = json!(set);
            }
        });
        let loader = assembly::staged().files(Files::Convert).unwrap();
        let source = || NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes());
        let report = loader.load(source()).into_result().unwrap();
        let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let reason = report.diagnostic().into_result().unwrap().to_string().unwrap();
        assert!(reason.contains(&format!("TEXCOORD_{set}")), "{reason}");
        let destination = path.with_extension("ncb");
        let converter = loader.query::<ISceneConverterAbi>().unwrap();
        for existing in [false, true] {
            if existing {
                std::fs::write(&destination, b"keep").unwrap();
            }
            let error: Option<ComArc<INcStringAbi>> = converter
                .convert(source(), NcCopyFromBufferOffset::new(0, destination.to_str().unwrap().as_bytes()))
                .into_result()
                .unwrap()
                .into();
            assert_eq!(error.unwrap().to_string().unwrap(), reason);
            if existing {
                assert_eq!(std::fs::read(&destination).unwrap(), b"keep");
            } else {
                assert!(!destination.exists());
            }
        }
    }
}

/// An alternate attribute confined to a different scene cannot affect the selected mesh.
#[test]
fn unused_mesh_uv_sets_are_outside_the_selected_scene() {
    accepted(
        |doc, bytes| {
            let uv = sparse_uv(doc, bytes, &[0, 2], 2);
            let other = doc["meshes"][0].clone();
            doc["meshes"].as_array_mut().unwrap().push(other);
            doc["meshes"][1]["primitives"][0]["attributes"]["TEXCOORD_1"] = json!(uv);
            doc["nodes"].as_array_mut().unwrap().push(json!({"mesh":1}));
            doc["scenes"].as_array_mut().unwrap().push(json!({"nodes":[1]}));
        },
        |scene| {
            let mut vertices = NcOutputBuffer::new();
            scene.mesh(0).into_result().unwrap().vertices(vertices.output(0, 3)).into_result().unwrap();
            assert_eq!(vertices.as_slice()[0].uv, [1., 0.]);
        },
    );
}

/// A malformed declaration is never an instruction to synthesize a default.
#[test]
fn rejects_invalid_counts_types_and_storage_before_reading() {
    rejected("POSITION accessor", |doc, _| doc["accessors"][0]["count"] = json!(0));
    rejected("NORMAL accessor", |doc, _| doc["accessors"][1]["type"] = json!("VEC2"));
    rejected("indices accessor", |doc, _| doc["accessors"][2]["componentType"] = json!(5126));
    for (count, length, stride) in [(3, 16, None), (2, 16, None), (0, 24, None), (3, 24, Some(4))] {
        rejected("TEXCOORD_0 accessor", |doc, bytes| {
            let storage = view(doc, bytes, &vec![0; length]);
            if let Some(stride) = stride {
                doc["bufferViews"][storage]["byteStride"] = json!(stride);
            }
            attribute(
                doc,
                "TEXCOORD_0",
                json!({"bufferView":storage,"count":count,"type":"VEC2","componentType":5126}),
            );
        });
    }
    rejected("view exceeds the declared buffer length", |doc, bytes| {
        let storage = view(doc, bytes, &[0; 24]);
        doc["bufferViews"][storage]["byteLength"] = json!(28);
        attribute(doc, "TEXCOORD_0", json!({"bufferView":storage,"count":3,"type":"VEC2","componentType":5126}));
    });
    for (semantic, property, value) in [
        ("JOINTS_0", "type", json!("VEC3")),
        ("JOINTS_0", "normalized", json!(true)),
        ("WEIGHTS_0", "componentType", json!(5123)),
        ("WEIGHTS_0", "count", json!(2)),
        ("WEIGHTS_0", "byteOffset", json!(usize::MAX)),
    ] {
        rejected(&format!("{semantic} accessor"), |doc, bytes| {
            skin(doc, bytes, [0.25; 4]);
            let index = doc["meshes"][0]["primitives"][0]["attributes"][semantic].as_u64().unwrap() as usize;
            doc["accessors"][index][property] = value;
        });
    }
    for matrices in [4, 5] {
        rejected("skin 0: inverseBindMatrices accessor", |doc, bytes| {
            skin(doc, bytes, [0.25; 4]);
            let index = binds(doc, bytes, matrices);
            if matrices == 5 {
                doc["accessors"][index]["type"] = json!("MAT3");
            }
        });
    }
    for (indices, count) in [
        (&[1, 1][..], 2),
        (&[2, 1], 2),
        (&[0, 3], 2),
        (&[0], 2),
        (&[0, 1, 2], 3),
        (&[0, 1], 0),
        (&[0, 1], 4),
    ] {
        rejected("TEXCOORD_0 accessor", |doc, bytes| {
            sparse_uv(doc, bytes, indices, count);
        });
    }
}

/// Inspect source semantics first, then require the same observations from the converted document.
fn accepted(change: impl FnOnce(&mut Value, &mut Vec<u8>), check: impl Fn(&ComArc<ISceneAbi>)) {
    let temp = tempfile::tempdir().unwrap();
    let path = write_triangle(temp.path(), None, None, |_, doc, bytes| change(doc, bytes));
    let gltf = assembly::staged().files(Files::Load(Source::Gltf)).unwrap();
    check(&launch::load_scene(&gltf, &path).unwrap());
    let conversion = Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
        .arg(&path)
        .output()
        .unwrap();
    assert!(conversion.status.success(), "{}", String::from_utf8_lossy(&conversion.stderr));
    let ncb = assembly::staged().files(Files::Load(Source::Ncb)).unwrap();
    check(&launch::load_scene(&ncb, &path.with_extension("ncb")).unwrap());
}

/// Parentage applies to every scene. Uniqueness applies within one root list.
#[test]
fn scene_roots_agree_with_the_node_forest() {
    let nodes = json!([{"translation":[4,0,0],"children":[1]},{"mesh":0},{"mesh":0}]);
    for (scenes, reason) in [
        (json!([{"nodes":[1]}]), "scene 0 root node 1 has a parent"),
        (json!([{"nodes":[0,1]}]), "scene 0 root node 1 has a parent"),
        (json!([{"nodes":[0,0]}]), "scene 0 repeats root node 0"),
        (json!([{"nodes":[0]},{"nodes":[1]}]), "scene 1 root node 1 has a parent"),
    ] {
        rejected(reason, |doc, _| {
            doc["nodes"] = nodes.clone();
            doc["scenes"] = scenes;
        });
    }
    for (roots, count, x) in [(json!([0]), 1, 4.), (json!([0, 2]), 2, 2.)] {
        accepted(
            |doc, _| {
                doc["nodes"] = nodes.clone();
                doc["scenes"] = json!([{"nodes":roots},{"nodes":[0]}]);
            },
            |scene| {
                let info = scene.info().into_result().unwrap();
                assert_eq!((info.meshes, info.center), (count, [x, 0., 0.]));
            },
        );
    }
}

/// Both defaulted and declared data survive including legal strided and sparse encodings.
#[test]
fn preserves_defaults_interleaving_and_sparse_attributes() {
    accepted(
        |_, _| {},
        |scene| {
            let mut vertices = NcOutputBuffer::new();
            scene.mesh(0).into_result().unwrap().vertices(vertices.output(0, 3)).into_result().unwrap();
            for vertex in vertices.as_slice() {
                assert_eq!(vertex.joints, [0; 4]);
                assert_eq!(vertex.weights, [1., 0., 0., 0.]);
                assert_eq!(vertex.uv, [0.; 2]);
            }
        },
    );
    for explicit in [false, true] {
        accepted(
            |doc, bytes| {
                skin(doc, bytes, [0.125, 0.25, 0.125, 0.5].map(|w| w * 0.5));
                if explicit {
                    binds(doc, bytes, 5);
                    let weights = view(doc, bytes, &[16, 32, 16, 64].repeat(3));
                    attribute(
                        doc,
                        "WEIGHTS_0",
                        json!({"bufferView":weights, "type":"VEC4", "componentType":5121, "count":3, "normalized":true}),
                    );
                    // Two u16 coordinates in an eight-byte stride, no final padding.
                    let storage = view(
                        doc,
                        bytes,
                        &[65535, 0, 0, 0, 0, 0, 0, 0, 0, 65535]
                            .into_iter()
                            .flat_map(u16::to_le_bytes)
                            .collect::<Vec<_>>(),
                    );
                    doc["bufferViews"][storage]["byteStride"] = json!(8);
                    attribute(
                        doc,
                        "TEXCOORD_0",
                        json!({"bufferView":storage,"componentType":5123,"type":"VEC2","count":3,"normalized":true}),
                    );
                } else {
                    sparse_uv(doc, bytes, &[0, 2], 2);
                }
            },
            |scene| {
                let mut vertices = NcOutputBuffer::new();
                scene.mesh(0).into_result().unwrap().vertices(vertices.output(0, 3)).into_result().unwrap();
                assert_eq!(vertices.as_slice().len(), 3);
                for (vertex, uv) in vertices.as_slice().iter().zip([[1., 0.], [0., 0.], [0., 1.]]) {
                    assert_eq!(vertex.joints, [0, 1, 2, 3]);
                    assert_eq!(vertex.weights, [0.125, 0.25, 0.125, 0.5]);
                    assert_eq!(vertex.uv, uv);
                }
                let animation = scene.animation().into_result().unwrap();
                let pose = animation.create_pose().into_result().unwrap();
                let mut palette = NcOutputBuffer::new();
                pose.palette(0, palette.output(0, 5)).into_result().unwrap();
                assert_eq!(palette.as_slice()[4].columns[3], [10., 0., 0., 1.]);
                assert_eq!(scene.info().into_result().unwrap().center, [0.; 3]);
            },
        );
    }
}

/// Two keys at zero and two seconds. Integer keys have the same width as f32.
fn animation(doc: &mut Value, bytes: &mut Vec<u8>, property: &str, component: u32) {
    let times = view(doc, bytes, &[0., 2.].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>());
    let rotation = property == "rotation";
    let keys = if rotation { vec![0, 0, 0, 1, 0, 0, 1, 0] } else { vec![0, 0, 0, 2, 0, 0] };
    let data: Vec<_> = keys
        .into_iter()
        .flat_map(|key: u32| if component == 5126 { (key as f32).to_le_bytes() } else { key.to_le_bytes() })
        .collect();
    let values = view(doc, bytes, &data);
    let input = accessor(doc, json!({"bufferView":times,"count":2,"type":"SCALAR","componentType":5126}));
    let output = accessor(
        doc,
        json!({"bufferView":values,"count":2,"type":if rotation {"VEC4"} else {"VEC3"},"componentType":component}),
    );
    doc["animations"] = json!([{"channels":[{"sampler":0,"target":{"node":0,"path":property}}],"samplers":[{"input":input,"output":output}]}]);
}

/// Exercise both host processes before calling the importer in this process.
#[test]
fn unsupported_animation_encodings_are_owned_errors() {
    use neocogi_scene_contracts::abi::ISceneConverterAbi;
    use neocogi_com_sdk::INcStringAbi;
    for property in ["translation", "rotation", "scale"] {
        let temp = tempfile::tempdir().unwrap();
        let path = write_triangle(temp.path(), None, None, |_, doc, bytes| animation(doc, bytes, property, 5125));
        let destination = path.with_extension("ncb");
        let expected = format!("{property} accessor 4");
        let convert = || {
            Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
                .arg(&path)
                .output()
                .unwrap()
        };
        let result = convert();
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains(&expected));
        assert!(!destination.exists());
        std::fs::write(&destination, b"keep").unwrap();
        assert_eq!(convert().status.code(), Some(1));
        assert_eq!(std::fs::read(&destination).unwrap(), b"keep");
        // A dynamic viewer requires a separately installed Platform even for file errors.
        if cfg!(feature = "static") || std::env::var_os("NEOCOGI_TEST_BACKEND").is_some() {
            let result = Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_brainstem")))
                .arg("--asset")
                .arg(&path)
                .args(["--frames", "1"])
                .output()
                .unwrap();
            assert_eq!(result.status.code(), Some(1), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stderr).contains(&expected), "{result:?}");
        }
        let loader = assembly::staged().files(Files::Convert).unwrap();
        let source = || NcCopyFromBufferOffset::new(0, path.to_str().unwrap().as_bytes());
        let load = loader.load(source()).into_result().unwrap();
        let converter = loader.query::<ISceneConverterAbi>().unwrap();
        let error: Option<ComArc<INcStringAbi>> = converter
            .convert(source(), NcCopyFromBufferOffset::new(0, destination.to_str().unwrap().as_bytes()))
            .into_result()
            .unwrap()
            .into();
        drop(converter);
        drop(loader);
        let scene: Option<ComArc<ISceneAbi>> = load.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let reason = load.diagnostic().into_result().unwrap().to_string().unwrap();
        assert!(reason.contains(&expected));
        assert_eq!(reason, error.unwrap().to_string().unwrap());
        assert_eq!(std::fs::read(destination).unwrap(), b"keep");
    }
}

/// Only an indexed point needs the fallback. Including a second vertex just
/// 2e-8 away must preserve its positive radius through both file providers.
#[test]
fn only_zero_extent_uses_the_camera_fallback() {
    for point in [true, false] {
        accepted(
            |doc, bytes| {
                doc["nodes"][0]["scale"] = json!([1e-8, 1., 1.]);
                // Draw [1, 1, 1] or [0, 1, 1]. Vertex 2 is far away and unused.
                bytes[72..74].copy_from_slice(&u16::from(point).to_le_bytes());
                bytes[76..78].copy_from_slice(&1_u16.to_le_bytes());
            },
            |scene| {
                let info = scene.info().into_result().unwrap();
                assert_eq!(info.center, [if point { 1e-8 } else { 0. }, -1., 0.]);
                assert_eq!(info.radius, if point { 0.001 } else { 1e-8 });
            },
        );
    }
}

/// A far unused vertex remains in the inventory but does not affect the published camera.
#[test]
fn fitted_bounds_follow_indices_and_animation_survives_conversion() {
    for referenced in [false, true] {
        accepted(
            |doc, bytes| {
                crate::triangle_asset::append_outlier(doc, bytes);
                if referenced {
                    bytes[76..78].copy_from_slice(&3_u16.to_le_bytes());
                }
                animation(doc, bytes, "translation", 5126);
            },
            |scene| {
                let info = scene.info().into_result().unwrap();
                assert_eq!(scene.mesh(0).into_result().unwrap().info().into_result().unwrap().vertices, 4);
                if referenced {
                    assert!(info.radius >= 500000.);
                } else {
                    assert_eq!(info.center, [0.; 3]);
                    assert!((info.radius - std::f32::consts::SQRT_2).abs() < 1e-6);
                }
                let mut pose = scene.animation().into_result().unwrap().create_pose().into_result().unwrap();
                pose.sample(1.).into_result().unwrap();
                let mut palette = NcOutputBuffer::new();
                pose.palette(0, palette.output(0, 1)).into_result().unwrap();
                assert_eq!(palette.as_slice()[0].columns[3], [1., 0., 0., 1.]);
            },
        );
    }
}

/// Scalar time, target shape, normalization, counts and storage are independent requirements.
#[test]
fn animation_declarations_precede_both_readers() {
    for (index, field, value) in [
        (3, "type", json!("VEC2")),
        (3, "normalized", json!(true)),
        (3, "count", json!(0)),
        (3, "componentType", json!(5125)),
        (4, "count", json!(1)),
        (4, "type", json!("VEC4")),
        (4, "normalized", json!(true)),
        (4, "byteOffset", json!(4)),
    ] {
        rejected(if index == 3 { "animation input accessor" } else { "translation accessor" }, |doc, bytes| {
            animation(doc, bytes, "translation", 5126);
            doc["accessors"][index][field] = value;
        });
    }
    for (component, width) in [(5120, 1), (5121, 1), (5122, 2), (5123, 2)] {
        let change = |doc: &mut Value, bytes: &mut Vec<u8>| {
            animation(doc, bytes, "rotation", component);
            let mut data = vec![0; 8 * width];
            for end in [4 * width, 8 * width] {
                data[end - 1] = 127;
            }
            let storage = view(doc, bytes, &data);
            doc["accessors"][4]["bufferView"] = json!(storage);
        };
        rejected("rotation accessor", change);
        accepted(
            |doc, bytes| {
                change(doc, bytes);
                doc["accessors"][4]["normalized"] = json!(true);
            },
            |scene| assert_eq!(scene.animation().into_result().unwrap().duration().into_result().unwrap(), 2.),
        );
    }
}

/// A sparse output can use an implicit zero base. A repeated index cannot silently lose a key.
#[test]
fn sparse_animation_keys_are_checked_and_sampled() {
    let sparse = |doc: &mut Value, bytes: &mut Vec<u8>, indices: &[u8]| {
        animation(doc, bytes, "translation", 5126);
        let data = view(doc, bytes, &[2., 0., 0., 4., 0., 0.].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>());
        let storage = view(doc, bytes, indices);
        doc["accessors"][4].as_object_mut().unwrap().remove("bufferView");
        doc["accessors"][4]["sparse"] = json!({"count":indices.len(),"indices":{"bufferView":storage,"componentType":5121},"values":{"bufferView":data}});
    };
    rejected("sparse indices", |doc, bytes| sparse(doc, bytes, &[1, 1]));
    accepted(
        |doc, bytes| sparse(doc, bytes, &[1]),
        |scene| {
            let mut pose = scene.animation().into_result().unwrap().create_pose().into_result().unwrap();
            pose.sample(1.).into_result().unwrap();
            let mut palette = NcOutputBuffer::new();
            pose.palette(0, palette.output(0, 1)).into_result().unwrap();
            assert_eq!(palette.as_slice()[0].columns[3], [1., 0., 0., 1.]);
        },
    );
}

/// Use three keys so time 2 is an exact interior sample, then wrap at time 4.
#[test]
fn rotation_speed_depends_on_orientation_only() {
    for (component, pair, angle) in [
        (5120, vec![0, 0, 0, 127, 0, 0, 90, 90], 90.0_f32),
        (5121, vec![0, 0, 0, 127, 0, 0, 255, 0], 180.),
        (5121, vec![0, 0, 0, 255, 0, 0, 255, 0], 180.),
        (
            5126,
            [0., 0., 0., 1e20, 0., 0., -1e19, -1e19].into_iter().flat_map(f32::to_le_bytes).collect(),
            90.,
        ),
    ] {
        for interpolation in ["LINEAR", "STEP"] {
            accepted(
                |doc, bytes| {
                    let times = view(doc, bytes, &[0., 2., 4.].into_iter().flat_map(f32::to_le_bytes).collect::<Vec<_>>());
                    let values = view(doc, bytes, &[&pair[..], &pair[pair.len() / 2..]].concat());
                    let input = accessor(doc, json!({"bufferView":times,"count":3,"type":"SCALAR","componentType":5126}));
                    let output = accessor(
                        doc,
                        json!({"bufferView":values,"count":3,"type":"VEC4","componentType":component,"normalized":component != 5126}),
                    );
                    doc["animations"] = json!([{"channels":[{"sampler":0,"target":{"node":0,"path":"rotation"}}],"samplers":[{"input":input,"output":output,"interpolation":interpolation}]}]);
                },
                |scene| {
                    let mut pose = scene.animation().into_result().unwrap().create_pose().into_result().unwrap();
                    for time in [0., 0.5, 1., 2., 4.] {
                        pose.sample(time).into_result().unwrap();
                        let mut palette = NcOutputBuffer::new();
                        pose.palette(0, palette.output(0, 1)).into_result().unwrap();
                        let [x, y, _, _] = palette.as_slice()[0].columns[0];
                        let expected = if time == 4. || (interpolation == "STEP" && time < 2.) {
                            0.
                        } else {
                            angle * time / 2.
                        };
                        let error = (y.atan2(x).to_degrees() - expected + 180.).rem_euclid(360.) - 180.;
                        assert!(error.abs() < 0.01, "{component} {interpolation} at {time}: error {error} degrees");
                    }
                },
            );
        }
    }
}

/// Halfway from identity to a half turn about Z, the X axis points along Y.
#[test]
fn float_rotation_preserves_the_interpolated_pose() {
    accepted(
        |doc, bytes| animation(doc, bytes, "rotation", 5126),
        |scene| {
            let mut pose = scene.animation().into_result().unwrap().create_pose().into_result().unwrap();
            pose.sample(1.).into_result().unwrap();
            let mut palette = NcOutputBuffer::new();
            pose.palette(0, palette.output(0, 1)).into_result().unwrap();
            for (value, want) in palette.as_slice()[0].columns[0].into_iter().zip([0., 1., 0., 0.]) {
                assert!((value - want).abs() < 1e-6);
            }
        },
    );
}
