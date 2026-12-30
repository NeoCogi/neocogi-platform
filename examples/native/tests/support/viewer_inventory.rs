//! Viewer preparation uses only selected mesh dependencies. File conversion preserves every source slot.
use super::*;
use neocogi_platform_examples::Source;
use neocogi_scene_contracts::abi::{
    ISceneAbi, IScene, ISceneVtblFor, SceneInfo, IMeshAbi, IMaterialAbi, IImage, IImageAbi, IImageVtblFor, ImageSize, IAnimationAbi,
};
use neocogi_com_sdk::{ComRef, NcOutputWriter, NC_E_INVALID_ARG, NC_E_OUT_OF_RANGE};
#[cfg(all(feature = "test-support", feature = "glow"))]
use neocogi_platform_examples::sdk::gpu::testing::trace_uniform_uploads;

/// Compare the complete indexed inventory before projecting either scene into viewer slots.
fn compare_conversion(file: &std::path::Path) -> [ComArc<ISceneAbi>; 2] {
    let output = file.with_extension("ncb");
    let result = std::process::Command::new(crate::binary::path(env!("CARGO_BIN_EXE_gltf_to_ncb")))
        .arg(file)
        .arg(&output)
        .output()
        .unwrap();
    assert!(result.status.success(), "{}", String::from_utf8_lossy(&result.stderr));
    let original = snapshot::load(Source::Gltf, file).unwrap();
    let converted = snapshot::load(Source::Ncb, &output).unwrap();
    snapshot::assert_inventory(&original, &converted);
    [original, converted]
}

/// Write one triangle using the fallback material beyond any unused source slots.
#[cfg(all(feature = "test-support", feature = "glow"))]
fn fallback_triangle(root: &std::path::Path, unused: usize) -> std::path::PathBuf {
    write_triangle(root, None, None, |_, document, _| {
        document["meshes"][0]["primitives"][0].as_object_mut().unwrap().remove("material");
        document["materials"] = serde_json::Value::Array(vec![serde_json::json!({}); unused]);
    })
}

/// The real converter and loaders must keep fallback index 1,024 while the viewer draws one atlas.
#[cfg(all(feature = "test-support", feature = "glow"))]
#[test]
#[ignore = "requires a native SDL GL driver, SDL_VIDEODRIVER=offscreen is sufficient"]
fn unused_materials_do_not_change_visible_resources_or_pixels() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let control = tempfile::tempdir().unwrap();
    let plain = snapshot::load(Source::Gltf, &fallback_triangle(control.path(), 0)).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = fallback_triangle(dir.path(), 1024);
    let [original, converted] = compare_conversion(&file);
    for source in [&original, &converted] {
        assert_eq!(source.info().into_result().unwrap().materials, 1025);
        assert_eq!(source.mesh(0).into_result().unwrap().info().into_result().unwrap().material, 1024);
    }

    let (lighting, atlas_size, atlas_pixels) = camera_lighting(Background::Hidden);
    let native = neocogi_platform_examples::sdk::platform::testing::window("viewer atlas inventory", Size { width: 64, height: 64 }).unwrap();
    let mut owner = native.window;
    let target = Target::new(&mut owner).unwrap();
    let size = owner.size().into_result().unwrap();
    let mut draw = |source: ComArc<ISceneAbi>, invocation| {
        let scene = Scene::snapshot(source.as_com_ref()).unwrap();
        drop(source);
        let (center, radius) = scene.bounds();
        let mut graphics = Graphics::new(
            owner.encoder().into_result().unwrap(),
            &scene,
            prepare_materials(&scene).unwrap(),
            atlas_size,
            atlas_pixels.clone(),
            &target.surface,
        )
        .unwrap();
        assert_eq!(scene.materials.len(), 1);
        assert_eq!(scene.primitives[0].material, 0);
        assert_eq!(graphics.materials.len(), 1);
        drop(scene);
        target
            .render(&mut owner, &mut graphics, &Camera::new(center, radius, size), 0., &lighting, invocation)
            .unwrap();
        let pixels = native.probe.pixels(owner.device().into_result().unwrap()).unwrap();
        let offset = ((size.height / 2 * size.width + size.width / 2) * 4) as usize;
        assert_ne!(&pixels[offset..offset + 4], &pixels[..4], "the triangle must be visible");
        pixels
    };
    let expected = draw(plain, 1);
    assert!(draw(original, 2) == expected, "adding unused materials changed the glTF pixels");
    assert!(draw(converted, 3) == expected, "conversion changed the NCB pixels");
}

