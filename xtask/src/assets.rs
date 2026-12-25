//! Explicit, pinned sample downloads; build scripts never perform network I/O.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use neocogi_platform_contracts::build::layout::FileSlot;
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

/// One upstream object with an immutable revision URL and SHA-256 digest.
struct Asset<'a> {
    /// Basename beneath the requested destination directory.
    name: &'static str,
    /// Immutable upstream source, independent of mutable branch tips.
    url: &'static str,
    /// Lowercase hex SHA-256 of the exact authored bytes.
    digest: &'a str,
}

/// Model and environment revisions are independently pinned; licenses remain checked in beside assets.
const ASSETS: &[Asset<'static>] = &[
    Asset {
        name: crate::artwork::DAMAGED_HELMET,
        url: "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/8f492390ddc7a2ae221a1369ef560589cf8c70fb/Models/DamagedHelmet/glTF-Binary/DamagedHelmet.glb",
        digest: "a1e3b04de97b11de564ce6e53b95f02954a297f0008183ac63a4f5974f6b32d8",
    },
    Asset {
        name: crate::artwork::BRAINSTEM,
        url: "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Assets/8f492390ddc7a2ae221a1369ef560589cf8c70fb/Models/BrainStem/glTF-Binary/BrainStem.glb",
        digest: "ddda3a53b5c9771f992463034a430340ba2bac571e5869c723f7cba4976e9174",
    },
    Asset {
        name: crate::artwork::CANNON_EXTERIOR,
        url: "https://raw.githubusercontent.com/KhronosGroup/glTF-Sample-Environments/3a030b54c2e4f0f4d469eec2f98f47398c9a2a30/Cannon_Exterior.hdr",
        digest: "7d65926ed2fa41c121738af2addf1fd5f1ae42d12ff77255e2679777f06c984b",
    },
];

/// Resolve the workspace's authored directory without walking through a link.
/// Missing tails are valid before an explicit download. Fetch, preparation and
/// native deployment must agree on every existing directory component.
pub(crate) fn gltf_download_directory(root: &Path) -> Result<PathBuf> {
    let mut directory = root.to_path_buf();
    for component in ["examples", "native", "gltf", "assets"] {
        directory.push(component);
        match directory.symlink_metadata() {
            Ok(meta) => ensure!(meta.is_dir(), "expected an ordinary artwork directory: {}", directory.display()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error).with_context(|| format!("inspect {}", directory.display())),
        }
    }
    Ok(directory)
}

/// Declare every managed name on each deployment, including withdrawn files.
/// An incomplete set of downloads is usable only alongside an independent NCB.
pub(crate) fn inventory(root: &Path) -> Result<Vec<FileSlot>> {
    use crate::artwork::{CONVERSIONS, DOWNLOADS, LICENSES, STAGED_DIR};
    let downloads = gltf_download_directory(root)?;
    let mut slots = Vec::new();
    for name in DOWNLOADS.into_iter().chain(CONVERSIONS) {
        let path = downloads.join(name);
        slots.push(FileSlot {
            destination: Path::new(STAGED_DIR).join(name),
            source: regular_leaf(&path)?.then_some(path),
        });
    }
    let (originals, conversions) = slots.split_at(DOWNLOADS.len());
    let enabled = originals.iter().all(|slot| slot.source.is_some()) || conversions.iter().any(|slot| slot.source.is_some());
    if !enabled {
        for slot in &mut slots {
            slot.source = None;
        }
    }
    let gltf = downloads.parent().expect("authored glTF directory");
    slots.extend(LICENSES.into_iter().map(|name| FileSlot {
        destination: Path::new(STAGED_DIR).join(name),
        source: enabled.then(|| gltf.join(name)),
    }));
    Ok(slots)
}

/// Return true for a regular file and false for a missing leaf. Inspect links
/// themselves so even a matching target cannot pass as a staged download.
fn regular_leaf(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                meta.is_file(),
                "expected a regular file at {}. Move the existing entry before fetching",
                path.display()
            );
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error).with_context(|| format!("inspect {}", path.display())),
    }
}

/// Require the authored downloads needed by native staging before starting qualification.
pub(crate) fn require_gltf_downloads(directory: &Path) -> Result<()> {
    for asset in ASSETS {
        let path = directory.join(asset.name);
        ensure!(
            regular_leaf(&path)?,
            "required glTF input is missing: {}; run cargo xtask fetch-gltf-examples first",
            path.display()
        );
    }
    Ok(())
}

/// Hash a stream without retaining another full model/HDR allocation.
pub(crate) fn digest(reader: impl io::Read) -> Result<String> {
    let mut hash = Sha256::new();
    io::copy(&mut io::BufReader::new(reader), &mut hash)?;
    Ok(format!("{:x}", hash.finalize()))
}

