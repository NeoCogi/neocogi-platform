//! Native sample host. Choose providers and transfer a typed scene into a viewer session.
use neocogi_com_sdk::{ComArc, ComStringExt, NcCopyFromBufferOffset};
use neocogi_platform_examples::{Application, Assembly, Backend, Source, parse_backend};
use neocogi_scene_contracts::abi::{ISceneAbi, ISceneLoaderAbi};
use neocogi_viewer_contracts::abi::{Playback, ViewerOptions};
use std::path::{Path, PathBuf};

/// Preserve the file diagnostic from this load, independent of the loader's lifetime.
pub(crate) fn load_scene(loader: &ComArc<ISceneLoaderAbi>, path: &Path) -> Result<ComArc<ISceneAbi>, String> {
    let path = path.to_str().ok_or("scene paths must be UTF-8")?;
    let report = loader
        .load(NcCopyFromBufferOffset::new(0, path.as_bytes()))
        .into_result()
        .map_err(|e| e.to_string())?;
    let scene: Option<ComArc<ISceneAbi>> = report.scene().into_result().map_err(|e| e.to_string())?.into();
    scene.ok_or_else(|| {
        report
            .diagnostic()
            .into_result()
            .and_then(|s| s.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES))
            .unwrap_or_else(|e| format!("scene import failed ({e})"))
    })
}

/// CLI values are parsed before host/window creation, including help and error handling.
struct Options {
    /// Optional expected backend; absent accepts the deployed platform library's compiled backend.
    backend: Option<Backend>,
    /// The selected importer, independent of the presentation settings.
    source: Source,
    /// Default pinned model path, or an explicitly supplied local scene.
    asset: PathBuf,
    /// External floating-point HDR panorama; these sample model files contain no environment.
    environment: PathBuf,
    /// Positive linear exposure multiplier, applied after summing HDR radiance.
    exposure: f32,
    /// Background visibility; hiding it leaves material lighting enabled.
    skybox: bool,
    /// Skip the delay between successful frames when profiling.
    no_frame_cap: bool,
    /// Optional bounded run for acceptance; absent keeps the interactive viewer open.
    frames: Option<u64>,
    /// Explicit fixed animation sample for reproducible inspection; absent uses elapsed seconds.
    time: Option<f32>,
}
impl Options {
    /// Parses the small native-only command line; malformed options never start graphics.
    fn parse(model: &str, args: impl Iterator<Item = String>) -> Result<Option<Self>, String> {
        let mut args = args;
        let mut help = false;
        let mut backend = None;
        let mut source = Source::Gltf;
        let mut explicit_path = None;
        let mut environment = None;
        let mut exposure = 1.0;
        let mut skybox = true;
        let mut no_frame_cap = false;
        let mut frames = None;
        let mut time = None;
        while let Some(option) = args.next() {
            if option == "--help" {
                help = true;
                continue;
            }
            if option == "--backend" {
                parse_backend(&mut backend, &mut args).map_err(|error| error.to_string())?;
                continue;
            }
            if option == "--ncb" {
                if source == Source::Ncb {
                    return Err("--ncb may be specified only once".into());
                }
                source = Source::Ncb;
                continue;
            }
            if option == "--no-frame-cap" {
                no_frame_cap = true;
                continue;
            }
            if option == "--no-skybox" {
                skybox = false;
                continue;
            }
            let value = args.next().ok_or_else(|| format!("missing value for {option}"))?;
            match option.as_str() {
                "--asset" if explicit_path.is_none() && !value.is_empty() && !value.starts_with("--") => explicit_path = Some(PathBuf::from(value)),
                "--asset" => return Err("--asset requires one local path".into()),
                "--environment" if !value.is_empty() && !value.starts_with("--") => environment = Some(PathBuf::from(value)),
                "--environment" => return Err("--environment requires one local path".into()),
                "--exposure" => {
                    exposure = value
                        .parse::<f32>()
                        .ok()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .ok_or("--exposure requires a positive finite multiplier")?
                }
                "--frames" => frames = Some(value.parse().ok().filter(|v| *v > 0).ok_or("--frames requires a positive integer")?),
                "--time" => {
                    time = Some(
                        value
                            .parse::<f32>()
                            .ok()
                            .filter(|v| v.is_finite() && *v >= 0.)
                            .ok_or("--time requires finite nonnegative seconds")?,
                    )
                }
                _ => return Err(format!("unknown option {option}")),
            }
        }
        if help {
            println!(
                "{model}: [--backend NAME] [--ncb] [--asset PATH] [--environment HDR] [--exposure MULTIPLIER] [--no-skybox] [--no-frame-cap] [--frames N] [--time SECONDS]\n--no-frame-cap skips the 8 ms delay after each rendered frame. Presentation may still block.\nLeft drag: arcball rotation. Right/middle drag: pan. Wheel: zoom. R: reset. B: skybox. Space: pause. Escape: close."
            );
            return Ok(None);
        }
        let assets = neocogi_platform_examples::assets_directory().map_err(|error| error.to_string())?;
        let asset = if let Some(path) = explicit_path {
            if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ncb")) {
                source = Source::Ncb;
            }
            path
        } else {
            let extension = if source == Source::Ncb { "ncb" } else { "glb" };
            assets.join(format!("{model}.{extension}"))
        };
        Ok(Some(Self {
            backend,
            source,
            asset,
            environment: environment.unwrap_or_else(|| assets.join("Cannon_Exterior.hdr")),
            exposure,
            skybox,
            no_frame_cap,
            frames,
            time,
        }))
    }
}

