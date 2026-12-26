//! Keep the original square PNG as the only source asset. Embed just the
//! small RGBA texture, without shipping a PNG decoder or a runtime file path.
use std::{path::PathBuf, env, fs};

/// Preserve the full wordmark and enough resolution for a double-density canvas.
fn main() {
    const LOGO: &str = "assets/neocogi.png";
    println!("cargo:rerun-if-changed={LOGO}");
    let logo = image::open(LOGO).expect("decode NeoCogi logo");
    assert_eq!(logo.width(), logo.height(), "expected the square NeoCogi artwork");
    let pixels = logo.resize_exact(216, 216, image::imageops::FilterType::Lanczos3).into_rgba8();
    let dir = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(dir.join("neocogi.rgba"), pixels.as_raw()).expect("write gallery logo");
}
