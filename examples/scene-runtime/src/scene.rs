//! CPU data shared by the import and NCB providers. The document stores raw
//! numerical components so persisted values never depend on a math library ABI.
use rs_math3d::{Box3f, Mat4f, Quatf, RealVector, Vec3f, Vec4f, Vector, scale, translate};
use neocogi_com_sdk::{ComSerialize, ComDeserialize};

use neocogi_scene_contracts::{
    MAX_JOINTS,
    abi::{ImageSlot, Material, Vertex},
};

/// Small association kept by animation samplers after releasing CPU geometry.
#[derive(Clone, Copy, ComSerialize, ComDeserialize)]
pub struct Binding {
    /// Scene node for the rigid world transform.
    pub node: usize,
    /// Skin palette, absent for rigid geometry.
    pub skin: Option<usize>,
}

/// One indexed instance during import.
#[derive(ComSerialize, ComDeserialize)]
pub struct Primitive {
    /// Corresponding animation state.
    pub binding: Binding,
    /// Index into the scene material list, including its final default material.
    pub material: usize,
    /// Validated vertices retained for upload and initial camera bounds.
    pub vertices: Vec<Vertex>,
    /// Triangle-list indices, all strictly inside `vertices`.
    pub indices: Vec<u32>,
}

/// Pixel allocation budget shared by the image validator and image decoder.
pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Immutable tightly packed RGBA8 image with glTF row ordering (no vertical flip).
pub struct Image {
    /// Positive pixel width.
    pub width: u32,
    /// Positive pixel height.
    pub height: u32,
    /// Exactly width * height * 4 initialized bytes.
    pub pixels: Vec<u8>,
}

/// Rest or sampled node transform; glTF multiplication order is T * R * S.
#[derive(Clone, ComSerialize, ComDeserialize)]
pub struct Transform {
    /// Parent-local translation.
    pub translation: [f32; 3],
    /// Parent-local XYZW orientation; matrix realization normalizes it.
    pub rotation: [f32; 4],
    /// Parent-local axis scales.
    pub scale: [f32; 3],
}

impl Transform {
    /// Realize validated XYZW components without changing the archived rest pose.
    /// Squaring a large finite component before normalization could overflow and
    /// silently turn the same orientation that works in a STEP key into identity.
    fn matrix(&self) -> Mat4f {
        let orientation = rotation(self.rotation).checked_mat4().expect("validated TRS rotation");
        translate(Vec3f::from_array(self.translation)) * orientation * scale(Vec3f::from_array(self.scale))
    }
}

/// Rest transform plus an optional exact matrix for non-animated matrix nodes.
#[derive(ComSerialize, ComDeserialize)]
pub struct Node {
    /// At most one parent; cycles and shared children reject at import.
    pub parent: Option<usize>,
    /// TRS rest pose restored before every animation sample.
    pub rest: Transform,
    /// Exact authored matrix, preserved without decomposition when present.
    pub matrix: Option<[[f32; 4]; 4]>,
}

/// Per-skin joint order and the corresponding inverse bind matrices.
#[derive(ComSerialize, ComDeserialize)]
pub struct Skin {
    /// Scene node index for each palette entry.
    pub joints: Vec<usize>,
    /// Matching mesh-to-joint rest-space transforms.
    pub inverse_bind: Vec<[[f32; 4]; 4]>,
}

/// Typed animation outputs prevent rotation data from being treated as translation/scale.
#[derive(ComSerialize, ComDeserialize)]
pub enum Values {
    /// Translation keys in parent space.
    Translation(Vec<[f32; 3]>),
    /// Finite nonzero XYZW keys; shortest-arc sampling returns a unit orientation.
    Rotation(Vec<[f32; 4]>),
    /// Axis-scale keys.
    Scale(Vec<[f32; 3]>),
}

/// One validated channel in the first clip; time is in seconds.
#[derive(ComSerialize, ComDeserialize)]
pub struct Channel {
    /// Scene node whose TRS component is replaced.
    pub node: usize,
    /// Finite, nonnegative, strictly increasing input keys.
    pub times: Vec<f32>,
    /// A value per input key, with explicit property type.
    pub values: Values,
    /// STEP holds the earlier key; false means LINEAR (spherical for rotations).
    pub step: bool,
}

