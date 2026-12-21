//! Optional local artwork is staged as file slots; ordinary builds never download assets.
#[path = "gltf/artwork.rs"]
mod artwork;
use artwork::{CONVERSIONS, DOWNLOADS, LICENSES, STAGED_DIR};

/// Stages present local artwork using the contracts crate's shared resource ownership policy.
fn main() {
    println!("cargo::rustc-check-cfg=cfg(example_assets_available)");
    println!("cargo::rerun-if-changed=gltf/assets");
    println!("cargo::rerun-if-env-changed=NEOCOGI_CARGO_PROFILE_DIR");
    println!("cargo::rerun-if-env-changed=NEOCOGI_NATIVE_OUTPUT_DIR");
    let manifest = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let gltf = manifest.join("gltf");
    let downloads = gltf.join("assets");
    use neocogi_platform_contracts::build::layout::{Resource, cargo_layout, stage_resources};
    let anchor = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let layout = cargo_layout(
        &anchor,
        std::env::var_os("NEOCOGI_CARGO_PROFILE_DIR").map(Into::into),
        std::env::var_os("NEOCOGI_NATIVE_OUTPUT_DIR").map(Into::into),
    )
    .expect("resolve native example layout");
    // Stage the scene plugin even for offline builds with no downloaded assets.
    let Some(output) = layout.destination else {
        println!("cargo::rustc-env=NEOCOGI_PLUGIN_STAGE_DIR=");
        println!("cargo::warning=Scene plugin and artwork staging need an absolute NEOCOGI_CARGO_PROFILE_DIR or NEOCOGI_NATIVE_OUTPUT_DIR");
        return;
    };
    println!("cargo::rustc-env=NEOCOGI_PLUGIN_STAGE_DIR={}", output.display());
    let originals = DOWNLOADS.iter().all(|name| downloads.join(name).is_file());
    if originals {
        println!("cargo::rustc-cfg=example_assets_available");
    }
    // A converted model can ship on its own, even if its original has been
    // removed. Include a local HDR when available and always ship the notices.
    if originals || CONVERSIONS.iter().any(|name| downloads.join(name).is_file()) {
        let resources = DOWNLOADS
            .into_iter()
            .chain(CONVERSIONS)
            .map(|name| (name, downloads.join(name)))
            .filter(|(_, file)| file.is_file())
            .chain(LICENSES.into_iter().map(|name| (name, gltf.join(name))))
            .map(|(name, source)| Resource {
                source,
                destination: std::path::Path::new(STAGED_DIR).join(name),
            })
            .collect::<Vec<_>>();
        let staged = stage_resources(&manifest, &output, &resources).expect("stage example artwork");
        for path in staged.inputs.into_iter().chain(staged.outputs) {
            println!("cargo::rerun-if-changed={}", path.display());
        }
    }
}
