//! Synthetic, offline fixtures exercise actual accessor readers and skin/animation resolution.
use super::*;
use serde_json::{Value, json};

/// Fixture buffers use little-endian scalar encoding.
fn floats(bytes: &mut Vec<u8>, values: impl IntoIterator<Item = f32>) {
    bytes.extend(values.into_iter().flat_map(f32::to_le_bytes));
}

/// A complete tiny triangle with a mesh, child joint, parent joint and animated translation.
/// Node indices deliberately put the child before its parent.
fn fixture(change: impl FnOnce(&mut Value, &mut Vec<u8>)) -> Result<Scene> {
    let mut bytes = Vec::new();
    let mut views = Vec::new();
    let mut accessors = Vec::new();
    let mut add = |values: &[f32], count: usize, shape: &str| {
        let offset = bytes.len();
        floats(&mut bytes, values.iter().copied());
        let index = accessors.len();
        views.push(json!({"buffer":0,"byteOffset":offset,"byteLength":values.len()*4}));
        accessors.push(json!({"bufferView":index,"componentType":5126,"count":count,"type":shape}));
        index
    };
    let positions = add(&[0., 0., 0., 1., 0., 0., 0., 1., 0.], 3, "VEC3");
    let normals = add(&[0., 0., 1., 0., 0., 1., 0., 0., 1.], 3, "VEC3");
    let weights = add(&[2., 0., 0., 0., 2., 0., 0., 0., 2., 0., 0., 0.], 3, "VEC4");
    let times = add(&[0., 2.], 2, "SCALAR");
    let translations = add(&[0., 0., 0., 4., 0., 0.], 2, "VEC3");
    let index_offset = bytes.len();
    bytes.extend([0_u16, 1, 2].into_iter().flat_map(u16::to_le_bytes));
    bytes.extend([0; 2]);
    let index_view = views.len();
    views.push(json!({"buffer":0,"byteOffset":index_offset,"byteLength":6}));
    let indices = accessors.len();
    accessors.push(json!({"bufferView":index_view,"componentType":5123,"count":3,"type":"SCALAR"}));
    let joint_offset = bytes.len();
    bytes.extend([0_u16; 12].into_iter().flat_map(u16::to_le_bytes));
    let joint_view = views.len();
    views.push(json!({"buffer":0,"byteOffset":joint_offset,"byteLength":24}));
    let joints = accessors.len();
    accessors.push(json!({"bufferView":joint_view,"componentType":5123,"count":3,"type":"VEC4"}));
    accessors[positions]["min"] = json!([0., 0., 0.]);
    accessors[positions]["max"] = json!([1., 1., 0.]);
    let mut document = json!({
        "asset":{"version":"2.0"},"scene":0,"scenes":[{"nodes":[0,2]}],
        "nodes":[{"mesh":0,"skin":0,"translation":[100.,0.,0.]},{"translation":[0.,3.,0.]},{"children":[1]}],
        "meshes":[{"primitives":[{"attributes":{"POSITION":positions,"NORMAL":normals,"JOINTS_0":joints,"WEIGHTS_0":weights},"indices":indices}]}],
        "skins":[{"joints":[1]}],
        "animations":[{"channels":[{"sampler":0,"target":{"node":2,"path":"translation"}}],"samplers":[{"input":times,"output":translations}]}],
        "buffers":[{"byteLength":bytes.len()}],"bufferViews":views,"accessors":accessors
    });
    change(&mut document, &mut bytes);
    let parsed = gltf::Gltf::from_slice(&serde_json::to_vec(&document).unwrap()).map_err(|e| e.to_string())?;
    import(parsed.document, vec![bytes], vec![])
}

/// Checks parent ordering, weight normalization, absent inverse binds and skin-space ownership.
#[test]
fn samples_hierarchy_and_skin_without_double_mesh_transform() {
    let mut scene = fixture(|_, _| {}).unwrap();
    scene.primitives[0].indices.extend([2, 1, 0]);
    assert_eq!(scene.primitives.len(), 1);
    assert_eq!(scene.primitives[0].vertices[0].weights, [1., 0., 0., 0.]);
    let pose = scene.rig.pose(1.0);
    let palette = scene.rig.palette(scene.primitives[0].binding, &pose);
    assert_eq!(palette[0].col[3].x, 2.0);
    assert_eq!(palette[0].col[3].y, 3.0);
    assert_eq!(scene.rig.pose(3.0)[1].col[3].x, 2.0);
    assert_eq!(scene.rig.pose(2.0)[1].col[3].x, 0.0);
    let (center, radius) = ValidatedScene::new(scene).unwrap().bounds();
    assert_eq!(center, [0.5, 3.5, 0.0]);
    assert!((radius - 0.5_f32.sqrt()).abs() < 1e-6);
}

