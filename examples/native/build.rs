//! Optional local artwork is staged as file slots; ordinary builds never download assets.
#[path = "gltf/artwork.rs"]
mod artwork;
use artwork::{CONVERSIONS, DOWNLOADS, LICENSES, STAGED_DIR};
use std::{fs, io, path::Path};

/// Missing local artwork is ordinary. A link, wrong shape or read failure is a build error.
fn present(path: &Path, expected: fn(&fs::Metadata) -> bool) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) if expected(&meta) => true,
        Ok(_) => panic!("unexpected artwork entry type at {}", path.display()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => panic!("inspect artwork {}: {error}", path.display()),
    }
}

/// Stages present local artwork using the contracts crate's shared resource ownership policy.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(example_assets_available)");
    println!("cargo::rerun-if-changed=gltf/artwork.rs");
    println!("cargo::rerun-if-env-changed=NEOCOGI_CARGO_PROFILE_DIR");
    println!("cargo::rerun-if-env-changed=NEOCOGI_NATIVE_OUTPUT_DIR");
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let gltf = manifest.join("gltf");
    let downloads = gltf.join("assets");
    // Cargo treats a missing dependency as perpetually dirty. Watch the
    // nearest existing directory so first creation also invalidates the build.
    let watch = if present(&downloads, fs::Metadata::is_dir) { "gltf/assets" } else { "gltf" };
    println!("cargo::rerun-if-changed={watch}");
    use neocogi_platform_contracts::build::layout::{FileSlot, cargo_layout, stage_file_slots};
    let anchor = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let layout = cargo_layout(
        &anchor,
        std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(Into::into),
        std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(Into::into),
    )
    .expect("resolve native example layout");
    // Stage the scene plugin even for offline builds with no downloaded assets.
    let Some(output) = layout.destination.as_deref() else {
        println!("cargo::rustc-env=NEOCOGI_PLUGIN_STAGE_DIR=");
        println!("cargo::warning=Scene plugin and artwork staging need an absolute NEOCOGI_CARGO_PROFILE_DIR or NEOCOGI_NATIVE_OUTPUT_DIR");
        return;
    };
    println!("cargo::rustc-env=NEOCOGI_PLUGIN_STAGE_DIR={}", output.display());
    let mut slots: Vec<_> = DOWNLOADS
        .into_iter()
        .chain(CONVERSIONS)
        .map(|name| {
            let path = downloads.join(name);
            FileSlot {
                destination: Path::new(STAGED_DIR).join(name),
                source: present(&path, fs::Metadata::is_file).then_some(path),
            }
        })
        .collect();
    let (originals, conversions) = slots.split_at(DOWNLOADS.len());
    let complete = originals.iter().all(|slot| slot.source.is_some());
    if complete {
        println!("cargo::rustc-cfg=example_assets_available");
    }
    // A conversion can ship independently. Always submit the complete set of
    // names, including notices and withdrawals when no model remains enabled.
    let enabled = complete || conversions.iter().any(|slot| slot.source.is_some());
    if !enabled {
        for slot in &mut slots {
            slot.source = None;
        }
    }
    slots.extend(LICENSES.into_iter().map(|name| FileSlot {
        destination: Path::new(STAGED_DIR).join(name),
        source: enabled.then(|| gltf.join(name)),
    }));
    let staged = stage_file_slots(&manifest, &layout, &slots).expect("stage example artwork");
    for path in staged.inputs.into_iter().chain(staged.outputs) {
        println!("cargo::rerun-if-changed={}", path.display());
    }
}
