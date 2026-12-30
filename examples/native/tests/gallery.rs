//! Exercise public scene switching and frame lifetimes on a linked native
//! provider. The deployed dynamic tour uses the same application entry points.
#![cfg(all(not(target_arch = "wasm32"), feature = "static"))]
use neocogi_platform_examples::{Application, Assembly};
use neocogi_render_gallery::{Frame, Gallery, Scene};
use neocogi_platform_examples::sdk::render::{
    abi::{RenderError, Size, RENDER_E_STATE},
    app::{CloseDecision, SingleWindow, Step, Update},
    platform::IPlatformWindowWrapper,
};
use neocogi_com_sdk::NcCopyFromBufferOffset;

/// Test-only commands use the same live closure as the capture tour.
struct Fixture(SingleWindow<Gallery>);

impl Fixture {
    fn inspect<T>(&mut self, read: impl FnOnce(&mut Gallery, &mut IPlatformWindowWrapper) -> T) -> T {
        let Step::Running(value) = self.0.tick(|app, window| Ok(Update::Continue(read(app, window)))).unwrap() else {
            panic!("no live Gallery")
        };
        value
    }

    fn detail(&mut self) -> String {
        self.inspect(|app, _| app.detail().to_owned())
    }

    fn finish(&mut self) -> Result<Option<(Size, Vec<u8>)>, RenderError> {
        self.inspect(|app, window| app.finish(window))
    }

    fn tick(&mut self, seconds: f32, capture: bool) -> Result<Frame, RenderError> {
        let Step::Running(frame) = self.0.tick(|app, window| app.update(window, seconds, capture))? else {
            panic!("gallery closed early")
        };
        Ok(frame)
    }
}

