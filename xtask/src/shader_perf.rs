//! Reproducible native shader qualification, outside product startup and build scripts.
mod deployment;
use crate::native::Backend;

use crate::artwork::STAGED_DIR;
use crate::workspace::Workspace;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// One explicitly invoked qualification owns all generated reports and snapshots.
pub(crate) struct Options {
    /// Backend whose one normal cdylib is built.
    pub backend: Backend,
    /// Explicit frontend opt-in, forwarded to both the shim and example source selection.
    pub shader_python: bool,
    /// Fresh directory retaining artifacts, raw diagnostics and machine-readable measurements.
    pub output: PathBuf,
    /// Trusted earlier deployment, left untouched apart from ordinary application cache reuse.
    pub reference: Option<PathBuf>,
    /// Fixed number of frames, with a fixed animation pose in the glTF workloads.
    pub frames: u32,
    /// Skip the glTF viewer delay in every variant, including warmups.
    pub no_frame_cap: bool,
    /// Repetitions used for medians, alternating reference and candidate.
    pub runs: u32,
    /// Configured acceptable candidate/reference elapsed-time ratio.
    pub max_slowdown: f64,
    /// Explicit request for Linux per-process perf counters.
    pub perf: bool,
    /// Explicit request for required Intel machine-shader cost checks.
    pub intel_stats: bool,
}
/// One requested finite render workload, shared by native timing and driver diagnostics.
const APPLICATIONS: [&str; 3] = ["triangle", "gltf_damaged_helmet", "gltf_brainstem"];
/// A stalled shader or driver must not leave an unbounded process tree behind.
const DEADLINE: Duration = Duration::from_secs(120);
/// Each variant renders this many guard frames before its timed samples.
const WARMUP_FRAMES: u32 = 3;
/// The deterministic animation pose used in both glTF workloads.
const GLTF_TIME: u32 = 1;

/// One actual child-process run; FPS intentionally includes startup and teardown.
#[derive(Serialize)]
struct Sample {
    /// Candidate or reference deployment.
    variant: String,
    /// Real elapsed seconds covering the complete process lifecycle.
    seconds: f64,
    /// Requested frames divided by complete elapsed seconds, never labeled GPU-only FPS.
    fps_including_startup: f64,
}
/// A native Intel compilation variant; diagnostics remain available in the adjacent raw log.
#[derive(Debug, Serialize)]
struct MachineShader {
    /// Vertex/fragment when the installed driver labels its dump, otherwise unknown.
    stage: String,
    /// Compiled SIMD width.
    simd: u32,
    /// Native instruction count, independent of SPIR-V byte count.
    instructions: u32,
    /// Register spill operations reported by the compiler.
    spills: u32,
    /// Register fill operations reported by the compiler.
    fills: u32,
}
/// Complete result for one shipped program, including every captured shader variant.
#[derive(Serialize)]
struct Application {
    /// Stable executable name.
    name: String,
    /// Alternating raw measurements, retained rather than only publishing a favorable sample.
    samples: Vec<Sample>,
    /// Median complete candidate elapsed seconds.
    candidate_seconds: f64,
    /// Median reference elapsed seconds when requested.
    reference_seconds: Option<f64>,
    /// Every native shader compiled for the candidate application, when requested.
    shaders: Vec<MachineShader>,
}
/// Measured workloads and provenance, also retained on qualification failure.
#[derive(Serialize)]
struct Measurements {
    /// Build-selected backend under test.
    backend: String,
    /// Whether the optional Python parser and its example/corpus sources were included.
    shader_python: bool,
    /// Actual Rust compiler used with the repository's rebuilt-std min-size profile.
    rustc: String,
    /// Rendered frames for each measured process, after an unmeasured warmup.
    frames: u32,
    /// Whether the glTF viewers skipped their post-frame delay.
    no_frame_cap: bool,
    /// Number of repeated samples per variant.
    runs: u32,
    /// Profile used for the candidate provider and executables.
    profile: &'static str,
    /// Frames rendered by every untimed warmup.
    warmup_frames: u32,
    /// Fixed animation timestamp for glTF.
    gltf_time: u32,
    /// Maximum candidate/reference median elapsed-time ratio.
    max_slowdown: f64,
    /// Whether timed workloads collected Linux perf counters.
    perf: bool,
    /// Whether the run required native Intel compilation diagnostics.
    intel_stats: bool,
    /// Optional trusted prior deployment, which can predate provenance reports.
    reference: Option<PathBuf>,
    /// Copies and digests verified before exposing the candidate.
    deployment: deployment::Deployment,
    /// The actual candidate/reference caches following glTF warmup, when caching succeeded.
    warmed_ibl_sha256: BTreeMap<&'static str, String>,
    /// Complete platform cdylib bytes, including its built-in compiler.
    library_bytes: u64,
    /// Concrete measurements and shader compilation costs for every application.
    applications: Vec<Application>,
}