impl Channel {
    /// Validate decoded keys independently of their file representation. Return
    /// the last key time for clip duration calculation or consistency checking.
    pub fn validate_keys(&self) -> Result<f32, &'static str> {
        let times = &self.times;
        let last = times.last().copied().ok_or("empty animation input")?;
        if times.iter().any(|&t| !t.is_finite() || t < 0.) || times.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("animation times must be finite, nonnegative and strictly increasing");
        }
        let valid = match &self.values {
            Values::Translation(v) | Values::Scale(v) => v.len() == times.len() && v.iter().flatten().all(|x| x.is_finite()),
            Values::Rotation(v) => v.len() == times.len() && v.iter().copied().all(valid_rotation),
        };
        if !valid {
            return Err("invalid animation keys");
        }
        Ok(last)
    }
}

/// Complete owned sample scene; mutable pose is produced separately for each frame.
pub struct Scene {
    /// Primitive instances in the selected default (or first) scene.
    pub primitives: Vec<Primitive>,
    /// Authored materials followed by a default material.
    pub materials: Vec<Material>,
    /// Decoded images shared by material references.
    pub images: Vec<Image>,
    /// Animation state retained independently of decoded resources.
    pub rig: Rig,
}

/// An imported scene whose relationships and authored values passed validation.
/// Assets remain responsible for keeping sampled products in f32 range.
/// Publication and encoding consume it without exposing a mutable intermediate.
pub struct ValidatedScene(Scene);

impl ValidatedScene {
    /// Keep the precise file rejection while the loader can still report it.
    pub fn new(scene: Scene) -> Result<Self, String> {
        scene.validate().map_err(str::to_owned)?;
        Ok(Self(scene))
    }

    /// Transfer the checked buffers to their final COM or archive owners.
    pub(crate) fn into_inner(self) -> Scene {
        self.0
    }
}

/// Parent ordering, authored transforms and animation channels for all instances.
#[derive(ComSerialize, ComDeserialize)]
pub struct Rig {
    /// Complete node array, including joints without meshes.
    pub nodes: Vec<Node>,
    /// Parent-before-child node indices, independent of document index order.
    pub order: Vec<usize>,
    /// Palettes referenced by primitive instances.
    pub skins: Vec<Skin>,
    /// First animation clip; the pinned BrainStem has exactly one.
    pub channels: Vec<Channel>,
    /// Last key time of the first clip, or zero for a static scene.
    pub duration: f32,
}

/// Per-sampler scratch resized only when first attached to a rig.
#[derive(Default)]
pub struct Sample {
    /// Local TRS values restored from authored defaults before applying the clip.
    transforms: Vec<Transform>,
    /// World matrices filled in parent-first order, used by every drawn mesh.
    pub world: Vec<Mat4f>,
}

impl Rig {
    /// The contract distinguishes rigid transforms from one-joint skins.
    pub fn joint_count(&self, binding: Binding) -> usize {
        binding.skin.map_or(0, |skin| self.skins[skin].joints.len())
    }

    /// Obtain a one-shot pose for import bounds and numerical acceptance tests.
    pub fn pose(&self, seconds: f32) -> Vec<Mat4f> {
        let mut sample = Sample::default();
        self.sample(seconds, &mut sample);
        sample.world
    }

    /// Reuse both buffers across frames. A nonfinite clock samples the first frame.
    /// Matrix nodes use the supplied local matrix directly. Direct callers must
    /// supply a validated rig, including finite nonzero rotation keys.
    pub fn sample(&self, seconds: f32, sample: &mut Sample) {
        let time = if self.duration > 0.0 && seconds.is_finite() {
            seconds.rem_euclid(self.duration)
        } else {
            0.0
        };
        let Sample { transforms, world } = sample;
        transforms.clear();
        transforms.extend(self.nodes.iter().map(|node| node.rest.clone()));
        for channel in &self.channels {
            let (a, b, factor) = interval(&channel.times, time, channel.step);
            let transform = &mut transforms[channel.node];
            match &channel.values {
                Values::Translation(v) => transform.translation = blend(v[a], v[b], factor),
                Values::Scale(v) => transform.scale = blend(v[a], v[b], factor),
                Values::Rotation(v) => {
                    transform.rotation = {
                        let q = slerp(rotation(v[a]), rotation(v[b]), factor);
                        [q.x, q.y, q.z, q.w]
                    }
                }
            }
        }
        world.resize(self.nodes.len(), Mat4f::identity());
        for &index in &self.order {
            let node = &self.nodes[index];
            let local = node.matrix.map(matrix_from_columns).unwrap_or_else(|| transforms[index].matrix());
            // Assets must keep each intermediate product in f32 range.
            // Evaluate the hierarchy once without a wider fallback.
            world[index] = node.parent.map_or(local, |parent| world[parent] * local);
        }
    }