#[test]
#[ignore = "requires a native display and graphics adapter"]
fn switch_with_pending_work_and_reopen_after_dropping_the_gallery() {
    use std::time::{Instant, Duration};
    let mut assembly = Assembly::installed().unwrap();
    let (platform, backend) = assembly.platform_with_backend(None, Application::Standalone).unwrap();
    let open_with = |close: fn() -> CloseDecision| {
        let window = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"Gallery smoke test"), Gallery::SIZE)
            .unwrap();
        Fixture(SingleWindow::new(window, |window| Gallery::new(window, backend.name(), Scene::Glitter, close)).unwrap())
    };
    let open = || open_with(|| CloseDecision::Accept);
    let advance = |app: &mut Fixture, seconds, capture| {
        let start = Instant::now();
        loop {
            match app.tick(seconds, capture).unwrap() {
                Frame::Presented => return,
                Frame::Idle => {
                    assert!(start.elapsed() < Duration::from_secs(10), "receipt did not retire");
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
        }
    };
    let present = |app: &mut Fixture, capture| advance(app, 1. / 60., capture);
    #[cfg(feature = "test-support")]
    {
        use neocogi_render_gallery::Probe;
        use neocogi_platform_examples::sdk::render::app::Application as _;
        // A rejected window never issues the offscreen prefix. The first
        // Print attempt alone has two independent, accepted setup reports.
        for scene in [Scene::Garden, Scene::Glitter, Scene::Print, Scene::Picking, Scene::Meadow, Scene::Occlusion] {
            let mut app = open();
            app.inspect(|g, _| g.select(scene));
            for attempt in 0..6 {
                assert!(app.inspect(|g, window| g.tick_stale_window(window, 0.1)).unwrap());
                assert!(!app.detail().contains("UNAVAILABLE"), "{}", app.detail());
                let setup = scene == Scene::Print && attempt == 0;
                assert_eq!(app.inspect(|g, _| g.outstanding_attempts()), usize::from(setup));
                assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 2 * usize::from(setup));
                assert!(app.finish().unwrap().is_none());
            }
            advance(&mut app, 0.1, false);
            assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 1);
            app.finish().unwrap();
            app.inspect(|g, _| g.set_alternate(true));
            advance(&mut app, 0.1, false);
            app.finish().unwrap();
        }
        // Changing scenes retires the consumer immediately, even if the
        // next call only drains a screenshot and a feedback query.
        let mut previous = open();
        previous.inspect(|g, _| g.select(Scene::Trails));
        advance(&mut previous, 0., true);
        previous.inspect(|g, _| g.select(Scene::Orbit));
        assert!(previous.detail().is_empty());
        assert!(previous.finish().unwrap().is_some());
        assert!(previous.detail().is_empty());
        drop(previous);
        // Force two attempts to remain outstanding through a scene change.
        let mut stalled = open();
        stalled.inspect(|g, _| g.set_probe(Probe::Pending));
        advance(&mut stalled, 0., false);
        stalled.inspect(|g, _| g.select(Scene::Garden));
        advance(&mut stalled, 0., false);
        assert_eq!(stalled.inspect(|g, _| g.outstanding_attempts()), 2);
        assert_eq!(stalled.tick(0.1, false).unwrap(), Frame::Idle);
        assert_eq!(stalled.inspect(|g, _| g.outstanding_reports()), 2);
        stalled.inspect(|g, _| g.set_probe(Probe::Normal));
        advance(&mut stalled, 0., false);
        stalled.finish().unwrap();
        drop(stalled);

        // BUSY is only retryable before issue. Simulate immediate failure,
        // unknown acceptance and an abandoned constructor after a real copy.
        for (probe, diagnostic) in [
            (Probe::FailAccepted, "accepted"),
            (Probe::FailClassification, "classification"),
            (Probe::AbortPoster, "constructor"),
        ] {
            let mut app = open();
            app.inspect(|g, _| g.select(Scene::Print));
            app.inspect(|g, _| g.set_probe(probe));
            // Inspect before teardown once, then repeat through the actual
            // terminal path. No reinvocation of update can retry this work.
            app.inspect(|app, window| {
                assert_eq!(app.update(window, 0., false).unwrap_err().message, diagnostic);
                assert_eq!(app.outstanding_reports(), 1);
                assert!(app.drain(window).unwrap().is_ready());
                assert_eq!(app.outstanding_reports(), 0);
            });
            drop(app);
            let mut app = open();
            app.inspect(|g, _| g.select(Scene::Print));
            app.inspect(|g, _| g.set_probe(probe));
            assert_eq!(app.tick(0., false).unwrap_err().message, diagnostic);
            assert_eq!(app.tick(0., false).unwrap_err().status, RENDER_E_STATE);
        }
        // An old-generation upload failure wins even if a later capture
        // succeeds. A timeout must retain its report until a subsequent wait.
        let mut app = open();
        app.inspect(|g, _| g.select(Scene::Print));
        assert!(app.inspect(|g, window| g.tick_stale_window(window, 0.)).unwrap());
        app.inspect(|g, _| g.select(Scene::Garden));
        app.inspect(|g, _| g.set_probe(Probe::Pending));
        advance(&mut app, 0., true);
        assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 3);
        app.inspect(|g, _| g.set_probe(Probe::FailUpload));
        assert_eq!(app.finish().unwrap_err().message, "delayed upload");
        assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 0);
        drop(app);
        let mut app = open();
        advance(&mut app, 0., true);
        app.inspect(|g, _| g.set_probe(Probe::Pending));
        let timeout = app.finish().unwrap_err();
        assert!(timeout.message.contains("timed out"));
        assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 1);
        app.inspect(|g, _| g.set_probe(Probe::Normal));
        assert_eq!(app.finish().unwrap_err(), timeout);
        assert_eq!(app.inspect(|g, _| g.outstanding_reports()), 0);
    }
    for delta in [f32::NAN, -1.] {
        let mut app = open();
        assert!(app.tick(delta, false).is_err());
        assert_eq!(app.tick(0., false).unwrap_err().status, RENDER_E_STATE);
    }
    let mut app = open();
    assert!(app.inspect(|g, _| g.pick([0.5; 2])).is_err());
    // Deliberately change generation without an intervening finish.
    for scene in Scene::ALL.into_iter().chain([Scene::Trails, Scene::Picking]) {
        app.inspect(|g, _| g.select(scene));
        present(&mut app, false);
        assert_eq!(app.inspect(|g, _| g.scene()), scene);
    }
    assert!(app.inspect(|g, _| g.pick([f32::NAN, 0.])).is_err());
    assert!(app.inspect(|g, _| g.pick([1., 0.])).is_err());
    #[cfg(feature = "test-support")]
    assert!(!app.detail().contains("UNAVAILABLE"), "Picking regression requires R32Uint and stencil");
    if !app.detail().contains("UNAVAILABLE") {
        app.inspect(|g, _| g.pick([2.5 / 6., 2.5 / 4.])).unwrap();
        present(&mut app, false);
        app.finish().unwrap();
        present(&mut app, true);
        let (size, image) = app.finish().unwrap().unwrap();
        assert_eq!(image.len(), (size.width * size.height * 4) as usize);
        assert!(app.detail().ends_with("ID 15"), "{}", app.detail());
        #[cfg(feature = "test-support")]
        check_picking_versions(&mut app, advance);
    }
    app.inspect(|g, _| g.select(Scene::Trails));
    for _ in 0..7 {
        present(&mut app, false);
    }
    app.finish().unwrap();
    assert!(app.detail().contains("4704 TRIANGLES") || app.detail().contains("FEEDBACK UNAVAILABLE"));
    drop(app);

    // A veto permits the next ordinary completion to build replay geometry.
    // A terminal completion validates the same capture and delivers pixels
    // without registering any new vertex input.
    let mut veto = open_with(|| CloseDecision::Cancel);
    veto.inspect(|g, _| g.select(Scene::Trails));
    present(&mut veto, true);
    assert!(matches!(veto.0.tick::<()>(|_, _| Ok(Update::RequestClose)).unwrap(), Step::Cancelled));
    assert!(veto.finish().unwrap().is_some());
    assert!(veto.detail().contains("LIVE REPLAY") || veto.detail().contains("FEEDBACK UNAVAILABLE"));
    present(&mut veto, false);
    assert!(matches!(veto.0.tick::<()>(|_, _| Ok(Update::Complete)).unwrap(), Step::Closed(_)));
    drop(veto);
    let mut terminal = open();
    terminal.inspect(|g, _| g.select(Scene::Trails));
    present(&mut terminal, true);
    let close = || terminal.0.tick::<()>(|_, _| Ok(Update::RequestClose)).unwrap();
    #[cfg(feature = "test-support")]
    let step = {
        let (step, events) = neocogi_platform_examples::sdk::gpu::testing::trace_vertices(close);
        assert!(events.is_empty(), "terminal Trails replayed: {events:?}");
        step
    };
    #[cfg(not(feature = "test-support"))]
    let step = {
        let mut close = close;
        close()
    };
    let Step::Closed(summary) = step else {
        panic!("native close should drain bounded waits");
    };
    assert!(summary.image.is_some());
    assert!(summary.detail == "4704 TRIANGLES CAPTURED" || summary.detail.contains("FEEDBACK UNAVAILABLE"));
    assert_eq!(terminal.tick(0., false).unwrap_err().status, RENDER_E_STATE);
    let mut app = open();
    let mut pixels = Vec::new();
    for alternate in [false, true] {
        app.inspect(|g, _| g.select(Scene::Glitter));
        app.inspect(|g, _| g.set_alternate(alternate));
        present(&mut app, true);
        let (size, rgba) = app.finish().unwrap().unwrap();
        // Compare only the center of the viewport. This excludes all
        // captions and the control that also changes with the toggle.
        let mut rgb = Vec::new();
        for y in size.height * 2 / 5..size.height * 3 / 5 {
            for x in size.width / 2..size.width * 2 / 3 {
                let offset = ((x + y * size.width) * 4) as usize;
                rgb.extend_from_slice(&rgba[offset..offset + 3]);
            }
        }
        pixels.push(rgb);
    }
    assert!(
        pixels[1].iter().zip(&pixels[0]).filter(|(a, b)| a > b).count() > 50,
        "X-ray should expose particles behind the planet"
    );

    #[cfg(feature = "test-support")]
    check_meadow(&mut app, advance);
    #[cfg(feature = "test-support")]
    check_skinning(&mut app, advance);
    #[cfg(feature = "test-support")]
    check_occlusion(&mut app, advance);

    // Four seconds puts the sun nearly parallel to the left faces of the
    // orange trees. Use the largest allowed time step to reach that angle.
    app.inspect(|g, _| g.select(Scene::Garden));
    #[cfg(feature = "test-support")]
    check_garden_stream(&mut app, advance);
    #[cfg(not(feature = "test-support"))]
    for _ in 0..2 {
        advance(&mut app, 0.1, false);
    }
    for _ in 2..39 {
        advance(&mut app, 0.1, false);
    }
    advance(&mut app, 0.1, true);
    let (size, rgba) = app.finish().unwrap().unwrap();
    if !app.detail().contains("UNAVAILABLE") {
        check_garden_shadows(size.width as usize, size.height as usize, &rgba);
        app.inspect(|g, _| g.set_alternate(true));
        advance(&mut app, 0., true);
        let (raw_size, raw) = app.finish().unwrap().unwrap();
        assert_eq!(size, raw_size);
        // Hold the light still. Compare the artwork, excluding captions.
        let mut changed = 0;
        let (mut darkest, mut brightest) = (u8::MAX, 0);
        for y in size.height * 2 / 5..size.height * 3 / 5 {
            for x in size.width / 2..size.width * 2 / 3 {
                let i = ((x + y * size.width) * 4) as usize;
                changed += usize::from(rgba[i..i + 3] != raw[i..i + 3]);
                // Sampling 1 - depth should give grayscale, with lighter
                // treetops above the ground. Reject a flat clear as well.
                let level = raw[i];
                assert!(level.abs_diff(raw[i + 1]) <= 2 && level.abs_diff(raw[i + 2]) <= 2);
                darkest = darkest.min(level);
                brightest = brightest.max(level);
            }
        }
        assert!(brightest.saturating_sub(darkest) >= 32, "flat shadow map {darkest}..{brightest}");
        assert!(changed > 1000, "depth inspection must replace the lit grove");
    }
}