/// Rigid geometry uses its own world matrix, while STEP holds its previous key.
#[test]
fn rigid_nodes_and_step_animation_keep_authored_semantics() {
    let scene = fixture(|doc, _| {
        doc["nodes"][0].as_object_mut().unwrap().remove("skin");
        doc["animations"][0]["samplers"][0]["interpolation"] = json!("STEP");
    })
    .unwrap();
    assert_eq!(scene.rig.palette(scene.primitives[0].binding, &scene.rig.pose(1.0))[0].col[3].x, 100.0);
    assert_eq!(scene.rig.pose(1.0)[1].col[3].x, 0.0);
}

/// Exercises real translation and scale accessor values that overflow narrow subtraction.
#[test]
fn extreme_vector_keys_keep_representable_clamped_and_interior_poses() {
    let amplitude = 3e38_f32;
    for property in ["translation", "scale"] {
        for interpolation in ["LINEAR", "STEP"] {
            let scene = fixture(|doc, bytes| {
                doc["animations"][0]["channels"][0]["target"]["path"] = json!(property);
                doc["animations"][0]["samplers"][0]["interpolation"] = json!(interpolation);
                // A separate channel extends the loop so the primary track's
                // last key and both clamped regions can be sampled by Scene::pose.
                let time_offset = doc["bufferViews"][3]["byteOffset"].as_u64().unwrap() as usize;
                bytes[time_offset..time_offset + 4].copy_from_slice(&0.5_f32.to_le_bytes());
                bytes[time_offset + 4..time_offset + 8].copy_from_slice(&2.5_f32.to_le_bytes());
                let clip_times = doc["accessors"].as_array().unwrap().len();
                let view = doc["bufferViews"].as_array().unwrap().len();
                doc["bufferViews"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"buffer":0,"byteOffset":bytes.len(),"byteLength":8}));
                floats(bytes, [0., 4.]);
                doc["buffers"][0]["byteLength"] = json!(bytes.len());
                doc["accessors"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"bufferView":view,"componentType":5126,"count":2,"type":"SCALAR"}));
                doc["animations"][0]["channels"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"sampler":1,"target":{"node":0,"path":"translation"}}));
                doc["animations"][0]["samplers"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({"input":clip_times,"output":4}));
                let offset = doc["bufferViews"][4]["byteOffset"].as_u64().unwrap() as usize;
                let keys = [-amplitude, 1., 1., amplitude, 1., 1.];
                for (destination, value) in bytes[offset..].as_chunks_mut::<4>().0.iter_mut().zip(keys) {
                    destination.copy_from_slice(&value.to_le_bytes());
                }
            })
            .unwrap();
            let x = |time| {
                let world = scene.rig.pose(time);
                let [x_axis, y_axis, z_axis, origin] = world[2].col;
                assert!(
                    [x_axis, y_axis, z_axis, origin]
                        .iter()
                        .all(|column| column.to_array().iter().all(|v| v.is_finite()))
                );
                if property == "scale" { x_axis.x } else { origin.x }
            };
            for endpoint in [0., 0.5, 4., f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(x(endpoint), -amplitude);
            }
            assert_eq!(x(2.5), amplitude);
            assert_eq!(x(3.), amplitude);
            if interpolation == "STEP" {
                assert_eq!(x(1.5), -amplitude);
            } else {
                assert_eq!(x(1.), -amplitude / 2.);
                assert_eq!(x(1.5), 0.);
                assert_eq!(x(2.), amplitude / 2.);
            }
        }
    }
}

/// Both numberings of a deep forest produce the same indexed world transforms.
#[test]
fn deep_hierarchy_is_iterative_and_rejects_detached_cycles() {
    const COUNT: usize = 2048;
    let build = |reverse, detached_cycle| {
        fixture(|doc, _| {
            let index = |position| if reverse { COUNT - 1 - position } else { position };
            let nodes = doc["nodes"].as_array_mut().unwrap();
            let start = nodes.len();
            nodes.resize(start + COUNT, json!({"translation": [1., 0., 0.]}));
            for position in 0..COUNT - 1 {
                nodes[start + index(position)]["children"] = json!([start + index(position + 1)]);
            }
            if detached_cycle {
                nodes[start + index(COUNT - 1)]["children"] = json!([start + index(0)]);
            }
        })
    };
    let forward = build(false, false).unwrap().rig.pose(1.0);
    let reverse = build(true, false).unwrap().rig.pose(1.0);
    let columns = |matrix: &Mat4f| matrix.col.map(|column| column.to_array());
    for (a, b) in forward[..3].iter().zip(&reverse[..3]) {
        assert_eq!(columns(a), columns(b));
    }
    for (position, (a, b)) in forward[3..].iter().zip(reverse[3..].iter().rev()).enumerate() {
        assert_eq!(columns(a), columns(b));
        assert_eq!(a.col[3].x, (position + 1) as f32);
    }
    assert_eq!(build(true, true).err().as_deref(), Some("cyclic node hierarchy"));
}

