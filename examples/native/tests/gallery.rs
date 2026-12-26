//! Exercise public scene switching and frame lifetimes on a linked native
//! provider. The deployed dynamic tour uses the same application entry points.
#![cfg(all(not(target_arch = "wasm32"), feature = "static"))]
use neocogi_platform_examples::{Application, Assembly};
use neocogi_render_gallery::Gallery;
use neocogi_com_sdk::NcCopyFromBufferOffset;

#[cfg(not(feature = "extended-rendering"))]
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn compact_explains_how_to_enable_the_gallery() {
    let mut assembly = Assembly::installed().unwrap();
    let (platform, backend) = assembly.platform_with_backend(None, Application::Standalone).unwrap();
    let window = platform
        .create_window(NcCopyFromBufferOffset::new(0, b"Compact gallery diagnostic"), Gallery::SIZE)
        .unwrap();
    let error = Gallery::new(window, backend.name(), neocogi_render_gallery::Scene::Orbit).err().unwrap();
    assert!(error.message.contains("--extended-rendering"), "{error:?}");
}

#[cfg(feature = "extended-rendering")]
#[test]
#[ignore = "requires a native display and graphics adapter"]
fn switch_with_pending_work_and_reopen_after_dropping_the_gallery() {
    use neocogi_render_gallery::{Scene, Step};
    use std::time::{Instant, Duration};
    let mut assembly = Assembly::installed().unwrap();
    let (platform, backend) = assembly.platform_with_backend(None, Application::Standalone).unwrap();
    let open = || {
        let window = platform
            .create_window(NcCopyFromBufferOffset::new(0, b"Gallery smoke test"), Gallery::SIZE)
            .unwrap();
        Gallery::new(window, backend.name(), Scene::Glitter).unwrap()
    };
    let present = |app: &mut Gallery, capture| {
        let start = Instant::now();
        loop {
            match app.tick(1. / 60., capture).unwrap() {
                Step::Presented => return,
                Step::Idle => {
                    assert!(start.elapsed() < Duration::from_secs(10), "receipt did not retire");
                    std::thread::sleep(Duration::from_millis(1));
                }
                Step::Closed => panic!("gallery closed early"),
            }
        }
    };
    let mut app = open();
    assert!(app.tick(f32::NAN, false).is_err());
    assert!(app.tick(-1., false).is_err());
    assert!(app.pick([0.5; 2]).is_err());
    // Deliberately change generation without an intervening finish.
    for scene in Scene::ALL.into_iter().chain([Scene::Trails, Scene::Picking]) {
        app.select(scene);
        present(&mut app, false);
        assert_eq!(app.scene(), scene);
    }
    assert!(app.pick([f32::NAN, 0.]).is_err());
    assert!(app.pick([1., 0.]).is_err());
    if !app.detail().contains("UNAVAILABLE") {
        app.pick([2.5 / 6., 2.5 / 4.]).unwrap();
        present(&mut app, false);
        app.finish().unwrap();
        present(&mut app, true);
        let (size, image) = app.finish().unwrap().unwrap();
        assert_eq!(image.len(), (size.width * size.height * 4) as usize);
        assert!(app.detail().ends_with("ID 15"), "{}", app.detail());
    }
    app.select(Scene::Trails);
    for _ in 0..7 {
        present(&mut app, false);
    }
    app.finish().unwrap();
    assert!(app.detail().contains("4704 TRIANGLES") || app.detail().contains("FEEDBACK UNAVAILABLE"));
    drop(app);
    let mut app = open();
    let mut pixels = Vec::new();
    for alternate in [false, true] {
        app.select(Scene::Glitter);
        app.set_alternate(alternate);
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
}