/// Compare two regions of the same horizontal floor. Both have the same
/// normal, so the contrast must come from visibility in the depth atlas.
#[cfg(feature = "test-support")]
fn check_occlusion(app: &mut Fixture, advance: impl Fn(&mut Fixture, f32, bool)) {
    app.inspect(|g, _| g.select(Scene::Occlusion));
    advance(app, 0.05, true);
    let (size, shaded) = app.finish().unwrap().unwrap();
    app.inspect(|g, _| g.set_alternate(true));
    advance(app, 0., true);
    let (_, ao) = app.finish().unwrap().unwrap();
    // Scale patches from the reference drawable to the current pixel density.
    let offset = |x: i32, y: i32| {
        let x = x * size.width / Gallery::SIZE.width;
        let y = y * size.height / Gallery::SIZE.height;
        ((y * size.width + x) * 4) as usize
    };
    let ball = offset(660, 400);
    assert!(shaded[ball].saturating_sub(shaded[ball + 2]) > 100, "missing amber sphere");
    let gray = |i: usize| {
        assert!(ao[i].abs_diff(ao[i + 1]) <= 2 && ao[i].abs_diff(ao[i + 2]) <= 2);
        u32::from(ao[i])
    };
    gray(ball);
    let patch = |top| {
        let mut sum = 0;
        for y in top..top + 6 {
            for x in 650..670 {
                sum += gray(offset(x, y));
            }
        }
        sum / 120
    };
    let contact = patch(464);
    let open = patch(515);
    assert!(open > 190 && open > contact + 70, "floor visibility near sphere {contact}, exposed {open}");
}

