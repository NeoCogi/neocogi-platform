//! Explicit, independently owned optional files in a shared resource directory.
use super::{Claim, Ledger, SourceKind, StagedResources, Stamp, check_destination, source};
use crate::build::layout::{CargoLayout, copy_candidate, files_equal};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// One name in a package's complete inventory. Omission leaves a claim untouched.
pub struct FileSlot {
    /// Nonempty application-relative file name, exclusive even when absent.
    pub destination: PathBuf,
    /// A required ordinary input, or explicit absence in the development mirror.
    pub source: Option<PathBuf>,
}

/// One change paired with a recoverable Publishing record.
struct Change {
    /// Index in the exclusively locked ledger.
    index: usize,
    /// Complete unopened-by-consumers sibling, or removal if absent.
    candidate: Option<tempfile::NamedTempFile>,
}

/// Installs a fixed inventory without claiming its directory or other siblings.
/// Only a proven profile mirror can withdraw a previously installed file.
/// An edited or foreign output stops staging. Like tree publication, individual
/// renames can succeed before an I/O failure. Repeat the invocation to converge.
pub fn stage_file_slots(manifest: &Path, layout: &CargoLayout, slots: &[FileSlot]) -> io::Result<StagedResources> {
    let root = layout.destination.as_deref().ok_or_else(|| io::Error::other("no native output selected"))?;
    let inputs = slots
        .iter()
        .map(|slot| slot.source.as_deref().map(regular_input).transpose())
        .collect::<io::Result<Vec<_>>>()?;
    let mut ledger = Ledger::open(root)?;
    let mirror = layout.profile.as_deref().map(Path::canonicalize).transpose()?.as_ref() == Some(&ledger.root);
    let indices = ledger.reserve(manifest, slots.iter().map(|slot| &slot.destination), Claim::File(None))?;
    // Other packages and omitted slots may replace or withdraw their outputs
    // later. Only an exact self-refresh can proceed to stamp verification.
    for (&own, input) in indices.iter().zip(&inputs) {
        if let Some(input) = input
            && let Ok(name) = input.strip_prefix(&ledger.root)
            && (name == Path::new(".neocogi-layout.json")
                || ledger.receipts.resources.iter().enumerate().any(|(index, entry)| match entry.claim {
                    Claim::Tree => name.starts_with(&entry.destination),
                    Claim::File(_) | Claim::Publishing(..) => index != own && name == entry.destination,
                }))
        {
            return Err(io::Error::other(format!("resource input {} is another staged output", input.display())));
        }
    }
    let mut tracked = StagedResources::default();
    let mut changes = Vec::new();
    for (index, input) in indices.into_iter().zip(inputs) {
        if let Some(change) = prepare(&mut ledger, index, input, mirror, &mut tracked)? {
            changes.push(change);
        }
    }
    // Grant only the two exact identities before any file operation. A failed
    // final receipt write leaves the same recoverable state as an interrupted loop.
    ledger.write()?;
    if !changes.is_empty() {
        for change in changes {
            change.publish(&mut ledger)?;
        }
        ledger.write()?;
    }
    Ok(tracked)
}

/// Resolve sources before output setup can create a missing input.
fn regular_input(path: &Path) -> io::Result<PathBuf> {
    let input = source(path).map_err(|error| io::Error::new(error.kind(), format!("resource input {}: {error}", path.display())))?;
    match input.kind {
        SourceKind::File => Ok(input.path),
        SourceKind::Directory => Err(io::Error::other(format!("expected a regular file: {}", path.display()))),
    }
}

/// Retain manual changes, even at a previously owned destination.
fn conflict(path: &Path) -> io::Error {
    io::Error::other(format!("unexpected staged file {}; move it aside or use a clean output", path.display()))
}

