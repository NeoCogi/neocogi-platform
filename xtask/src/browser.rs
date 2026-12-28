//! Build the real Wasm artifact, serve its web bindings and require an exact completed browser result.
use crate::workspace::Workspace;
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    net::SocketAddr,
    path::{Component, Path, PathBuf},
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

/// Allow the full software WebGL, gallery and real-time audio suite to finish on shared runners.
const PAGE_TIMEOUT: Duration = Duration::from_secs(80);
/// Leave time to launch Chrome, capture its final DOM and reap the browser process tree.
const PROCESS_TIMEOUT: Duration = PAGE_TIMEOUT.saturating_add(Duration::from_secs(10));

/// Read the result node through an HTML parser; source text and duplicate results cannot report success.
fn require_pass(document: &str) -> Result<()> {
    let document = scraper::Html::parse_document(document);
    let selector = scraper::Selector::parse("pre#result").expect("literal CSS selector");
    let results: Vec<_> = document.select(&selector).collect();
    ensure!(
        results.len() == 1,
        "Browser regression did not pass: expected one result element, found {}",
        results.len()
    );
    let result = results[0].text().collect::<String>();
    ensure!(result.trim() == "PASS", "Browser regression did not pass: {}", result.trim());
    Ok(())
}

/// A failed Cargo build never yields success even if earlier JSON contained a Wasm filename.
fn build_artifact(workspace: &Workspace) -> Result<PathBuf> {
    let bytes = crate::process::capture(workspace.cargo_workspace("build").args([
        "--locked",
        "-p",
        "neocogi-browser-tests",
        "--features",
        "shader-python",
        "--target",
        "wasm32-unknown-unknown",
        "--message-format=json-render-diagnostics",
    ]))?;
    let member = workspace.member("neocogi-browser-tests", "tests/browser/Cargo.toml")?;
    artifact(&bytes, &member.id, &member.manifest_path.canonicalize()?)
}

/// Check every receipt, including later duplicates, before trusting Cargo's
/// configured output path. The expected manifest is already canonical.
fn artifact(bytes: &[u8], id: &str, manifest: &Path) -> Result<PathBuf> {
    let all = crate::cargo_artifacts::receipts(bytes)?;
    let mut fixtures = all.iter().filter(|r| r.target.name == "neocogi_browser_tests");
    let fixture = fixtures.next().context("missing browser fixture")?;
    if let Some(other) = fixtures.next() {
        anyhow::bail!("ambiguous browser fixtures {:?} and {:?}", fixture.filenames, other.filenames);
    }
    fixture.require_source(id, manifest)?;
    ensure!(fixture.target.kind.iter().any(|kind| kind == "cdylib"), "browser fixture must be a cdylib");
    ensure!(fixture.features.contains("shader-python"), "browser fixture missing shader-python");
    let mut files = fixture.filenames.iter().filter(|p| p.extension().is_some_and(|ext| ext == "wasm"));
    let file = files.next().with_context(|| format!("no Wasm among {:?}", fixture.filenames))?;
    if let Some(other) = files.next() {
        anyhow::bail!("ambiguous browser Wasm files {} and {}", file.display(), other.display());
    }
    ensure!(file.is_file(), "missing or non-file browser Wasm {}", file.display());
    Ok(file.clone())
}

/// Resolve explicit tools from the caller, otherwise search PATH including Windows executable extensions.
fn tool(explicit: Option<PathBuf>, names: &[&str], option: &str) -> Result<PathBuf> {
    if let Some(path) = explicit {
        return Ok(std::path::absolute(path)?);
    }
    for name in names {
        for directory in std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()) {
            let path = directory.join(name);
            if path.is_file() {
                return Ok(path);
            }
            if cfg!(windows) && path.with_extension("exe").is_file() {
                return Ok(path.with_extension("exe"));
            }
        }
    }
    anyhow::bail!("{} is required; supply --{option}", names.join("/"))
}

/// One loopback HTTP server owns a worker and always shuts it down before temporary files are removed.
struct WebServer {
    /// Bound loopback address with an OS-selected ephemeral port.
    address: SocketAddr,
    /// Explicit stop signal, separate from successful or failed browser execution.
    stop: mpsc::Sender<()>,
    /// Joined during Drop so no request can outlive its fixture directory.
    worker: Option<thread::JoinHandle<()>>,
}

