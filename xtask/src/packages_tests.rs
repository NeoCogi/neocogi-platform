//! Adversarial archive and release metadata fixtures; one offline Cargo resolution proves that a lock alone is insufficient.
use super::*;
use flate2::{Compression, write::GzEncoder};

/// Fail early on a bad explicit runtime selection without searching the current directory or PATH.
#[test]
fn windows_sdl2_requires_an_explicit_nonempty_file() {
    let root = tempfile::tempdir().unwrap();
    let dll = root.path().join("SDL2.dll");
    assert!(read_sdl2_dll(Path::new("SDL2.dll")).is_err());
    assert!(read_sdl2_dll(root.path()).is_err());
    assert!(read_sdl2_dll(&dll).is_err());
    fs::write(&dll, []).unwrap();
    assert!(read_sdl2_dll(&dll).is_err());
    fs::write(&dll, b"selected").unwrap();
    assert_eq!(read_sdl2_dll(&dll).unwrap(), b"selected");
}

/// Stable and nightly can share an output directory or produce separate library paths.
/// Supply each provider without changing its contents or replacing a conflicting runtime.
#[test]
fn windows_sdl2_follows_the_qualified_library() {
    let root = tempfile::tempdir().unwrap();
    for output in ["debug", "stable/debug"] {
        let directory = root.path().join(output);
        fs::create_dir_all(&directory).unwrap();
        let provider = directory.join("nc_platform.dll");
        let dll = directory.join("SDL2.dll");
        fs::write(&provider, b"provider").unwrap();
        stage_sdl2_dll(&provider, b"selected").unwrap();
        stage_sdl2_dll(&provider, b"selected").unwrap();
        assert!(stage_sdl2_dll(&provider, b"other").is_err());
        assert_eq!(fs::read(&dll).unwrap(), b"selected");
        assert_eq!(fs::read(&provider).unwrap(), b"provider");
    }
    assert!(!root.path().join("SDL2.dll").exists());
}

/// The checkout itself and its descendants fail before creating a workspace. A sibling can share its name prefix.
#[test]
fn qualification_requires_an_external_temporary_parent() {
    let directories = tempfile::tempdir().unwrap();
    let checkout = directories.path().join("checkout");
    let inside = checkout.join("inside");
    let sibling = directories.path().join("checkout-sibling");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir(&sibling).unwrap();
    for parent in [&checkout, &inside] {
        let error = external_workspace(&checkout, parent).unwrap_err().to_string();
        assert!(error.contains(parent.to_str().unwrap()), "{error}");
        assert!(error.contains(TEMP_DIRECTORY_SETTING), "{error}");
    }
    assert_eq!(fs::read_dir(&inside).unwrap().count(), 0);
    let (owner, workspace) = external_workspace(&checkout, &sibling).unwrap();
    assert_eq!(workspace.parent(), Some(sibling.canonicalize().unwrap().as_path()));
    drop(owner);
    assert!(!workspace.exists());
}

/// Alias spellings cannot admit an internal location, and an outside alias uses its real parent.
#[cfg(unix)]
#[test]
fn qualification_checks_the_targets_of_temporary_directory_aliases() {
    use std::os::unix::fs::symlink;

    let directories = tempfile::tempdir().unwrap();
    let checkout = directories.path().join("checkout");
    let inside = checkout.join("inside");
    let outside = directories.path().join("outside");
    let checkout_alias = directories.path().join("checkout-alias");
    let inside_alias = directories.path().join("inside-alias");
    let outside_alias = directories.path().join("outside-alias");
    fs::create_dir_all(&inside).unwrap();
    fs::create_dir(&outside).unwrap();
    symlink(&checkout, &checkout_alias).unwrap();
    symlink(&inside, &inside_alias).unwrap();
    symlink(&outside, &outside_alias).unwrap();
    let error = external_workspace(&checkout_alias, &inside_alias).unwrap_err().to_string();
    assert!(error.contains(inside_alias.to_str().unwrap()), "{error}");
    assert!(error.contains(inside.to_str().unwrap()), "{error}");
    assert_eq!(fs::read_dir(&inside).unwrap().count(), 0);
    let (_owner, workspace) = external_workspace(&checkout_alias, &outside_alias).unwrap();
    assert_eq!(workspace.parent(), Some(outside.canonicalize().unwrap().as_path()));
}

