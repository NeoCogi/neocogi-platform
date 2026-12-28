//! Example-owned glTF scene data. Import/animation never becomes a renderer contract.
//!
//! The viewer supports the two pinned core assets, not arbitrary glTF extensions: indexed
//! triangles, normals, UV0, four joint influences, opaque materials and LINEAR/STEP TRS.
//! Unsupported topology, morphing and animation interpolation fail explicitly.

mod accessors;
use accessors::Field;
use neocogi_scene_contracts::diagnostic;
use std::path::{Path, PathBuf};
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
    // Resolve the caller's document once, retaining its lexical parent for
    // relative references even when the document itself is a symlink.
    let path = std::path::absolute(path).map_err(|e| diagnostic(format_args!("locate glTF: {e} ({})", path.display())))?;
    let base = path.parent().ok_or("expected a glTF file path")?;
    let problem = |error: gltf::Error| {
        diagnostic(format_args!(
            "read glTF: {error} ({}) • fetch samples with cargo xtask fetch-gltf-examples",
            path.display()
        ))
    };
    let file = std::fs::read(&path).map_err(|e| diagnostic(format_args!("read glTF: {e} ({})", path.display())))?;
    check_container(&file)?;
    let gltf::Gltf { document, mut blob } = gltf::Gltf::from_slice_without_validation(&file).map_err(problem)?;
    drop(file); // Parsing owns the JSON and BIN chunk. Release the container before image decoding.
    let root = document.into_json();
    check_records(&root)?;
    let document = gltf::Document::from_json(root).map_err(problem)?;
    let buffers = document
        .buffers()
        .map(|buffer| {
            let index = buffer.index();
            let mut payload = match buffer.source() {
                gltf::buffer::Source::Bin => blob.take().ok_or_else(|| format!("buffer {index}: missing binary chunk"))?,
                gltf::buffer::Source::Uri(uri) => read_uri(base, uri, "buffer").map_err(|reason| diagnostic(format_args!("buffer {index}: {reason}")))?,
            };
            let length = buffer.length();
            if payload.len() < length {
                return Err(format!("buffer {index}: expected {length} bytes, got {}", payload.len()));
            }
            // Exclude trailing file contents and legal GLB alignment padding
            // from every subsequent reader, including the dependency's iterators.
            payload.truncate(length);
            Ok(payload)
        })
        .collect::<Result<Vec<_>>>()?;
    let sources = document
        .images()
        .map(|image| match image.source() {
            gltf::image::Source::View { view, .. } => accessors::view_bytes(&buffers, &view)
                .map(<[u8]>::to_vec)
                .map_err(|e| format!("image {}: {e}", image.index())),
            gltf::image::Source::Uri { uri, .. } => read_uri(base, uri, "image"),
        })
        .collect::<Result<Vec<_>>>()?;
    let images = neocogi_scene_runtime::archive::decode_images(&sources)?;
    Ok((import(document, buffers, images)?, sources))
}

/// The dependency subtracts the header before checking the length. Admit
/// only complete GLB 2 containers with JSON and an optional aligned BIN chunk.
fn check_container(bytes: &[u8]) -> Result<()> {
    if !bytes.starts_with(b"glTF") {
        return Ok(());
    }
    let (header, mut chunks) = bytes.split_at_checked(12).ok_or("short GLB header")?;
    let word = |field: &[u8]| u32::from_le_bytes(field.try_into().expect("four-byte header field"));
    if word(&header[4..8]) != 2 || word(&header[8..12]) as usize != bytes.len() {
        return Err("invalid GLB version or length".into());
    }
    for kind in [b"JSON", b"BIN\0"] {
        let (header, rest) = chunks.split_at_checked(8).ok_or("short GLB chunk header")?;
        let length = word(&header[..4]) as usize;
        if &header[4..] != kind || !length.is_multiple_of(4) {
            return Err("invalid GLB chunk type or alignment".into());
        }
        chunks = rest.get(length..).ok_or("short GLB chunk")?;
        if chunks.is_empty() {
            return Ok(());
        }
    }
    Err("unexpected trailing GLB data".into())
}

/// Guard the assumptions of gltf-json's POSITION validation hook and typed
/// image/animation helpers. Document::from_json still validates the whole root.
fn check_records(root: &gltf::json::Root) -> Result<()> {
    use gltf::json::validation::Checked::Valid;
    for (mesh, record) in root.meshes.iter().enumerate() {
        for (primitive, part) in record.primitives.iter().enumerate() {
            if let Some(index) = part.attributes.get(&Valid(gltf::Semantic::Positions))
                && root.accessors.get(index.value()).is_none()
            {
                return Err(format!("mesh {mesh} primitive {primitive}: invalid POSITION accessor {}", index.value()));
            }
        }
    }
    for (index, image) in root.images.iter().enumerate() {
        match (&image.uri, &image.buffer_view) {
            (Some(uri), None) if !uri.is_empty() => (),
            (None, Some(view)) if root.buffer_views.get(view.value()).is_some() && image.mime_type.as_ref().is_some_and(|mime| !mime.0.is_empty()) => (),
            _ => return Err(format!("image {index}: expected a URI or a valid buffer view with MIME type")),
        }
    }
    for (index, animation) in root.animations.iter().enumerate() {
        for (channel, record) in animation.channels.iter().enumerate() {
            let target = &record.target;
            if root.nodes.get(target.node.value()).is_none() || !matches!(target.path, Valid(_)) {
                return Err(format!("animation {index} channel {channel}: invalid target node or path"));
            }
        }
    }
    Ok(())
}

