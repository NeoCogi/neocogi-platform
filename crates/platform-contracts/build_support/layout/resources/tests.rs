//! Filesystem behavior of exclusive slots, preparation failure and competing owners.
use super::*;

/// Isolated package and output roots; every write stays inside this temporary fixture.
struct Fixture {
    /// Keeps all source/output directories alive until the assertion finishes.
    _directory: tempfile::TempDir,
    /// Consuming package identity, distinct from the source tree.
    manifest: PathBuf,
    /// Mutable authored resources.
    source: PathBuf,
    /// Shared staged application root.
    output: PathBuf,
}
impl Fixture {
    /// Constructs a real package-like source tree with one file.
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let manifest = directory.path().join("package");
        let source = manifest.join("source");
        let output = directory.path().join("output");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("keep"), b"one").unwrap();
        Self {
            _directory: directory,
            manifest,
            source,
            output,
        }
    }
    /// Maps the complete source directory into one destination slot.
    fn mapping(&self, destination: &str) -> Resource {
        Resource {
            source: self.source.clone(),
            destination: destination.into(),
        }
    }
    /// Installs the fixture's ordinary complete snapshot.
    fn stage(&self) -> io::Result<()> {
        stage_resources(&self.manifest, &self.output, &[self.mapping("assets")])
    }
}

/// A successful rebuild is an exact snapshot, including empty directories and deletions.
#[test]
fn snapshots_prune_rename_preserve_timestamps_and_restore_deleted_outputs() {
    let f = Fixture::new();
    fs::write(f.source.join("obsolete"), []).unwrap();
    fs::create_dir(f.source.join("empty")).unwrap();
    f.stage().unwrap();
    assert!(f.output.join("assets/empty").is_dir());
    let timestamp = fs::metadata(f.output.join("assets/keep")).unwrap().modified().unwrap();
    f.stage().unwrap();
    assert_eq!(fs::metadata(f.output.join("assets/keep")).unwrap().modified().unwrap(), timestamp);
    fs::remove_file(f.source.join("obsolete")).unwrap();
    fs::rename(f.source.join("keep"), f.source.join("renamed")).unwrap();
    f.stage().unwrap();
    assert!(!f.output.join("assets/obsolete").exists());
    assert!(!f.output.join("assets/keep").exists());
    assert_eq!(fs::read(f.output.join("assets/renamed")).unwrap(), b"one");
    fs::remove_dir_all(f.output.join("assets")).unwrap();
    f.stage().unwrap();
    assert!(f.output.join("assets/empty").is_dir());
    let receipts = fs::read_to_string(f.output.join(".neocogi-layout.json")).unwrap();
    assert!(!receipts.contains(f.manifest.to_str().unwrap()), "receipt must not disclose build paths");
}

/// One package owns its destination slot even when the source or shape changes.
#[test]
fn a_b_a_and_file_directory_replacement() {
    let f = Fixture::new();
    let file = f.manifest.join("file");
    fs::write(&file, b"A").unwrap();
    let mapping = || Resource {
        source: file.clone(),
        destination: "assets".into(),
    };
    stage_resources(&f.manifest, &f.output, &[mapping()]).unwrap();
    assert!(f.output.join("assets").is_file());
    f.stage().unwrap();
    assert!(f.output.join("assets/keep").is_file());
    stage_resources(&f.manifest, &f.output, &[mapping()]).unwrap();
    assert_eq!(fs::read(f.output.join("assets")).unwrap(), b"A");
    fs::create_dir(f.source.join("nested")).unwrap();
    fs::write(f.source.join("nested/member"), []).unwrap();
    f.stage().unwrap();
    fs::remove_dir_all(f.source.join("nested")).unwrap();
    f.stage().unwrap();
    assert!(!f.output.join("assets/nested").exists());
}

/// Prefix/duplicate mappings reject before any candidate can replace existing output.
#[test]
fn overlaps_and_invalid_paths_are_rejected_before_publication() {
    let f = Fixture::new();
    for (a, b) in [("assets", "assets/child"), ("assets/child", "assets"), ("assets", "./assets")] {
        assert!(stage_resources(&f.manifest, &f.output, &[f.mapping(a), f.mapping(b)]).is_err());
    }
    for path in [
        "",
        ".",
        "../escape",
        "/absolute",
        "a/../../escape",
        "lib",
        "lib/plugin.so",
        ".neocogi-layout.json",
    ] {
        assert!(stage_resources(&f.manifest, &f.output, &[f.mapping(path)]).is_err(), "{path}");
    }
    assert!(!f.output.join("assets").exists());
}

