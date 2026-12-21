//! Example-owned glTF scene data. Import/animation never becomes a renderer contract.
//!
//! The viewer supports the two pinned core assets, not arbitrary glTF extensions: indexed
//! triangles, normals, UV0, four joint influences, opaque materials and LINEAR/STEP TRS.
//! Unsupported topology, morphing and animation interpolation fail explicitly.

use std::path::Path;
use neocogi_scene_runtime::scene::*;
use neocogi_scene_contracts::{
    MAX_JOINTS,
    abi::{Vertex, Material, ImageSlot},
};
use rs_math3d::Mat4f;

/// File diagnostics belong to the individual load.
type Result<T> = std::result::Result<T, String>;

/// Preserve a missing texture independently of the first image at index zero.
fn slot(index: Option<usize>) -> Result<ImageSlot> {
    match index {
        None => Ok(ImageSlot::Empty),
        Some(index) => Ok(ImageSlot::Image(index.try_into().map_err(|_| "image index exceeds scene ABI")?)),
    }
}

/// Preserve the source bytes for the converter. Normal loading drops them
/// before handing the scene to the caller.
pub fn load(path: &Path) -> Result<Scene> {
    read(path).map(|(scene, _)| scene)
}

/// Both entry points resolve the same source buffers and texture indices.
/// Embedded image views exclude GLB alignment padding. External and data URIs
/// retain the complete original compressed stream, including alpha in PNG.
pub fn read(path: &Path) -> Result<(Scene, Vec<Vec<u8>>)> {
    let base = path.parent().unwrap_or_else(|| Path::new("."));
    let problem = |error: gltf::Error| format!("{}: {error}; fetch samples with cargo tools fetch-gltf-examples", path.display());
    let gltf::Gltf { document, blob } = gltf::Gltf::open(path).map_err(problem)?;
    let buffers = gltf::import_buffers(&document, Some(base), blob).map_err(problem)?;
    let sources = document
        .images()
        .map(|image| match image.source() {
            gltf::image::Source::View { view, .. } => {
                let end = view.offset().checked_add(view.length()).ok_or("texture view overflow")?;
                buffers
                    .get(view.buffer().index())
                    .and_then(|b| b.0.get(view.offset()..end))
                    .map(<[u8]>::to_vec)
                    .ok_or_else(|| "texture view exceeds source buffer".into())
            }
            gltf::image::Source::Uri { uri, .. } => read_image_uri(base, uri),
        })
        .collect::<Result<Vec<_>>>()?;
    let images = neocogi_scene_runtime::archive::decode_images(&sources)?;
    Ok((import(document, buffers, images)?, sources))
}

/// Match the local-file and base64 input forms supported by the glTF importer.
/// Read each image once so the archive and validation always use identical data.
fn read_image_uri(base: &Path, uri: &str) -> Result<Vec<u8>> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (_, payload) = data.split_once(";base64,").ok_or("expected a base64 image data URI")?;
        return base64::decode(payload).map_err(|error| error.to_string());
    }
    let path = if let Some(file) = uri.strip_prefix("file://").or_else(|| uri.strip_prefix("file:")) {
        std::path::PathBuf::from(file)
    } else if uri.contains(':') {
        return Err("unsupported image URI scheme".into());
    } else {
        base.join(urlencoding::decode(uri).map_err(|e| e.to_string())?.as_ref())
    };
    std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))
}