    /// Resolve a checked palette index directly into caller output. Skinned
    /// geometry excludes the mesh transform to avoid applying it twice.
    pub fn matrix(&self, binding: Binding, pose: &[Mat4f], joint: usize) -> Mat4f {
        match binding.skin {
            Some(index) => {
                let skin = &self.skins[index];
                // The same asset range requirement includes the inverse-bind product.
                pose[skin.joints[joint]] * matrix_from_columns(skin.inverse_bind[joint])
            }
            None => pose[binding.node],
        }
    }

    /// Cache the initial palette for repeated indexed vertex lookups during bounds evaluation.
    pub fn palette(&self, binding: Binding, pose: &[Mat4f]) -> Vec<Mat4f> {
        (0..self.joint_count(binding).max(1)).map(|joint| self.matrix(binding, pose, joint)).collect()
    }
}

impl ValidatedScene {
    /// Fit only the indexed draw at time zero. Scene validation has checked all
    /// references, including those in the unused portion of each vertex buffer.
    pub fn bounds(&self) -> ([f32; 3], f32) {
        let scene = &self.0;
        let pose = scene.rig.pose(0.0);
        let mut min = Vec3f::from_array([f32::INFINITY; 3]);
        let mut max = Vec3f::from_array([f32::NEG_INFINITY; 3]);
        for primitive in &scene.primitives {
            let palette = scene.rig.palette(primitive.binding, &pose);
            for &index in &primitive.indices {
                let vertex = &primitive.vertices[index as usize];
                let mut position = Vec4f::new(0.0, 0.0, 0.0, 0.0);
                for i in 0..4 {
                    position = position
                        + (palette[vertex.joints[i] as usize] * Vec4f::new(vertex.position[0], vertex.position[1], vertex.position[2], 1.0))
                            * vertex.weights[i];
                }
                let point = Vec3f::new(position.x, position.y, position.z);
                min = Vec3f::min(&min, &point);
                max = Vec3f::max(&max, &point);
            }
        }
        let bounds = Box3f::new(&min, &max);
        let center = bounds.center();
        // A rounded center can lie on one edge for adjacent large coordinates. Keep the
        // farther distance on each axis so the camera sphere encloses both original corners.
        let extent = Vec3f::max(&(bounds.max - center), &(center - bounds.min));
        // Scale-aware length keeps a representable radius even when squaring its components
        // would overflow. An unrepresentable or nonfinite radius is reported as infinity.
        let radius = extent.checked_length().unwrap_or(f32::INFINITY);
        // A point scene needs a finite fit. Preserve every positive scale,
        // including values smaller than the historical floor.
        (center.to_array(), if radius == 0.0 { 0.001 } else { radius })
    }
}

