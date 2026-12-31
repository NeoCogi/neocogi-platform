//! Standalone triangle bootstrap; recording lives in the shared example-owned application module.
#[cfg(not(target_arch = "wasm32"))]
#[path = "../../triangle.rs"]
mod triangle;

/// The min-size profile strips Debug formatting, including the default
/// diagnostic for a Result returned by main. Preserve the driver's message.
#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("Error: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

/// Acquires one selected platform root and window, then runs the ordinary triangle drawing loop.
#[cfg(not(target_arch = "wasm32"))]
fn run() -> Result<(), neocogi_platform_examples::sdk::render::abi::RenderError> {
    use neocogi_com_sdk::NcCopyFromBufferOffset;
    use neocogi_platform_examples::{Backend, parse_backend};
    let mut backend = None;
    /// Help and a positional count are mutually exclusive in either order.
    enum Command {
        /// Print usage without creating a Platform.
        Help,
        /// Request a fixed number of submissions, including zero.
        Draw(u32),
    }
    let mut command = None;
    let mut args = std::env::args().skip(1);
    while let Some(option) = args.next() {
        match option.as_str() {
            "--backend" => parse_backend(&mut backend, &mut args)?,
            "--help" if command.is_none() => command = Some(Command::Help),
            _ if command.is_none() => command = Some(Command::Draw(option.parse().map_err(|_| neocogi_com_sdk::NC_E_INVALID_ARG)?)),
            _ => return Err(neocogi_com_sdk::NC_E_INVALID_ARG.into()),
        }
    }
    let Command::Draw(frames) = command.unwrap_or(Command::Draw(3)) else {
        println!("triangle: [--backend NAME] [FRAME_COUNT]");
        return Ok(());
    };
    let mut assembly = neocogi_platform_examples::Assembly::installed()?;
    let platform = assembly.platform(backend.map(Backend::name), neocogi_platform_examples::Application::Standalone)?;
    let window = platform.create_window(NcCopyFromBufferOffset::new(0, b"NeoCogi Platform triangle"), triangle::INITIAL_SIZE)?;
    triangle::run(window, frames)
}

/// Browser builds have no native example entry point.
#[cfg(target_arch = "wasm32")]
fn main() {}