/// The inspection shader changes the fish while leaving the surrounding
/// water alone. A later pose must also move the bright tail across pixels.
#[cfg(feature = "test-support")]
fn check_skinning(app: &mut Fixture, advance: impl Fn(&mut Fixture, f32, bool)) {
    app.inspect(|g, _| g.select(Scene::Skinning));
    advance(app, 0., true);
    let (size, koi) = app.finish().unwrap().unwrap();
    app.inspect(|g, _| g.set_alternate(true));
    advance(app, 0., true);
    let (_, weights) = app.finish().unwrap().unwrap();
    for _ in 0..5 {
        advance(app, 0.1, false);
    }
    advance(app, 0.1, true);
    let (_, later) = app.finish().unwrap().unwrap();
    let changed = |a: &[u8], b: &[u8], left, right, top, bottom| {
        let mut count = 0;
        for y in size.height * top / 100..size.height * bottom / 100 {
            for x in size.width * left / 100..size.width * right / 100 {
                let i = ((x + y * size.width) * 4) as usize;
                count += usize::from((i..i + 3).any(|k| a[k].abs_diff(b[k]) > 48));
            }
        }
        count
    };
    assert!(changed(&koi, &weights, 38, 78, 35, 61) > 1000, "missing joint colors");
    assert_eq!(changed(&koi, &weights, 30, 85, 14, 22), 0, "inspection changed the water");
    assert!(changed(&weights, &later, 71, 92, 31, 71) > 500, "stationary tail");
}