impl Scene {
    /// Validate every relationship before computing bounds or sampling an untrusted
    /// document. In particular, an order of the right length can still contain
    /// duplicates, cycles, or references to a parent that has not been evaluated.
    fn validate(&self) -> Result<(), &'static str> {
        let rig = &self.rig;
        let nodes = rig.nodes.len();
        if self.primitives.is_empty() || rig.order.len() != nodes {
            return Err("missing meshes or invalid node count");
        }
        let mut seen = vec![false; nodes];
        for &index in &rig.order {
            let node = rig.nodes.get(index).ok_or("unknown node")?;
            if seen[index] || node.parent.is_some_and(|p| !seen.get(p).copied().unwrap_or(false)) {
                return Err("invalid parent order");
            }
            let tr = &node.rest;
            let valid = match node.matrix {
                Some(matrix) => matrix.iter().flatten().all(|x| x.is_finite()),
                None => tr.translation.iter().chain(&tr.scale).all(|x| x.is_finite()) && valid_rotation(tr.rotation),
            };
            if !valid {
                return Err("invalid node transform");
            }
            seen[index] = true;
        }
        for skin in &rig.skins {
            if !(1..=MAX_JOINTS).contains(&skin.joints.len())
                || skin.joints.len() != skin.inverse_bind.len()
                || skin.joints.iter().any(|&n| n >= nodes)
                || skin.inverse_bind.iter().flatten().flatten().any(|x| !x.is_finite())
            {
                return Err("invalid skin");
            }
        }
        let mut duration = 0_f32;
        for channel in &rig.channels {
            if !matches!(rig.nodes.get(channel.node), Some(Node { matrix: None, .. })) {
                return Err("invalid animation target");
            }
            duration = duration.max(channel.validate_keys()?);
        }
        if duration != rig.duration {
            return Err("inconsistent animation duration");
        }
        for mesh in &self.primitives {
            let joints = match mesh.binding.skin {
                Some(i) => rig.skins.get(i).ok_or("unknown skin")?.joints.len(),
                None => 1,
            };
            if mesh.binding.node >= nodes
                || mesh.material >= self.materials.len()
                || mesh.vertices.is_empty()
                || mesh.indices.is_empty()
                || !mesh.indices.len().is_multiple_of(3)
                || mesh.indices.iter().any(|&i| i as usize >= mesh.vertices.len())
            {
                return Err("invalid mesh references");
            }
            for v in &mesh.vertices {
                if v.joints.iter().any(|&j| j as usize >= joints)
                    || v.weights.iter().any(|&w| !w.is_finite() || w < 0.)
                    || (v.weights.iter().sum::<f32>() - 1.).abs() > 1e-5
                    || v.position.iter().chain(&v.normal).chain(&v.uv).any(|x| !x.is_finite())
                {
                    return Err("invalid vertex data");
                }
            }
        }
        for surface in &self.materials {
            if surface
                .images
                .iter()
                .chain([&surface.occlusion])
                .any(|slot| matches!(slot, ImageSlot::Image(i) if *i as usize >= self.images.len()))
                || surface.base.iter().chain(&surface.emissive).chain(&surface.metal_rough).any(|x| !x.is_finite())
                || !surface.normal_scale.is_finite()
                || !(0.0..=1.0).contains(&surface.occlusion_strength)
            {
                return Err("invalid material");
            }
        }
        for image in &self.images {
            let size = (image.width as usize).checked_mul(image.height as usize).and_then(|v| v.checked_mul(4));
            if image.pixels.is_empty() || size != Some(image.pixels.len()) || image.pixels.len() > MAX_IMAGE_BYTES {
                return Err("invalid image dimensions");
            }
        }
        Ok(())
    }
}

/// Nonzero finite quaternions are required by spherical interpolation.
fn valid_rotation(q: [f32; 4]) -> bool {
    rotation(q).checked_length().is_ok_and(|len| len > 1e-6)
}

/// Selects a clamped key interval; exact keys and single-key channels never divide by zero.
fn interval(times: &[f32], time: f32, step: bool) -> (usize, usize, f32) {
    let a = times.partition_point(|t| *t <= time).saturating_sub(1);
    let b = (a + 1).min(times.len() - 1);
    let factor = if step || a == b {
        0.0
    } else {
        ((time - times[a]) / (times[b] - times[a])).clamp(0.0, 1.0)
    };
    (a, b, factor)
}

/// Samples finite vector keys with a clamped weight. Returning exact keys
/// preserves STEP and endpoints, and wide arithmetic keeps the convex blend finite.
fn blend(a: [f32; 3], b: [f32; 3], factor: f32) -> [f32; 3] {
    if factor == 0.0 {
        return a;
    }
    if factor == 1.0 {
        return b;
    }
    let factor = f64::from(factor);
    let blend_axis = |a, b| ((1.0 - factor) * f64::from(a) + factor * f64::from(b)) as f32;
    std::array::from_fn(|i| blend_axis(a[i], b[i]))
}

/// Normalized shortest-path quaternion interpolation, including antipodal equivalent keys.
fn slerp(a: Quatf, b: Quatf, t: f32) -> Quatf {
    // Component decoding need not preserve unit length. Scale before squaring
    // so even a large finite validated key yields a usable orientation.
    let a = Quatf::checked_normalize(&a, 0.).expect("validated rotation key");
    if t == 0. {
        return a;
    }
    let mut b = Quatf::checked_normalize(&b, 0.).expect("validated rotation key");
    if t == 1. {
        return b;
    }
    let dot = Quatf::dot(&a, &b);
    if dot < 0.0 {
        b = Quatf::neg(&b);
    }
    let dot = dot.abs().min(1.0);
    let (left, right) = if dot > 0.9995 {
        (1.0 - t, t)
    } else {
        let angle = dot.acos();
        (((1.0 - t) * angle).sin() / angle.sin(), (t * angle).sin() / angle.sin())
    };
    Quatf::normalize(&(a * left + b * right))
}

/// Converts explicit column vectors to the math crate without transposition.
fn matrix_from_columns(columns: [[f32; 4]; 4]) -> Mat4f {
    Mat4f { col: columns.map(Vec4f::from_array) }
}