/// Cargo's receipt must name the normal native cdylib; examples and metadata cannot mask a missing library.
#[test]
fn normal_platform_artifact_is_required() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory
        .path()
        .join(format!("{}nc_platform.{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_EXTENSION));
    let manifest = directory.path().join("Cargo.toml");
    fs::write(&path, []).unwrap();
    fs::write(&manifest, []).unwrap();
    let manifest = manifest.canonicalize().unwrap();
    let id = "platform-shim 0.3.0-alpha.2";
    let receipt = serde_json::json!({
        "reason": "compiler-artifact",
        "package_id": id,
        "manifest_path": manifest,
        "target": { "name": "nc_platform", "kind": ["cdylib"] },
        "filenames": [directory.path().join("libnc_platform.rmeta"), path]
    });
    let qualify = |json: &[u8]| qualified_library(json, directory.path(), id, &manifest);
    let output = format!("{{\"reason\":\"build-finished\",\"success\":true}}\n{receipt}\n");
    assert_eq!(qualify(output.as_bytes()).unwrap(), path.canonicalize().unwrap());
    assert!(qualify(format!("{receipt}\n{receipt}\n").as_bytes()).is_err());
    let mut example = receipt.clone();
    example["target"]["kind"] = serde_json::json!(["example"]);
    assert!(qualify(example.to_string().as_bytes()).is_err());
    assert!(qualify(b"").is_err());
    assert!(qualify(b"not JSON").is_err());
}

/// Each phase selects pre-created output paths distinct from the other phase and any concurrent run.
#[test]
fn qualification_directories_are_explicit_private_overrides() {
    let checkout = tempfile::tempdir().unwrap();
    let parent = tempfile::tempdir().unwrap();
    let configured_target = checkout.path().join("developer-target");
    let mut roots = HashSet::new();
    let first = private_cargo_artifacts(&configured_target).unwrap();
    let second = private_cargo_artifacts(&configured_target).unwrap();
    for artifacts in [&first, &second] {
        let (_run, workspace) = external_workspace(checkout.path(), parent.path()).unwrap();
        let root = artifacts._owner.path();
        assert_eq!(root.parent(), Some(configured_target.as_path()));
        for (toolchain, cwd, outputs) in [
            (None, checkout.path(), &artifacts.package),
            (Some("stable"), workspace.as_path(), &artifacts.consumer),
        ] {
            let (target, build) = (&outputs.target, &outputs.build);
            assert_eq!(target.parent(), Some(root));
            assert_eq!(build.parent(), Some(target.as_path()));
            assert!(roots.insert(target.clone()));
            assert!(roots.insert(build.clone()));
            assert!(target.is_dir());
            assert!(build.is_dir());
            let command = outputs.command(crate::process::cargo(cwd, toolchain));
            assert_eq!(command.get_current_dir(), Some(cwd));
            let env: BTreeMap<_, _> = command.get_envs().collect();
            assert_eq!(env[std::ffi::OsStr::new("CARGO_TARGET_DIR")], Some(target.as_os_str()));
            assert_eq!(env[std::ffi::OsStr::new("CARGO_BUILD_BUILD_DIR")], Some(build.as_os_str()));
            if let Some(toolchain) = toolchain {
                let command = extracted_cargo(toolchain, cwd, outputs);
                let env: BTreeMap<_, _> = command.get_envs().collect();
                for key in TEMP_DIRECTORY_KEYS {
                    assert_eq!(env[std::ffi::OsStr::new(key)], workspace.parent().map(Path::as_os_str));
                }
            }
        }
    }
    let first_root = first._owner.path().to_owned();
    drop(first);
    assert!(!first_root.exists());
    assert!(second.package.target.is_dir() && second.consumer.build.is_dir());
    drop(second);
    assert_eq!(fs::read_dir(configured_target).unwrap().count(), 0);
}

/// Model the Windows runner checkout and a non-incremental contracts test object.
/// The old private directories gave 261 UTF-16 units including the extended path prefix.
#[test]
fn windows_qualification_leaves_room_for_contracts_objects() {
    let target = tempfile::tempdir().unwrap();
    let artifacts = private_cargo_artifacts(target.path()).unwrap();
    let relative = artifacts.consumer.build.strip_prefix(target.path()).unwrap();
    let object = Path::new(r"\\?\D:\a\neocogi-platform\neocogi-platform\target")
        .join(relative)
        .join("debug/build/neocogi-platform-contracts/859defe15f0300fb/out")
        .join("neocogi_platform_contracts-ebf79321ec65cb8e.neocogi_platform_contracts.dd2117b8ef91551a-cgu.0.rcgu.o");
    let length = object.to_str().unwrap().encode_utf16().count();
    assert!(length < 260, "projected Windows object path is {length} UTF-16 units: {}", object.display());
}

/// The shim receipt binds the private output to the exact package source selected by this Cargo.
#[test]
fn qualification_accepts_only_its_own_reported_library() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("qualification");
    fs::create_dir(&target).unwrap();
    let filename = format!("{}nc_platform.{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_EXTENSION);
    let manifest = directory.path().join("Cargo.toml");
    let alternate = directory.path().join("alternate.toml");
    fs::write(&manifest, []).unwrap();
    fs::write(&alternate, []).unwrap();
    let manifest = manifest.canonicalize().unwrap();
    let receipt = |path: &Path, package_id: &str, manifest: &Path| {
        fs::write(path, []).unwrap();
        serde_json::json!({
            "reason": "compiler-artifact",
            "package_id": package_id,
            "manifest_path": manifest,
            "target": { "name": "nc_platform", "kind": ["cdylib"] },
            "filenames": [path],
        })
        .to_string()
    };
    let own = target.join(&filename);
    let qualify = |json: String| qualified_library(json.as_bytes(), &target, "resolved-shim", &manifest);
    assert_eq!(qualify(receipt(&own, "resolved-shim", &manifest)).unwrap(), own.canonicalize().unwrap());
    assert!(qualify(receipt(&directory.path().join(filename), "resolved-shim", &manifest)).is_err());
    assert!(qualify(receipt(&own, "alternate-id", &manifest)).is_err());
    assert!(qualify(receipt(&own, "resolved-shim", &alternate)).is_err());
}

/// The whole resolved release set must come from the archives even when names and versions match.
#[test]
fn extracted_resolution_rejects_foreign_and_missing_package_sources() {
    let directory = tempfile::tempdir().unwrap();
    let mut metadata = metadata();
    metadata.workspace_members.remove(SHIM);
    let mut expected = BTreeMap::new();
    for (name, package) in RELEASE_ORDER.iter().zip(&mut metadata.packages) {
        let manifest = directory.path().join(format!("{name}.toml"));
        fs::write(&manifest, []).unwrap();
        package.manifest_path = manifest.clone();
        expected.insert(*name, manifest.canonicalize().unwrap());
    }
    assert_eq!(extracted_shim_id(&metadata, &expected).unwrap(), SHIM);
    let alternate = directory.path().join("alternate.toml");
    fs::write(&alternate, []).unwrap();
    for index in 0..RELEASE_ORDER.len() {
        let original = std::mem::replace(&mut metadata.packages[index].manifest_path, alternate.clone());
        let error = extracted_shim_id(&metadata, &expected).unwrap_err().to_string();
        assert!(error.contains(RELEASE_ORDER[index]) && error.contains("alternate.toml"), "{error}");
        metadata.packages[index].manifest_path = original;
    }
    let mut duplicate = package(SHIM);
    duplicate.id = "duplicate".into();
    duplicate.manifest_path = expected[SHIM].clone();
    metadata.packages.push(duplicate);
    assert!(extracted_shim_id(&metadata, &expected).unwrap_err().to_string().contains("multiple"));
    metadata.packages.pop();
    let shim = metadata.packages.remove(RELEASE_ORDER.len() - 1);
    assert!(extracted_shim_id(&metadata, &expected).unwrap_err().to_string().contains("did not resolve"));
    metadata.workspace_members.insert(shim.id.clone());
    metadata.packages.push(shim);
    assert!(extracted_shim_id(&metadata, &expected).unwrap_err().to_string().contains("nonmember"));
}

/// Fixture registry identity, independently checked against the archived manifest.
fn package(name: &str) -> Package {
    Package {
        id: name.into(),
        name: name.into(),
        version: "0.1.0-alpha.2".into(),
        manifest_path: PathBuf::new(),
        publish: Some(vec!["crates-io".into()]),
    }
}

/// Build an archive with selectable missing inputs, dependency tables and raw malformed members.
fn archive(directory: &Path, owner: &str, omitted: &[&str], dependency: &str, extra: Option<(&str, tar::EntryType)>) -> Vec<u8> {
    let package = package(owner);
    let prefix = format!("{owner}-{}", package.version);
    let required = match owner {
        SDK => CONTRACTS,
        SHIM => SDK,
        _ => "",
    };
    let dependency = if dependency.is_empty() && !required.is_empty() {
        format!("[dependencies.{required}]\nversion='={}'\n", package.version)
    } else {
        dependency.to_owned()
    };
    let mut files = BTreeMap::from([
        (
            "Cargo.toml".to_owned(),
            format!("[package]\nname={owner:?}\nversion={:?}\n{dependency}", package.version),
        ),
        ("README.md".into(), "Documentation".into()),
        ("LICENSE".into(), "License notice".into()),
    ]);
    if owner == CONTRACTS {
        for index in 0..SCHEMA_COUNT {
            files.insert(format!("schemas/{index}.ncidl"), "declaration".into());
        }
    }
    if matches!(owner, SDK | SHIM) {
        for name in DOCUMENTATION_FILES {
            files.insert((*name).to_owned(), "Packaged documentation fixture".into());
        }
    }
    let path = directory.join("fixture.crate");
    let mut archive = tar::Builder::new(GzEncoder::new(fs::File::create(&path).unwrap(), Compression::fast()));
    for (name, content) in files {
        if omitted.contains(&name.as_str()) {
            continue;
        }
        append(&mut archive, &format!("{prefix}/{name}"), tar::EntryType::Regular, content.as_bytes());
    }
    if let Some((name, kind)) = extra {
        append(&mut archive, &format!("{prefix}/{name}"), kind, b"");
    }
    archive.into_inner().unwrap().finish().unwrap();
    fs::read(path).unwrap()
}

/// Raw headers let traversal tests exercise inspection instead of the builder's path rejection.
fn append(writer: &mut tar::Builder<GzEncoder<fs::File>>, name: &str, kind: tar::EntryType, bytes: &[u8]) {
    assert!(name.len() < 100);
    let mut header = tar::Header::new_gnu();
    header.as_mut_bytes()[..name.len()].copy_from_slice(name.as_bytes());
    header.set_entry_type(kind);
    header.set_mode(0o644);
    header.set_size(bytes.len() as u64);
    header.set_cksum();
    writer.append(&header, bytes).unwrap();
}

/// Ordinary registry-only Cargo manifests remain sufficient; inspection does not require a checkout.
#[test]
fn normalized_registry_inputs() {
    let directory = tempfile::tempdir().unwrap();
    let archive = archive(directory.path(), "library", &[], "[dependencies.helper]\nversion='=0.1.0-alpha.1'\n", None);
    assert_eq!(inspect_archive(&archive, &package("library")).unwrap(), "library-0.1.0-alpha.2");
}

/// Compare the actual unpacked pair. Equal lengths, names and archive
/// admission cannot establish that the packaged documentation matches.
#[test]
fn extracted_documentation_requires_byte_identity() {
    let directory = tempfile::tempdir().unwrap();
    let mut manifests = BTreeMap::new();
    for name in [SDK, SHIM] {
        let bytes = archive(directory.path(), name, &[], "", None);
        let prefix = inspect_and_unpack_archive(&bytes, &package(name), directory.path()).unwrap();
        manifests.insert(name, directory.path().join(prefix).join("Cargo.toml"));
    }
    let shim = manifests[SHIM].parent().unwrap();
    fs::write(shim.join("README.md"), b"shim-specific instructions").unwrap();
    compare_documentation(&manifests).unwrap();
    for file in DOCUMENTATION_FILES {
        let path = shim.join(file);
        let mut contents = fs::read(&path).unwrap();
        contents[0] ^= 1;
        fs::write(&path, &contents).unwrap();
        let error = compare_documentation(&manifests).unwrap_err().to_string();
        assert!(error.contains(SDK) && error.contains(SHIM) && error.contains(file), "{error}");
        fs::remove_file(&path).unwrap();
        assert!(compare_documentation(&manifests).unwrap_err().to_string().contains(file));
        contents[0] ^= 1;
        fs::write(path, contents).unwrap();
    }
    compare_documentation(&manifests).unwrap();
}

/// Catch drift in the authored guides before running the full archive build.
#[test]
fn checkout_guides_match_the_workspace_version() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let manifests = BTreeMap::from([
        (SDK, root.join("crates/platform/Cargo.toml")),
        (SHIM, root.join("crates/platform-dylib/Cargo.toml")),
    ]);
    verify_guide_links(root, &manifests, env!("CARGO_PKG_VERSION")).unwrap();
}