/// Load local files and base64 data as authored. No alignment bytes are added.
/// Image validation and conversion share exactly the same compressed stream.
fn read_uri(base: &Path, uri: &str, kind: &str) -> Result<Vec<u8>> {
    if let Some(data) = uri.strip_prefix("data:") {
        let (_, payload) = data.split_once(";base64,").ok_or_else(|| format!("expected a base64 {kind} data URI"))?;
        return base64::decode(payload).map_err(|e| format!("invalid {kind} data URI: {e}"));
    }
    let path = resolve_local_uri(base, uri, kind)?;
    std::fs::read(&path).map_err(|error| diagnostic(format_args!("read {kind}: {error} ({})", path.display())))
}

/// Resolve a buffer or image against the document directory. Only an explicit
/// local absolute path may bypass it. Never retry a missing file in the launch directory.
fn resolve_local_uri(base: &Path, uri: &str, kind: &str) -> Result<PathBuf> {
    // Separate the authority before decoding so escapes cannot change its boundary.
    let path = if let Some(file) = uri.strip_prefix("file:") {
        let path = if let Some(rest) = file.strip_prefix("//") {
            let slash = rest.find('/').ok_or_else(|| format!("missing {kind} file URI path"))?;
            let (authority, path) = rest.split_at(slash);
            if !authority.is_empty() && !authority.eq_ignore_ascii_case("localhost") {
                return Err(format!("unsupported {kind} file URI authority"));
            }
            path
        } else {
            file
        };
        if !path.starts_with('/') {
            return Err(format!("expected an absolute {kind} file URI"));
        }
        path
    } else {
        if uri.contains(':') {
            return Err(format!("unsupported {kind} URI scheme"));
        }
        uri
    };
    let decoded = urlencoding::decode(path).map_err(|e| format!("invalid {kind} URI: {e}"))?;
    if decoded.is_empty() || decoded.contains('\0') {
        return Err(format!("invalid {kind} URI path"));
    }
    if path.starts_with('/') {
        return absolute_file_path(&decoded, kind);
    }
    let relative = Path::new(decoded.as_ref());
    // A decoded separator or Windows drive prefix must not replace the base in join().
    if relative.has_root() || matches!(relative.components().next(), Some(std::path::Component::Prefix(_))) {
        return Err(format!("expected a relative {kind} URI path"));
    }
    Ok(base.join(relative))
}

/// Local URI paths start with one slash. Windows requires an explicit
/// /C:/ drive root, never the current drive, a UNC share or a device path.
fn absolute_file_path(path: &str, kind: &str) -> Result<PathBuf> {
    #[cfg(windows)]
    if let [b'/', drive, b':', b'/', ..] = path.as_bytes()
        && drive.is_ascii_alphabetic()
    {
        return Ok(PathBuf::from(&path[1..]));
    }
    #[cfg(not(windows))]
    if path.starts_with('/') && !path.starts_with("//") {
        return Ok(PathBuf::from(path));
    }
    Err(format!("expected a local absolute {kind} URI path"))
}

/// Resolves supported file semantics into owned example data before GPU allocation.
fn import(document: gltf::Document, buffers: Vec<Vec<u8>>, images: Vec<Image>) -> Result<Scene> {
    if document.extensions_required().next().is_some() {
        return Err("required glTF extensions are unsupported by these examples".into());
    }
    let data = |buffer: gltf::Buffer<'_>| buffers.get(buffer.index()).map(Vec::as_slice);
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
    // A root may be shared across scenes. Stamp its last scene to catch
    // repetitions in linear time without rescanning a subtree or clearing a set.
    let mut last_scene = vec![None; nodes.len()];
    for scene in document.scenes() {
        let index = scene.index();
        for root in scene.nodes() {
            let node = root.index();
            if nodes[node].parent.is_some() {
                return Err(format!("scene {index} root node {node} has a parent"));
            }
            if last_scene[node].replace(index) == Some(index) {
                return Err(format!("scene {index} repeats root node {node}"));
            }
        }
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
            for set in [
                base.as_ref().map(|t| t.tex_coord()),
                mr.as_ref().map(|t| t.tex_coord()),
                normal.as_ref().map(|t| t.tex_coord()),
                emissive.as_ref().map(|t| t.tex_coord()),
                occlusion.as_ref().map(|t| t.tex_coord()),
            ]
            .into_iter()
            .flatten()
            {
                require_uv0(set)?;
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

/// Materials and selected primitives share the scene vertex's single UV stream.
/// Reject even unused declarations so conversion never silently drops a set.
fn require_uv0(set: u32) -> Result<()> {
    if set != 0 {
        return Err(format!("unsupported TEXCOORD_{set}, only TEXCOORD_0 is supported"));
    }
    Ok(())
}

/// Preserve authored vertex data or fail the entire load. Only absent optional
/// declarations get defaults, and one pair of four influences fits the scene ABI.
fn geometry(primitive: &gltf::Primitive<'_>, skin_joints: Option<usize>, buffers: &[Vec<u8>]) -> Result<(Vec<Vertex>, Vec<u32>)> {
    use gltf::Semantic::{Joints, Normals, Positions, TexCoords, Weights};
    for (semantic, accessor) in primitive.attributes() {
        let (name, set) = match semantic {
            TexCoords(set) => {
                require_uv0(set).map_err(|reason| format!("{reason} (accessor {})", accessor.index()))?;
                continue;
            }
            Joints(set) if set > 0 => ("JOINTS", set),
            Weights(set) if set > 0 => ("WEIGHTS", set),
            _ => continue,
        };
        return Err(format!("{name}_{set} accessor {}: only JOINTS_0 and WEIGHTS_0 are supported", accessor.index()));
    }
    let reader = primitive.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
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