/// Each unsupported or inconsistent boundary fails before any native resource is created.
#[test]
fn rejects_unsupported_and_inconsistent_inputs() {
    assert!(fixture(|d, _| d["meshes"][0]["primitives"][0]["mode"] = json!(1)).is_err());
    assert!(fixture(|d, _| d["accessors"][1]["count"] = json!(2)).is_err());
    assert!(
        fixture(|d, _| {
            d["meshes"][0]["primitives"][0]["attributes"].as_object_mut().unwrap().remove("JOINTS_0");
        })
        .is_err()
    );
    assert!(fixture(|d, _| d["animations"][0]["samplers"][0]["interpolation"] = json!("CUBICSPLINE")).is_err());
    assert!(
        fixture(|d, b| {
            let offset = d["bufferViews"][3]["byteOffset"].as_u64().unwrap() as usize;
            b[offset + 4..offset + 8].copy_from_slice(&0_f32.to_le_bytes());
        })
        .is_err()
    );
    assert!(
        fixture(|d, b| {
            let offset = d["bufferViews"][6]["byteOffset"].as_u64().unwrap() as usize;
            b[offset..offset + 2].copy_from_slice(&1_u16.to_le_bytes());
        })
        .is_err()
    );
    assert!(
        fixture(|d, b| {
            let offset = d["bufferViews"][5]["byteOffset"].as_u64().unwrap() as usize;
            b[offset..offset + 2].copy_from_slice(&3_u16.to_le_bytes());
        })
        .is_err()
    );
    assert!(fixture(|d, _| d["nodes"][1]["children"] = json!([2])).is_err());
}

/// Bounds remain finite when the radius fits f32 but the old squared-distance sum would overflow.
#[test]
fn large_scene_bounds_use_a_representable_radius() {
    let mut scene = fixture(|_, _| {}).unwrap();
    for vertex in &mut scene.primitives[0].vertices {
        vertex.position = [1e30 + vertex.position[0] * 1e25, -1e30 + vertex.position[1] * 1e25, 0.];
    }
    let positions: Vec<_> = scene.primitives[0].vertices.iter().map(|v| v.position).collect();
    let (center, radius) = ValidatedScene::new(scene).unwrap().bounds();
    assert!(center.iter().all(|v| v.is_finite()) && radius.is_finite() && radius > 1e24);
    for position in positions {
        let distance = position
            .into_iter()
            .zip(center)
            .map(|(v, c)| (f64::from(v) - f64::from(c)).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(distance <= f64::from(radius) * 1.02);
    }
}

/// Rounding a very narrow large box's center onto an edge must not collapse the camera sphere.
#[test]
fn adjacent_large_coordinates_remain_inside_the_camera_sphere() {
    let mut scene = fixture(|_, _| {}).unwrap();
    let low = f32::from_bits(1e30_f32.to_bits() | 1);
    let high = f32::from_bits(low.to_bits() + 1);
    for (vertex, [x, y]) in scene.primitives[0].vertices.iter_mut().zip([[low, low], [high, low], [low, high]]) {
        vertex.position = [x, y, 0.];
    }
    let positions: Vec<_> = scene.primitives[0].vertices.iter().map(|v| v.position).collect();
    let (center, radius) = ValidatedScene::new(scene).unwrap().bounds();
    assert!(radius.is_finite() && radius >= (high - low) * 1.4);
    for position in positions {
        let distance = position
            .into_iter()
            .zip(center)
            .map(|(v, c)| (f64::from(v) - f64::from(c)).powi(2))
            .sum::<f64>()
            .sqrt();
        assert!(distance <= f64::from(radius) * 1.000001);
    }
}

/// Explicit asset acceptance runs after the pinned download; ordinary tests stay offline.
#[test]
#[ignore = "requires cargo xtask fetch-gltf-examples"]
fn pinned_assets_import_and_brainstem_deforms() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../native/gltf/assets");
    let helmet = load(&directory.join("DamagedHelmet.glb")).unwrap();
    assert_eq!(helmet.primitives.len(), 1);
    assert_eq!(helmet.rig.duration, 0.0);
    assert!(helmet.materials[0].images.iter().all(|slot| matches!(slot, ImageSlot::Image(_))));
    let brainstem = load(&directory.join("BrainStem.glb")).unwrap();
    assert_eq!(brainstem.rig.skins[0].joints.len(), 18);
    assert!(brainstem.rig.duration > 0.0);
    assert!(brainstem.primitives.iter().all(|p| p.binding.skin.is_some()));
    let start = brainstem.rig.pose(0.0);
    let later = brainstem.rig.pose(brainstem.rig.duration * 0.37);
    assert!(
        brainstem.rig.skins[0]
            .joints
            .iter()
            .any(|j| { start[*j].to_cols_array() != later[*j].to_cols_array() })
    );
}