/// Unclaimed output is never silently adopted and deleted.
#[test]
fn existing_unclaimed_content_and_other_packages_are_preserved() {
    let f = Fixture::new();
    fs::create_dir_all(f.output.join("assets")).unwrap();
    fs::write(f.output.join("assets/foreign"), b"foreign").unwrap();
    assert!(f.stage().unwrap_err().to_string().contains("without ownership"));
    assert_eq!(fs::read(f.output.join("assets/foreign")).unwrap(), b"foreign");
    fs::remove_dir_all(f.output.join("assets")).unwrap();
    f.stage().unwrap();
    let other = f.manifest.with_file_name("other");
    fs::create_dir(&other).unwrap();
    for destination in ["assets", "assets/child", "."] {
        assert!(stage_resources(&other, &f.output, &[f.mapping(destination)]).is_err());
    }
    stage_resources(&other, &f.output, &[f.mapping("other-assets")]).unwrap();
    assert!(f.output.join("assets/keep").exists());
    assert!(f.output.join("other-assets/keep").exists());
}

/// Every candidate is prepared before publishing any mapping.
#[test]
fn missing_later_source_does_not_publish_an_earlier_candidate() {
    let f = Fixture::new();
    f.stage().unwrap();
    fs::write(f.source.join("keep"), b"new").unwrap();
    let missing = Resource {
        source: f.manifest.join("missing"),
        destination: "another".into(),
    };
    assert!(stage_resources(&f.manifest, &f.output, &[f.mapping("assets"), missing]).is_err());
    assert_eq!(fs::read(f.output.join("assets/keep")).unwrap(), b"one");
}

/// Competing compiler processes/threads cannot both claim a shared subtree.
#[test]
fn simultaneous_package_claims_have_one_owner() {
    let f = Fixture::new();
    let other = f.manifest.with_file_name("other");
    fs::create_dir(&other).unwrap();
    let results = std::thread::scope(|scope| {
        let a = scope.spawn(|| stage_resources(&f.manifest, &f.output, &[f.mapping("assets")]).is_ok());
        let b = scope.spawn(|| stage_resources(&other, &f.output, &[f.mapping("assets")]).is_ok());
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(results.0, results.1);
    assert!(f.output.join("assets/keep").is_file());
}

/// Symlinks neither expand deletion authority nor become copied inputs.
#[cfg(unix)]
#[test]
fn symlinks_reject_without_following_external_storage() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    let outside = f.manifest.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("protected"), b"protected").unwrap();
    symlink(&outside, f.source.join("link")).unwrap();
    assert!(f.stage().is_err());
    fs::remove_file(f.source.join("link")).unwrap();
    fs::create_dir_all(&f.output).unwrap();
    symlink(&outside, f.output.join("assets")).unwrap();
    assert!(f.stage().is_err());
    assert_eq!(fs::read(outside.join("protected")).unwrap(), b"protected");
    fs::remove_file(f.output.join("assets")).unwrap();
    f.stage().unwrap();
    symlink(&outside, f.output.join("assets/extra")).unwrap();
    f.stage().unwrap();
    assert!(!f.output.join("assets/extra").exists());
    assert!(outside.join("protected").exists(), "pruning must not follow an old child symlink");
}

/// All inputs are considered before any temporary candidate is created, independent of mapping order.
/// An existing installed slot and its receipts must survive a rejected cross-mapping configuration.
#[test]
fn temporary_candidates_cannot_be_copied_by_another_mapping() {
    for empty in [false, true] {
        for reverse in [false, true] {
            let f = Fixture::new();
            f.stage().unwrap();
            let receipts = fs::read(f.output.join(".neocogi-layout.json")).unwrap();
            let input = f.manifest.join("input.txt");
            fs::write(&input, b"A").unwrap();
            let shared = f.output.join("shared");
            fs::create_dir(&shared).unwrap();
            if !empty {
                fs::write(shared.join("keep"), b"keep").unwrap();
            }
            let mut mappings = vec![
                Resource {
                    source: input,
                    destination: "shared/a.txt".into(),
                },
                Resource {
                    source: shared.clone(),
                    destination: "b".into(),
                },
            ];
            if reverse {
                mappings.reverse();
            }
            let error = stage_resources(&f.manifest, &f.output, &mappings).unwrap_err().to_string();
            assert!(error.contains("temporary directory") && error.contains("inside resource input"), "{error}");
            assert!(error.contains(shared.to_str().unwrap()), "diagnostic must name the conflicting path: {error}");
            assert_eq!(fs::read(f.output.join("assets/keep")).unwrap(), b"one");
            assert_eq!(fs::read(f.output.join(".neocogi-layout.json")).unwrap(), receipts);
            assert!(!f.output.join("b").exists());
            assert!(!shared.join("a.txt").exists());
            assert_eq!(
                children(&shared).unwrap().len(),
                usize::from(!empty),
                "no temporary payload may enter the input"
            );
        }
    }
}