/// A packaged guide must keep the complete release-specific set of links and
/// both referenced headings. Checkout-only files are deliberately separate.
#[test]
fn packaged_guides_match_the_selected_release() {
    let checkout = tempfile::tempdir().unwrap();
    let root = checkout.path();
    let packages = tempfile::tempdir().unwrap();
    let mut manifests = BTreeMap::new();
    let version = "0.5.0-alpha.2";
    for (name, extras) in [
        (
            SDK,
            &["docs/contracts/RENDER_SURFACES.md#linked-host-attachment", "crates/platform-dylib/README.md"][..],
        ),
        (SHIM, &["docs/project/RELEASING.md"][..]),
    ] {
        let dir = packages.path().join(name);
        fs::create_dir(&dir).unwrap();
        manifests.insert(name, dir.join("Cargo.toml"));
        let mut readme = String::new();
        for &destination in SHARED_GUIDES.iter().chain(extras) {
            let file = root.join(destination.split('#').next().unwrap());
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, "## Linked host attachment\n## Performance qualification\n").unwrap();
            readme.push_str(&format!("[guide]({REPOSITORY}blob/v{version}/{destination})\n"));
        }
        let guide = if name == SDK {
            include_str!("../../crates/platform/README.md")
        } else {
            include_str!("../../crates/platform-dylib/README.md")
        };
        // Use the real code fences with the synthetic version and fixture links.
        for block in guide.replace("\r\n", "\n").split("<!-- example: ").skip(1) {
            let example = block.split_once("\n```\n").unwrap().0;
            readme.push_str(&format!("<!-- example: {}\n```\n", example.replace(env!("CARGO_PKG_VERSION"), version)));
        }
        fs::write(dir.join("README.md"), readme).unwrap();
    }
    let check = || verify_guide_links(root, &manifests, version);
    check().unwrap();
    let sdk = packages.path().join(SDK).join("README.md");
    let original = fs::read_to_string(&sdk).unwrap();
    let first = original.lines().next().unwrap();
    for changed in [
        original.replace("v0.5.0-alpha.2", "master"),
        original.replace("v0.5.0-alpha.2", "v0.5.0-alpha.1"),
        original.replace(first, ""),
        original.replace("examples/native/README.md", "xtask/README.md"),
        format!("{original}[extra]({REPOSITORY}blob/v{version}/README.md)"),
    ] {
        fs::write(&sdk, changed).unwrap();
        let message = check().unwrap_err().to_string();
        assert!(message.contains(SDK) && message.contains(version) && message.contains("link"), "{message}");
    }
    fs::write(&sdk, &original).unwrap();
    let development = original.replace("v0.5.0-alpha.2", "1.2-wip");
    let sdk_links = ["docs/contracts/RENDER_SURFACES.md#linked-host-attachment", "crates/platform-dylib/README.md"];
    verify_guide(root, SDK, &development, "1.2.0-wip", &sdk_links).unwrap();
    assert!(verify_guide(root, SDK, &development, version, &sdk_links).is_err());
    for text in ["## Renamed", "## Linked host attachment\n## Linked host attachment"] {
        fs::write(root.join("docs/contracts/RENDER_SURFACES.md"), text).unwrap();
        let message = check().unwrap_err().to_string();
        assert!(message.contains("heading") && message.contains("#linked-host-attachment"), "{message}");
    }
    fs::write(root.join("docs/contracts/RENDER_SURFACES.md"), "## Linked host attachment\n").unwrap();
    fs::remove_file(root.join("docs/project/RELEASING.md")).unwrap();
    let message = check().unwrap_err().to_string();
    assert!(
        message.contains(SHIM) && message.contains("missing guide docs/project/RELEASING.md"),
        "{message}"
    );
}