/// Verify caching first, then stage in the destination filesystem and atomically replace on success.
fn verified_download(path: &Path, asset: &Asset<'_>, download: impl FnOnce(&mut fs::File) -> Result<()>) -> Result<()> {
    if regular_leaf(path)? && digest(fs::File::open(path).with_context(|| format!("read {}", path.display()))?)? == asset.digest {
        println!("Verified {}", path.display());
        return Ok(());
    }
    let mut temporary = tempfile::NamedTempFile::new_in(path.parent().context("asset has no parent directory")?)?;
    download(temporary.as_file_mut()).with_context(|| format!("download {}", asset.url))?;
    ensure!(
        digest(fs::File::open(temporary.path())?)? == asset.digest,
        "SHA-256 mismatch for {}; existing file preserved",
        path.display()
    );
    temporary.persist(path).with_context(|| format!("install {}", path.display()))?;
    println!("Downloaded {}", path.display());
    Ok(())
}

/// Fetch only missing/corrupt assets using Rust HTTPS, with a bounded network deadline.
pub(crate) fn fetch(destination: &Path) -> Result<()> {
    preflight(destination)?;
    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(60))).build().into();
    for asset in ASSETS {
        verified_download(&destination.join(asset.name), asset, |file| {
            io::copy(&mut agent.get(asset.url).call()?.body_mut().as_reader(), file)?;
            Ok(())
        })?;
    }
    Ok(())
}

