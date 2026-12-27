//! SDL translation owns no UI references. Delivery occurs after every native state borrow ends.
use neocogi_com_sdk::{ComBox, ComResult};
use crate::render::{backend::abi::IDrawableSourceAbi, platform::assembly::*};
use super::*;
use super::{input_backlog::KeyRecovery, native::RoutedInput};
use neocogi_platform::platform::wheel::{WheelAccumulator, WheelUnit};
use sdl2::{
    event::{Event, WindowEvent},
    keyboard::{Keycode, Mod, Scancode},
    mouse::{MouseButton, MouseWheelDirection},
};

/// One native transition, with owned text only for an actual SDL text packet.
enum Transition {
    /// A copied input event plus its complete UTF-8 argument.
    Input(UiInput, String),
    /// Resize, exposure or another relevant native window change.
    Changed,
    /// No UI-visible effect.
    Ignore,
}

#[derive(Default)]
/// Fractional physical wheel movement retained across consecutive native events.
pub(super) struct InputState {
    /// Fractions accumulate independently on each axis until a whole pixel is available.
    wheel: WheelAccumulator,
    /// Physical SDL keys that can authorize repeats after backlog loss.
    keys: KeyRecovery<Scancode>,
}

impl InputState {
    /// The queue is ready for a new history when its reserved cancellation reaches delivery.
    fn recover(&mut self) -> Transition {
        self.wheel = WheelAccumulator::default();
        self.keys.reset();
        Transition::Input(UiInput::Cancel, String::new())
    }

    /// Converts one event. Only position-based input queries drawable metadata,
    /// so resize, focus, key, and close transitions can survive a lost surface.
    fn translate(&mut self, event: Event, logical: (u32, u32), drawable: impl FnOnce() -> Result<Size, NcStatus>) -> Result<Transition, NcStatus> {
        let input = match event {
            Event::Window { win_event: WindowEvent::FocusLost, .. } => {
                self.wheel = WheelAccumulator::default();
                UiInput::Cancel
            }
            Event::Window { win_event: WindowEvent::Leave, .. } => UiInput::PointerLeft,
            Event::Window { .. } => return Ok(Transition::Changed),
            Event::MouseMotion { x, y, .. } => UiInput::Pointer(pointer(x, y, logical, drawable()?)),
            Event::MouseButtonDown { mouse_btn, x, y, .. } => {
                let Some(buttons) = button(mouse_btn) else { return Ok(Transition::Ignore) };
                UiInput::Down {
                    position: pointer(x, y, logical, drawable()?),
                    buttons,
                }
            }
            Event::MouseButtonUp { mouse_btn, x, y, .. } => {
                let Some(buttons) = button(mouse_btn) else { return Ok(Transition::Ignore) };
                UiInput::Up {
                    position: pointer(x, y, logical, drawable()?),
                    buttons,
                }
            }
            Event::MouseWheel { precise_x, precise_y, direction, .. } => {
                // SDL X is positive right, while Y is positive up. Normalize natural scrolling
                // on both axes, then reverse only Y for the public positive-right/down convention.
                let direction = if direction == MouseWheelDirection::Flipped { -1.0 } else { 1.0 };
                let drawable = drawable()?;
                let delta = self.wheel.translate(
                    [f64::from(precise_x) * direction, -f64::from(precise_y) * direction],
                    WheelUnit::Line,
                    [
                        f64::from(drawable.width) / f64::from(logical.0.max(1)),
                        f64::from(drawable.height) / f64::from(logical.1.max(1)),
                    ],
                    [f64::from(drawable.width), f64::from(drawable.height)],
                );
                if delta == [0, 0] {
                    return Ok(Transition::Ignore);
                }
                UiInput::Scroll(Point { x: delta[0], y: delta[1] })
            }
            Event::KeyDown {
                keycode: Some(code),
                scancode,
                keymod,
                repeat,
                ..
            } => {
                let Some(key) = key(code) else { return Ok(Transition::Ignore) };
                if repeat {
                    if !self.keys.allows_repeat(scancode.as_ref()) {
                        return Ok(Transition::Ignore);
                    }
                } else {
                    self.keys.press(scancode);
                }
                UiInput::Key(KeyStroke {
                    key,
                    action: KeyAction::Pressed { repeat },
                    modifiers: modifiers(keymod),
                })
            }
            Event::KeyUp { keycode, scancode, keymod, .. } => {
                self.keys.release(scancode.as_ref());
                let Some(key) = keycode.and_then(key) else { return Ok(Transition::Ignore) };
                UiInput::Key(KeyStroke {
                    key,
                    action: KeyAction::Released,
                    modifiers: modifiers(keymod),
                })
            }
            Event::TextInput { text, .. } => {
                if text.len() > MAX_TEXT_INPUT_BYTES {
                    return Err(PLATFORM_E_INPUT_LIMIT);
                }
                return Ok(Transition::Input(UiInput::Text, text));
            }
            // SDL owns its preedit preview. TextInput supplies the committed UTF-8 packets.
            _ => return Ok(Transition::Ignore),
        };
        Ok(Transition::Input(input, String::new()))
    }
}