/// Four rigid instances visit source materials in order 2, 2, 0, 1. The first
/// emissive texture and the AO-only material share image 2. Image 1 is unused.
fn shared_scene(root: &std::path::Path) -> std::path::PathBuf {
    use serde_json::json;
    write_triangle(root, None, None, |root, document, _| {
        for i in 0..3 {
            image::RgbaImage::from_pixel(1, 1, image::Rgba([10 + i, 20, 30, 255]))
                .save(root.join(format!("{i}.png")))
                .unwrap();
        }
        document["images"] = json!([{"uri":"0.png"}, {"uri":"1.png"}, {"uri":"2.png"}]);
        document["textures"] = json!([{"source":0}, {"source":2}]);
        document["materials"] = json!([
            {"occlusionTexture":{"index":1}},
            {"pbrMetallicRoughness":{"baseColorTexture":{"index":0}}},
            {"emissiveTexture":{"index":1}}
        ]);
        let mut meshes = vec![document["meshes"][0].clone(); 3];
        for (index, mesh) in meshes.iter_mut().enumerate() {
            mesh["primitives"][0]["material"] = json!(index);
        }
        document["meshes"] = json!(meshes);
        document["nodes"] = json!([
            {"mesh":2,"translation":[1.,0.,0.]}, {"mesh":2,"translation":[2.,0.,0.]},
            {"mesh":0,"translation":[3.,0.,0.]}, {"mesh":1,"translation":[4.,0.,0.]}
        ]);
        // The importer visits the selected roots by popping its traversal stack.
        document["scenes"][0]["nodes"] = json!([3, 2, 1, 0]);
    })
}

/// One changed response per generated COM scene. Others forward to a real loader.
enum Reply {
    /// The provider can report more objects than the viewer needs to fetch.
    LargeInventory,
    /// The first mesh's original material is outside the reported inventory.
    BadMaterial,
    /// The first material's original image is outside the reported inventory.
    BadImage,
    /// Declare an invalid extent or return three bytes for a complete RGBA8 texel.
    IncompleteImage(ComBox<IImageAbi>),
}

/// Shared COM getters need to record their original indices for inspection after release.
#[derive(Default)]
struct Requests {
    /// Ordered source material IDs, including duplicate requests if any.
    materials: RefCell<Vec<u32>>,
    /// Ordered source image IDs across all materials and channels.
    images: RefCell<Vec<u32>>,
}

#[com_object(persist = false, interfaces(IScene))]
/// Own the backing scene for all borrowed item responses.
struct ProbeScene {
    /// Real geometry, material and animation owners.
    inner: ComArc<ISceneAbi>,
    /// Selected response variation.
    reply: Reply,
    /// Observations survive the provider.
    calls: Rc<Requests>,
}

impl IScene for ProbeScene {
    /// Modify only the declared inventory. Original geometry and bounds remain unchanged.
    fn info(&self) -> ComResult<SceneInfo, NcStatus> {
        ComResult::from_fn(|| {
            let mut info = self.inner.info().into_result()?;
            match self.reply {
                Reply::LargeInventory => {
                    info.materials = u32::MAX;
                    info.images = u32::MAX;
                }
                Reply::BadMaterial => info.materials = 2,
                Reply::BadImage => info.images = 2,
                Reply::IncompleteImage(_) => {}
            }
            Ok(info)
        })
    }
    /// Preserve original mesh order and material IDs.
    fn mesh(&self, index: u32) -> ComResult<ComRef<'_, IMeshAbi>, NcStatus> {
        self.inner.mesh(index)
    }
    /// Observe one selected material lookup outside any foreign call.
    fn material(&self, index: u32) -> ComResult<ComRef<'_, IMaterialAbi>, NcStatus> {
        self.calls.materials.borrow_mut().push(index);
        self.inner.material(index)
    }
    /// Only an incomplete image case replaces a valid shared image.
    fn image(&self, index: u32) -> ComResult<ComRef<'_, IImageAbi>, NcStatus> {
        self.calls.images.borrow_mut().push(index);
        if let Reply::IncompleteImage(image) = &self.reply {
            ComResult::Ok(image.as_com_ref())
        } else {
            self.inner.image(index)
        }
    }
    /// A real independent pose tests mesh ordinals after the source owner drops.
    fn animation(&self) -> ComResult<ComArc<IAnimationAbi>, NcStatus> {
        self.inner.animation()
    }
}