/// Freeze the camera and the wind. Changing modes must affect the grass
/// on both sides, away from the divider, labels and transport controls.
#[cfg(feature = "test-support")]
fn check_meadow(app: &mut Fixture, advance: impl Fn(&mut Fixture, f32, bool)) {
    app.inspect(|g, _| g.select(Scene::Meadow));
    let mut capture = |alternate| {
        app.inspect(|g, _| g.set_alternate(alternate));
        advance(app, 0., true);
        assert!(!app.detail().contains("UNAVAILABLE"), "{}", app.detail());
        app.finish().unwrap().unwrap()
    };
    let (size, base) = capture(false);
    let (other, alternate) = capture(true);
    assert_eq!(size, other);
    for (name, start, end) in [("test vs blend", 32, 51), ("coverage vs supersampling", 68, 85)] {
        let mut changed = 0;
        for y in size.height * 56 / 100..size.height * 78 / 100 {
            for x in size.width * start / 100..size.width * end / 100 {
                let i = ((x + y * size.width) * 4) as usize;
                changed += usize::from((i..i + 3).any(|k| base[k].abs_diff(alternate[k]) >= 5));
            }
        }
        assert!(changed > 100, "{name} changed only {changed} grass pixels");
    }
}

/// The screen triangle has no vertex stream. Visiting the scene registers
/// the grove once. Its local buffer handle has gone away before either draw.
#[cfg(feature = "test-support")]
fn check_garden_stream(app: &mut Fixture, advance: impl Fn(&mut Fixture, f32, bool)) {
    use neocogi_platform_examples::sdk::gpu::testing::{trace_vertices, VertexEvent::*};
    let (_, mut events) = trace_vertices(|| {
        advance(app, 0.1, false);
        // Exclude setup. The second light and camera passes share one
        // native submit, including any uniform staging copies.
        #[cfg(any(feature = "vulkan", feature = "wgpu"))]
        {
            let (_, calls) = neocogi_platform_examples::sdk::gpu::testing::count_submissions(|| advance(app, 0.1, false));
            assert_eq!(calls, 1, "Garden graphics queue submissions");
        }
        #[cfg(not(any(feature = "vulkan", feature = "wgpu")))]
        advance(app, 0.1, false);
    });
    assert!(!app.detail().contains("UNAVAILABLE"), "Garden requires depth comparison sampling");
    let Some(&Buffer { storage, bytes, slots: 1 }) = events.first() else {
        panic!("expected one static grove allocation, got {events:?}");
    };
    // 36 × 24 tiles and 33 trees of three octagonal strips apiece.
    assert_eq!(bytes, (36 * 24 * 6 + 33 * 3 * 8 * 6) * 28);
    // Ignore draws from the persistent overlay. Keep every creation event
    // so a second vertex buffer or geometry in either frame fails the check.
    events.retain(|event| !matches!(event, Draw { storage: other, .. } if *other != storage));
    let [Buffer { .. }, Geometry, draws @ ..] = events.as_slice() else {
        panic!("expected one geometry for the grove, got {events:?}");
    };
    let Some(&Draw { revision, .. }) = draws.first() else {
        panic!("missing light pass");
    };
    let pass = |window| Draw { storage, revision, window };
    assert_eq!(draws, [pass(false), pass(true), pass(false), pass(true)]);
}

