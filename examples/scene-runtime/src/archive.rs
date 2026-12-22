//! One bounded NCB document per scene. The dynamic format plugin controls the
//! encoding. The scene schema stores actual components and complete animation.
use super::scene::{Image, Primitive, Rig, Scene, ValidatedScene, MAX_IMAGE_BYTES};
use neocogi_scene_contracts::{abi::Material, diagnostic};
use neocogi_com_sdk::{
    ComSerialize, ComDeserialize, RuntimeHandle, guid_from_qualified_name,
    serialization::{Format, ISerializationPluginAbi, Limits},
};
use std::{
    fs::File,
    io::{Read, Write},
    path::Path,
};

/// NCB has its own wire version. This tag independently identifies the scene schema.
const SCHEMA: u32 = u32::from_le_bytes(*b"SCN1");
/// Aggregate decoded texture limit. The five DamagedHelmet maps use 80 MiB.
const MAX_TEXELS_BYTES: usize = 128 * 1024 * 1024;
/// Bound document size and traversal independently of texture expansion.
const LIMITS: Limits = Limits {
    bytes: 128 * 1024 * 1024,
    elements: 16 * 1024 * 1024,
    depth: 24,
    values: 32 * 1024 * 1024,
};

#[derive(ComSerialize, ComDeserialize)]
/// Persist typed values only. No paths, handles, GPU data or live session state.
struct Document {
    /// Change with incompatible field or enum changes.
    schema: u32,
    /// Triangle data and rig bindings, in rendering order.
    primitives: Vec<Primitive>,
    /// Material factors and image table indices.
    materials: Vec<Material>,
    /// Original compressed JPEG or PNG bytes, once per source image.
    images: Vec<Vec<u8>>,
    /// Complete animation keys, hierarchy, skins and inverse bind matrices.
    rig: Rig,
}

/// Decode only supported image formats and charge the full RGBA allocation
/// before decoding. Both input providers use this same pixel conversion.
pub fn decode_images(sources: &[Vec<u8>]) -> Result<Vec<Image>, String> {
    use image::{ColorType, ImageDecoder, ImageFormat, ImageReader, Limits as ImageLimits};
    let mut remaining = MAX_TEXELS_BYTES;
    let mut images = Vec::new();
    for (index, bytes) in sources.iter().enumerate() {
        let problem = |e: image::ImageError| format!("texture {index}: {e}");
        let format = image::guess_format(bytes).map_err(problem)?;
        if !matches!(format, ImageFormat::Jpeg | ImageFormat::Png) {
            return Err(format!("texture {index}: expected JPEG or PNG"));
        }
        let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), format);
        let mut limits = ImageLimits::default();
        limits.max_alloc = Some(MAX_TEXELS_BYTES as u64);
        reader.limits(limits);
        let decoder = reader.into_decoder().map_err(problem)?;
        let (width, height) = decoder.dimensions();
        let size = (width as usize)
            .checked_mul(height as usize)
            .and_then(|n| n.checked_mul(4))
            .filter(|&n| (1..=MAX_IMAGE_BYTES).contains(&n))
            .ok_or("invalid texture dimensions")?;
        remaining = remaining.checked_sub(size).ok_or("decoded texture budget exceeded")?;
        if !matches!(decoder.color_type(), ColorType::L8 | ColorType::La8 | ColorType::Rgb8 | ColorType::Rgba8) {
            return Err(format!("texture {index}: expected 8-bit channels"));
        }
        let pixels = image::DynamicImage::from_decoder(decoder).map_err(problem)?.into_rgba8().into_raw();
        images.push(Image { width, height, pixels });
    }
    Ok(images)
}

impl Document {
    /// Decode sources once for a renderable scene. Reject unsupported versions
    /// before opening decoders or sampling any animation.
    fn unpack(self) -> Result<ValidatedScene, String> {
        if self.schema != SCHEMA {
            return Err("unsupported NCB scene version".into());
        }
        let scene = Scene {
            primitives: self.primitives,
            materials: self.materials,
            images: decode_images(&self.images)?,
            rig: self.rig,
        };
        ValidatedScene::new(scene)
    }
}

/// Acquire NCB through the host that loaded this provider. Each document has its own session.
fn format(runtime: RuntimeHandle) -> Result<Format, String> {
    let plugin = runtime
        .find_plugin(guid_from_qualified_name("nc.serialization"))
        .ok_or("missing nc.serialization")?;
    let root = plugin.acquire_root::<ISerializationPluginAbi>().map_err(|e| e.to_string())?;
    let codec = root.default_format().into_result().map_err(|e| e.to_string())?;
    Ok(Format::new(codec, LIMITS))
}

/// Serialize before creating the destination. Refuse to overwrite a source or
/// an existing conversion and remove only a partial file created in this call.
pub fn save(runtime: RuntimeHandle, scene: Scene, images: Vec<Vec<u8>>, path: &Path) -> Result<(), String> {
    let scene = ValidatedScene::new(scene)?.into_inner();
    if images.len() != scene.images.len() {
        return Err("source image table changed during conversion".into());
    }
    // Deallocate the validation pixels before the serializer allocates its output.
    drop(scene.images);
    let document = Document {
        schema: SCHEMA,
        primitives: scene.primitives,
        materials: scene.materials,
        images,
        rig: scene.rig,
    };
    let bytes = format(runtime)?.serialize(&document).map_err(|e| format!("encode NCB: {e}"))?;
    drop(document);
    let mut file = File::create_new(path).map_err(|e| diagnostic(format_args!("create NCB: {e} ({})", path.display())))?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.flush()) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(diagnostic(format_args!("write NCB: {e} ({})", path.display())));
    }
    Ok(())
}

/// Limit actual reads even if the file changes after opening. The SDK rejects
/// trailing input and incomplete documents. Validate relationships before use.
pub fn load(runtime: RuntimeHandle, path: &Path) -> Result<ValidatedScene, String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(LIMITS.bytes as u64 + 1).read_to_end(&mut bytes))
        .map_err(|e| diagnostic(format_args!("read NCB: {e} ({})", path.display())))?;
    if bytes.len() > LIMITS.bytes {
        return Err("NCB scene exceeds 128 MiB".into());
    }
    let doc = format(runtime)?
        .deserialize::<Document>(&bytes)
        .map_err(|e| diagnostic(format_args!("decode NCB: invalid NCB scene ({e}) ({})", path.display())))?;
    doc.unpack()
}

/// A well-formed document can contain invalid relationships even when every
/// field decoded successfully. Reject it before any pose sampling or publication.
#[test]
fn unpack_rejects_an_unknown_node() {
    let doc = Document {
        schema: SCHEMA,
        primitives: vec![Primitive {
            binding: crate::scene::Binding { node: 0, skin: None },
            material: 0,
            vertices: vec![],
            indices: vec![],
        }],
        materials: vec![],
        images: vec![],
        rig: Rig {
            nodes: vec![crate::scene::Node {
                parent: None,
                rest: crate::scene::Transform {
                    translation: [0.; 3],
                    rotation: [0., 0., 0., 1.],
                    scale: [1.; 3],
                },
                matrix: None,
            }],
            order: vec![1],
            skins: vec![],
            channels: vec![],
            duration: 0.,
        },
    };
    assert_eq!(doc.unpack().err().as_deref(), Some("unknown node"));
}