#[com_object(persist = false, interfaces(IImage), ownership = exclusive)]
/// An image with three initialized bytes of backing storage.
struct ShortImage {
    /// The viewer must validate this extent before requesting any pixels.
    size: ImageSize,
}
impl IImage for ShortImage {
    /// Return the controlled dimensions through the generated wire record.
    fn size(&self) -> ComResult<ImageSize, NcStatus> {
        ComResult::Ok(self.size)
    }
    /// A successful transport with an incomplete range still rejects the snapshot.
    fn pixels(&self, mut output: NcOutputWriter<'_, u8>) -> ComResult<(), NcStatus> {
        output.extend_from_slice(&[1, 2, 3]).into()
    }
}

/// A viewer fetches each selected original object once, preserving all pose indices.
/// The unselected image is still present and byte-identical in the converted file.
#[test]
fn dense_slots_preserve_shared_images_and_original_pose_order() {
    use scene::ImageSlot::{Empty, Image};
    let dir = tempfile::tempdir().unwrap();
    let file = shared_scene(dir.path());
    for inner in compare_conversion(&file) {
        let calls = Rc::new(Requests::default());
        let source: ComArc<ISceneAbi> = ComArc::new(ProbeScene {
            inner,
            reply: Reply::LargeInventory,
            calls: calls.clone(),
        });
        let scene = Scene::snapshot(source.as_com_ref()).unwrap();
        drop(source);
        assert_eq!(*calls.materials.borrow(), [2, 0, 1]);
        assert_eq!(*calls.images.borrow(), [2, 0]);
        assert_eq!(scene.primitives.iter().map(|mesh| mesh.material).collect::<Vec<_>>(), [0, 0, 1, 2]);
        assert_eq!(scene.materials.len(), 3);
        assert_eq!(scene.materials[0].images, [Empty, Empty, Empty, Image(0)]);
        assert_eq!(scene.materials[1].images, [Empty; 4]);
        assert_eq!(scene.materials[1].occlusion, Image(0));
        assert_eq!(scene.materials[2].images[0], Image(1));
        assert_eq!(scene.images.len(), 2);
        assert_eq!(scene.images[0].pixels[0], 12);
        assert_eq!(scene.images[1].pixels[0], 10);
        let mut pose = scene.sampler().unwrap();
        drop(scene);
        pose.sample(0.).unwrap();
        for mesh in 0..4 {
            let world = pose.palette(mesh, 0).unwrap().next().unwrap();
            assert_eq!(world.col[3].x, (mesh + 1) as f32);
        }
    }
}

/// With the sky hidden, lighting and camera precede the three selected material
/// records and four mesh palettes. These lengths distinguish all four roles.
#[cfg(all(feature = "test-support", feature = "glow"))]
const SHARED_FRAME: [usize; 9] = {
    let material = material::UNIFORM_BYTES as usize;
    let palette = MAX_JOINTS * 64;
    [
        environment::UNIFORM_BYTES as usize,
        64,
        material,
        material,
        material,
        palette,
        palette,
        palette,
        palette,
    ]
};