/// Applies independent drawable scaling with wide intermediate arithmetic and bounded output.
fn pointer(x: i32, y: i32, logical: (u32, u32), drawable: Size) -> Point {
    Point {
        x: scale(x, drawable.width as u32, logical.0),
        y: scale(y, drawable.height as u32, logical.1),
    }
}

/// Scales signed coordinates without overflow, including captured drags beyond the window edges.
fn scale(value: i32, numerator: u32, denominator: u32) -> i32 {
    (i64::from(value) * i64::from(numerator) / i64::from(denominator.max(1))).clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Maps only the three supported mouse buttons; unsupported native buttons do not synthesize input.
fn button(button: MouseButton) -> Option<u8> {
    match button {
        MouseButton::Left => Some(1),
        MouseButton::Right => Some(2),
        MouseButton::Middle => Some(4),
        _ => None,
    }
}

/// Preserves logical shortcut identity without deriving committed text from key presses.
/// SDL encodes keypad arithmetic as masked scancodes; normalize those aliases before Unicode fallback.
/// SDL2's keycode and modifier snapshot are separate even on shifted-symbol layouts.
fn key(code: Keycode) -> Option<KeyCode> {
    let key = match code {
        Keycode::Backspace => KeyCode::Backspace,
        Keycode::Delete => KeyCode::Delete,
        Keycode::Return | Keycode::KpEnter => KeyCode::Enter,
        Keycode::KpPlus => KeyCode::Character(u32::from('+')),
        Keycode::KpMinus => KeyCode::Character(u32::from('-')),
        Keycode::KpMultiply => KeyCode::Character(u32::from('*')),
        Keycode::KpDivide => KeyCode::Character(u32::from('/')),
        Keycode::Escape => KeyCode::Escape,
        Keycode::Space => KeyCode::Space,
        Keycode::Tab => KeyCode::Tab,
        Keycode::Insert => KeyCode::Insert,
        Keycode::Home => KeyCode::Home,
        Keycode::End => KeyCode::End,
        Keycode::PageUp => KeyCode::PageUp,
        Keycode::PageDown => KeyCode::PageDown,
        Keycode::Up => KeyCode::ArrowUp,
        Keycode::Down => KeyCode::ArrowDown,
        Keycode::Left => KeyCode::ArrowLeft,
        Keycode::Right => KeyCode::ArrowRight,
        Keycode::LAlt | Keycode::RAlt => KeyCode::Alt,
        Keycode::LCtrl | Keycode::RCtrl => KeyCode::Control,
        Keycode::LShift | Keycode::RShift => KeyCode::Shift,
        Keycode::LGui | Keycode::RGui => KeyCode::Super,
        _ => {
            // SDL's two function-key ranges are individually contiguous; keep the hole between
            // F12 and F13 out of the public logical key numbering.
            let raw = code.into_i32();
            for (first, last, offset) in [(Keycode::F1, Keycode::F12, 1), (Keycode::F13, Keycode::F24, 13)] {
                if (first.into_i32()..=last.into_i32()).contains(&raw) {
                    return Some(KeyCode::Function((raw - first.into_i32() + offset) as u8));
                }
            }
            return char::from_u32(raw as u32).filter(|c| !c.is_control()).map(|c| KeyCode::Character(u32::from(c)));
        }
    };
    Some(key)
}

/// Copies the full modifier snapshot; left/right distinctions stay inside SDL.
fn modifiers(value: Mod) -> u8 {
    u8::from(value.intersects(Mod::LALTMOD | Mod::RALTMOD))
        | u8::from(value.intersects(Mod::LCTRLMOD | Mod::RCTRLMOD)) << 1
        | u8::from(value.intersects(Mod::LSHIFTMOD | Mod::RSHIFTMOD)) << 2
        | u8::from(value.intersects(Mod::LGUIMOD | Mod::RGUIMOD)) << 3
}

/// Own SDL input and clipboard services independently of presentation.
/// Only the native registration owns permission to keep its route active.
#[com_object(persist = false, interfaces(IHostWindow))]
pub(super) struct SdlHost {
    /// Physical window used for input and logical coordinates.
    pub(super) window: sdl2::video::Window,
    /// Produces the matching, independently retained presentation target.
    pub(super) source: ComArc<IDrawableSourceAbi>,
    /// Per-route key and wheel state is moved out during translation so
    /// no borrow crosses the synchronous extent callback.
    pub(super) input: Cell<InputState>,
    /// Video host. Only live input registrations retain the shared event pump.
    pub(super) host: Rc<NativeHost>,
}
impl IHostWindow for SdlHost {
    fn drawable_source(&self) -> ComResult<ComArc<IDrawableSourceAbi>, NcStatus> {
        ComResult::Ok(self.source.clone())
    }
    fn register_input(&self) -> ComResult<ComBox<IWindowRegistrationAbi>, NcStatus> {
        ComResult::from_fn(|| {
            let registration = self.host.register(self.window.id())?;
            self.input.set(InputState::default());
            Ok(registration)
        })
    }
    /// Returns only the separate delegable clipboard identity.
    fn clipboard(&self) -> ComResult<ComArc<ITextClipboardAbi>, NcStatus> {
        clipboard::Clipboard::for_host(&self.host, &self.window).into()
    }

    /// Removes only the attempted event; foreign delivery cannot retain any SDL or queue borrow.
    fn poll(&self, destination: ComRef<'_, IInputSinkAbi>, extent: ComRef<'_, IWindowExtentAbi>) -> ComResult<PollStatus, NcStatus> {
        ComResult::from_fn(|| {
            while let Some(event) = self.host.poll(self.window.id())? {
                let mut input = self.input.take();
                let transition = match event {
                    RoutedInput::Event(event) => input.translate(event, self.window.size(), || extent.size().into_result()).map(Some),
                    RoutedInput::Cancel => Ok(Some(input.recover())),
                    RoutedInput::Close => Ok(None),
                };
                // Restore even on size failure. Recovery suppresses stale
                // key repeats until a fresh physical press is received.
                self.input.set(input);
                let Some(transition) = transition? else { return Ok(PollStatus::Close) };
                match transition {
                    Transition::Ignore => continue,
                    Transition::Changed => return Ok(PollStatus::Event),
                    Transition::Input(event, text) => {
                        destination.input(event, NcCopyFromBufferOffset::new(0, text.as_bytes())).into_result()?;
                        return Ok(PollStatus::Event);
                    }
                }
            }
            Ok(PollStatus::Idle)
        })
    }

    /// Converts physical editor placement to logical window pixels and preserves active composition.
    fn text_input(&self, area: TextInputArea, extent: ComRef<'_, IWindowExtentAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            if matches!(area, TextInputArea::Area(Rect { width, height, .. }) if width < 0 || height < 0) {
                return Err(NC_E_INVALID_ARG);
            }
            // SDL's IME service is process-wide. An unfocused window must not stop or reposition the
            // focused window's composition when applications synchronize several windows each frame.
            if !self.window.has_input_focus() {
                return Ok(());
            }
            let ime = self.host.video.text_input();
            match area {
                TextInputArea::None => {
                    if ime.is_active() {
                        ime.stop();
                    }
                }
                TextInputArea::Area(area) => {
                    let logical = self.window.size();
                    let drawable = extent.size().into_result()?;
                    let rect = sdl2::rect::Rect::new(
                        scale(area.x, logical.0, drawable.width as u32),
                        scale(area.y, logical.1, drawable.height as u32),
                        scale(area.width, logical.0, drawable.width as u32).max(1) as u32,
                        scale(area.height, logical.1, drawable.height as u32).max(1) as u32,
                    );
                    ime.set_rect(rect);
                    if !ime.is_active() {
                        ime.start();
                    }
                }
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SDL normally emits short fixed-size events. Keep the shared admission
    /// rule at translation, before any future larger native payload reaches COM.
    #[test]
    fn complete_text_admission_uses_the_shared_byte_limit() {
        let mut state = InputState::default();
        let translate = |state: &mut InputState, text| {
            state.translate(Event::TextInput { timestamp: 0, window_id: 1, text }, (100, 100), || {
                panic!("text should not observe the drawable")
            })
        };
        let exact = "🦀".repeat(MAX_TEXT_INPUT_BYTES / 4);
        let oversized = format!("{exact}a");
        assert!(matches!(translate(&mut state, exact), Ok(Transition::Input(UiInput::Text, text)) if text.len() == MAX_TEXT_INPUT_BYTES));
        assert!(matches!(translate(&mut state, oversized), Err(PLATFORM_E_INPUT_LIMIT)));
    }

    /// Masked keypad arithmetic and ordinary operators share the logical shortcut domain.
    #[test]
    fn keypad_arithmetic_aliases_match_ordinary_logical_keys() {
        for (keypad, ordinary, character) in [
            (Keycode::KpPlus, Keycode::Plus, '+'),
            (Keycode::KpMinus, Keycode::Minus, '-'),
            (Keycode::KpMultiply, Keycode::Asterisk, '*'),
            (Keycode::KpDivide, Keycode::Slash, '/'),
        ] {
            let expected = Some(KeyCode::Character(u32::from(character)));
            assert_eq!(key(keypad), expected, "keypad {keypad:?}");
            assert_eq!(key(ordinary), expected, "ordinary {ordinary:?}");
        }
    }

    /// Key identities, complete modifier snapshots and pointer scaling are platform-independent
    /// contracts; exercise their SDL translation without opening a display or constructing a GPU.
    #[test]
    fn logical_keys_buttons_and_scaled_capture_keep_their_complete_values() {
        assert_eq!(key(Keycode::F1), Some(KeyCode::Function(1)));
        assert_eq!(key(Keycode::F12), Some(KeyCode::Function(12)));
        assert_eq!(key(Keycode::F13), Some(KeyCode::Function(13)));
        assert_eq!(key(Keycode::F24), Some(KeyCode::Function(24)));
        assert_eq!(key(Keycode::A), Some(KeyCode::Character(u32::from('a'))));
        assert_eq!(key(Keycode::KpEnter), Some(KeyCode::Enter));
        assert_eq!(modifiers(Mod::RALTMOD | Mod::LCTRLMOD | Mod::RSHIFTMOD | Mod::LGUIMOD), 15);
        assert_eq!(button(MouseButton::Left), Some(1));
        assert_eq!(button(MouseButton::Right), Some(2));
        assert_eq!(button(MouseButton::Middle), Some(4));
        assert_eq!(button(MouseButton::X1), None);
        assert_eq!(pointer(-10, 25, (100, 100), Size { width: 200, height: 300 }), Point { x: -20, y: 75 });
        assert_eq!(scale(i32::MAX, u32::MAX, 1), i32::MAX);
        assert_eq!(scale(i32::MIN, u32::MAX, 1), i32::MIN);
    }

    /// Repeated key presses and their releases remain separate from composed Unicode text.
    #[test]
    fn translation_preserves_repeats_releases_text_and_cancellation_order() {
        let mut state = InputState::default();
        let events = [
            Event::KeyDown {
                timestamp: 0,
                window_id: 1,
                keycode: Some(Keycode::A),
                scancode: None,
                keymod: Mod::LCTRLMOD,
                repeat: true,
            },
            Event::KeyUp {
                timestamp: 0,
                window_id: 1,
                keycode: Some(Keycode::A),
                scancode: None,
                keymod: Mod::NOMOD,
                repeat: false,
            },
            Event::TextInput {
                timestamp: 0,
                window_id: 1,
                text: "é☃".to_owned(),
            },
            Event::Window {
                timestamp: 0,
                window_id: 1,
                win_event: WindowEvent::Leave,
            },
            Event::Window {
                timestamp: 0,
                window_id: 1,
                win_event: WindowEvent::FocusLost,
            },
        ];
        let translated = events.map(|event| {
            let Transition::Input(input, text) = state
                .translate(event, (100, 100), || panic!("non-positional input must not read the drawable"))
                .unwrap()
            else {
                panic!("input expected")
            };
            (input, text)
        });
        let UiInput::Key(press) = translated[0].0 else { panic!("press expected") };
        let UiInput::Key(release) = translated[1].0 else { panic!("release expected") };
        assert!(press.action == KeyAction::Pressed { repeat: true } && press.modifiers == 2);
        assert!(release.action == KeyAction::Released && release.modifiers == 0);
        assert_eq!(translated[2], (UiInput::Text, "é☃".to_owned()));
        assert_eq!(translated[3], (UiInput::PointerLeft, String::new()));
        assert_eq!(translated[4], (UiInput::Cancel, String::new()));
    }

    /// Independent SDL axis semantics survive normal/flipped direction and unequal drawable scales.
    #[test]
    fn wheel_axes_follow_sdl_orientation_with_nonuniform_scaling() {
        for (direction, sign) in [(MouseWheelDirection::Normal, 1), (MouseWheelDirection::Flipped, -1)] {
            for (x, y, expected) in [(1., 0., [60, 0]), (-1., 0., [-60, 0]), (0., 1., [0, -90]), (0., -1., [0, 90])] {
                let event = Event::MouseWheel {
                    timestamp: 0,
                    window_id: 1,
                    which: 0,
                    x: 0,
                    y: 0,
                    precise_x: x,
                    precise_y: y,
                    direction,
                    mouse_x: 0,
                    mouse_y: 0,
                };
                let actual = InputState::default()
                    .translate(event, (100, 100), || Ok(Size { width: 200, height: 300 }))
                    .unwrap();
                let Transition::Input(UiInput::Scroll(delta), _) = actual else {
                    panic!("scroll expected")
                };
                assert_eq!(
                    delta,
                    Point {
                        x: expected[0] * sign,
                        y: expected[1] * sign
                    }
                );
            }
        }
    }

    /// SDL's precise wheel values accumulate, natural direction reverses them, and focus loss
    /// discards the old gesture's remainder instead of scrolling a newly focused editor.
    #[test]
    fn fractional_wheel_direction_and_cancel_use_drawable_pixels() {
        let mut state = InputState::default();
        let wheel = Event::MouseWheel {
            timestamp: 0,
            window_id: 1,
            which: 0,
            x: 0,
            y: 0,
            precise_x: 0.01,
            precise_y: -0.01,
            direction: MouseWheelDirection::Normal,
            mouse_x: 0,
            mouse_y: 0,
        };
        let size = Size { width: 200, height: 200 };
        assert!(matches!(state.translate(wheel.clone(), (100, 100), || Ok(size)).unwrap(), Transition::Ignore));
        let Transition::Input(UiInput::Scroll(delta), _) = state.translate(wheel.clone(), (100, 100), || Ok(size)).unwrap() else {
            panic!("accumulated wheel expected")
        };
        assert_eq!(delta, Point { x: 1, y: 1 });
        state
            .translate(
                Event::Window {
                    timestamp: 0,
                    window_id: 1,
                    win_event: WindowEvent::FocusLost,
                },
                (100, 100),
                || panic!("focus loss must not read the drawable"),
            )
            .unwrap();
        let mut flipped = wheel;
        if let Event::MouseWheel { direction, precise_x, precise_y, .. } = &mut flipped {
            *direction = MouseWheelDirection::Flipped;
            *precise_x = 1.0;
            *precise_y = -1.0;
        }
        let Transition::Input(UiInput::Scroll(delta), _) = state.translate(flipped, (100, 100), || Ok(size)).unwrap() else {
            panic!("flipped wheel expected")
        };
        assert_eq!(delta, Point { x: -60, y: -60 });
    }
}
