//! Copy the target serializer at compile time without embedding a path or plugin bytes.
#![feature(proc_macro_tracked_env, proc_macro_tracked_path)]
use neocogi_platform_contracts::build::layout::stage_library;
use proc_macro::{TokenStream, tracked};
use std::path::Path;

/// Cargo exposes target artifact paths to rustc only. A build dependency would
/// instead use the host's build profile and standard library. Reuse the loader's
/// deployment root, tracking both files so removing the copy forces restaging.
#[proc_macro]
pub fn stage_serialization(_: TokenStream) -> TokenStream {
    let root = tracked::env_var("NEOCOGI_PLUGIN_STAGE_DIR").expect("loader deployment directory");
    if !root.is_empty() {
        let source = tracked::env_var("CARGO_CDYLIB_FILE_NC_SERIALIZATION_nc_serialization").expect("target nc-serialization cdylib");
        let root = Path::new(&root);
        let filename = stage_library(Path::new(&source), root).expect("stage serialization plugin");
        tracked::path(source);
        tracked::path(root.join("lib").join(filename));
    }
    TokenStream::new()
}