/// Resolves supported file semantics into owned example data before GPU allocation.
fn import(document: gltf::Document, buffers: Vec<gltf::buffer::Data>, images: Vec<Image>) -> Result<Scene> {
    if document.extensions_required().next().is_some() {
        return Err("required glTF extensions are unsupported by these examples".into());
    }
    let data = |buffer: gltf::Buffer<'_>| buffers.get(buffer.index()).map(|data| data.0.as_slice());
    let mut nodes: Vec<_> = document
        .nodes()
        .map(|node| {
            let (translation, [x, y, z, w], scale) = node.transform().decomposed();
            Node {
                parent: None,
                rest: Transform {
                    translation,
                    rotation: [x, y, z, w],
                    scale,
                },
                matrix: match node.transform() {
                    gltf::scene::Transform::Matrix { matrix } => Some(matrix),
                    gltf::scene::Transform::Decomposed { .. } => None,
                },
            }
        })
        .collect();
    for node in document.nodes() {
        for child in node.children() {
            if nodes[child.index()].parent.replace(node.index()).is_some() {
                return Err("a node has multiple parents".into());
            }
        }
    }
    let mut order = Vec::with_capacity(nodes.len());
    let mut pending: Vec<_> = document.nodes().filter(|node| nodes[node.index()].parent.is_none()).collect();
    while let Some(node) = pending.pop() {
        order.push(node.index());
        pending.extend(node.children());
    }
    // Each child has one parent at most. Root traversal therefore visits each
    // reachable node once, and any remaining component must contain a cycle.
    if order.len() != nodes.len() {
        return Err("cyclic node hierarchy".into());
    }
    let skins: Vec<_> = document
        .skins()
        .map(|skin| {
            let joints: Vec<_> = skin.joints().map(|node| node.index()).collect();
            if joints.is_empty() || joints.len() > MAX_JOINTS {
                return Err("skin must contain 1..=64 joints".into());
            }
            let inverse_bind: Vec<_> = skin
                .reader(data)
                .read_inverse_bind_matrices()
                .map(|values| values.collect())
                .unwrap_or_else(|| vec![Mat4f::identity().col.map(|v| v.to_array()); joints.len()]);
            if inverse_bind.len() != joints.len() {
                return Err("inverse bind matrix count differs from joint count".into());
            }
            Ok(Skin { joints, inverse_bind })
        })
        .collect::<Result<_>>()?;
    let mut materials = document
        .materials()
        .map(|material| {
            if material.alpha_mode() != gltf::material::AlphaMode::Opaque {
                return Err("only opaque sample materials are supported".into());
            }
            let pbr = material.pbr_metallic_roughness();
            let base = pbr.base_color_texture();
            let mr = pbr.metallic_roughness_texture();
            let normal = material.normal_texture();
            let emissive = material.emissive_texture();
            let occlusion = material.occlusion_texture();
            if base.as_ref().is_some_and(|t| t.tex_coord() != 0)
                || mr.as_ref().is_some_and(|t| t.tex_coord() != 0)
                || normal.as_ref().is_some_and(|t| t.tex_coord() != 0)
                || emissive.as_ref().is_some_and(|t| t.tex_coord() != 0)
                || occlusion.as_ref().is_some_and(|t| t.tex_coord() != 0)
            {
                return Err("only TEXCOORD_0 is supported".into());
            }
            Ok(Material {
                double_sided: material.double_sided(),
                base: pbr.base_color_factor(),
                emissive: material.emissive_factor(),
                metal_rough: [pbr.metallic_factor(), pbr.roughness_factor()],
                normal_scale: normal.as_ref().map_or(1.0, |t| t.scale()),
                occlusion: slot(occlusion.as_ref().map(|t| t.texture().source().index()))?,
                occlusion_strength: occlusion.as_ref().map_or(1.0, |t| t.strength()),
                images: [
                    slot(base.map(|t| t.texture().source().index()))?,
                    slot(mr.map(|t| t.texture().source().index()))?,
                    slot(normal.map(|t| t.texture().source().index()))?,
                    slot(emissive.map(|t| t.texture().source().index()))?,
                ],
            })
        })
        .collect::<Result<Vec<_>>>()?;
    materials.push(Material {
        double_sided: false,
        base: [1.0; 4],
        emissive: [0.0; 3],
        metal_rough: [1.0; 2],
        normal_scale: 1.0,
        images: [ImageSlot::Empty; 4],
        occlusion: ImageSlot::Empty,
        occlusion_strength: 1.0,
    });
    let scene = document.default_scene().or_else(|| document.scenes().next()).ok_or("glTF has no scene")?;
    let mut stack: Vec<_> = scene.nodes().collect();
    let mut primitives = Vec::new();
    while let Some(node) = stack.pop() {
        stack.extend(node.children());
        let Some(mesh) = node.mesh() else { continue };
        for primitive in mesh.primitives() {
            if primitive.mode() != gltf::mesh::Mode::Triangles || primitive.morph_targets().next().is_some() {
                return Err("examples require triangle lists without morph targets".into());
            }
            let reader = primitive.reader(data);
            let positions: Vec<_> = reader.read_positions().ok_or("primitive lacks POSITION")?.collect();
            let normals: Vec<_> = reader.read_normals().ok_or("primitive lacks NORMAL")?.collect();
            let uvs: Vec<_> = reader
                .read_tex_coords(0)
                .map(|v| v.into_f32().collect())
                .unwrap_or_else(|| vec![[0.0; 2]; positions.len()]);
            let skin = node.skin().map(|skin| skin.index());
            let joints: Vec<_> = reader
                .read_joints(0)
                .map(|v| v.into_u16().map(|v| v.map(u32::from)).collect())
                .unwrap_or_else(|| if skin.is_none() { vec![[0; 4]; positions.len()] } else { vec![] });
            let weights: Vec<_> = reader.read_weights(0).map(|v| v.into_f32().collect()).unwrap_or_else(|| {
                if skin.is_none() {
                    vec![[1.0, 0.0, 0.0, 0.0]; positions.len()]
                } else {
                    vec![]
                }
            });
            let count = positions.len();
            if count == 0 || [normals.len(), uvs.len(), joints.len(), weights.len()].iter().any(|len| *len != count) {
                return Err("missing or mismatched vertex attributes".into());
            }
            let mut vertices = Vec::with_capacity(count);
            for i in 0..count {
                let mut weights = weights[i];
                let sum: f32 = weights.iter().sum();
                let joint_count = skin.map_or(1, |index| skins[index].joints.len());
                if !sum.is_finite()
                    || sum <= 0.0
                    || weights.iter().any(|w| !w.is_finite() || *w < 0.0)
                    || joints[i].iter().any(|j| *j as usize >= joint_count)
                    || positions[i].iter().chain(normals[i].iter()).chain(uvs[i].iter()).any(|v| !v.is_finite())
                {
                    return Err("invalid vertex, joint index or skin weight".into());
                }
                weights.iter_mut().for_each(|w| *w /= sum);
                vertices.push(Vertex {
                    position: positions[i],
                    normal: normals[i],
                    uv: uvs[i],
                    joints: joints[i],
                    weights,
                });
            }
            let indices: Vec<_> = reader.read_indices().ok_or("examples require indexed geometry")?.into_u32().collect();
            if indices.is_empty() || indices.len() % 3 != 0 || indices.iter().any(|i| *i as usize >= count) {
                return Err("invalid triangle index list".into());
            }
            primitives.push(Primitive {
                binding: Binding { node: node.index(), skin },
                material: primitive.material().index().unwrap_or(materials.len() - 1),
                vertices,
                indices,
            });
        }
    }
    if primitives.is_empty() {
        return Err("selected scene contains no meshes".into());
    }
    let mut channels = Vec::new();
    let mut duration: f32 = 0.0;
    if let Some(animation) = document.animations().next() {
        for channel in animation.channels() {
            let node = channel.target().node().index();
            if nodes[node].matrix.is_some() {
                return Err("animation targets a matrix node".into());
            }
            let step = match channel.sampler().interpolation() {
                gltf::animation::Interpolation::Linear => false,
                gltf::animation::Interpolation::Step => true,
                gltf::animation::Interpolation::CubicSpline => return Err("CUBICSPLINE animation is unsupported".into()),
            };
            let reader = channel.reader(data);
            let times: Vec<_> = reader.read_inputs().ok_or("animation lacks input keys")?.collect();
            if times.is_empty() || times.iter().any(|t| !t.is_finite() || *t < 0.0) || times.windows(2).any(|v| v[0] >= v[1]) {
                return Err("animation times must be finite and strictly increasing".into());
            }
            use gltf::animation::util::ReadOutputs;
            let values = match reader.read_outputs().ok_or("animation lacks output keys")? {
                ReadOutputs::Translations(v) => Values::Translation(v.collect()),
                ReadOutputs::Rotations(v) => Values::Rotation(v.into_f32().collect()),
                ReadOutputs::Scales(v) => Values::Scale(v.collect()),
                ReadOutputs::MorphTargetWeights(_) => return Err("morph animation is unsupported".into()),
            };
            let valid = match &values {
                Values::Translation(v) | Values::Scale(v) => v.len() == times.len() && v.iter().flatten().all(|v| v.is_finite()),
                Values::Rotation(v) => v.len() == times.len() && v.iter().all(|q| rotation(*q).checked_length().is_ok_and(|length| length > 1e-6)),
            };
            if !valid {
                return Err("invalid animation output keys".into());
            }
            duration = duration.max(*times.last().unwrap());
            channels.push(Channel { node, times, values, step });
        }
    }
    Ok(Scene {
        primitives,
        materials,
        images,
        rig: Rig { nodes, order, skins, channels, duration },
    })
}
#[cfg(test)]
#[path = "scene_tests.rs"]
mod tests;