/// One fixture's load-event barrier; the pending iframe keeps DOM capture behind actual asynchronous completion.
enum CompletionGate {
    /// The fixture's initial pending request has not reached the server.
    Idle,
    /// Own the response until the browser explicitly completes all synchronous/asynchronous assertions.
    Waiting(tiny_http::Request),
    /// Completion can race ahead of the initial request; later requests finish immediately.
    Complete,
}
impl CompletionGate {
    /// Handle only the fixture's two control routes, leaving static asset requests responsive.
    fn handle(&mut self, request: tiny_http::Request) -> Option<tiny_http::Request> {
        match (request.url(), request.method()) {
            ("/test-pending", tiny_http::Method::Get) => {
                match self {
                    Self::Idle => *self = Self::Waiting(request),
                    Self::Waiting(_) => {
                        let _ = request.respond(tiny_http::Response::empty(409));
                    }
                    Self::Complete => {
                        let _ = request.respond(tiny_http::Response::empty(204));
                    }
                }
                None
            }
            ("/test-complete", tiny_http::Method::Post) => {
                if let Self::Waiting(pending) = std::mem::replace(self, Self::Complete) {
                    let _ = pending.respond(tiny_http::Response::empty(204));
                }
                let _ = request.respond(tiny_http::Response::empty(204));
                None
            }
            _ => Some(request),
        }
    }
}

impl WebServer {
    /// Serve generated bindings only; browser profile data lives outside this root.
    fn start(root: PathBuf) -> Result<Self> {
        let server = tiny_http::Server::http(("127.0.0.1", 0)).map_err(|error| anyhow::anyhow!("start browser HTTP server: {error}"))?;
        let address = server.server_addr().to_ip().context("expected TCP listener")?;
        let (stop, stopped) = mpsc::channel();
        let worker = thread::spawn(move || {
            let mut gate = CompletionGate::Idle;
            while matches!(stopped.try_recv(), Err(mpsc::TryRecvError::Empty)) {
                match server.recv_timeout(Duration::from_millis(50)) {
                    Ok(Some(request)) => {
                        if let Some(request) = gate.handle(request) {
                            serve(request, &root);
                        }
                    }
                    Ok(None) => (),
                    Err(_) => break,
                }
            }
        });
        Ok(Self { address, stop, worker: Some(worker) })
    }
}