/// Observe the deployed viewer through the linked Platform's upload boundary.
/// A second frame must refresh each selected material exactly once again.
#[cfg(all(feature = "test-support", feature = "glow"))]
#[test]
#[ignore = "requires native SDL GLES and the fetched HDR panorama"]
fn staged_viewer_shares_material_uploads_across_draws() {
    use neocogi_com_sdk::{PluginOrigin, guid_from_qualified_name};
    use neocogi_platform_examples::{Application, viewer_filename};
    let _native = NATIVE_SESSION.lock().unwrap();
    let mut host = crate::assembly::staged();
    let dir = tempfile::tempdir().unwrap();
    let sources = compare_conversion(&shared_scene(dir.path()));
    let viewer = host.viewer().unwrap();
    let info = host
        .runtime()
        .plugin_info(guid_from_qualified_name("neocogi.examples.viewer"))
        .unwrap()
        .unwrap();
    let path = host.directory().join(viewer_filename());
    assert_eq!(info.origin, PluginOrigin::Dynamic { path });
    let environment = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("gltf/assets/Cannon_Exterior.hdr");
    for (kind, source) in [Source::Gltf, Source::Ncb].into_iter().zip(sources) {
        let platform = host.platform(None, Application::Viewer(kind)).unwrap();
        let mut session = viewer.prepare(source.as_com_ref()).into_result().unwrap();
        drop(source);
        let (result, uploads) = trace_uniform_uploads(|| {
            session.run(
                platform.as_com_ref(),
                NcCopyFromBufferOffset::new(0, b"staged material capture"),
                NcCopyFromBufferOffset::new(0, environment.to_str().unwrap().as_bytes()),
                ViewerOptions {
                    frames: 2,
                    exposure: 1.,
                    skybox: false,
                    no_frame_cap: false,
                    playback: Playback::Fixed(0.),
                },
            )
        });
        assert_eq!(result.into_result(), Ok(2), "{kind:?}");
        assert_eq!(uploads, SHARED_FRAME.repeat(2), "{kind:?}");
    }
}

/// Real driver buffers capture three selected material records and four mesh palettes.
#[cfg(all(feature = "test-support", feature = "glow"))]
#[test]
#[ignore = "requires native SDL GLES"]
fn shared_material_records_once_per_frame_with_real_buffers() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let dir = tempfile::tempdir().unwrap();
    let sources = compare_conversion(&shared_scene(dir.path()));
    let (lighting, atlas_size, atlas_pixels) = camera_lighting(Background::Hidden);
    let native = neocogi_platform_examples::sdk::platform::testing::window("material capture", Size { width: 96, height: 64 }).unwrap();
    let mut owner = native.window;
    let target = Target::new(&mut owner).unwrap();
    let size = owner.size().into_result().unwrap();
    let mut reference: Option<[Vec<u8>; 2]> = None;
    for source in sources {
        let mut scene = Scene::snapshot(source.as_com_ref()).unwrap();
        assert_eq!(scene.primitives.iter().map(|mesh| mesh.material).collect::<Vec<_>>(), [0, 0, 1, 2]);
        for (material, color) in scene.materials.iter_mut().zip([[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]]) {
            material.emissive = color;
            material.images[3] = scene::ImageSlot::Empty;
        }
        let (center, radius) = scene.bounds();
        let mut camera = Camera::new(center, radius, size);
        let mut graphics = Graphics::new(
            owner.encoder().into_result().unwrap(),
            &scene,
            prepare_materials(&scene).unwrap(),
            atlas_size,
            atlas_pixels.clone(),
            &target.surface,
        )
        .unwrap();
        assert_eq!((graphics.materials.len(), graphics.meshes.len()), (3, 4));
        // The four draws append complete palettes to a single generation.
        // One palette occupies 4,096 bytes, including identity padding.
        assert_eq!(graphics.palettes.blocks.len(), 1);
        let desc = owner
            .encoder()
            .into_result()
            .unwrap()
            .buffer_info(graphics.palettes.blocks[0].buffer.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!((desc.memory, desc.byte_len), (GpuMemory::Upload, 4 * 4096));
        let single = Palettes::new(owner.encoder().into_result().unwrap(), 1).unwrap();
        let desc = owner
            .encoder()
            .into_result()
            .unwrap()
            .buffer_info(single.blocks[0].buffer.as_com_ref())
            .into_result()
            .unwrap();
        assert_eq!((desc.byte_len, desc.byte_len * 3), (4096, 12288));
        drop(single);
        let pixels = std::array::from_fn(|frame| {
            if frame == 1 {
                camera.input(UiInput::Scroll(Point { x: 0, y: -160 }));
            }
            let (result, uploads) = trace_uniform_uploads(|| target.render(&mut owner, &mut graphics, &camera, frame as f32, &lighting, frame as u64 + 1));
            result.unwrap();
            assert_eq!(uploads, SHARED_FRAME);
            native.probe.pixels(owner.device().into_result().unwrap()).unwrap()
        });
        assert_ne!(pixels[0], pixels[1], "camera movement must change covered pixels");
        for channel in 0..3 {
            let dominant = pixels[0]
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| pixel[channel] > 100 && (0..3).all(|other| other == channel || pixel[channel] > pixel[other].saturating_mul(2)))
                .count();
            assert!(dominant > 0, "selected material channel {channel} was absent");
        }
        if let Some(expected) = &reference {
            assert_eq!(&pixels, expected, "glTF and NCB changed material capture");
        } else {
            reference = Some(pixels);
        }
    }
}

