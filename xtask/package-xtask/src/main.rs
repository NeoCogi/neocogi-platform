//! External deployment task built solely against the extracted contracts package.
use neocogi_platform_contracts::build::layout::{CargoLayout, FileSlot, Resource, stage_file_slots, stage_resources};
use std::{env, io, path::Path};

/// Select the inventory at execution so the same compiled task exercises both configurations.
/// This fixture and its application share the same final profile directory.
fn main() -> io::Result<()> {
    let exe = env::current_exe()?;
    let root = exe.parent().expect("Cargo profile");
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().join("consumer");
    let layout = CargoLayout {
        profile: Some(root.into()),
        destination: Some(root.into()),
    };
    let asset = manifest.join("asset.txt");
    stage_resources(
        &manifest,
        root,
        &[Resource {
            source: asset.clone(),
            destination: "asset.txt".into(),
        }],
    )?;

    // The snapshot remains exclusively owned across separate staging calls.
    let copy = FileSlot {
        source: Some(root.join("asset.txt")),
        destination: "copy.txt".into(),
    };
    assert!(
        stage_file_slots(&manifest, &layout, &[copy])
            .unwrap_err()
            .to_string()
            .contains("another staged output")
    );

    let switched = match env::args().nth(1).as_deref() {
        None => false,
        Some("--switch") => true,
        Some(_) => panic!("expected --switch"),
    };
    let other = manifest.join("alternate.txt");
    stage_file_slots(
        &manifest,
        &layout,
        &[
            FileSlot {
                source: Some(if switched { other.clone() } else { asset }),
                destination: "leaf".into(),
            },
            FileSlot {
                source: switched.then_some(other),
                destination: "opt".into(),
            },
        ],
    )?;
    Ok(())
}