/// A nested output would copy itself recursively. Copying an already owned slot onto itself is safe
/// when its temporary sibling lies outside the input, so that supported rebuild must remain valid.
#[test]
fn nested_outputs_reject_but_owned_source_equal_to_destination_is_allowed() {
    let f = Fixture::new();
    let nested = f.source.join("out");
    let error = stage_resources(&f.manifest, &nested, &[f.mapping("assets")]).unwrap_err().to_string();
    assert!(error.contains("temporary directory") && error.contains("inside resource input"), "{error}");
    assert!(!nested.join("assets").exists());
    assert!(!nested.join(".neocogi-layout.json").exists());
    f.stage().unwrap();
    let installed = f.output.join("assets");
    stage_resources(
        &f.manifest,
        &f.output,
        &[Resource {
            source: installed.clone(),
            destination: "assets".into(),
        }],
    )
    .unwrap();
    assert_eq!(fs::read(installed.join("keep")).unwrap(), b"one");
}

/// Directory, file and trailing-dot spellings must reject a link anywhere in the supplied input path.
/// Canonicalizing first would erase the link. A rejection leaves installed assets and receipts unchanged.
#[cfg(unix)]
#[test]
fn source_ancestors_are_checked_before_canonicalization() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    f.stage().unwrap();
    let receipts = fs::read(f.output.join(".neocogi-layout.json")).unwrap();
    let real = f.manifest.join("real");
    fs::create_dir_all(real.join("assets")).unwrap();
    fs::write(real.join("assets/value.txt"), b"value").unwrap();
    symlink(&real, f.manifest.join("linked")).unwrap();
    symlink(real.join("assets/value.txt"), f.manifest.join("linked-file")).unwrap();
    for input in [
        "linked/assets",
        "linked/assets/value.txt",
        "linked/.",
        "linked/assets/../assets/value.txt",
        "linked-file",
    ] {
        let resource = Resource {
            source: f.manifest.join(input),
            destination: "new-assets".into(),
        };
        let error = stage_resources(&f.manifest, &f.output, &[resource]).unwrap_err().to_string();
        assert!(error.contains("symlink"), "{input}: {error}");
        assert!(!f.output.join("new-assets").exists());
        assert_eq!(fs::read(f.output.join("assets/keep")).unwrap(), b"one");
        assert_eq!(fs::read(f.output.join(".neocogi-layout.json")).unwrap(), receipts);
    }
    stage_resources(
        &f.manifest,
        &f.output,
        &[Resource {
            source: real.join("assets"),
            destination: "new-assets".into(),
        }],
    )
    .unwrap();
    assert_eq!(fs::read(f.output.join("new-assets/value.txt")).unwrap(), b"value");
}

/// One optional model sharing its directory with runtime-created files.
fn slot(input: Option<PathBuf>) -> FileSlot {
    FileSlot {
        destination: "assets/model".into(),
        source: input,
    }
}

/// Missing, edited and unexpected outputs have intentionally different semantics.
#[test]
fn files_restore_missing_entries_but_never_adopt_manual_changes() {
    let f = Fixture::new();
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(f.output.clone()),
    };
    let path = f.output.join("assets/model");
    let stage = |present: bool| stage_file_slots(&f.manifest, &layout, &[slot(present.then(|| f.source.join("keep")))]);
    stage(false).unwrap();
    assert!(!path.exists());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"manual").unwrap();
    assert!(stage(false).is_err() && stage(true).is_err());
    fs::remove_file(&path).unwrap();
    // Preserve even old source times across explicit deployments.
    let input = fs::File::options().write(true).open(f.source.join("keep")).unwrap();
    input
        .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000))
        .unwrap();
    stage(true).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), input.metadata().unwrap().modified().unwrap());
    let installed = Stamp::read(&path).unwrap();
    stage(true).unwrap();
    assert!(installed == Stamp::read(&path).unwrap());
    fs::remove_file(&path).unwrap();
    stage(true).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"one");
    fs::write(&path, b"edited").unwrap();
    assert!(stage(true).is_err() && stage(false).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"edited");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(stage(false).is_err());
    assert!(stage_file_slots(&f.manifest, &layout, &[slot(Some(f.source.clone()))]).is_err());
}

