//! Input and hit testing use the very same integer layout as the overlay.
//! A frame consumes at most one window event per synchronous sink call.
use super::*;

/// A selectable, live demonstration. Names are stable across both hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scene {
    /// Instanced crystalline rings.
    Orbit,
    /// Contour lines over animated topography.
    Coast,
    /// Reflective materials, texture arrays and volume samples.
    Materials,
    /// A small sunlit landscape with a depth comparison map.
    Garden,
    /// Object identification using independent render targets.
    Picking,
    /// Resample and flip a procedurally generated print.
    Print,
    /// Capture and replay the vertex paths of a star field.
    Trails,
    /// Occlusion-mapped billboard particles circling a planet.
    Glitter,
    /// Compare four ways to draw the edges of windblown grass.
    Meadow,
    /// Matrix palette skinning on a swimming koi.
    Skinning,
    /// Hemispherical visibility from instanced depth maps.
    Occlusion,
}
impl Scene {
    /// Keyboard and list order.
    pub const ALL: [Self; 11] = [
        Self::Orbit,
        Self::Coast,
        Self::Materials,
        Self::Garden,
        Self::Picking,
        Self::Print,
        Self::Trails,
        Self::Glitter,
        Self::Meadow,
        Self::Skinning,
        Self::Occlusion,
    ];
    /// Parse a CLI or URL scene identifier.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.name() == name)
    }
    /// Stable lowercase launch name.
    pub fn name(self) -> &'static str {
        [
            "orbit",
            "coast",
            "materials",
            "garden",
            "picking",
            "print",
            "trails",
            "glitter",
            "meadow",
            "skinning",
            "occlusion",
        ][self as usize]
    }
    /// The sidebar and keyboard use the same key, including letter shortcuts.
    pub(crate) fn shortcut(self) -> char {
        match self {
            Self::Skinning => 'S',
            Self::Occlusion => 'A',
            _ => char::from(b'1' + self as u8),
        }
    }
    /// Short visible label on the sidebar.
    pub(crate) fn title(self) -> &'static str {
        [
            "ORBITAL",
            "TIDELANDS",
            "MATERIALS",
            "SUN GARDEN",
            "PICKING",
            "PRINT SHOP",
            "STAR TRAILS",
            "RING LIGHT",
            "MEADOW",
            "SKINNING",
            "OCCLUSION",
        ][self as usize]
    }
    /// Technique, adjustable value and two alternate modes.
    pub(crate) fn labels(self) -> [&'static str; 4] {
        match self {
            Self::Orbit => ["INSTANCED GEOMETRY", "TWIST", "SOLID", "WIRE"],
            Self::Coast => ["DERIVATIVES + DEPTH", "TIDE", "CONTOURS", "ISLANDS"],
            Self::Materials => ["CUBE + VOLUME + ARRAY", "ROUGHNESS", "CERAMIC", "MARBLE"],
            Self::Garden => ["SHADOW MAPPING", "SUN ANGLE", "SHADOWS", "DEPTH"],
            Self::Picking => ["MULTIPLE RENDER TARGETS", "SPACING", "COLOR", "IDS"],
            Self::Print => ["BLIT + MIPMAPS", "ZOOM", "ORIGINAL", "MIRROR"],
            Self::Glitter => ["SPARKLE BILLBOARDS", "BRIGHTNESS", "OCCLUDED", "X-RAY"],
            Self::Meadow => ["TRANSPARENCY AA", "ZOOM", "TEST / A2C", "BLEND / SSAA"],
            Self::Skinning => ["MATRIX PALETTE SKINNING", "BEND", "KOI", "WEIGHTS"],
            Self::Occlusion => ["AMBIENT OCCLUSION", "STRENGTH", "SHADED", "AO ONLY"],
            Self::Trails => ["TRANSFORM FEEDBACK", "SPREAD", "COMETS", "SPARKS"],
        }
    }
    /// Index wraps in either direction even at the ends.
    fn next(self, delta: i32) -> Self {
        Self::ALL[(self as i32 + delta).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

/// Stop polling at this exact position so a veto leaves later input queued.
pub(super) fn requests_close(event: UiInput) -> bool {
    matches!(
        event,
        UiInput::Key(KeyStroke {
            key: KeyCode::Escape,
            action: KeyAction::Pressed { repeat: false },
            ..
        })
    )
}

/// Logical canvas units. Smaller windows scale the whole interface and
/// wide windows give additional space to the drawing, keeping controls aligned.
#[derive(Clone, Copy)]
pub(crate) struct Layout {
    /// Pixels per design unit.
    pub(crate) scale: f32,
    /// Logical width including the sidebar.
    pub(crate) width: f32,
    /// Logical height including transport controls.
    pub(crate) height: f32,
    /// Viewport occupied by the active scene in physical drawable pixels.
    pub(crate) stage: Rect,
}
impl Layout {
    /// Convert shared design dimensions to the current backing size.
    pub(crate) fn new(size: Size) -> Self {
        let scale = (size.width as f32 / 1120.).min(size.height as f32 / 740.);
        let width = size.width as f32 / scale;
        let height = size.height as f32 / scale;
        let x = (244. * scale).round() as i32;
        let y = (78. * scale).round() as i32;
        let stage = Rect {
            x,
            y,
            width: (size.width - x - (24. * scale).round() as i32).max(1),
            height: (size.height - y - (108. * scale).round() as i32).max(1),
        };
        Self { scale, width, height, stage }
    }
    /// Keep the last row above the shortcut legend at minimum height.
    pub(crate) const ROW_HEIGHT: f32 = 36.;
    /// Each selectable row has an eight-unit gutter.
    pub(crate) fn row(scene: Scene) -> f32 {
        120. + scene as u8 as f32 * (Self::ROW_HEIGHT + 8.)
    }
    /// Left and right edges of the live slider.
    pub(crate) fn track(&self) -> (f32, f32) {
        (494., self.width - 332.)
    }
    /// Match a character, a control or the canvas itself.
    fn hit(&self, p: Point) -> Option<Action> {
        let x = p.x as f32 / self.scale;
        let y = p.y as f32 / self.scale;
        if (16. ..228.).contains(&x) {
            for scene in Scene::ALL {
                let top = Self::row(scene);
                if (top..top + Self::ROW_HEIGHT).contains(&y) {
                    return Some(Action::Scene(scene));
                }
            }
        }
        if (self.height - 86. ..self.height - 24.).contains(&y) {
            let (left, right) = self.track();
            if (244. ..320.).contains(&x) {
                return Some(Action::Pause);
            }
            if (left - 10. ..right + 10.).contains(&x) {
                return Some(Action::Adjust);
            }
            if (self.width - 286. ..self.width - 122.).contains(&x) {
                return Some(Action::Mode);
            }
            if (self.width - 110. ..self.width - 24.).contains(&x) {
                return Some(Action::Reset);
            }
        }
        let r = self.stage;
        (p.x >= r.x && p.y >= r.y && p.x < r.x + r.width && p.y < r.y + r.height).then_some(Action::Canvas)
    }
}

/// Semantic controls shared between clicks and shortcuts.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Action {
    /// Choose a new demonstration.
    Scene(Scene),
    /// Stop or resume animation.
    Pause,
    /// Change one scene-specific numeric parameter.
    Adjust,
    /// Toggle the current scene's two techniques.
    Mode,
    /// Restore a deterministic camera, parameter and animation time.
    Reset,
    /// Rotate, or request a pixel selection.
    Canvas,
}
/// Active pointer gesture, terminated on release or input loss.
enum Drag {
    /// Keep updating even outside the track.
    Track,
    /// Horizontal movement places the line, vertical movement lifts the camera.
    Divider(i32),
    /// Last physical x for relative orbit input.
    Camera(i32),
}
/// The shared host-independent camera and playback state.
pub(crate) struct Controls {
    /// Selected entry, including unsupported demonstrations.
    pub(crate) scene: Scene,
    /// Animation time in seconds.
    pub(crate) time: f32,
    /// Angle supplied by a camera drag.
    pub(crate) angle: f32,
    /// Fraction of the stage showing the left-hand Meadow technique.
    pub(crate) split: f32,
    /// Height of the Meadow camera above the terrain's reference plane.
    pub(crate) eye_height: f32,
    /// Normalized slider value.
    pub(crate) value: f32,
    /// Toggle selected mode.
    pub(crate) alternate: bool,
    /// Clock stopped by the user.
    pub(crate) paused: bool,
    /// Current control highlight.
    pub(crate) hover: Option<Action>,
    /// Pending selection in normalized top-left image coordinates.
    pub(crate) pick: Option<[f32; 2]>,
    /// Incremented on reset, even when the same scene stays selected.
    pub(crate) generation: u64,
    /// Held pointer, if any.
    drag: Option<Drag>,
}
impl Controls {
    /// A scene switch starts a repeatable composition.
    pub(crate) fn new(scene: Scene) -> Self {
        Self {
            scene,
            time: 0.,
            angle: 0.,
            split: 0.5,
            eye_height: 0.88,
            value: 0.42,
            alternate: false,
            paused: false,
            hover: None,
            pick: None,
            generation: 0,
            drag: None,
        }
    }
    /// Expire any pending selection and restore the scene's defaults.
    pub(crate) fn select(&mut self, scene: Scene) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::new(scene)
        };
    }
    /// Adjust the same parameter with either keyboard or pointer.
    fn adjust(&mut self, x: i32, layout: Layout) {
        let (a, b) = layout.track();
        self.value = ((x as f32 / layout.scale - a) / (b - a)).clamp(0., 1.);
    }
    /// Slide to either edge to inspect a single technique across the whole image.
    fn divide(&mut self, x: i32, stage: Rect) {
        self.split = ((x as f32 - stage.x as f32) / stage.width as f32).clamp(0., 1.);
    }
    /// Press and release transitions use physical coordinates from the platform.
    pub(crate) fn handle(&mut self, event: UiInput, layout: Layout) {
        match event {
            UiInput::Cancel => {
                self.drag = None;
                self.hover = None;
            }
            UiInput::PointerLeft => self.hover = None,
            UiInput::Pointer(p) => {
                self.hover = layout.hit(p);
                match &mut self.drag {
                    Some(Drag::Track) => self.adjust(p.x, layout),
                    Some(Drag::Divider(y)) => {
                        self.eye_height = (self.eye_height + (*y as f32 - p.y as f32) * 3. / layout.stage.height as f32).clamp(0.55, 2.5);
                        *y = p.y;
                        self.divide(p.x, layout.stage);
                    }
                    Some(Drag::Camera(x)) => {
                        self.angle += (p.x as f32 - *x as f32) * 5. / layout.stage.width as f32;
                        *x = p.x;
                    }
                    None => {}
                }
            }
            UiInput::Down { position: p, buttons } if buttons & 1 != 0 => {
                self.hover = layout.hit(p);
                match self.hover {
                    Some(Action::Scene(s)) => self.select(s),
                    Some(Action::Pause) => self.paused = !self.paused,
                    Some(Action::Mode) => self.alternate = !self.alternate,
                    Some(Action::Reset) => self.select(self.scene),
                    Some(Action::Adjust) => {
                        self.adjust(p.x, layout);
                        self.drag = Some(Drag::Track);
                    }
                    Some(Action::Canvas) if self.scene == Scene::Meadow => {
                        self.divide(p.x, layout.stage);
                        self.drag = Some(Drag::Divider(p.y));
                    }
                    Some(Action::Canvas) if self.scene == Scene::Picking => {
                        let r = layout.stage;
                        // Match the center at which the display pass samples the ID.
                        self.pick = Some([((p.x - r.x) as f32 + 0.5) / r.width as f32, ((p.y - r.y) as f32 + 0.5) / r.height as f32]);
                    }
                    Some(Action::Canvas) => self.drag = Some(Drag::Camera(p.x)),
                    None => {}
                }
            }
            UiInput::Up { buttons, .. } if buttons & 1 != 0 => self.drag = None,
            UiInput::Scroll(p) => self.value = (self.value - p.y as f32 / 800.).clamp(0., 1.),
            UiInput::Key(KeyStroke {
                action: KeyAction::Pressed { repeat },
                key,
                ..
            }) => match key {
                KeyCode::ArrowUp => self.select(self.scene.next(-1)),
                KeyCode::ArrowDown | KeyCode::Tab => self.select(self.scene.next(1)),
                KeyCode::ArrowRight => self.value = (self.value + 0.05).min(1.),
                KeyCode::ArrowLeft => self.value = (self.value - 0.05).max(0.),
                KeyCode::Space if !repeat => self.paused = !self.paused,
                KeyCode::Enter if !repeat => self.alternate = !self.alternate,
                KeyCode::Character(k) if !repeat => match char::from_u32(k) {
                    Some('r' | 'R') => self.select(self.scene),
                    Some(ch) => {
                        if let Some(scene) = Scene::ALL.into_iter().find(|s| s.shortcut().eq_ignore_ascii_case(&ch)) {
                            self.select(scene);
                        }
                    }
                    _ => {}
                },
                _ => {}
            },
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_and_drag_survive_resize_and_focus_loss() {
        let mut c = Controls::new(Scene::Orbit);
        let layout = Layout::new(Size { width: 2240, height: 1480 });
        let press = |x, y| UiInput::Down { position: Point { x, y }, buttons: 1 };
        let y = layout.scale * (Layout::row(Scene::Materials) + Layout::ROW_HEIGHT * 0.5);
        c.handle(press(100, y as i32), layout);
        assert_eq!(c.scene, Scene::Materials);
        c.handle(press(1100, 1380), layout);
        c.handle(UiInput::Pointer(Point { x: 2200, y: 100 }), layout);
        assert_eq!(c.value, 1.);
        c.handle(UiInput::Cancel, layout);
        c.handle(UiInput::Pointer(Point { x: 1, y: 1 }), layout);
        assert_eq!(c.value, 1.);
        c.handle(
            UiInput::Key(KeyStroke {
                key: KeyCode::ArrowDown,
                action: KeyAction::Pressed { repeat: false },
                modifiers: 0,
            }),
            layout,
        );
        assert_eq!(c.scene, Scene::Garden);
        assert_eq!(c.value, 0.42);
        assert_eq!(Scene::Occlusion.next(1), Scene::Orbit);
        assert_eq!(Scene::Orbit.next(-1), Scene::Occlusion);
    }
}

#[cfg(test)]
mod shortcuts {
    use super::*;

    /// The display, CLI and keyboard must agree at every scale.
    #[test]
    fn every_row_and_number_selects_the_same_scene_at_multiple_scales() {
        for size in [
            Size { width: 640, height: 400 },
            Size { width: 1120, height: 740 },
            Size { width: 2304, height: 940 },
            Size { width: 840, height: 1250 },
        ] {
            let layout = Layout::new(size);
            for scene in Scene::ALL {
                let mut c = Controls::new(Scene::Trails);
                let p = Point {
                    x: (layout.scale * 100.) as i32,
                    y: (layout.scale * (Layout::row(scene) + 25.)) as i32,
                };
                c.handle(UiInput::Down { position: p, buttons: 1 }, layout);
                assert_eq!(c.scene, scene);
                assert!(Layout::row(scene) + Layout::ROW_HEIGHT < layout.height - 134.);
                assert_eq!(Scene::parse(scene.name()), Some(scene));
                c.select(scene.next(1));
                c.handle(key(KeyCode::Character(scene.shortcut().to_ascii_lowercase() as u32), false), layout);
                assert_eq!(c.scene, scene);
            }
        }
        assert!(Scene::parse("unknown").is_none());
    }
    /// Synthesize the actual public platform value.
    fn key(key: KeyCode, repeat: bool) -> UiInput {
        UiInput::Key(KeyStroke {
            key,
            action: KeyAction::Pressed { repeat },
            modifiers: 0,
        })
    }
    /// Compare the same patch at both extremes, then raise the camera while
    /// paused. Losing focus must stop both motions and reset restores the view.
    #[test]
    fn meadow_drag_separates_camera_and_divider() {
        let layout = Layout::new(Gallery::SIZE);
        let stage = layout.stage;
        let p = Point {
            x: stage.x + stage.width / 2,
            y: stage.y + stage.height / 2,
        };
        let mut c = Controls::new(Scene::Meadow);
        let height = c.eye_height;
        c.handle(key(KeyCode::Space, false), layout);
        c.handle(UiInput::Down { position: p, buttons: 1 }, layout);
        c.handle(UiInput::Pointer(Point { x: 0, ..p }), layout);
        assert_eq!((c.split, c.eye_height), (0., height));
        let right = Point { x: stage.x + stage.width, ..p };
        c.handle(UiInput::Pointer(right), layout);
        assert_eq!((c.split, c.eye_height), (1., height));
        c.handle(UiInput::Pointer(Point { y: p.y - 60, ..right }), layout);
        assert!(c.eye_height > height);
        let lifted = c.eye_height;
        c.handle(UiInput::Cancel, layout);
        c.handle(UiInput::Pointer(p), layout);
        c.handle(key(KeyCode::Enter, false), layout);
        assert!(c.paused && c.alternate);
        assert_eq!((c.split, c.eye_height), (1., lifted));
        c.handle(key(KeyCode::Character('r' as u32), false), layout);
        assert_eq!((c.split, c.eye_height), (0.5, height));
        assert!(!c.paused && !c.alternate);
    }
    /// Toggling, stale clicks, release and reset are independent of frame timing.
    #[test]
    fn playback_clicks_and_drag_end_at_their_own_boundaries() {
        let layout = Layout::new(Gallery::SIZE);
        let p = Point {
            x: layout.stage.x + layout.stage.width / 2,
            y: layout.stage.y + layout.stage.height / 2,
        };
        let down = UiInput::Down { position: p, buttons: 1 };
        let mut c = Controls::new(Scene::Picking);
        c.handle(down, layout);
        assert!(c.pick.unwrap().into_iter().all(|v| (v - 0.5).abs() < 0.002));
        for repeat in [false, true] {
            c.handle(key(KeyCode::Space, repeat), layout);
            c.handle(key(KeyCode::Enter, repeat), layout);
        }
        assert!(c.paused && c.alternate);
        c.handle(key(KeyCode::Character('r' as u32), false), layout);
        assert!(c.pick.is_none() && !c.paused && !c.alternate);
        assert_eq!(c.generation, 1);
        c.select(Scene::Glitter);
        c.handle(down, layout);
        c.handle(UiInput::Pointer(Point { x: p.x + 150, ..p }), layout);
        assert!(c.angle > 0.);
        let a = c.angle;
        c.handle(UiInput::Up { position: p, buttons: 1 }, layout);
        c.handle(UiInput::Pointer(p), layout);
        assert_eq!(c.angle, a);
        for _ in 0..25 {
            c.handle(key(KeyCode::ArrowRight, true), layout);
        }
        assert_eq!(c.value, 1.);
        for _ in 0..25 {
            c.handle(key(KeyCode::ArrowLeft, true), layout);
        }
        assert_eq!(c.value, 0.);
        assert!(requests_close(key(KeyCode::Escape, false)));
        assert!(!requests_close(key(KeyCode::Escape, true)));
        assert!(!requests_close(UiInput::Cancel));
    }
}