/// Absence means NotFound exclusively. A directory or special entry must never
/// look like a missing file when comparing either endpoint of an intent.
fn observed(path: &Path) -> io::Result<Option<Stamp>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Stamp::read(path)?.map(Some).ok_or_else(|| conflict(path)),
        Ok(_) => Err(conflict(path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Recover any previous intent, then prepare a whole sibling or a verified
/// withdrawal. Nothing on disk is published until all slots pass this check.
fn prepare(ledger: &mut Ledger, index: usize, input: Option<PathBuf>, mirror: bool, tracked: &mut StagedResources) -> io::Result<Option<Change>> {
    let entry = &mut ledger.receipts.resources[index];
    let path = ledger.root.join(&entry.destination);
    let old = observed(&path)?;
    let owned = match &entry.claim {
        Claim::File(installed) => old == *installed,
        Claim::Publishing(previous, next) => old == *previous || old == *next,
        Claim::Tree => unreachable!("file reservation excludes tree claims"),
    };
    if old.is_some() && !owned {
        return Err(conflict(&path));
    }
    let (candidate, next) = match input {
        Some(input) => {
            tracked.outputs.push(path.clone());
            tracked.inputs.push(input.clone());
            if old.is_some() && files_equal(&input, &path)? {
                entry.claim = Claim::File(old);
                return Ok(None);
            }
            let file = copy_candidate(&input, &path)?;
            let stamp = Stamp::read(file.path())?.ok_or_else(|| conflict(file.path()))?;
            (Some(file), Some(stamp))
        }
        None if old.is_none() => {
            entry.claim = Claim::File(None);
            return Ok(None);
        }
        None if !mirror => {
            return Err(io::Error::other(format!(
                "cannot retire {} outside a Cargo profile; use a fresh export root",
                path.display()
            )));
        }
        None => (None, None),
    };
    entry.claim = Claim::Publishing(old, next);
    Ok(Some(Change { index, candidate }))
}

impl Change {
    /// Confirm the old endpoint immediately before mutation and the new one
    /// immediately after. Never delete to make way for a replacement.
    fn publish(self, ledger: &mut Ledger) -> io::Result<()> {
        let entry = &mut ledger.receipts.resources[self.index];
        let path = ledger.root.join(&entry.destination);
        let Claim::Publishing(previous, next) = &entry.claim else {
            unreachable!("every change has a prepared intent");
        };
        check_destination(&ledger.root, &path)?;
        if observed(&path)? != *previous {
            return Err(conflict(&path));
        }
        if let Some(file) = self.candidate {
            file.persist(&path).map_err(|error| error.error)?;
        } else {
            fs::remove_file(&path)?;
        }
        let actual = observed(&path)?;
        if actual != *next {
            return Err(conflict(&path));
        }
        entry.claim = Claim::File(actual);
        Ok(())
    }
}

/// Interrupt replacement or removal after each persisted boundary. A retry
/// accepts the old or new stamp, never an unrelated file written in between.
#[test]
fn retry_after_each_publication_boundary() {
    for remove in [true, false] {
        for boundary in 0..=3 {
            for edited in [false, true] {
                let fixture = tempfile::tempdir().unwrap();
                let manifest = fixture.path();
                let root = manifest.join("profile");
                let input = manifest.join("authored");
                let path = root.join("model");
                let layout = CargoLayout {
                    profile: Some(root.clone()),
                    destination: Some(root.clone()),
                };
                let stage = |present: bool| {
                    stage_file_slots(
                        manifest,
                        &layout,
                        &[FileSlot {
                            source: present.then(|| input.clone()),
                            destination: "model".into(),
                        }],
                    )
                };
                fs::write(&input, b"old").unwrap();
                stage(true).unwrap();
                fs::write(&input, b"new").unwrap();
                {
                    let mut ledger = Ledger::open(&root).unwrap();
                    let change = prepare(&mut ledger, 0, (!remove).then(|| input.clone()), true, &mut StagedResources::default())
                        .unwrap()
                        .unwrap();
                    if boundary >= 1 {
                        ledger.write().unwrap();
                    }
                    if boundary >= 2 {
                        change.publish(&mut ledger).unwrap();
                        if boundary == 3 {
                            ledger.write().unwrap();
                        }
                    } else if edited {
                        fs::write(&path, b"third").unwrap();
                        assert!(change.publish(&mut ledger).is_err());
                    }
                }
                if edited {
                    fs::write(&path, b"third").unwrap();
                    assert!(stage(!remove).is_err());
                    assert_eq!(fs::read(path).unwrap(), b"third");
                } else {
                    stage(!remove).unwrap();
                    if remove {
                        assert!(!path.exists());
                    } else {
                        assert_eq!(fs::read(path).unwrap(), b"new");
                    }
                }
            }
        }
    }
}
