//! Stage private example artifacts without embedding plugin paths or bytes.
#![feature(proc_macro_tracked_env, proc_macro_tracked_path)]
use neocogi_platform_contracts::build::layout::stage_library;
use proc_macro::{TokenStream, tracked};
use std::path::Path;

/// Cargo exposes target artifact paths to rustc only. A build dependency would
/// instead use the host's build profile and standard library. Track both files
/// so removing the deployed copy forces restaging on the next build.
fn stage(variable: &str) -> TokenStream {
    let root = tracked::env_var("NEOCOGI_PLUGIN_STAGE_DIR").expect("example deployment directory");
    if !root.is_empty() {
        let source = tracked::env_var(variable).expect("target plugin cdylib");
        let root = Path::new(&root);
        let filename = stage_library(Path::new(&source), root).expect("stage example plugin");
        tracked::path(source);
        tracked::path(root.join("lib").join(filename));
    }
    TokenStream::new()
}

/// Stage the NCB and JSON codecs for hosts and the converter.
#[proc_macro]
pub fn stage_serialization(_: TokenStream) -> TokenStream {
    stage("CARGO_CDYLIB_FILE_NC_SERIALIZATION_nc_serialization")
}

/// Stage the scene provider for either Platform assembly.
#[proc_macro]
pub fn stage_gltf(_: TokenStream) -> TokenStream {
    stage("CARGO_CDYLIB_FILE_NEOCOGI_GLTF_DYLIB_nc_gltf")
}

/// Stage the presentation plugin without linking it to either host assembly.
#[proc_macro]
pub fn stage_viewer(_: TokenStream) -> TokenStream {
    stage("CARGO_CDYLIB_FILE_NEOCOGI_VIEWER_DYLIB_nc_viewer")
}

/// Deploy the independent NCB provider next to the model viewer.
#[proc_macro]
pub fn stage_ncb(_: TokenStream) -> TokenStream {
    stage("CARGO_CDYLIB_FILE_NEOCOGI_SCENE_NCB_nc_scene_ncb")
}
