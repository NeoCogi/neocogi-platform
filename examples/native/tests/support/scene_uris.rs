//! Exercise the staged loader and converter from independent launch directories.
use super::{assembly, launch, triangle_asset};
use neocogi_com_sdk::{ComArc, ComStringExt, INcStringAbi, NcCopyFromBufferOffset, NcOutputBuffer};
use neocogi_platform_examples::{Files, Source};
use neocogi_scene_contracts::abi::{ISceneAbi, ISceneConverterAbi, ISceneWrapper};
use std::{fs, path::Path, process::Command};

/// Compare actual source data. Equal inventories and bounds can conceal different vertices.
fn assert_sibling(scene: &ISceneWrapper) {
    let mesh = scene.mesh(0).into_result().unwrap();
    let mut vertices = NcOutputBuffer::new();
    mesh.vertices(vertices.output(0, 3)).into_result().unwrap();
    assert_eq!(vertices.as_slice()[2].position, [0., 1., 0.]);
    let image = scene.image(0).into_result().unwrap();
    let mut pixels = NcOutputBuffer::new();
    image.pixels(pixels.output(0, 4)).into_result().unwrap();
    assert_eq!(pixels.as_slice(), [11, 22, 33, 255]);
}

/// Include escaped spaces in actual file references on both drive and Unix paths.
fn uri_path(path: &Path) -> String {
    let path = path.to_str().unwrap().replace('\\', "/").replace('%', "%25").replace(' ', "%20");
    if cfg!(windows) { format!("/{path}") } else { path }
}

/// Keep the process directory fixed throughout each child. Two launchers
/// supply plausible alternate resources. The third supplies neither.
#[test]
fn references_follow_the_document() {
    const CHILD: &str = "NEOCOGI_URI_FIXTURE";
    if let Some(root) = std::env::var_os(CHILD) {
        check_references(Path::new(&root));
        println!("scene URI checks complete");
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = std::path::absolute(dir.path()).unwrap();
    let assets = root.join("scene assets");
    fs::create_dir(&assets).unwrap();
    triangle_asset::write_triangle(&assets, None, Some([11, 22, 33, 255]), |_, _, _| {});
    let mut reference = None;
    for i in 0..3 {
        let cwd = root.join(format!("launch{i}"));
        fs::create_dir(&cwd).unwrap();
        if i < 2 {
            triangle_asset::write_triangle(&cwd, None, Some([99, i, 0, 255]), |_, _, bytes| {
                let x: f32 = if i == 0 { -0.5 } else { 0.5 };
                bytes[24..28].copy_from_slice(&x.to_le_bytes());
            });
            // A missing sibling must never fall back to an existing working file.
            fs::copy(cwd.join("mesh.bin"), cwd.join("absent.bin")).unwrap();
            fs::copy(cwd.join("emissive.png"), cwd.join("absent.png")).unwrap();
            #[cfg(unix)]
            {
                // The old resolver treated localhost as a relative directory.
                let decoy = cwd.join("localhost").join(assets.strip_prefix("/").unwrap());
                fs::create_dir_all(&decoy).unwrap();
                for file in ["mesh.bin", "emissive.png"] {
                    fs::copy(cwd.join(file), decoy.join(file)).unwrap();
                }
            }
        }
        let result = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "scene_uris::references_follow_the_document", "--nocapture"])
            .current_dir(&cwd)
            .env(CHILD, &root)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        assert!(
            result.status.success() && stdout.contains("scene URI checks complete"),
            "{stdout}{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let archive = fs::read(cwd.join("scene.ncb")).unwrap();
        assert_eq!(&archive, reference.get_or_insert_with(|| archive.clone()));
    }
}

/// Each failing URI is isolated so buffer rejection cannot hide an image failure.
/// Reuse the providers after failures and retain the reports past the loader.
fn check_references(root: &Path) {
    let assets = root.join("scene assets");
    let mut doc: serde_json::Value = serde_json::from_slice(&fs::read(assets.join("scene.gltf")).unwrap()).unwrap();
    let source = assets.join("test.gltf");
    let dest = std::env::current_dir().unwrap().join("scene.ncb");
    let mut host = assembly::staged();
    let loader = host.files(Files::Convert).unwrap();
    let converter = loader.query::<ISceneConverterAbi>().unwrap();
    let ncb = host.loader(Source::Ncb).unwrap();
    let mut write = |buffer: &str, image: &str| {
        doc["buffers"][0]["uri"] = buffer.into();
        doc["images"][0]["uri"] = image.into();
        fs::write(&source, serde_json::to_vec(&doc).unwrap()).unwrap();
    };
    let convert = |file: &Path| -> Option<ComArc<INcStringAbi>> {
        converter
            .convert(
                NcCopyFromBufferOffset::new(0, file.to_str().unwrap().as_bytes()),
                NcCopyFromBufferOffset::new(0, dest.to_str().unwrap().as_bytes()),
            )
            .into_result()
            .unwrap()
            .into()
    };
    let mut failures = Vec::new();
    for (buffer, image, reason) in [
        ("file:mesh.bin", "emissive.png", "absolute buffer"),
        ("mesh.bin", "file:emissive.png", "absolute image"),
        ("file://remote/a", "emissive.png", "buffer file URI authority"),
        ("mesh.bin", "file://remote/a", "image file URI authority"),
        ("absent.bin", "emissive.png", "read buffer"),
        ("mesh.bin", "absent.png", "read image"),
    ] {
        write(buffer, image);
        let report = loader
            .load(NcCopyFromBufferOffset::new(0, source.to_str().unwrap().as_bytes()))
            .into_result()
            .unwrap();
        let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().unwrap().into();
        assert!(scene.is_none());
        let error = convert(&source).unwrap();
        assert!(!dest.exists());
        fs::write(&dest, b"keep").unwrap();
        assert!(convert(&source).is_some());
        assert_eq!(fs::read(&dest).unwrap(), b"keep");
        fs::remove_file(&dest).unwrap();
        failures.push((report, error, reason));
    }

    let mut expected = None;
    let absolute = source.as_path();
    for (prefix, input) in [
        ("file:", absolute),
        ("file://", absolute),
        ("file://localhost", absolute),
        ("", absolute),
        ("", Path::new("../scene assets/test.gltf")),
    ] {
        let path = |file: &str| {
            if prefix.is_empty() {
                file.to_owned()
            } else {
                format!("{prefix}{}", uri_path(&assets.join(file)))
            }
        };
        write(&path("mesh.bin"), &path("emissive.png"));
        assert_sibling(&launch::load_scene(&loader, input).unwrap());
        if dest.exists() {
            fs::remove_file(&dest).unwrap();
        }
        assert!(convert(input).is_none());
        assert_sibling(&launch::load_scene(&ncb, &dest).unwrap());
        let bytes = fs::read(&dest).unwrap();
        assert_eq!(&bytes, expected.get_or_insert_with(|| bytes.clone()));
    }
    drop(converter);
    drop(loader);
    for (report, error, reason) in failures {
        let message = report.diagnostic().into_result().unwrap().to_string().unwrap();
        assert!(message.contains(reason), "{message}");
        assert_eq!(message, error.to_string().unwrap());
    }
}
