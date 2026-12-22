//! Example-owned glTF scene data. Import/animation never becomes a renderer contract.
//!
//! The viewer supports the two pinned core assets, not arbitrary glTF extensions: indexed
//! triangles, normals, UV0, four joint influences, opaque materials and LINEAR/STEP TRS.
//! Unsupported topology, morphing and animation interpolation fail explicitly.

mod accessors;
use accessors::Field;
use neocogi_scene_contracts::diagnostic;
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
    let problem = |error: gltf::Error| {
        diagnostic(format_args!(
            "read glTF: {error} ({}) • fetch samples with cargo tools fetch-gltf-examples",
            path.display()
        ))
    };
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
    std::fs::read(&path).map_err(|error| diagnostic(format_args!("read image: {error} ({})", path.display())))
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
            let inverse_bind = match skin.inverse_bind_matrices() {
                Some(accessor) => Field::InverseBind
                    .read(accessor, joints.len(), &buffers, || skin.reader(data).read_inverse_bind_matrices())
                    .map_err(|reason| format!("skin {}: {reason}", skin.index()))?,
                None => vec![Mat4f::identity().col.map(|v| v.to_array()); joints.len()],
            };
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
            let skin = node.skin().map(|skin| skin.index());
            let (vertices, indices) = geometry(&primitive, skin.map(|index| skins[index].joints.len()), &buffers)
                .map_err(|reason| format!("mesh {} primitive {}: {reason}", mesh.index(), primitive.index()))?;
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
            use gltf::animation::{Property, util::ReadOutputs};
            let output = match channel.target().property() {
                Property::Translation => Field::Translation,
                Property::Rotation => Field::Rotation,
                Property::Scale => Field::Scale,
                Property::MorphTargetWeights => return Err("morph animation is unsupported".into()),
            };
            // The glTF reader assumes legal encodings, including dispatch on rotation
            // component type. Equal byte widths alone do not distinguish integers from floats.
            let sampler = channel.sampler();
            let count = sampler.input().count();
            Field::Time.check(&sampler.input(), count, &buffers)?;
            output.check(&sampler.output(), count, &buffers)?;
            let reader = channel.reader(data);
            let times: Vec<_> = reader.read_inputs().ok_or("animation lacks input keys")?.collect();
            if times.len() != count {
                return Err("decoded animation input count differs from declaration".into());
            }
            let values = match reader.read_outputs().ok_or("animation lacks output keys")? {
                ReadOutputs::Translations(v) => Values::Translation(v.collect()),
                ReadOutputs::Rotations(v) => Values::Rotation(v.into_f32().collect()),
                ReadOutputs::Scales(v) => Values::Scale(v.collect()),
                ReadOutputs::MorphTargetWeights(_) => return Err("morph animation is unsupported".into()),
            };
            let decoded = Channel { node, times, values, step };
            duration = duration.max(decoded.validate_keys()?);
            channels.push(decoded);
        }
    }
    Ok(Scene {
        primitives,
        materials,
        images,
        rig: Rig { nodes, order, skins, channels, duration },
    })
}

/// Preserve authored vertex data or fail the entire load. Only absent optional
/// declarations get defaults, and one pair of four influences fits the scene ABI.
fn geometry(primitive: &gltf::Primitive<'_>, skin_joints: Option<usize>, buffers: &[gltf::buffer::Data]) -> Result<(Vec<Vertex>, Vec<u32>)> {
    use gltf::Semantic::{Joints, Normals, Positions, TexCoords, Weights};
    for (semantic, accessor) in primitive.attributes() {
        let (name, set) = match semantic {
            Joints(set) if set > 0 => ("JOINTS", set),
            Weights(set) if set > 0 => ("WEIGHTS", set),
            _ => continue,
        };
        return Err(format!("{name}_{set} accessor {}: only JOINTS_0 and WEIGHTS_0 are supported", accessor.index()));
    }
    let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(|data| data.0.as_slice()));
    let positions = primitive.get(&Positions).ok_or("primitive lacks POSITION")?;
    let count = positions.count();
    let positions = Field::Position.read(positions, count, buffers, || reader.read_positions())?;
    let normals = primitive.get(&Normals).ok_or("primitive lacks NORMAL")?;
    let normals = Field::Normal.read(normals, count, buffers, || reader.read_normals())?;
    let uvs = match primitive.get(&TexCoords(0)) {
        Some(accessor) => Field::Uv.read(accessor, count, buffers, || reader.read_tex_coords(0).map(|v| v.into_f32()))?,
        None => vec![[0.; 2]; count],
    };
    let (joints, weights) = match (primitive.get(&Joints(0)), primitive.get(&Weights(0))) {
        (Some(joints), Some(weights)) => (
            Field::Joints.read(joints, count, buffers, || reader.read_joints(0).map(|v| v.into_u16().map(|j| j.map(u32::from))))?,
            Field::Weights.read(weights, count, buffers, || reader.read_weights(0).map(|v| v.into_f32()))?,
        ),
        (None, None) if skin_joints.is_none() => (vec![[0; 4]; count], vec![[1., 0., 0., 0.]; count]),
        _ => return Err("expected one paired JOINTS_0 and WEIGHTS_0 declaration".into()),
    };
    let joint_count = skin_joints.unwrap_or(1);
    let mut vertices = Vec::with_capacity(count);
    for i in 0..count {
        let mut weights = weights[i];
        let sum: f32 = weights.iter().sum();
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
    let indices = primitive.indices().ok_or("examples require indexed geometry")?;
    let index_count = indices.count();
    let indices = Field::Indices.read(indices, index_count, buffers, || reader.read_indices().map(|v| v.into_u32()))?;
    if indices.is_empty() || indices.len() % 3 != 0 || indices.iter().any(|i| *i as usize >= count) {
        return Err("invalid triangle index list".into());
    }
    Ok((vertices, indices))
}

#[cfg(test)]
#[path = "scene_tests.rs"]
mod tests;