impl Drop for WebServer {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

/// Static GET/HEAD requests cannot escape the generated web directory; Wasm has its required MIME type.
fn serve(request: tiny_http::Request, root: &Path) {
    let name = request.url().split('?').next().unwrap_or("").trim_start_matches('/');
    let relative = Path::new(name);
    let path = root.join(relative);
    let valid =
        relative.components().all(|component| matches!(component, Component::Normal(_))) && path.canonicalize().is_ok_and(|path| path.starts_with(root));
    if !valid || !matches!(request.method(), tiny_http::Method::Get | tiny_http::Method::Head) {
        let _ = request.respond(tiny_http::Response::empty(404));
        return;
    }
    match fs::File::open(&path) {
        Ok(file) if path.is_file() => {
            let content_type = match path.extension().and_then(|extension| extension.to_str()) {
                Some("wasm") => "application/wasm",
                Some("js") => "text/javascript",
                Some("html") => "text/html; charset=utf-8",
                _ => "application/octet-stream",
            };
            let header = tiny_http::Header::from_bytes("Content-Type", content_type).expect("literal MIME type");
            // A burst of imports can queue more sockets than tiny_http has idle workers.
            // With HTTP/1.1 those workers can wait for another request on an idle socket
            // while the browser waits for the remaining modules. HTTP/1.0 without a
            // keep-alive header lets the client release each connection after its file.
            let head = request.method() == &tiny_http::Method::Head;
            let mut writer = request.into_writer();
            let response = tiny_http::Response::from_file(file).with_header(header);
            if let Err(error) = response
                .raw_print(&mut writer, tiny_http::HTTPVersion(1, 0), &[], head, None)
                .and_then(|()| writer.flush())
            {
                eprintln!("Failed to serve {}: {error}", path.display());
            }
        }
        _ => {
            let _ = request.respond(tiny_http::Response::empty(404));
        }
    }
}

/// Require matching binding tools, then execute the real DOM/WebGL fixture with disposable browser state.
pub(crate) fn run(workspace: &Workspace, browser: Option<PathBuf>, bindgen: Option<PathBuf>) -> Result<()> {
    let browser = tool(browser, &["chrome", "google-chrome", "chromium", "chromium-browser"], "browser")?;
    let bindgen = tool(bindgen, &["wasm-bindgen"], "wasm-bindgen")?;
    let version = workspace.bindgen_version()?;
    let actual = crate::process::capture(Command::new(&bindgen).arg("--version"))?;
    ensure!(
        std::str::from_utf8(&actual)?.trim() == format!("wasm-bindgen {version}"),
        "Expected wasm-bindgen {version}, found {}",
        String::from_utf8_lossy(&actual).trim()
    );
    let artifact = build_artifact(workspace)?;
    let directory = tempfile::Builder::new().prefix("neocogi-browser-").tempdir()?;
    let web = directory.path().join("web");
    fs::create_dir(&web)?;
    crate::process::run(
        Command::new(bindgen)
            .arg(artifact)
            .args(["--target", "web", "--out-dir"])
            .arg(&web)
            .args(["--out-name", "input-test"]),
    )?;
    fs::copy(
        workspace.root().join("crates/platform/tests/platform_browser-input.html"),
        web.join("index.html"),
    )?;
    let server = WebServer::start(web.canonicalize()?)?;
    let started = Instant::now();
    let output = crate::process::timed_output(
        Command::new(browser)
            .args([
                "--headless=new",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                "--disable-background-networking",
                "--no-first-run",
                "--no-default-browser-check",
                "--use-angle=swiftshader",
                "--enable-unsafe-swiftshader",
                "--use-fake-ui-for-media-stream",
                "--use-fake-device-for-media-stream",
                "--autoplay-policy=no-user-gesture-required",
            ])
            .arg(format!("--user-data-dir={}", directory.path().join("profile").display()))
            .arg("--dump-dom")
            .arg(format!("--timeout={}", PAGE_TIMEOUT.as_millis()))
            .arg(format!("http://{}/index.html", server.address)),
        PROCESS_TIMEOUT,
    )?;
    let page = require_pass(std::str::from_utf8(&output.stdout)?);
    if !output.status.success() || page.is_err() {
        eprintln!("{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        page?;
        anyhow::bail!("Browser process failed ({})", output.status);
    }
    println!(
        "Browser platform DOM, WebGL gallery and audio regressions: PASS in {:.1}s",
        started.elapsed().as_secs_f64()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// tiny_http drops its accept listener on another thread. Observe actual TCP
    /// refusal under a finite deadline; an HTTP error alone cannot prove closure.
    fn assert_listener_stops(address: SocketAddr) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        loop {
            let attempt = std::net::TcpStream::connect_timeout(&address, Duration::from_millis(50));
            if matches!(&attempt, Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused) {
                return;
            }
            // Close successful probes immediately instead of keeping connection
            // readers alive while waiting for the library's listener to stop.
            drop(attempt);
            assert!(std::time::Instant::now() < deadline, "HTTP listener {address} did not stop");
            thread::sleep(Duration::from_millis(2));
        }
    }

    /// A source literal, missing/stuck result, duplicate result or explicit failure cannot acknowledge execution.
    #[test]
    fn exact_completed_result() {
        for document in ["<pre id='result'>PASS</pre>", "<PRE id=result> PASS </PRE>"] {
            require_pass(document).unwrap();
        }
        for document in [
            "<pre id='result'>RUNNING</pre>",
            "<pre id='result'>FAIL missing export</pre>",
            "<script>const result='PASS'</script>",
            "<pre id='other'>PASS</pre>",
            "<pre id='result'>PASS</pre><pre id='result'>FAIL later</pre>",
            "<pre id='result'>PASS</pre><pre id='result'></pre>",
        ] {
            assert!(require_pass(document).is_err(), "{document}");
        }
    }

    /// A timed-out DOM and a failed assertion must both name the unfinished stage.
    #[test]
    fn incomplete_browser_stages_retain_diagnostics() {
        for text in ["RUNNING input since 712 ms", "FAIL gallery missing pixel", "FAIL audio worklet rejected"] {
            let document = format!("<pre id='result'>{text}</pre><script>const final = 'PASS'</script>");
            assert_eq!(
                require_pass(&document).unwrap_err().to_string(),
                format!("Browser regression did not pass: {text}")
            );
        }
    }

    /// Accept a relocated regular output with sidecars only after consuming
    /// the entire stream and proving its unique workspace identity.
    #[test]
    fn discovers_actual_wasm_output() {
        use serde_json::json;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let manifest = root.join("Cargo.toml");
        let wasm = root.join("custom name.wasm");
        let folder = root.join("folder.wasm");
        fs::create_dir(&folder).unwrap();
        fs::write(&manifest, "").unwrap();
        fs::write(&wasm, b"wasm").unwrap();
        let valid = json!({"reason":"compiler-artifact","package_id":"fixture","manifest_path":manifest,
            "target":{"name":"neocogi_browser_tests","kind":["cdylib"]},"features":["shader-python"],
            "filenames":[wasm,"trim.dSYM"],"executable":null});
        let parse = |s: &str| artifact(s.as_bytes(), "fixture", &manifest);
        let mut dep = valid.clone();
        dep["target"]["name"] = json!("dependency");
        let noise = format!("{dep}\n{}", json!({"reason":"build-finished","success":true}));
        assert_eq!(parse(&format!("{noise}\n{valid}\n{noise}")).unwrap(), wasm);
        for invalid in [noise, format!("{valid}\n{valid}"), format!("{valid}\ninvalid JSON")] {
            assert!(parse(&invalid).is_err());
        }
        for (field, value) in [
            ("/package_id", json!("other")),
            ("/manifest_path", json!(wasm)),
            ("/target/kind", json!(["rlib"])),
            ("/features", json!([])),
            ("/filenames", json!([])),
            ("/filenames", json!([folder])),
            ("/filenames", json!([wasm, wasm])),
            ("/filenames", json!([wasm, root.join("missing.wasm")])),
            ("/filenames", json!([root.join("missing.wasm")])),
        ] {
            let mut bad = valid.clone();
            *bad.pointer_mut(field).unwrap() = value;
            assert!(parse(&bad.to_string()).is_err(), "{bad}");
        }
    }

    /// Actual loopback serving gives Wasm the right content type and rejects paths outside the fixture.
    #[test]
    fn serves_wasm_and_stops_cleanly() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("test.wasm"), b"wasm").unwrap();
        let server = WebServer::start(directory.path().canonicalize().unwrap()).unwrap();
        let url = format!("http://{}/test.wasm", server.address);
        let mut response = ureq::get(&url).call().unwrap();
        assert_eq!(response.headers()["content-type"], "application/wasm");
        assert_eq!(response.body_mut().read_to_vec().unwrap(), b"wasm");
        assert!(ureq::get(format!("http://{}/../Cargo.toml", server.address)).call().is_err());
        let address = server.address;
        drop(server);
        assert_listener_stops(address);
    }