/// Replacing the original path after intake cannot change the archive admitted or unpacked.
#[test]
fn qualification_uses_the_same_owned_bytes_for_admission_and_unpacking() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("release.crate");
    let destination = directory.path().join("packages");
    fs::create_dir(&destination).unwrap();
    fs::write(&source, archive(directory.path(), "library", &[], "", None)).unwrap();
    let snapshot = fs::read(&source).unwrap();
    fs::write(&source, archive(directory.path(), "replacement", &[], "", None)).unwrap();

    let prefix = inspect_and_unpack_archive(&snapshot, &package("library"), &destination).unwrap();
    assert_eq!(prefix, "library-0.1.0-alpha.2");
    let manifest = fs::read_to_string(destination.join(prefix).join("Cargo.toml")).unwrap();
    assert!(manifest.contains("name=\"library\""));
    assert_eq!(fs::read_dir(&destination).unwrap().count(), 1);
}

/// All release notices and the normalized manifest are required independently of Cargo's success.
#[test]
fn missing_required_inputs() {
    let directory = tempfile::tempdir().unwrap();
    for missing in ["Cargo.toml", "README.md", "LICENSE"] {
        let archive = archive(directory.path(), "library", &[missing], "", None);
        let error = inspect_archive(&archive, &package("library")).unwrap_err().to_string();
        assert!(error.contains(&format!("missing regular {missing} in ")), "{error}");
    }
}