/// Store and interpolate quaternions in XYZW order.
pub fn rotation([x, y, z, w]: [f32; 4]) -> Quatf {
    Quatf::new(x, y, z, w)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Rest, a translation-only clip and an equivalent STEP key must apply the
    /// same quarter turn, including when the authored XYZW magnitude is large.
    #[test]
    fn rest_and_sampled_rotations_agree() {
        for s in [0.5_f32.sqrt(), 1e20, -1e20] {
            let rotation = [0., 0., s, s];
            let rest = Transform {
                translation: [3., 4., 5.],
                rotation,
                scale: [2., 3., 4.],
            };
            let mut rig = Rig {
                nodes: vec![Node { parent: None, rest, matrix: None }],
                order: vec![0],
                skins: vec![],
                channels: vec![],
                duration: 0.,
            };
            let check = |rig: &Rig| {
                let expected = [[0., 2., 0., 0.], [-3., 0., 0., 0.], [0., 0., 4., 0.], [3., 4., 5., 1.]];
                for (column, reference) in rig.pose(0.)[0].col.iter().zip(expected) {
                    for (value, want) in column.to_array().into_iter().zip(reference) {
                        assert!((value - want).abs() < 1e-5, "{value} != {want}");
                    }
                }
                assert_eq!(rig.nodes[0].rest.rotation, rotation);
            };
            check(&rig);
            for values in [Values::Translation(vec![[3., 4., 5.]]), Values::Rotation(vec![rotation])] {
                rig.channels = vec![Channel {
                    node: 0,
                    times: vec![0.],
                    values,
                    step: true,
                }];
                check(&rig);
            }
            // Exact matrix nodes never use their unvalidated TRS fields.
            rig.channels.clear();
            rig.nodes[0].rest.rotation = [0.; 4];
            rig.nodes[0].matrix = Some(Mat4f::identity().col.map(|v| v.to_array()));
            assert_eq!(rig.pose(0.)[0].col.map(|v| v.to_array()), rig.nodes[0].matrix.unwrap());
        }
        for magnitude in [0., 1e-6, f32::INFINITY, f32::NAN] {
            assert!(!valid_rotation([0., 0., 0., magnitude]));
        }
    }

    /// A finite key can overflow a raw f32 dot product. Its sign still selects the short arc.
    #[test]
    fn scaled_rotation_endpoints_keep_the_same_arc() {
        let a = Quatf::new(0., 0., 0., 1e20);
        for s in [1e19, -1e19] {
            let b = Quatf::new(0., 0., s, s);
            for t in [0., 0.25, 0.5, 1.] {
                let q = slerp(a, b, t);
                let axis = q.mat4() * Vec4f::new(1., 0., 0., 0.);
                assert!((axis.y.atan2(axis.x).to_degrees() - 90. * t).abs() < 0.01);
            }
        }
    }

    /// Exact key boundaries, clamping and antipodal quaternions avoid jumps and NaNs.
    #[test]
    fn interpolation_boundaries_and_shortest_arc() {
        assert_eq!(interval(&[1., 2., 3.], 0., false), (0, 1, 0.));
        assert_eq!(interval(&[1., 2., 3.], 2., false), (1, 2, 0.));
        assert_eq!(interval(&[1., 2., 3.], 4., false), (2, 2, 0.));
        assert_eq!(interval(&[1.], 1., false), (0, 0, 0.));
        assert_eq!(interval(&[0., 2.], 1., true), (0, 1, 0.));
        let same = slerp(Quatf::identity(), Quatf::new(0., 0., 0., -1.), 0.5);
        assert_eq!([same.x, same.y, same.z, same.w], [0., 0., 0., 1.]);
        let halfway = slerp(Quatf::identity(), Quatf::new(0., 0., 1., 0.), 0.5);
        assert!((halfway.z - 0.5_f32.sqrt()).abs() < 1e-6);
        let rotated = halfway.mat4() * Vec4f::new(1., 0., 0., 0.);
        assert!(rotated.x.abs() < 1e-6 && (rotated.y - 1.).abs() < 1e-6);
        // Near-parallel keys use the linear limit, with final normalization owned by the library.
        let small = Quatf::of_axis_angle(&Vec3f::new(0., 0., 1.), 0.001);
        let midway = slerp(Quatf::identity(), small, 0.5);
        let rotated = midway.mat4() * Vec4f::new(1., 0., 0., 0.);
        assert!((rotated.y - 0.0005_f32.sin()).abs() < 1e-6);
        assert!((midway.length() - 1.).abs() < 1e-6);
    }
}