    /// Shutdown also closes listeners whose accept thread may not have run yet.
    #[test]
    fn unused_servers_release_their_listeners() {
        let directory = tempfile::tempdir().unwrap();
        for _ in 0..8 {
            let server = WebServer::start(directory.path().canonicalize().unwrap()).unwrap();
            let address = server.address;
            drop(server);
            assert_listener_stops(address);
        }
    }

    /// Generated bindings import multiple snippets together. Keep all clients alive until
    /// every module arrives so an idle persistent connection cannot hide a queued request.
    #[test]
    fn binding_imports_release_connections_after_each_response() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("snippet.js"), "export default 1;").unwrap();
        let server = WebServer::start(directory.path().canonicalize().unwrap()).unwrap();
        let url = format!("http://{}/snippet.js", server.address);
        let start = std::sync::Barrier::new(6);
        thread::scope(|scope| {
            let mut requests = Vec::new();
            for _ in 0..6 {
                requests.push(scope.spawn(|| {
                    let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(5))).build().into();
                    start.wait();
                    let mut response = agent.get(&url).call().unwrap();
                    assert_eq!(response.headers()["content-type"], "text/javascript");
                    assert_eq!(response.body_mut().read_to_vec().unwrap(), b"export default 1;");
                    (agent, response.version())
                }));
            }
            let clients: Vec<_> = requests.into_iter().map(|request| request.join().unwrap()).collect();
            for (_, version) in clients {
                assert_eq!(version, ureq::http::Version::HTTP_10);
            }
        });
        let mut head = ureq::head(&url).call().unwrap();
        assert_eq!(head.headers()["content-length"], "17");
        assert!(head.body_mut().read_to_vec().unwrap().is_empty());
    }

    /// An outstanding completion barrier must not block modules/Wasm, and explicit completion releases it.
    #[test]
    fn asynchronous_completion_barrier_keeps_assets_responsive() {
        let directory = tempfile::tempdir().unwrap();
        fs::write(directory.path().join("module.js"), "export const ready = true;").unwrap();
        let server = WebServer::start(directory.path().canonicalize().unwrap()).unwrap();
        let address = server.address;
        let pending = thread::spawn(move || {
            let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(3))).build().into();
            agent.get(format!("http://{address}/test-pending")).call().unwrap().status().as_u16()
        });
        assert!(ureq::get(format!("http://{address}/module.js")).call().unwrap().status().is_success());
        assert_eq!(
            ureq::post(format!("http://{address}/test-complete")).send_empty().unwrap().status().as_u16(),
            204
        );
        assert_eq!(pending.join().unwrap(), 204);
        drop(server);
        assert_listener_stops(address);
    }
}
