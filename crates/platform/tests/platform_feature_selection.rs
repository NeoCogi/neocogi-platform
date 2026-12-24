//! Invalid backend combinations must stop at selection diagnostics before implementation expansion.
#![cfg(not(target_arch = "wasm32"))]

use std::{path::Path, process::Command};

/// Compiles the actual platform entrypoint for every illegal native and browser backend subset.
///
/// No external dependencies are supplied: a rejected selection must not expand the implementation
/// or attempt to resolve backend types. Valid selections are covered by ordinary Cargo builds.
/// This also catches duplicate generated factory symbols without maintaining a second fake crate.
#[test]
fn invalid_features_report_selection_errors_without_implementation_errors() {
    let output = tempfile::tempdir().unwrap();
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/platform/mod.rs");
    let features = ["glow", "vulkan", "wgpu", "webgl"];
    for (target, legal) in [(None, vec![1, 2, 4]), (Some("wasm32-unknown-unknown"), vec![8])] {
        for mask in 0_u8..16 {
            if legal.contains(&mask) {
                continue;
            }
            let mut compiler = Command::new(std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()));
            compiler.args(["--edition=2024", "--crate-type=rlib", "--emit=metadata", "--crate-name=platform_feature_probe"]);
            compiler.arg(&source).arg("--out-dir").arg(output.path());
            if let Some(target) = target {
                compiler.args(["--target", target]);
            }
            for (index, feature) in features.iter().enumerate() {
                if mask & (1 << index) != 0 {
                    compiler.arg("--cfg").arg(format!("feature=\"{feature}\""));
                }
            }
            // Neither the virtual writer nor the second parser may bypass selection.
            for with_extras in [false, true] {
                if with_extras {
                    compiler.args(["--cfg", "feature=\"test-support\"", "--cfg", "feature=\"shader-python\""]);
                }
                let result = compiler.output().unwrap();
                let errors = String::from_utf8(result.stderr).unwrap();
                assert!(!result.status.success(), "illegal feature mask {mask:04b} compiled");
                let expected = match (target, mask) {
                    (_, 0) => "select exactly one renderer feature",
                    (None, 8) => "the webgl platform plugin requires wasm32",
                    (Some(_), 1 | 2 | 4) => "wasm32 rendering requires the webgl feature",
                    _ => "renderer features are mutually exclusive",
                };
                assert!(errors.contains(expected), "mask {mask:04b}: {errors}");
                assert!(!errors.contains("error["), "implementation expanded for mask {mask:04b}: {errors}");
                if mask == 3 {
                    assert!(errors.contains("--no-default-features --features vulkan"), "{errors}");
                    assert!(
                        errors.contains(
                            "cargo run --locked -p neocogi-platform-examples --bin gltf_damaged_helmet --no-default-features --features static,vulkan"
                        ),
                        "{errors}"
                    );
                    assert_eq!(errors.matches("error: renderer features").count(), 1, "{errors}");
                }
            }
        }
    }
}