/// SDK and shim archives cannot pass release qualification with missing images, evidence or credits.
#[test]
fn implementation_packages_include_complete_readme_assets() {
    let directory = tempfile::tempdir().unwrap();
    for owner in ["neocogi-platform", "neocogi-platform-dylib"] {
        let complete = archive(directory.path(), owner, &[], "", None);
        inspect_archive(&complete, &package(owner)).unwrap();
        for missing in DOCUMENTATION_FILES {
            let incomplete = archive(directory.path(), owner, &[missing], "", None);
            let error = inspect_archive(&incomplete, &package(owner)).unwrap_err().to_string();
            assert!(error.contains("missing packaged documentation") && error.contains(missing), "{error}");
        }
    }
}

/// Slash-separated nested requirements and archive keys have the same
/// components even when the host rebuilds the path with backslashes.
#[test]
fn archive_members_match_by_component_and_kind() {
    let directory = tempfile::tempdir().unwrap();
    let owner = package(SDK);
    let asset = "docs/images/brainstem.png";
    let alternate = "docs//images/./brainstem.png";
    let nested = archive(directory.path(), SDK, &[asset], "", Some((alternate, tar::EntryType::Regular)));
    assert_eq!(inspect_archive(&nested, &owner).unwrap(), format!("{SDK}-{}", owner.version));

    for (omit, name, kind, reason) in [
        (None, alternate, tar::EntryType::Regular, "duplicate archive member"),
        (None, asset, tar::EntryType::Directory, "duplicate archive member"),
        (
            Some(asset),
            asset,
            tar::EntryType::Directory,
            "missing packaged documentation docs/images/brainstem.png",
        ),
        (
            Some("Cargo.toml"),
            "Cargo.toml",
            tar::EntryType::Directory,
            "archive manifest must be a regular file",
        ),
    ] {
        let bytes = archive(directory.path(), SDK, omit.as_slice(), "", Some((name, kind)));
        let error = inspect_archive(&bytes, &owner).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

/// A Unix member with literal backslashes cannot supply a nested document.
#[cfg(unix)]
#[test]
fn archive_preserves_literal_backslashes() {
    let directory = tempfile::tempdir().unwrap();
    let bytes = archive(
        directory.path(),
        SHIM,
        &["docs/images/brainstem.png"],
        "",
        Some((r"docs\images\brainstem.png", tar::EntryType::Regular)),
    );
    let error = inspect_archive(&bytes, &package(SHIM)).unwrap_err().to_string();
    assert!(error.contains("missing packaged documentation docs/images/brainstem.png"), "{error}");
}

/// Paths, Git checkouts and workspace inheritance reject in all normal/build/dev target tables.
#[test]
fn nonregistry_dependencies_in_all_tables() {
    let directory = tempfile::tempdir().unwrap();
    for group in [
        "dependencies",
        "build-dependencies",
        "dev-dependencies",
        "target.'cfg(unix)'.dependencies",
        "target.'cfg(unix)'.build-dependencies",
        "target.'cfg(unix)'.dev-dependencies",
    ] {
        for source in ["path='../checkout'", "git='https://example.test/sdk'", "workspace=true"] {
            let archive = archive(directory.path(), "library", &[], &format!("[{group}.helper]\n{source}\n"), None);
            assert!(inspect_archive(&archive, &package("library")).unwrap_err().to_string().contains("nonregistry"));
        }
    }
}

/// Parent traversal, duplicate paths, symlinks, hard links and local review notes reject before unpacking.
#[test]
fn unsafe_members_and_review_notes() {
    let directory = tempfile::tempdir().unwrap();
    for (name, kind, reason) in [
        ("../../escape", tar::EntryType::Regular, "invalid archive path"),
        ("OPEN_ITEMS.md", tar::EntryType::Regular, "local review notes"),
        ("ADVERSARIAL_REVIEW.md", tar::EntryType::Regular, "local review notes"),
        ("link", tar::EntryType::Symlink, "nonregular member"),
        ("link", tar::EntryType::Link, "nonregular member"),
        ("LICENSE", tar::EntryType::Regular, "duplicate archive member"),
        ("./LICENSE", tar::EntryType::Regular, "duplicate archive member"),
    ] {
        let archive = archive(directory.path(), "library", &[], "", Some((name, kind)));
        let error = inspect_archive(&archive, &package("library")).unwrap_err().to_string();
        assert!(error.contains(reason), "{name} yielded {error}");
        assert!(!directory.path().join("escape").exists());
    }
}

/// Only the contracts package may own the complete authored interface set.
#[test]
fn one_complete_schema_owner() {
    let directory = tempfile::tempdir().unwrap();
    for owner in [SDK, SHIM] {
        let duplicate = archive(directory.path(), owner, &[], "", Some(("copy.ncidl", tar::EntryType::Regular)));
        let error = inspect_archive(&duplicate, &package(owner)).unwrap_err().to_string();
        assert!(error.contains("source ownership"), "{error}");
    }
    let valid = archive(directory.path(), CONTRACTS, &[], "", None);
    inspect_archive(&valid, &package(CONTRACTS)).unwrap();
    let incomplete = archive(directory.path(), CONTRACTS, &["schemas/0.ncidl"], "", None);
    assert!(
        inspect_archive(&incomplete, &package(CONTRACTS))
            .unwrap_err()
            .to_string()
            .contains("source ownership")
    );
}

/// A well-formed archive for another package or version cannot certify the selected release.
#[test]
fn identity_mismatch() {
    let directory = tempfile::tempdir().unwrap();
    let archive = archive(directory.path(), "library", &[], "", None);
    let error = inspect_archive(&archive, &package("other")).unwrap_err().to_string();
    assert!(error.contains("invalid archive path"), "{error}");
    let mut wrong_version = package("library");
    wrong_version.version = "0.1.0-alpha.1".into();
    let error = inspect_archive(&archive, &wrong_version).unwrap_err().to_string();
    assert!(error.contains("invalid archive path"), "{error}");
    for (manifest, reason) in [
        ("", "missing its package identity"),
        ("[package]\nname='other'\nversion='0.1.0-alpha.2'\n", "identity differs"),
        ("[package]\nname='library'\nversion='wrong'\n", "identity differs"),
    ] {
        let path = directory.path().join("identity.crate");
        let mut writer = tar::Builder::new(GzEncoder::new(fs::File::create(&path).unwrap(), Compression::fast()));
        for (name, content) in [("Cargo.toml", manifest), ("README.md", "docs"), ("LICENSE", "license")] {
            append(
                &mut writer,
                &format!("library-0.1.0-alpha.2/{name}"),
                tar::EntryType::Regular,
                content.as_bytes(),
            );
        }
        writer.into_inner().unwrap().finish().unwrap();
        let error = inspect_archive(&fs::read(path).unwrap(), &package("library")).unwrap_err().to_string();
        assert!(error.contains(reason), "{error}");
    }
}

/// Model the actual workspace, including the new private Rust tools member.
fn metadata() -> Metadata {
    let mut packages: Vec<_> = RELEASE_ORDER.iter().map(|name| package(name)).collect();
    for name in PRIVATE {
        let mut package = package(name);
        package.publish = Some(vec![]);
        packages.push(package);
    }
    Metadata {
        workspace_members: packages.iter().map(|package| package.id.clone()).collect(),
        packages,
        target_directory: PathBuf::new(),
    }
}

/// Tools stay private, mixed versions reject, and unrelated registry dependencies are ignored.
#[test]
fn private_publication_and_versions() {
    let mut metadata = metadata();
    assert_eq!(published_packages(&metadata).unwrap().len(), 3);
    for index in 3..metadata.packages.len() {
        metadata.packages[index].publish = Some(vec!["crates-io".into()]);
        assert!(published_packages(&metadata).unwrap_err().to_string().contains("private package"));
        metadata.packages[index].publish = Some(vec![]);
    }
    metadata.packages[0].version = "different".into();
    assert!(published_packages(&metadata).unwrap_err().to_string().contains("inconsistent versions"));
    metadata.packages[0].version = "0.1.0-alpha.2".into();
    metadata.packages.push(package("unrelated"));
    assert_eq!(published_packages(&metadata).unwrap().len(), 3);
}

/// No extra release member, missing shim or unrestricted registry policy is accepted.
#[test]
fn exact_release_set_and_registry() {
    let mut metadata = metadata();
    metadata.workspace_members.remove("neocogi-platform-dylib");
    assert!(published_packages(&metadata).unwrap_err().to_string().contains("exactly contracts"));
    metadata.workspace_members.insert("neocogi-platform-dylib".into());
    metadata.workspace_members.insert("extra".into());
    metadata.packages.push(package("extra"));
    assert!(published_packages(&metadata).unwrap_err().to_string().contains("exactly contracts"));
    metadata.packages.pop();
    metadata.packages[0].publish = None;
    assert!(published_packages(&metadata).unwrap_err().to_string().contains("explicitly select"));
}

#[test]
fn deployment_code_cannot_reenter_the_contracts_archive() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["build_support/layout/mod.rs", "build_support/layout.rs"] {
        let bytes = archive(dir.path(), CONTRACTS, &[], "", Some((name, tar::EntryType::Regular)));
        assert!(
            inspect_archive(&bytes, &package(CONTRACTS))
                .unwrap_err()
                .to_string()
                .contains("application-owned")
        );
    }
}

/// Pin every alias and target section, even if the SDK already has a valid edge.
#[test]
fn release_edges_reject_relaxed_versions_and_optional_substitutes() {
    let sdk = package(SDK);
    let version = sdk.version.as_str();
    let check = |content: &str| pins::registry(&toml::from_str(content).unwrap(), SDK, version);
    let valid = format!("[dependencies]\nother='1'\n[dependencies.bindings]\npackage='{CONTRACTS}'\nversion='={version}'\n");
    check(&valid).unwrap();
    for bad in [version, "=0.5.0-alpha.1", "^0.5.0-alpha.2", "*", ">=0.5.0-alpha.2", ""] {
        assert!(check(&valid.replace(&format!("={version}"), bad)).is_err());
    }
    for prefix in ["", "target.'cfg(unix)'."] {
        for group in ["dependencies", "build-dependencies", "dev-dependencies"] {
            let section = format!("{prefix}{group}");
            let declaration = format!("[{section}.alias]\npackage='{CONTRACTS}'\nversion='={version}'\n");
            assert_eq!(check(&declaration).is_ok(), section == "dependencies");
            assert!(check(&format!("{valid}{}", declaration.replace(&format!("={version}"), version))).is_err());
        }
    }
    for extra in [
        "optional=true",
        "optional='yes'",
        "registry='vendor'",
        "workspace=true",
        "git='local'",
        "path='local'",
    ] {
        assert!(check(&format!("{valid}{extra}")).is_err());
    }
    for malformed in [
        "",
        "dependencies=1",
        "target=[]",
        "[target]\nwindows=1",
        "[dependencies]\nx=1",
        "[dependencies.x]\npackage=2\nversion='1'",
    ] {
        assert!(check(malformed).is_err());
    }
    let loose = valid.replace(&format!("={version}"), version);
    let t = tempfile::tempdir().unwrap();
    let bytes = archive(t.path(), SDK, &[], &loose, None);
    assert!(inspect_archive(&bytes, &package(SDK)).unwrap_err().to_string().contains("requires ="));
}

/// Cargo can resolve a relaxed requirement to exactly the same path and version.
/// Qualification must still reject the changed consumer declaration.
#[test]
fn local_resolution_is_not_a_pin() {
    let t = tempfile::tempdir().unwrap();
    let root = t.path();
    let version = "0.5.0-alpha.2";
    for dir in ["provider", "consumer"] {
        fs::create_dir_all(root.join(dir).join("src")).unwrap();
        fs::write(root.join(dir).join("src/lib.rs"), "").unwrap();
    }
    fs::write(
        root.join("provider/Cargo.toml"),
        format!("[package]\nname='{CONTRACTS}'\nversion='{version}'\nedition='2024'"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nmembers=['consumer']\nresolver='3'\n[patch.crates-io]\n{CONTRACTS}={{path='provider'}}"),
    )
    .unwrap();
    let mut ids = HashSet::new();
    for sign in ["=", ""] {
        let body = format!("[package]\nname='caller'\nversion='0.1.0'\nedition='2024'\n[dependencies]\n{CONTRACTS}='{sign}{version}'");
        fs::write(root.join("consumer/Cargo.toml"), &body).unwrap();
        let output = Command::new(env!("CARGO"))
            .current_dir(root)
            .args(["metadata", "--offline", "--format-version=1"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        let data: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let package = data["packages"].as_array().unwrap().iter().find(|p| p["name"] == CONTRACTS).unwrap();
        ids.insert(package["id"].as_str().unwrap().to_owned());
        assert_eq!(pins::registry(&toml::from_str(&body).unwrap(), "caller", version).is_ok(), sign == "=");
    }
    assert_eq!(ids.len(), 1);
}

/// Exercise packaged examples independently of link validation.
#[test]
fn exact_guides_check_sources_features_markers_and_complete_toml() {
    let version = env!("CARGO_PKG_VERSION");
    let original = include_str!("../../crates/platform/README.md");
    pins::guide(SDK, original, version).unwrap();
    let supplemental = format!("<!-- example: platform-registry -->\n```toml\n[build-dependencies]\n{CONTRACTS}='={version}'\n```");
    pins::guide(CONTRACTS, &supplemental, version).unwrap();
    assert!(pins::guide(CONTRACTS, &supplemental.replace("='=", "='"), version).is_err());
    for changed in [
        original.replacen(&format!("={version}"), version, 1),
        original.replace("../neocogi-platform/crates/platform", "wrong"),
        original.replace("sdk-vulkan-registry", "sdk-vulkan-checkout"),
        original.replace("<!-- example: sdk-default-registry -->", ""),
        original.replace("features = [\"vulkan\"]", "features = []"),
        original.replace("default-features = false", "default-features = true"),
        format!("{original}\n```toml\n[dependencies]\n{SDK}='={version}'\n```"),
        format!("{original}\n```toml title=\"Cargo.toml\"\n[dependencies]\n{SDK}='{version}'\n```"),
        format!("{original}\n`````toml\n[dependencies]\n{SDK}='{version}'\n`````"),
        format!("{original}\n```toml\n???\n```"),
        format!("{original}\n~~~toml\n[dependencies]"),
    ] {
        assert!(pins::guide(SDK, &changed, version).is_err());
    }
}