/// Inspect all leaves before constructing a transport, even on a cold cache.
fn preflight(destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)?;
    for asset in ASSETS {
        regular_leaf(&destination.join(asset.name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// Corruption and transport failure cannot replace a file or leave staging debris.
    #[test]
    fn verified_cache_and_atomic_install() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("Model.glb");
        let expected = digest(&b"valid"[..]).unwrap();
        let asset = Asset {
            name: "Model.glb",
            url: "https://example.test/model",
            digest: &expected,
        };
        fs::write(&path, b"old").unwrap();
        let result = verified_download(&path, &asset, |file| {
            file.write_all(b"corrupt")?;
            Ok(())
        });
        assert!(result.unwrap_err().to_string().contains("SHA-256 mismatch"));
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert!(
            verified_download(&path, &asset, |file| {
                file.write_all(b"partial")?;
                anyhow::bail!("transport failure")
            })
            .is_err()
        );
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        verified_download(&path, &asset, |file| {
            file.write_all(b"valid")?;
            Ok(())
        })
        .unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"valid");
        verified_download(&path, &asset, |_| panic!("verified cache must not access the network")).unwrap();
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    /// Only an absent leaf admits a cold download. Bad directory shapes remain errors.
    #[test]
    fn cold_download_and_metadata_errors() {
        let dir = tempfile::tempdir().unwrap();
        let digest = digest(&b"model"[..]).unwrap();
        let asset = Asset {
            name: "model.glb",
            url: "unused",
            digest: &digest,
        };
        let leaf = dir.path().join(asset.name);
        preflight(dir.path()).unwrap();
        verified_download(&leaf, &asset, |file| Ok(file.write_all(b"model")?)).unwrap();
        assert_eq!(fs::read(&leaf).unwrap(), b"model");
        assert!(regular_leaf(dir.path()).is_err());
        assert!(regular_leaf(&dir.path().join("invalid\0name")).unwrap_err().to_string().contains("inspect"));
    }

    /// A matching digest cannot make a linked target usable by native staging.
    #[cfg(unix)]
    #[test]
    fn links_never_count_as_downloads() {
        use std::os::unix::fs::symlink;
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let leaf = dir.path().join(crate::artwork::CANNON_EXTERIOR);
        symlink(&target, &leaf).unwrap();
        let expected = digest(&b"valid"[..]).unwrap();
        let asset = Asset {
            name: crate::artwork::CANNON_EXTERIOR,
            url: "unused",
            digest: &expected,
        };
        for contents in [Some("valid"), Some("stale"), None] {
            if let Some(contents) = contents {
                fs::write(&target, contents).unwrap();
            } else {
                fs::remove_file(&target).unwrap();
            }
            let error = verified_download(&leaf, &asset, |_| panic!("linked leaf reached transport")).unwrap_err();
            assert!(error.to_string().contains(asset.name));
            // A missing first model must not start network work before the last leaf is checked.
            assert!(preflight(dir.path()).unwrap_err().to_string().contains(asset.name));
            assert_eq!(fs::read_link(&leaf).unwrap(), target);
            assert_eq!(fs::read_to_string(&target).ok().as_deref(), contents);
        }
        for model in &ASSETS[..2] {
            fs::write(dir.path().join(model.name), b"model").unwrap();
        }
        assert!(require_gltf_downloads(dir.path()).unwrap_err().to_string().contains(asset.name));
    }

    /// A retained staged HDR cannot satisfy the authored download prerequisite.
    #[test]
    fn requires_authored_gltf_downloads() {
        let directory = tempfile::tempdir().unwrap();
        let authored = directory.path().join("authored");
        let staged = directory.path().join("profile/assets/gltf");
        fs::create_dir(&authored).unwrap();
        fs::create_dir_all(&staged).unwrap();
        for asset in ASSETS {
            fs::write(staged.join(asset.name), b"old").unwrap();
            fs::write(authored.join(asset.name), b"current").unwrap();
        }
        require_gltf_downloads(&authored).unwrap();
        let hdr = authored.join(crate::artwork::CANNON_EXTERIOR);
        fs::remove_file(&hdr).unwrap();
        let error = require_gltf_downloads(&authored).unwrap_err().to_string();
        assert!(error.contains(&hdr.display().to_string()), "{error}");
        assert!(error.contains("cargo xtask fetch-gltf-examples"), "{error}");
        assert!(staged.join(crate::artwork::CANNON_EXTERIOR).is_file());
    }

    /// The environment keeps its own upstream revision and integrity pin.
    #[test]
    fn pins_models_and_environment_separately() {
        assert_eq!(ASSETS.iter().map(|asset| asset.name).collect::<Vec<_>>(), crate::artwork::DOWNLOADS);
        assert!(ASSETS[0].url.contains("8f492390ddc7a2ae221a1369ef560589cf8c70fb"));
        assert!(ASSETS[1].url.contains("8f492390ddc7a2ae221a1369ef560589cf8c70fb"));
        assert!(ASSETS[2].url.contains("glTF-Sample-Environments/3a030b54c2e4f0f4d469eec2f98f47398c9a2a30"));
        assert_eq!(ASSETS[2].name, "Cannon_Exterior.hdr");
        for asset in ASSETS {
            assert_eq!(asset.digest.len(), 64);
        }
    }
}

#[cfg(test)]
mod deployment_tests {
    use super::*;
    use crate::artwork::{CONVERSIONS, DOWNLOADS, LICENSES, STAGED_DIR};
    use neocogi_platform_contracts::build::layout::{CargoLayout, stage_file_slots};

    /// A single output hosts other files and the viewer's runtime-generated cache.
    /// Only the explicit inventory can change on a fresh application build.
    #[test]
    fn full_inventory_conversion_only_withdrawal_and_restoration() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let downloads = gltf_download_directory(&root).unwrap();
        let gltf = downloads.parent().unwrap();
        let app = root.join("examples/native");
        fs::create_dir_all(gltf).unwrap();
        let profile = root.join("profile");
        let layout = CargoLayout {
            profile: Some(profile.clone()),
            destination: Some(profile.clone()),
        };
        let deploy = || stage_file_slots(&app, &layout, &inventory(&root).unwrap());
        let dest = profile.join(STAGED_DIR);
        deploy().unwrap();
        fs::create_dir_all(&downloads).unwrap();
        fs::create_dir_all(&dest).unwrap();
        let cache = dest.join("Cannon_Exterior.ibl");
        fs::write(&cache, b"runtime").unwrap();
        for name in LICENSES {
            fs::write(gltf.join(name), name).unwrap();
        }
        fs::write(downloads.join(DOWNLOADS[0]), b"partial").unwrap();
        deploy().unwrap();
        assert!(!dest.join(DOWNLOADS[0]).exists());
        for name in DOWNLOADS {
            fs::write(downloads.join(name), name).unwrap();
        }
        deploy().unwrap();
        for name in DOWNLOADS.into_iter().chain(LICENSES) {
            assert_eq!(fs::read(dest.join(name)).unwrap(), name.as_bytes());
        }
        for name in DOWNLOADS {
            fs::remove_file(downloads.join(name)).unwrap();
        }
        let conversion = CONVERSIONS[0];
        fs::write(downloads.join(conversion), b"NCB").unwrap();
        deploy().unwrap();
        assert_eq!(fs::read(dest.join(conversion)).unwrap(), b"NCB");
        assert!(dest.join(LICENSES[0]).is_file());
        assert!(!dest.join(DOWNLOADS[0]).exists());
        fs::remove_file(dest.join(conversion)).unwrap();
        deploy().unwrap();
        assert_eq!(fs::read(dest.join(conversion)).unwrap(), b"NCB");
        fs::remove_file(downloads.join(conversion)).unwrap();
        deploy().unwrap();
        assert!(!dest.join(conversion).exists());
        assert!(!dest.join(LICENSES[0]).exists());
        assert_eq!(fs::read(cache).unwrap(), b"runtime");
    }

    /// Workspace fetch, qualification and deployment reject linked directories before writes.
    #[cfg(unix)]
    #[test]
    fn authored_downloads_reject_links_at_every_level() {
        for component in ["examples", "examples/native", "examples/native/gltf", "examples/native/gltf/assets"] {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let link = root.join(component);
            fs::create_dir_all(link.parent().unwrap()).unwrap();
            let foreign = root.join("other");
            fs::create_dir(&foreign).unwrap();
            std::os::unix::fs::symlink(&foreign, link).unwrap();
            assert!(gltf_download_directory(&root).is_err());
            assert!(inventory(&root).is_err());
            assert!(fs::read_dir(foreign).unwrap().next().is_none());
        }
    }
}
