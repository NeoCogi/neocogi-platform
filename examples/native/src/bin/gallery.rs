//! Native interactive host and repeatable capture tour.
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use neocogi_com_sdk::{NC_E_INVALID_ARG, NcCopyFromBufferOffset};
    use neocogi_platform_examples::{Application, Assembly, Backend, parse_backend, sdk::render::abi::RenderError};
    use neocogi_platform_examples::sdk::render::app::{CloseDecision, SingleWindow, Step, Update};
    use neocogi_render_gallery::{Frame, Gallery, Scene};
    use std::{
        io::{self, Write},
        path::{PathBuf, Path},
        time::{Instant, Duration},
    };

    /// Write uncompressed RGB in top-left row order without another image dependency.
    fn save(dir: &Path, scene: Scene, width: i32, height: i32, rgba: &[u8]) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let mut file = io::BufWriter::new(std::fs::File::create(dir.join(format!("{}.ppm", scene.name())))?);
        write!(file, "P6\n{width} {height}\n255\n")?;
        for pixel in rgba.as_chunks::<4>().0 {
            file.write_all(&pixel[..3])?;
        }
        file.flush()
    }

    /// A finite run uses fixed time steps and drains all outstanding submissions.
    pub(super) fn run() -> Result<(), RenderError> {
        let mut backend = None;
        let mut args = std::env::args().skip(1);
        let mut tour = false;
        let mut alternate = false;
        let mut scene = None;
        let mut frames = None;
        let mut output = None;
        while let Some(option) = args.next() {
            match option.as_str() {
                "--backend" => parse_backend(&mut backend, &mut args)?,
                "--alternate" if !alternate => alternate = true,
                "--tour" if !tour && scene.is_none() => tour = true,
                "--scene" if !tour && scene.is_none() => scene = Some(Scene::parse(&args.next().ok_or(NC_E_INVALID_ARG)?).ok_or(NC_E_INVALID_ARG)?),
                "--frames" if frames.is_none() => frames = Some(args.next().and_then(|v| v.parse::<u32>().ok()).filter(|v| *v != 0).ok_or(NC_E_INVALID_ARG)?),
                "--capture-dir" if output.is_none() => {
                    output = Some(PathBuf::from(
                        args.next().filter(|s| !s.is_empty() && !s.starts_with("--")).ok_or(NC_E_INVALID_ARG)?,
                    ))
                }
                "--help" => {
                    println!(
                        "gallery [--backend NAME] [--scene NAME | --tour] [--alternate] [--frames N] [--capture-dir DIR]\nScenes: orbit coast materials garden picking print trails glitter meadow skinning occlusion\n1-9 S A / up / down select, left / right adjust, Enter changes mode, Space pauses, R resets, Esc exits"
                    );
                    return Ok(());
                }
                _ => return Err(NC_E_INVALID_ARG.into()),
            }
        }
        let frames = frames.or_else(|| (tour || output.is_some()).then_some(60));
        let mut assembly = Assembly::installed()?;
        let (platform, backend) = assembly.platform_with_backend(backend.map(Backend::name), Application::Standalone)?;
        let window = platform.create_window(NcCopyFromBufferOffset::new(0, b"NeoCogi rendering gallery"), Gallery::SIZE)?;
        let single = [scene.unwrap_or(Scene::Orbit)];
        let scenes = if tour { &Scene::ALL[..] } else { &single };
        let mut runner = SingleWindow::new(window, |window| Gallery::new(window, backend.name(), scenes[0], || CloseDecision::Accept))?;
        let mut index = 0;
        let mut select = true;
        let mut previous = Instant::now();
        let mut count = 0u64;
        loop {
            let step = runner.tick(|app, window| {
                if select {
                    app.select(scenes[index]);
                    app.set_alternate(alternate);
                    select = false;
                    count = 0;
                    previous = Instant::now();
                }
                let now = Instant::now();
                let seconds = if frames.is_some() { 1. / 60. } else { (now - previous).as_secs_f32() };
                let last = frames.is_some_and(|n| count + 1 == u64::from(n));
                let step = app.update(window, seconds, last && output.is_some())?;
                if !matches!(step, Update::Continue(Frame::Presented)) {
                    return Ok(step);
                }
                previous = now;
                count += 1;
                if tour && count == 1 && app.scene() == Scene::Picking {
                    // Select the center of flower 15 for repeatable one-pixel readback.
                    app.pick([2.5 / 6., 2.5 / 4.])?;
                }
                if last && index + 1 == scenes.len() {
                    // Final captures are copied by drain, without preparing replay.
                    return Ok(Update::Complete);
                }
                if frames.is_some() {
                    let image = app.finish(window)?;
                    if last {
                        println!("{} {} {}", backend.name(), app.scene().name(), app.detail());
                        if let (Some(dir), Some((size, rgba))) = (&output, image) {
                            save(dir, app.scene(), size.width, size.height, &rgba).map_err(|e| RenderError::new(NC_E_INVALID_ARG, e.to_string()))?;
                        }
                        index += 1;
                        select = true;
                    }
                }
                Ok(step)
            })?;
            match step {
                Step::Running(Frame::Presented) | Step::Cancelled => {}
                Step::Running(Frame::Idle) | Step::Draining => std::thread::sleep(Duration::from_millis(2)),
                Step::Closed(summary) => {
                    if frames.is_some_and(|n| count == u64::from(n)) {
                        println!("{} {} {}", backend.name(), summary.scene.name(), summary.detail);
                        if let (Some(dir), Some((size, rgba))) = (&output, summary.image) {
                            save(dir, summary.scene, size.width, size.height, &rgba).map_err(|e| RenderError::new(NC_E_INVALID_ARG, e.to_string()))?;
                        }
                    }
                    return Ok(());
                }
            }
        }
    }
}
/// Use the same provider assembly as the other native examples.
#[cfg(not(target_arch = "wasm32"))]
fn main() -> Result<(), neocogi_platform_examples::sdk::render::abi::RenderError> {
    native::run()
}
/// Browser builds use the dedicated Wasm host.
#[cfg(target_arch = "wasm32")]
fn main() {}