/// Correct application arguments, with runtime backend verification on both compared deployments.
fn arguments(command: &mut Command, name: &str, backend: Backend, frames: u32, no_frame_cap: bool) {
    command.args(["--backend", backend.name()]);
    if name == "triangle" {
        command.arg(frames.to_string());
    } else {
        command.args(["--frames", &frames.to_string(), "--time", &GLTF_TIME.to_string()]);
        if no_frame_cap {
            command.arg("--no-frame-cap");
        }
    }
}
/// A successful interactive close may have produced fewer than the requested frames.
fn completed_frames(stdout: &[u8], frames: u32) -> bool {
    String::from_utf8_lossy(stdout).contains(&format!("Rendered {frames} "))
}

/// Return the exact executable in a trusted prepared deployment, without searching PATH.
fn executable(root: &Path, name: &str) -> PathBuf {
    root.join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}
/// Capture a finite process tree and require proof that every requested frame actually rendered.
fn execute(options: &Options, root: &Path, name: &str, frames: u32, log: &Path, perf: bool, diagnostic: bool) -> Result<f64> {
    let mut command = if perf {
        ensure!(cfg!(target_os = "linux"), "--perf requires Linux perf");
        let mut perf = Command::new("perf");
        perf.args(["stat", "-e", "task-clock,context-switches", "-o"])
            .arg(log.with_extension("perf.txt"))
            .arg("--")
            .arg(executable(root, name));
        perf
    } else {
        Command::new(executable(root, name))
    };
    arguments(&mut command, name, options.backend, frames, options.no_frame_cap);
    command.current_dir(root).env_remove("INTEL_DEBUG").env_remove("MESA_SHADER_CACHE_DISABLE");
    if diagnostic {
        command.env("INTEL_DEBUG", "vs,fs").env("MESA_SHADER_CACHE_DISABLE", "true");
    }
    let start = Instant::now();
    let result = crate::process::timed_output(&mut command, DEADLINE)?;
    let elapsed = start.elapsed().as_secs_f64();
    fs::write(log, [result.stdout.as_slice(), result.stderr.as_slice()].concat())?;
    ensure!(result.status.success(), "{name} failed; see {}", log.display());
    ensure!(
        completed_frames(&result.stdout, frames),
        "{name} stopped before all requested frames; see {}",
        log.display()
    );
    Ok(elapsed)
}
/// Persist all measurements and reasons before applying the same decision
/// to the command. The payload contains only workload and deployment fields.
fn publish(path: &Path, measurements: &impl Serialize, failures: &[String]) -> Result<()> {
    #[derive(Serialize)]
    struct Report<'a, T> {
        /// Schema discriminator for external regression tooling.
        version: u32,
        /// Empty exactly when qualification passed.
        failures: &'a [String],
        /// Retain the established top-level workload fields.
        #[serde(flatten)]
        measurements: &'a T,
    }
    fs::write(path, serde_json::to_vec_pretty(&Report { version: 3, failures, measurements })?)?;
    ensure!(
        failures.is_empty(),
        "shader qualification failed: {} (see {})",
        failures.join("; "),
        path.display()
    );
    Ok(())
}