/// A failed second parameter upload never begins mesh capture or loses the first failure.
#[cfg(all(feature = "test-support", feature = "glow"))]
#[test]
#[ignore = "requires native SDL GLES"]
fn failed_material_upload_stops_before_any_palette_capture() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let dir = tempfile::tempdir().unwrap();
    let scene = Scene::load(&shared_scene(dir.path())).unwrap();
    let (lighting, atlas_size, atlas_pixels) = camera_lighting(Background::Hidden);
    let native = neocogi_platform_examples::sdk::platform::testing::window("material upload failure", Size { width: 64, height: 64 }).unwrap();
    let mut owner = native.window;
    let target = Target::new(&mut owner).unwrap();
    let size = owner.size().into_result().unwrap();
    let mut graphics = Graphics::new(
        owner.encoder().into_result().unwrap(),
        &scene,
        prepare_materials(&scene).unwrap(),
        atlas_size,
        atlas_pixels,
        &target.surface,
    )
    .unwrap();
    let calls = Rc::new(RefCell::new(Vec::new()));

    /// First refuse the second material upload. Then reject one recording
    /// boundary per frame and let the next frame reach the real GPU.
    struct FailedUpload {
        /// Valid while the scene owns its parameter buffer.
        address: Option<usize>,
        /// One armed method, reset as soon as the error is delivered.
        fail: Rc<std::cell::Cell<Option<&'static str>>>,
        /// Observations consumed after the expected error.
        calls: Rc<RefCell<Vec<&'static str>>>,
    }
    impl observer::Observe for FailedUpload {
        fn before(&mut self, name: &'static str) -> Result<(), NcStatus> {
            if self.fail.get() == Some(name) {
                self.fail.set(None);
                self.calls.borrow_mut().push(name);
                return Err(NC_E_OUT_OF_RANGE);
            }
            if matches!(name, "abort_frame" | "render_window_result") {
                self.calls.borrow_mut().push(name);
            }
            Ok(())
        }
        fn upload(&mut self, address: usize) -> Result<(), NcStatus> {
            if Some(address) == self.address {
                self.address = None;
                self.calls.borrow_mut().push("uniform upload");
                return Err(NC_E_INVALID_ARG);
            }
            Ok(())
        }
    }
    let fail = Rc::new(std::cell::Cell::new(None));
    owner = observer::observe(
        owner,
        FailedUpload {
            fail: fail.clone(),
            address: Some(graphics.materials[1].parameters.buffer.as_com_ref().as_raw().object as usize),
            calls: calls.clone(),
        },
    );
    let (center, radius) = scene.bounds();
    let (result, uploads) = trace_uniform_uploads(|| target.render(&mut owner, &mut graphics, &Camera::new(center, radius, size), 0., &lighting, 1));
    let failure = result.unwrap_err();
    assert_eq!(failure.status, NC_E_INVALID_ARG);
    assert_eq!(&*calls.borrow(), &["uniform upload", "abort_frame"]);
    assert_eq!(uploads, SHARED_FRAME[..3], "only lighting, camera and the first material succeeded");

    let camera = Camera::new(center, radius, size);
    let mut invocation = 1;
    let mut render = || {
        invocation += 1;
        target.render(&mut owner, &mut graphics, &camera, 0., &lighting, invocation)
    };
    // The viewer seals the block at end_view. Stream inspection seals the referenced pages.
    for boundary in [
        "begin_frame",
        "begin_view",
        "acquire_upload_page",
        "append_buffer",
        "draw_geometry",
        "end_view",
        "take_block",
        "end_frame",
        "render_window_result",
    ] {
        calls.borrow_mut().clear();
        fail.set(Some(boundary));
        let failure = render().expect_err(boundary);
        assert_eq!(failure.status, NC_E_OUT_OF_RANGE, "{boundary}");
        assert!(fail.get().is_none(), "{boundary}");
        if matches!(boundary, "begin_frame" | "render_window_result") {
            assert_eq!(&*calls.borrow(), &[boundary]);
        } else {
            assert_eq!(&*calls.borrow(), &[boundary, "abort_frame"]);
        }
        calls.borrow_mut().clear();
        render().unwrap_or_else(|error| panic!("retry after {boundary}: {error}"));
        assert_eq!(&*calls.borrow(), &["render_window_result"]);
    }
}