/// A later conflict must prevent earlier replacements even if already prepared.
#[test]
fn detached_and_split_outputs_cannot_retire_or_partially_update_files() {
    for profile_known in [true, false] {
        let f = Fixture::new();
        let layout = super::super::CargoLayout {
            profile: profile_known.then(|| f.manifest.clone()),
            destination: Some(f.output.clone()),
        };
        let stage = |present: bool| {
            stage_file_slots(
                &f.manifest,
                &layout,
                &[
                    FileSlot {
                        destination: "shared".into(),
                        source: Some(f.source.join("keep")),
                    },
                    slot(present.then(|| f.source.join("keep"))),
                ],
            )
        };
        stage(true).unwrap();
        fs::write(f.source.join("keep"), b"two").unwrap();
        assert!(stage(false).unwrap_err().to_string().contains("fresh export"));
        assert_eq!(fs::read(f.output.join("shared")).unwrap(), b"one");
        assert_eq!(fs::read(f.output.join("assets/model")).unwrap(), b"one");
        fs::remove_file(f.output.join("assets/model")).unwrap();
        stage(false).unwrap();
        assert_eq!(fs::read(f.output.join("shared")).unwrap(), b"two");
    }
}

/// No switch of owner, mapping kind or physical root grants deletion rights.
#[test]
fn managed_file_authority_is_exclusive_and_bound_to_the_profile() {
    let f = Fixture::new();
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(f.output.clone()),
    };
    let path = f.output.join("assets/model");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"manual").unwrap();
    let absent = || stage_file_slots(&f.manifest, &layout, &[slot(None)]);
    assert!(absent().is_err());
    fs::remove_file(&path).unwrap();
    stage_file_slots(&f.manifest, &layout, &[slot(Some(f.source.join("keep")))]).unwrap();
    assert!(stage_file_slots(&f.source, &layout, &[slot(None)]).is_err());
    assert!(stage_file_slots(&f.manifest, &layout, &[slot(None), slot(None)]).is_err());
    assert!(f.stage().is_err());
    assert!(stage_resources(&f.manifest, &f.output, &[f.mapping("assets/model")]).is_err());
    stage_resources(&f.manifest, &f.output, &[f.mapping("tree")]).unwrap();
    assert!(stage_file_slots(&f.manifest, &layout, &[FileSlot { destination: "tree".into(), source: None }]).is_err());
    let moved = f.manifest.join("moved");
    fs::rename(&f.output, &moved).unwrap();
    let relocated = super::super::CargoLayout {
        profile: Some(moved.clone()),
        destination: Some(moved.clone()),
    };
    assert!(stage_file_slots(&f.manifest, &relocated, &[slot(None)]).is_err());
    fs::rename(moved, &f.output).unwrap();
    for invalid in [r#"{"version":1,"resources":[]}"#, "broken"] {
        fs::write(f.output.join(".neocogi-layout.json"), invalid).unwrap();
        assert!(absent().unwrap_err().to_string().contains("clean output"));
        assert_eq!(fs::read(&path).unwrap(), b"one");
    }
}

/// A profile alias has mirror semantics. A linked leaf is never an absent file.
#[cfg(unix)]
#[test]
fn profile_alias_allows_withdrawal_without_touching_siblings_or_links() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir_all(&f.output).unwrap();
    let alias = f.manifest.join("alias");
    symlink(&f.output, &alias).unwrap();
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(alias),
    };
    let stage = |present: bool| stage_file_slots(&f.manifest, &layout, &[slot(present.then(|| f.source.join("keep")))]);
    stage(true).unwrap();
    let cache = f.output.join("assets/cache");
    let installed = f.output.join("assets/model");
    fs::write(&cache, b"keep").unwrap();
    stage(false).unwrap();
    assert!(!installed.exists());
    symlink(&cache, installed).unwrap();
    assert!(stage(false).is_err());
    assert_eq!(fs::read(cache).unwrap(), b"keep");
}