/// Interpret the required numeric fields of one recognized record. Driver
/// details may occur between the instruction count and the spill/fill pair.
fn variant(stage: &str, width: &str, summary: &str) -> Option<MachineShader> {
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
    let (instructions, details) = summary.trim_start().split_once(" instructions.")?;
    let (before, after) = details.split_once(" spills:fills")?;
    if !after.is_empty() && !after.starts_with([',', ' ', '\t']) {
        return None;
    }
    let (spills, fills) = before.split_whitespace().last()?.split_once(':')?;
    Some(MachineShader {
        stage: stage.into(),
        simd: number(width)?,
        instructions: number(instructions)?,
        spills: number(spills)?,
        fills: number(fills)?,
    })
}

/// Produce either a measured cost or a located issue for every recognized
/// summary. Neither a valid neighbor nor an absent stage can hide an issue.
fn machine_shaders(text: &str, name: &str, log: &Path, failures: &mut Vec<String>) -> Vec<MachineShader> {
    let mut result = Vec::new();
    let mut stage = "unknown";
    for (index, line) in text.lines().enumerate() {
        let line = line.trim_start();
        if line.starts_with("NIR (") {
            stage = if line.contains("vertex shader") {
                "vertex"
            } else if line.contains("fragment shader") {
                "fragment"
            } else {
                "unknown"
            };
        }
        let Some((width, summary)) = line.strip_prefix("SIMD").and_then(|s| s.split_once(" shader:")) else {
            continue;
        };
        let location = || format!("{name} {stage} {}:{}", log.display(), index + 1);
        match variant(stage, width, summary) {
            None => failures.push(format!("{} incomplete Intel shader summary", location())),
            Some(shader) => {
                if shader.spills > 0 || shader.fills > 0 || shader.instructions > 4096 {
                    failures.push(format!("{} excessive native shader cost: {shader:?}", location()));
                }
                result.push(shader);
            }
        }
    }
    if result.is_empty() {
        failures.push(format!("{name}: no complete Intel shader diagnostics in {}", log.display()));
    }
    result
}
/// Median avoids choosing only the best run and is stable for even and odd counts.
fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    let middle = values.len() / 2;
    if values.len().is_multiple_of(2) {
        (values[middle - 1] + values[middle]) * 0.5
    } else {
        values[middle]
    }
}
/// Perform complete qualification and retain a report before returning any cost-regression failure.
pub(crate) fn run(workspace: &Workspace, options: Options) -> Result<()> {
    ensure!(
        options.frames >= 30 && options.runs > 0 && options.runs <= 20,
        "use at least 30 frames and 1..20 runs"
    );
    ensure!(
        options.max_slowdown.is_finite() && options.max_slowdown > 0.0,
        "max-slowdown must be finite and positive"
    );
    let output = workspace.developer_directories()?.report_path(&std::path::absolute(&options.output)?)?;
    ensure!(
        !output.exists() || fs::read_dir(&output)?.next().is_none(),
        "report output must be new or empty: {}",
        output.display()
    );
    let reference = options.reference.as_ref().map(|path| path.canonicalize()).transpose()?;
    fs::create_dir_all(&output)?;
    let logs = output.join("build-logs");
    // Claim the directory even if another process concurrently observed an empty report.
    fs::create_dir(&logs).with_context(|| format!("claim shader qualification report {}", output.display()))?;
    let deployment::Prepared { candidate, rustc, deployment } = deployment::prepare(workspace, &options, &output, &logs)?;
    let mut report = Measurements {
        backend: options.backend.name().into(),
        shader_python: options.shader_python,
        rustc,
        frames: options.frames,
        no_frame_cap: options.no_frame_cap,
        runs: options.runs,
        profile: deployment::PROFILE,
        warmup_frames: WARMUP_FRAMES,
        gltf_time: GLTF_TIME,
        max_slowdown: options.max_slowdown,
        perf: options.perf,
        intel_stats: options.intel_stats,
        reference: reference.clone(),
        library_bytes: deployment.provider.file.bytes,
        deployment,
        warmed_ibl_sha256: BTreeMap::new(),
        applications: Vec::new(),
    };
    let mut failures = Vec::new();
    for name in APPLICATIONS {
        let variants: Vec<_> = reference
            .iter()
            .map(|root| ("reference", root.as_path()))
            .chain(std::iter::once(("candidate", candidate.as_path())))
            .collect();
        for (variant, root) in &variants {
            execute(
                &options,
                root,
                name,
                WARMUP_FRAMES,
                &output.join(format!("{name}-{variant}-warmup.log")),
                false,
                false,
            )?;
            if name == "gltf_damaged_helmet" {
                let cache = root.join(STAGED_DIR).join("Cannon_Exterior.ibl");
                if cache.is_file() {
                    report.warmed_ibl_sha256.insert(variant, crate::assets::digest(fs::File::open(cache)?)?);
                }
            }
        }
        let mut samples = Vec::new();
        for run in 0..options.runs {
            for (variant, root) in &variants {
                let seconds = execute(
                    &options,
                    root,
                    name,
                    options.frames,
                    &output.join(format!("{name}-{variant}-{run}.log")),
                    options.perf,
                    false,
                )?;
                samples.push(Sample {
                    variant: (*variant).into(),
                    seconds,
                    fps_including_startup: f64::from(options.frames) / seconds,
                });
            }
        }
        let current = median(
            samples
                .iter()
                .filter(|sample| sample.variant == "candidate")
                .map(|sample| sample.seconds)
                .collect(),
        );
        let previous = reference.as_ref().map(|_| {
            median(
                samples
                    .iter()
                    .filter(|sample| sample.variant == "reference")
                    .map(|sample| sample.seconds)
                    .collect(),
            )
        });
        if previous.is_some_and(|previous| current > previous * options.max_slowdown) {
            failures.push(format!("{name}: candidate {current:.3}s exceeds reference tolerance"));
        }
        let mut shaders = Vec::new();
        if options.intel_stats {
            let log = output.join(format!("{name}-intel.log"));
            execute(&options, &candidate, name, 1, &log, false, true)?;
            shaders = machine_shaders(&fs::read_to_string(&log)?, name, &log, &mut failures);
        }
        println!(
            "{name}: {:.1} FPS including startup{}",
            f64::from(options.frames) / current,
            previous.map_or(String::new(), |previous| format!(", reference {:.1}", f64::from(options.frames) / previous))
        );
        report.applications.push(Application {
            name: name.into(),
            samples,
            candidate_seconds: current,
            reference_seconds: previous,
            shaders,
        });
    }
    publish(&output.join("report.json"), &report, &failures)?;
    println!(
        "PASS: all production shaders, three native applications and requested cost checks; {}",
        output.join("report.json").display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    /// A reference and a candidate use the same command builder at every stage.
    #[test]
    fn frame_cap_option_only_changes_viewer_arguments() {
        for name in APPLICATIONS {
            for uncapped in [false, true] {
                let mut command = Command::new(name);
                arguments(&mut command, name, Backend::Vulkan, 42, uncapped);
                let mut expected = vec!["--backend", "vulkan"];
                if name == "triangle" {
                    expected.push("42");
                } else {
                    expected.extend(["--frames", "42", "--time", "1"]);
                    if uncapped {
                        expected.push("--no-frame-cap");
                    }
                }
                assert_eq!(command.get_args().collect::<Vec<_>>(), expected);
            }
        }
    }

    /// Interactive success alone cannot qualify a short workload.
    #[test]
    fn qualification_requires_every_requested_frame() {
        assert!(!completed_frames(b"Rendered 1 platform frames.", 3));
        assert!(!completed_frames(b"Rendered 30 platform frames.", 3));
        assert!(completed_frames(b"Rendered 3 platform frames.", 3));
    }

    /// Missing/partial diagnostics cannot accidentally become zero-cost successful shaders.
    #[test]
    fn intel_costs_keep_spills_and_every_simd_variant() {
        let text = "NIR (SSA form) for vertex shader:\nSIMD8 shader: 20215 instructions. 0 loops. 128837 cycles. 4181:298 spills:fills, 36 sends\nNIR (final form) for fragment shader:\nSIMD16 shader: 1234 instructions. 0 loops. 2 cycles. 0:0 spills:fills, 5 sends\nSIMD32 shader: partial diagnostics\n";
        let mut failures = Vec::new();
        let shaders = machine_shaders(text, "triangle", Path::new("raw.log"), &mut failures);
        assert_eq!(failures.len(), 2);
        assert!(failures[0].contains("excessive"));
        assert!(failures[1].contains("triangle fragment raw.log:5 incomplete"));
        assert_eq!(shaders.len(), 2);
        assert_eq!(shaders[0].spills, 4181);
        assert_eq!(shaders[0].fills, 298);
        assert_eq!(shaders[1].stage, "fragment");
    }

    /// The cost gate and the serialized reasons must retain malformed variants
    /// even when every other measured shader passes.
    #[test]
    fn partial_summary_cannot_qualify() {
        let good = "  SIMD8 shader: 4096 instructions. 0:0 spills:fills, 5 sends";
        for bad in [
            "SIMD32 shader: 5000 instructions. partial diagnostics",
            "SIMDx shader: 1 instructions. 0:0 spills:fills",
            "SIMD shader:",
            "SIMD8 shader: 4294967296 instructions. 0:0 spills:fills",
            "SIMD8 shader: 1 instructions. 4294967296:0 spills:fills",
            "SIMD8 shader: 1 instructions. 0:-1 spills:fills",
        ] {
            for (text, line) in [(format!("{good}\n{bad}"), 2), (format!("{bad}\n{good}"), 1)] {
                let mut failures = Vec::new();
                let shaders = machine_shaders(&text, "app", Path::new("raw.log"), &mut failures);
                assert_eq!(shaders.len(), 1);
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join("report.json");
                assert!(publish(&path, &serde_json::json!({"shaders":shaders}), &failures).is_err());
                let report: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
                assert_eq!(report["version"], 3);
                assert_eq!(report["shaders"][0]["instructions"], 4096);
                let persisted = report["failures"].clone();
                assert_eq!(
                    persisted,
                    serde_json::json!([format!("app unknown raw.log:{line} incomplete Intel shader summary")])
                );
            }
        }
        for (text, expected) in [
            ("noise\nSIMD output", 1),
            ("SIMD8 shader:", 2),
            (good, 0),
            ("SIMD16 shader: 4097 instructions. 0:0 spills:fills", 1),
            ("SIMD16 shader: 9 instructions. 0:1 spills:fills", 1),
            ("SIMD16 shader: 9 instructions. 1:0 spills:fills", 1),
        ] {
            let mut failures = Vec::new();
            machine_shaders(text, "app", Path::new("log"), &mut failures);
            assert_eq!(failures.len(), expected, "{text}");
        }
    }
    /// Both sample-count parities use the central measured values rather than a favorable extreme.
    #[test]
    fn median_handles_measured_order_and_outliers() {
        assert_eq!(median(vec![9.0, 1.0, 2.0]), 2.0);
        assert_eq!(median(vec![9.0, 1.0, 2.0, 3.0]), 2.5);
    }
}