/// A selected invalid reference or incomplete pixel read never produces a partial scene.
#[test]
fn malformed_selected_dependencies_fail_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let inner = snapshot::load(Source::Gltf, &shared_scene(dir.path())).unwrap();
    let short = |width, height| Reply::IncompleteImage(ComBox::new(ShortImage { size: ImageSize { width, height } }));
    for (reply, expected) in [
        (Reply::BadMaterial, NC_E_INVALID_ARG),
        (Reply::BadImage, NC_E_OUT_OF_RANGE),
        (short(1, 1), NC_E_INVALID_ARG),
        (short(0, 1), NC_E_OUT_OF_RANGE),
        (short(4097, 4096), NC_E_OUT_OF_RANGE),
        (short(u32::MAX, u32::MAX), NC_E_OUT_OF_RANGE),
    ] {
        let bad_material = matches!(reply, Reply::BadMaterial);
        let bad_reference = matches!(reply, Reply::BadMaterial | Reply::BadImage);
        let calls = Rc::new(Requests::default());
        let source: ComArc<ISceneAbi> = ComArc::new(ProbeScene {
            inner: inner.clone(),
            reply,
            calls: calls.clone(),
        });
        assert_eq!(Scene::snapshot(source.as_com_ref()).err(), Some(expected));
        if bad_material {
            assert!(calls.materials.borrow().is_empty());
        }
        if bad_reference {
            assert!(calls.images.borrow().is_empty());
        }
    }
}

/// A two-resource device admits its atlas and parameter stream, then rejects the
/// next atlas. The same
/// device must then admit a fresh upload and report zero retained bytes after drop.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "requires a native SDL display, Glow also permits SDL_VIDEODRIVER=offscreen"]
fn late_atlas_upload_failure_refunds_every_completed_owner() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let dir = tempfile::tempdir().unwrap();
    let scene = Scene::load(&shared_scene(dir.path())).unwrap();
    let native = neocogi_platform_examples::sdk::platform::testing::window_with_budget(
        "bounded atlas upload",
        Size { width: 64, height: 64 },
        RenderBudget { resources: 2, ..Default::default() },
    )
    .unwrap();
    let mut window = native.window;
    assert_eq!(
        upload_materials(window.encoder().into_result().unwrap(), prepare_materials(&scene).unwrap()).err(),
        Some(NC_E_OUT_OF_RANGE)
    );
    assert_eq!(native.probe.live_bytes(window.device().into_result().unwrap()).unwrap(), 0);
    let mut first = prepare_materials(&scene).unwrap();
    first.truncate(1);
    let retry = upload_materials(window.encoder().into_result().unwrap(), first).unwrap();
    assert!(native.probe.live_bytes(window.device().into_result().unwrap()).unwrap() > 0);
    drop(retry);
    assert_eq!(native.probe.live_bytes(window.device().into_result().unwrap()).unwrap(), 0);
}