/// Generated COM calls must honor partial ranges and expose no stale values after rejection.
#[test]
fn borrowed_mesh_streams_validate_ranges_and_indices() {
    use neocogi_com_sdk::{NcOutputBuffer, NC_E_OUT_OF_RANGE};
    let scene = neocogi_scene_runtime::publish(ValidatedScene::new(fixture(|_, _| {}).unwrap()).unwrap()).unwrap();
    let info = scene.info().into_result().unwrap();
    assert_eq!(info.meshes, 1);
    assert_eq!(scene.mesh(info.meshes).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    assert_eq!(scene.image(info.images).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    assert_eq!(scene.material(info.materials).into_result().err(), Some(NC_E_OUT_OF_RANGE));
    let mesh = scene.mesh(0).into_result().unwrap();
    assert_eq!(mesh.info().into_result().unwrap().joints, 1);
    let mut indices = NcOutputBuffer::new();
    mesh.indices(indices.output(1, 2)).into_result().unwrap();
    assert_eq!(indices.as_slice(), &[1, 2]);
    for offset in [2, u64::MAX] {
        assert!(mesh.indices(indices.output(offset, 2)).into_result().is_err());
        assert!(indices.is_empty());
    }
    mesh.indices(indices.output(3, 0)).into_result().unwrap();
    let mut vertices = NcOutputBuffer::new();
    mesh.vertices(vertices.output(1, 1)).into_result().unwrap();
    assert_eq!(vertices.as_slice()[0].position, [1., 0., 0.]);
}

/// Exclusive samplers advance independently after both of their parent owners drop.
#[test]
fn sampled_poses_outlive_all_scene_owners() {
    use neocogi_com_sdk::{NcOutputBuffer, NC_E_OUT_OF_RANGE};
    let scene = neocogi_scene_runtime::publish(ValidatedScene::new(fixture(|_, _| {}).unwrap()).unwrap()).unwrap();
    let animation = scene.animation().into_result().unwrap();
    drop(scene);
    assert_eq!(animation.duration().into_result().unwrap(), 2.);
    let mut moving = animation.create_pose().into_result().unwrap();
    let rest = animation.create_pose().into_result().unwrap();
    drop(animation);
    let mut matrices = NcOutputBuffer::new();
    moving.sample(1.).into_result().unwrap();
    moving.palette(0, matrices.output(0, 1)).into_result().unwrap();
    assert_eq!(matrices.as_slice()[0].columns[3], [2., 3., 0., 1.]);
    rest.palette(0, matrices.output(0, 1)).into_result().unwrap();
    assert_eq!(matrices.as_slice()[0].columns[3], [0., 3., 0., 1.]);
    assert_eq!(moving.palette(1, matrices.output(0, 1)).into_result(), Err(NC_E_OUT_OF_RANGE));
    assert!(matrices.is_empty());
    assert_eq!(moving.palette(0, matrices.output(1, 1)).into_result(), Err(NC_E_OUT_OF_RANGE));
    moving.sample(f32::NAN).into_result().unwrap();
    moving.palette(0, matrices.output(0, 1)).into_result().unwrap();
    assert_eq!(matrices.as_slice()[0].columns[3], [0., 3., 0., 1.]);
}

/// Typed deserialization verifies shape. Recheck all references and numerical
/// invariants independently before either provider publishes callable objects.
#[test]
fn invalid_scene_relationships_reject_before_sampling() {
    let reject = |mutate: fn(&mut Scene)| {
        let mut scene = fixture(|_, _| {}).unwrap();
        mutate(&mut scene);
        assert!(ValidatedScene::new(scene).is_err());
    };
    reject(|s| s.rig.order[0] = usize::MAX);
    reject(|s| s.rig.order[1] = s.rig.order[0]);
    reject(|s| s.rig.nodes[0].parent = Some(0));
    reject(|s| s.rig.skins[0].joints[0] = usize::MAX);
    reject(|s| s.rig.skins[0].inverse_bind.clear());
    reject(|s| s.rig.channels[0].times.clear());
    reject(|s| s.rig.channels[0].times[0] = f32::NAN);
    reject(|s| s.rig.channels[0].node = usize::MAX);
    reject(|s| s.rig.duration = f32::INFINITY);
    reject(|s| s.primitives[0].binding.skin = Some(usize::MAX));
    reject(|s| s.primitives[0].binding.node = usize::MAX);
    reject(|s| s.primitives[0].indices[0] = u32::MAX);
    // Even a vertex excluded from the draw must pass numeric validation.
    reject(|s| {
        s.primitives[0].indices[0] = 1;
        s.primitives[0].vertices[0].weights = [0.; 4];
    });
    reject(|s| s.primitives[0].vertices[0].joints[0] = u32::MAX);
    reject(|s| s.primitives[0].material = usize::MAX);
    reject(|s| s.materials[0].images[0] = ImageSlot::Image(0));
    reject(|s| {
        s.images.push(Image {
            width: u32::MAX,
            height: u32::MAX,
            pixels: vec![1],
        })
    });
}

/// Embedded data and local resources are the only supported URI families.
#[test]
fn encoded_image_uri_is_exact_and_failures_are_owned() {
    let base = Path::new(".");
    assert_eq!(read_uri(base, "data:image/png;base64,AAECAwQ=", "image").unwrap(), [0, 1, 2, 3, 4]);
    for invalid in ["data:malformed", "data:image/png;base64,***", "https://invalid.example/texture.jpg", "%ff.png"] {
        assert!(read_uri(base, invalid, "image").is_err());
    }
}

/// Exercise resolution without touching the filesystem, including references
/// that would silently discard the scene parent if passed straight to join().
#[test]
fn local_uris_have_one_base_and_one_decoding_step() {
    let base = Path::new(if cfg!(windows) { "C:/assets" } else { "/assets" });
    for kind in ["image", "buffer"] {
        let resolve = |uri: &str| resolve_local_uri(base, uri, kind);
        for (uri, leaf) in [("mesh.bin", "mesh.bin"), ("../maps/a%20b", "../maps/a b"), ("a%2520b", "a%20b")] {
            assert_eq!(resolve(uri).unwrap(), base.join(leaf));
        }
        for uri in [
            "",
            "file:",
            "file:mesh.bin",
            "file:%2Fmesh.bin",
            "file://",
            "file://localhost",
            "file://host/a",
            "file://localhost:1/a",
            "file://me@localhost/a",
            "file://%6cocalhost/a",
            "file:////host/a",
            "//host/a",
            "%2Fmesh.bin",
            "file:/%2Fhost/a",
            "ftp://host/a",
            "bad%00uri",
            "%FF",
        ] {
            assert!(resolve(uri).is_err(), "{kind} {uri}");
        }
        let root = if cfg!(windows) { "/C:/dir" } else { "/dir" };
        let path = Path::new(if cfg!(windows) { "C:/dir/a b" } else { "/dir/a b" });
        for prefix in ["file:", "file://", "file://LOCALHOST"] {
            assert_eq!(resolve(&format!("{prefix}{root}/a%20b")).unwrap(), path);
        }
        #[cfg(unix)]
        assert_eq!(resolve("/dir/a%20b").unwrap(), path);
        #[cfg(windows)]
        for uri in [
            "C:foo",
            "C%3Afoo",
            "%5cfoo",
            "/foo",
            "file:/foo",
            "file:C:/a",
            "file:///C:foo",
            "%5C%5Chost%5Cshare",
            "%5C%5C?%5CC%3A%5Ca",
        ] {
            assert!(resolve(uri).is_err(), "{kind} {uri}");
        }
    }
}

/// Reject malformed envelopes before gltf subtracts its header length.
#[test]
fn binary_chunks_must_exhaust_the_container() {
    let mut bytes = b"glTF\x02\0\0\0\x24\0\0\0\x04\0\0\0JSON{}  \x04\0\0\0BIN\0abc\0".to_vec();
    check_container(&bytes).unwrap();
    for end in 4..bytes.len() {
        assert!(check_container(&bytes[..end]).is_err());
    }
    for (at, value) in [(8, 0u32), (8, 11), (12, 3), (12, u32::MAX - 3), (24, 8)] {
        let mut bad = bytes.clone();
        bad[at..at + 4].copy_from_slice(&value.to_le_bytes());
        assert!(check_container(&bad).is_err());
    }
    bytes.extend([0; 8]);
    bytes[8] = 44;
    assert!(check_container(&bytes).is_err());
}