/// At this texel flower 1 moves off the pixel between t=0 and t=0.1.
/// Rejecting the entire presentation must leave the previous pick intact.
#[cfg(feature = "test-support")]
fn check_picking_versions(app: &mut Fixture, advance: impl Fn(&mut Fixture, f32, bool)) {
    use std::time::{Duration, Instant};
    let edge = [97.5 / 768., 75.5 / 512.];
    let center = [2.5 / 6., 2.5 / 4.];
    app.inspect(|g, _| g.select(Scene::Picking));
    app.inspect(|g, _| g.pick(center)).unwrap();
    advance(app, 0., false);
    advance(app, 0., false);
    assert!(app.detail().ends_with("ID 15"));

    // More retries than attachment slots. The original accepted ID must survive.
    for _ in 0..5 {
        let start = Instant::now();
        while !app.inspect(|g, window| g.tick_stale_window(window, 0.1)).unwrap() {
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    app.inspect(|g, _| g.pick(edge)).unwrap();
    advance(app, 0., false);
    assert!(app.detail().ends_with("ID 01"), "{}", app.detail());

    // Accept the moving frame this time. The very same pixel is now background.
    advance(app, 0.1, false);
    app.inspect(|g, _| g.pick(edge)).unwrap();
    advance(app, 0., false);
    assert!(app.detail().ends_with("ID 00"), "{}", app.detail());

    // Submit a read, then queue another click before the first is consumed.
    app.finish().unwrap();
    app.inspect(|g, _| g.pick(edge)).unwrap();
    assert_eq!(app.tick(0., false).unwrap(), Frame::Idle);
    app.inspect(|g, _| g.pick(center)).unwrap();
    advance(app, 0., false);
    assert!(app.detail().ends_with("ID 15"));
    for navigate in [false, true] {
        app.finish().unwrap();
        app.inspect(|g, _| g.pick(edge)).unwrap();
        assert_eq!(app.tick(0., false).unwrap(), Frame::Idle);
        if navigate {
            app.inspect(|g, _| g.select(Scene::Orbit));
            advance(app, 0., false);
        }
        app.inspect(|g, _| g.select(Scene::Picking));
        advance(app, 0., false);
        advance(app, 0., false);
        assert!(app.detail().ends_with("ID 10"), "a stale read crossed a scene reset");
    }
}

/// Restrict the check to the artwork. On an orange canopy, shadow acne
/// creates repeated dark pixels flanked by much brighter pixels in a row.
/// A few isolated hits at genuine facet boundaries are expected.
fn check_garden_shadows(width: usize, height: usize, rgba: &[u8]) {
    let mut orange = 0;
    let mut stripes = 0;
    let mut filtered = 0;
    let mut shadowed = 0;
    for y in height / 8..height * 4 / 5 {
        let row = &rgba[y * width * 4..][..width * 4];
        for x in width * 3 / 10..width * 9 / 10 {
            let i = x * 4;
            let (r, g, b) = (row[i], row[i + 1], row[i + 2]);
            if r.saturating_sub(g) > 20 && g > b {
                orange += 1;
                if row[i - 4].min(row[i + 4]).saturating_sub(r) > 48 {
                    stripes += 1;
                }
            }
            // Grass ranges from dark blue-green under the trees to yellow
            // green in sunlight. A hard threshold produces no intermediate band.
            if g > r && (60..=102).contains(&b) {
                if (80..120).contains(&r) {
                    filtered += 1;
                } else if (45..58).contains(&r) && (75..90).contains(&g) {
                    shadowed += 1;
                }
            }
        }
    }
    assert!(orange > 1000 && stripes * 1000 < orange, "{stripes} sharp dips in {orange} orange pixels");
    assert!(shadowed > 1000 && filtered > 100, "grass shadow interior {shadowed}, softened edge {filtered}");
}