/// No output may double as another slot's input in the same invocation.
/// A managed name may still name its own unchanged file.
#[test]
fn cross_slot_input_rejects_in_both_orders_before_any_publication() {
    let f = Fixture::new();
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(f.output.clone()),
    };
    let stage = |slots: &[FileSlot]| stage_file_slots(&f.manifest, &layout, slots);
    let model = f.output.join("assets/model");
    let receipt = f.output.join(".neocogi-layout.json");
    stage(&[slot(Some(f.source.join("keep")))]).unwrap();
    stage(&[slot(Some(model.clone()))]).unwrap();
    let original = fs::read(&receipt).unwrap();
    for reverse in [true, false] {
        let mut slots = [
            slot(None),
            FileSlot {
                destination: "backup".into(),
                source: Some(model.clone()),
            },
        ];
        if reverse {
            slots.reverse();
        }
        assert!(stage(&slots).unwrap_err().to_string().contains("another staged output"));
        assert_eq!(fs::read(&model).unwrap(), b"one");
        assert_eq!(fs::read(&receipt).unwrap(), original);
        assert!(!f.output.join("backup").exists());
    }
}

/// A different package or an omitted slot may still replace its output.
#[test]
fn omitted_claims_cannot_supply_file_slots() {
    let f = Fixture::new();
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(f.output.clone()),
    };
    f.stage().unwrap();
    let file = Resource {
        source: f.source.join("keep"),
        destination: "tree-file".into(),
    };
    stage_resources(&f.manifest, &f.output, &[file]).unwrap();
    let a = f.output.join("A");
    let receipt = f.output.join(".neocogi-layout.json");
    let put = |source| stage_file_slots(&f.manifest, &layout, &[FileSlot { destination: "A".into(), source }]);
    let snapshot = |path: &Path| (fs::read(path).unwrap(), fs::metadata(path).unwrap().modified().unwrap());
    let reject = |path: &Path| {
        let before = (snapshot(path), snapshot(&receipt), fs::read_dir(&f.output).unwrap().count());
        for manifest in [&f.manifest, &f.source] {
            let b = FileSlot {
                destination: "B".into(),
                source: Some(path.into()),
            };
            assert!(
                stage_file_slots(manifest, &layout, &[b])
                    .unwrap_err()
                    .to_string()
                    .contains("another staged output")
            );
            assert_eq!((snapshot(path), snapshot(&receipt), fs::read_dir(&f.output).unwrap().count()), before);
            assert!(!f.output.join("B").exists());
        }
    };
    put(Some(f.source.join("keep"))).unwrap();
    for path in [&a, &receipt, &f.output.join("assets/keep"), &f.output.join("tree-file")] {
        reject(path);
    }
    let stamp = Stamp::read(&a).unwrap();
    for claim in [Claim::Publishing(stamp.clone(), None), Claim::Publishing(None, stamp), Claim::File(None)] {
        {
            let mut ledger = Ledger::open(&f.output).unwrap();
            ledger.receipts.resources.iter_mut().find(|e| e.destination == Path::new("A")).unwrap().claim = claim;
            ledger.write().unwrap();
        }
        reject(&a);
    }
    assert!(put(Some(a)).is_err());
    let sibling = f.output.join("assets-old");
    fs::write(&sibling, b"authored").unwrap();
    stage_file_slots(
        &f.manifest,
        &layout,
        &[FileSlot {
            destination: "B".into(),
            source: Some(sibling),
        }],
    )
    .unwrap();
    assert_eq!(fs::read(f.output.join("B")).unwrap(), b"authored");
}

/// Each explicit deployment repeats checks on components erased by canonicalization.
#[cfg(unix)]
#[test]
fn switching_an_input_ancestor_to_a_link_rejects_both_deployments() {
    let f = Fixture::new();
    let gate = f.manifest.join("gate");
    fs::create_dir(&gate).unwrap();
    let source = gate.join("../source");
    let layout = super::super::CargoLayout {
        profile: Some(f.output.clone()),
        destination: Some(f.output.clone()),
    };
    let tree = || {
        stage_resources(
            &f.manifest,
            &f.output,
            &[Resource {
                source: source.clone(),
                destination: "tree".into(),
            }],
        )
    };
    let file = || stage_file_slots(&f.manifest, &layout, &[slot(Some(source.join("keep")))]);
    tree().unwrap();
    file().unwrap();
    let receipts = fs::read(f.output.join(".neocogi-layout.json")).unwrap();
    fs::remove_dir(&gate).unwrap();
    std::os::unix::fs::symlink(&f.source, &gate).unwrap();
    assert!(tree().unwrap_err().to_string().contains("symlink"));
    assert!(file().unwrap_err().to_string().contains("symlink"));
    assert_eq!(fs::read(f.output.join(".neocogi-layout.json")).unwrap(), receipts);
    assert_eq!(fs::read(f.output.join("tree/keep")).unwrap(), b"one");
    assert_eq!(fs::read(f.output.join("assets/model")).unwrap(), b"one");
}