/// wgpu submits immutable vertex and index uploads during setup. Even failed
/// setup can leave those bytes charged until the queue finishes and the
/// device retires the completed uploads. No draw follows in these fixtures.
#[cfg(all(feature = "test-support", feature = "wgpu"))]
fn finish_geometry_uploads(window: &mut IPlatformWindowWrapper) {
    {
        let mut completion = window.completion().into_result().unwrap();
        let fence = completion.fence_result().into_result().unwrap();
        assert_eq!(completion.wait(fence.as_com_ref(), 5_000_000_000).into_result(), Ok(GpuCompletion::Complete));
    }
    window.device().into_result().unwrap().maintain().unwrap();
}

/// A truncated environment fails after the scene textures have uploaded.
/// The entire setup must release its charges and permit a subsequent retry.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "requires a native SDL display, Glow also permits SDL_VIDEODRIVER=offscreen"]
fn failed_environment_upload_releases_scene_owners() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let scene = camera_triangle(1.);
    let native = neocogi_platform_examples::sdk::platform::testing::window("environment upload", Size { width: 64, height: 64 }).unwrap();
    let mut owner = native.window;
    let target = Target::new(&mut owner).unwrap();
    for short in [true, false] {
        let (_, size, mut pixels) = camera_lighting(Background::Hidden);
        if short {
            pixels.pop();
        }
        let result = Graphics::new(
            owner.encoder().into_result().unwrap(),
            &scene,
            prepare_materials(&scene).unwrap(),
            size,
            pixels,
            &target.surface,
        );
        if short {
            assert_eq!(result.err().unwrap().status, NC_E_INVALID_ARG);
        } else {
            drop(result.unwrap());
        }
        #[cfg(feature = "wgpu")]
        finish_geometry_uploads(&mut owner);
        assert_eq!(native.probe.live_bytes(owner.device().into_result().unwrap()).unwrap(), 0);
    }
}

/// Each selected mesh still holds one geometry registration. Palette pages
/// are shared and the temporary vertex and page handles expire during setup.
#[cfg(feature = "test-support")]
#[test]
#[ignore = "requires a native SDL display, Glow also permits SDL_VIDEODRIVER=offscreen"]
fn visible_geometry_still_obeys_the_normal_resource_limit() {
    let _native = NATIVE_SESSION.lock().unwrap();
    let _runtime = neocogi_com_host::initialize_runtime();
    let count = RenderBudget::default().resources + 1;
    let scene = triangle_scene(None, None, |_, document, _| {
        document["nodes"] = serde_json::Value::Array(vec![serde_json::json!({"mesh":0}); count as usize]);
        document["scenes"][0]["nodes"] = serde_json::json!((0..count).collect::<Vec<_>>());
    });
    assert_eq!(scene.primitives.len(), count as usize);
    assert_eq!(scene.materials.len(), 1);
    let native = neocogi_platform_examples::sdk::platform::testing::window("bounded viewer geometry", Size { width: 64, height: 64 }).unwrap();
    let mut owner = native.window;
    let target = Target::new(&mut owner).unwrap();
    let (_, atlas_size, atlas_pixels) = camera_lighting(Background::Hidden);
    let result = Graphics::new(
        owner.encoder().into_result().unwrap(),
        &scene,
        prepare_materials(&scene).unwrap(),
        atlas_size,
        atlas_pixels,
        &target.surface,
    );
    assert_eq!(result.err().unwrap().status, NC_E_OUT_OF_RANGE);
    #[cfg(feature = "wgpu")]
    finish_geometry_uploads(&mut owner);
    assert_eq!(native.probe.live_bytes(owner.device().into_result().unwrap()).unwrap(), 0);
}
