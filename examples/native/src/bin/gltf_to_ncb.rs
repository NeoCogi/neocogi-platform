//! Headless converter using only the linked COM host and dynamic file providers.

/// Keep the command usable with paths that contain spaces. The optional output
/// defaults to the source basename with a new extension in the same directory.
#[cfg(not(target_arch = "wasm32"))]
fn convert() -> Result<(), String> {
    use neocogi_com_sdk::{ComArc, ComStringExt, INcStringAbi, NcCopyFromBufferOffset};
    use neocogi_scene_contracts::abi::ISceneConverterAbi;
    use std::path::PathBuf;
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let usage = "Usage: gltf_to_ncb INPUT.glb [OUTPUT.ncb]";
    if args == ["--help"] {
        println!("{usage}");
        return Ok(());
    }
    if args.iter().any(|v| v.is_empty() || v.starts_with("--")) {
        return Err(usage.into());
    }
    let (input, output) = match args.as_slice() {
        [source] => (source, PathBuf::from(source).with_extension("ncb")),
        [source, destination] => (source, PathBuf::from(destination)),
        _ => return Err(usage.into()),
    };
    let destination = output.to_str().ok_or("output path must be UTF-8")?;
    let mut assembly = neocogi_platform_examples::Assembly::installed().map_err(|e| e.to_string())?;
    let loader = assembly.files(neocogi_platform_examples::Files::Convert).map_err(|e| e.to_string())?;
    let converter = loader.query::<ISceneConverterAbi>().map_err(|e| e.to_string())?;
    let error: Option<ComArc<INcStringAbi>> = converter
        .convert(
            NcCopyFromBufferOffset::new(0, input.as_bytes()),
            NcCopyFromBufferOffset::new(0, destination.as_bytes()),
        )
        .into_result()
        .map_err(|e| e.to_string())?
        .into();
    if let Some(error) = error {
        return Err(error
            .to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES)
            .map_err(|e| e.to_string())?);
    }
    println!("Wrote {destination}");
    Ok(())
}

/// Return a nonzero status for command line, import, codec and file errors.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    if let Err(reason) = convert() {
        eprintln!("{reason}");
        std::process::exit(1);
    }
}

/// Native plugins require a local file system and a system dynamic loader.
#[cfg(target_arch = "wasm32")]
fn main() {}