/// Start a single session. Release the source and viewer root before entering the display loop.
pub fn run(model: &str) -> Result<(), String> {
    let Some(options) = Options::parse(model, std::env::args().skip(1))? else {
        return Ok(());
    };
    let mut assembly = Assembly::installed().map_err(|e| e.to_string())?;
    let platform = assembly
        .platform(options.backend.map(Backend::name), Application::Viewer(options.source))
        .map_err(|error| format!("graphics setup: {error}"))?;
    let viewer = assembly.viewer().map_err(|e| e.to_string())?;
    let scene = load_scene(&assembly.loader(options.source).map_err(|e| e.to_string())?, &options.asset)?;
    let mut session = viewer
        .prepare(scene.as_com_ref())
        .into_result()
        .map_err(|e| format!("invalid scene data ({e})"))?;
    drop(scene);
    drop(viewer);
    let title = format!("NeoCogi — {model}");
    let environment = options.environment.to_str().ok_or("environment paths must be UTF-8")?;
    let settings = ViewerOptions {
        frames: options.frames.unwrap_or(0),
        playback: options.time.map_or(Playback::Live, Playback::Fixed),
        exposure: options.exposure,
        skybox: options.skybox,
        no_frame_cap: options.no_frame_cap,
    };
    let rendered = session
        .run(
            platform.as_com_ref(),
            NcCopyFromBufferOffset::new(0, title.as_bytes()),
            NcCopyFromBufferOffset::new(0, environment.as_bytes()),
            settings,
        )
        .into_result()
        .map_err(|e| {
            session
                .diagnostic()
                .into_result()
                .and_then(|s| s.to_string_bounded(neocogi_scene_contracts::MAX_DIAGNOSTIC_BYTES))
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("viewer failed ({e})"))
        })?;
    println!("Rendered {rendered} {model} frames.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Pacing is independent of the frame limit, animation clock and background.
    #[test]
    fn frame_cap_is_opt_out_for_both_viewers() {
        for model in ["BrainStem", "DamagedHelmet"] {
            let parse = |args: &[&str]| Options::parse(model, args.iter().map(|v| v.to_string()));
            assert!(!parse(&[]).unwrap().unwrap().no_frame_cap);
            assert!(!parse(&["--frames", "2", "--time", "0"]).unwrap().unwrap().no_frame_cap);
            let live = parse(&["--no-frame-cap"]).unwrap().unwrap();
            assert!(live.no_frame_cap && live.skybox);
            assert_eq!((live.frames, live.time), (None, None));
            let fixed = parse(&["--frames", "5", "--no-frame-cap", "--time", "1", "--no-skybox"]).unwrap().unwrap();
            assert!(fixed.no_frame_cap && !fixed.skybox);
            assert_eq!((fixed.frames, fixed.time), (Some(5), Some(1.)));
            assert!(parse(&["--no-frame-cap", "false"]).is_err());
            assert!(parse(&["--no-frame-cap", "--frames", "0"]).is_err());
        }
    }

    /// Options reject malformed values before any display/host interaction.
    #[test]
    fn command_line_is_checked_before_window_creation() {
        let parse = |args: &[&str]| Options::parse("BrainStem", args.iter().map(|v| v.to_string()));
        let ncb = parse(&["--ncb"]).unwrap().unwrap();
        assert!(ncb.asset.ends_with("BrainStem.ncb"));
        assert_eq!(ncb.source, Source::Ncb);
        for args in [
            vec!["--asset", "test.NCB"],
            vec!["--ncb", "--asset", "test.NCB"],
            vec!["--asset", "test.NCB", "--ncb"],
        ] {
            let input = parse(&args).unwrap().unwrap();
            assert_eq!(input.asset, PathBuf::from("test.NCB"));
            assert_eq!(input.source, Source::Ncb);
        }
        assert!(parse(&["--help"]).unwrap().is_none());
        for args in [
            vec!["--help", "--backend"],
            vec!["--help", "--frames", "0"],
            vec!["--frames"],
            vec!["--ncb", "--ncb"],
            vec!["--asset", "--ncb"],
            vec!["--asset", "--backend", "vulkan", "later.glb"],
            vec!["--asset", "first", "--asset", "second"],
            vec!["--environment"],
            vec!["--environment", ""],
            vec!["--environment", "--backend", "vulkan", "later.hdr"],
            vec!["--frames", "0"],
            vec!["--frames", "-1"],
            vec!["--time", "NaN"],
            vec!["--time", "-1"],
            vec!["--unknown", "value"],
            vec!["--exposure", "0"],
            vec!["--exposure", "inf"],
            vec!["--frames", "--backend", "glow", "1"],
            vec!["--exposure", "--backend", "glow", "1"],
            vec!["--time", "--backend", "glow", "1"],
            vec!["--backend", "metal"],
            vec!["--backend"],
            vec!["--backend", "--frames", "3"],
            vec!["--backend", "vulkan", "--backend", "glow"],
        ] {
            assert!(parse(&args).is_err(), "accepted {args:?}");
        }
        let options = parse(&["--frames", "3", "--time", "1.25", "--asset", "custom.glb"]).unwrap().unwrap();
        assert_eq!(options.frames, Some(3));
        assert_eq!(options.time, Some(1.25));
        assert_eq!(options.asset, PathBuf::from("custom.glb"));
        let options = parse(&["--no-skybox", "--environment", "custom.hdr", "--exposure", "0.75"]).unwrap().unwrap();
        assert_eq!(options.exposure, 0.75);
        assert_eq!(options.environment, PathBuf::from("custom.hdr"));
        assert!(!options.skybox);
        for args in [
            vec!["--frames", "3", "--backend", "glow", "--time", "0"],
            vec!["--frames", "3", "--time", "0", "--backend", "glow"],
        ] {
            let options = parse(&args).unwrap().unwrap();
            assert_eq!(options.frames, Some(3));
            assert_eq!(options.time, Some(0.));
            assert_eq!(options.backend, Some(Backend::Glow));
        }
        let options = parse(&["--backend", "vulkan", "--frames", "3"]).unwrap().unwrap();
        assert_eq!(options.backend.map(Backend::name), Some("vulkan"));
        assert_eq!(options.frames, Some(3));
    }
}
