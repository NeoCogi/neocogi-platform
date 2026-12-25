//! SDL subsystem initialization and native event routing remain local to this assembly.
use super::*;
use crate::render::platform::assembly::{IWindowRegistration, IWindowRegistrationAbi, IWindowRegistrationVtblFor};
use neocogi_com_sdk::ComBox;
use super::input_backlog::{Backlog, Delivery};
use sdl2::event::{Event, WindowEvent};

/// Position of the first outstanding quit/close, whose delivery survives any input overflow.
enum ClosePosition {
    /// Number of accepted events ahead of close in the FIFO.
    AfterEvents(usize),
    /// A cancellation was reserved before the close event arrived.
    AfterOverflow,
}

/// Route-local ordinary input plus the reserved native close transition.
#[derive(Default)]
pub(super) struct WindowQueue {
    /// Bound by event count and the owned size of retained SDL text.
    backlog: Backlog<Event>,
    /// Repeated native quit/close notifications need only one outstanding delivery.
    close: Option<ClosePosition>,
}

/// One detached native transition delivered without borrowing the shared event pump.
pub(super) enum RoutedInput {
    Event(Event),
    Cancel,
    Close,
}

impl WindowQueue {
    /// Mark the position at which the first native quit or close was observed.
    fn close(&mut self) {
        if self.close.is_none() {
            self.close = Some(if self.backlog.saturated() {
                ClosePosition::AfterOverflow
            } else {
                ClosePosition::AfterEvents(self.backlog.len())
            });
        }
    }

    /// Retain only events the platform can translate, including an ordered close signal.
    pub(super) fn push(&mut self, event: Event) {
        let bytes = match &event {
            Event::Window { win_event: WindowEvent::Close, .. } => return self.close(),
            Event::MouseMotion { .. } => {
                // Motion does not cross close, cancellation, or another translation.
                if !matches!(self.close, Some(ClosePosition::AfterEvents(n)) if n == self.backlog.len())
                    && let Some(tail @ Event::MouseMotion { .. }) = self.backlog.tail_mut()
                {
                    *tail = event;
                    return;
                }
                0
            }
            Event::TextInput { text, .. } => text.capacity(),
            Event::Window { .. }
            | Event::MouseButtonDown { .. }
            | Event::MouseButtonUp { .. }
            | Event::MouseWheel { .. }
            | Event::KeyDown { .. }
            | Event::KeyUp { .. } => 0,
            _ => return,
        };
        self.backlog.push(event, bytes);
    }

    /// Consume one event in order and release its queue charge before translation.
    fn pop(&mut self) -> Option<RoutedInput> {
        if matches!(self.close, Some(ClosePosition::AfterEvents(0))) {
            self.close = None;
            return Some(RoutedInput::Close);
        }
        match self.backlog.pop()? {
            Delivery::Entry(event) => {
                if let Some(ClosePosition::AfterEvents(count)) = &mut self.close {
                    *count -= 1;
                }
                Some(RoutedInput::Event(event))
            }
            Delivery::Overflow => {
                if matches!(self.close, Some(ClosePosition::AfterOverflow)) {
                    self.close = Some(ClosePosition::AfterEvents(0));
                }
                Some(RoutedInput::Cancel)
            }
        }
    }
}

/// Host-owned SDL input routes, kept in increasing window ID order.
/// Polling and clipboard lookup are logarithmic. Opening or closing a
/// window can shift later routes, so no queue reference escapes the borrow.
#[derive(Default)]
pub(super) struct Routes(Vec<(u32, WindowQueue)>);
impl Routes {
    /// A missing key returns its sorted insertion position.
    fn find(&self, id: u32) -> Result<usize, usize> {
        self.0.binary_search_by_key(&id, |&(key, _)| key)
    }
    /// Register exactly once, after successful renderer construction.
    /// A duplicate SDL ID must never replace another window's backlog.
    fn register(&mut self, id: u32) -> Result<(), NcStatus> {
        let Err(index) = self.find(id) else { return Err(PLATFORM_E_BUSY) };
        self.0.try_reserve(1).map_err(|_| neocogi_com_sdk::NC_E_OUT_OF_MEMORY)?;
        self.0.insert(index, (id, WindowQueue::default()));
        Ok(())
    }
    /// Remove input independently of any retained graphics owners.
    fn remove(&mut self, id: &u32) {
        if let Ok(index) = self.find(*id) {
            self.0.remove(index);
        }
    }
    /// SDL quit reaches every active route exactly once per pending close.
    fn close_all(&mut self) {
        for (_, queue) in &mut self.0 {
            queue.close();
        }
    }
    /// Resolve a native event to its live recipient.
    pub(super) fn get_mut(&mut self, id: &u32) -> Option<&mut WindowQueue> {
        let index = self.find(*id).ok()?;
        Some(&mut self.0[index].1)
    }
    /// Clipboard focus is only meaningful for a registered public window.
    pub(super) fn contains_key(&self, id: &u32) -> bool {
        self.find(*id).is_ok()
    }
}

/// Native host lifetime and per-window event queues, owned entirely within this binary.
pub(super) struct NativeHost {
    /// Pending events are routed by SDL window identity rather than consumed by another window.
    pub(super) queues: RefCell<Routes>,
    /// SDL permits one event pump; shared interior access rejects reentrant polling.
    pump: RefCell<sdl2::EventPump>,
    /// Windows clipboard projections share one lazy private owner while any projection is live.
    #[cfg(windows)]
    clipboard_window: RefCell<Weak<sdl2::video::Window>>,
    /// The host shares one selection service while retaining no clipboard projection itself.
    #[cfg(target_os = "linux")]
    x11_clipboard: RefCell<Weak<clipboard::X11Clipboard>>,
    /// Video subsystem remains alive until all windows have been destroyed.
    pub(super) video: sdl2::VideoSubsystem,
    /// Root SDL guard is dropped after the pump and video subsystem.
    _sdl: sdl2::Sdl,
}

impl NativeHost {
    /// Initializes native services once for this platform instance.
    fn new() -> Result<Rc<Self>, String> {
        let sdl = sdl2::init()?;
        let video = sdl.video()?;
        let pump = sdl.event_pump()?;
        Ok(Rc::new(Self {
            queues: RefCell::default(),
            pump: RefCell::new(pump),
            #[cfg(windows)]
            clipboard_window: RefCell::default(),
            #[cfg(target_os = "linux")]
            x11_clipboard: RefCell::default(),
            video,
            _sdl: sdl,
        }))
    }

    /// Shares clipboard authority for the captured X11 display without retaining the SDL host.
    #[cfg(target_os = "linux")]
    pub(super) fn x11_clipboard(&self, window: &sdl2::video::Window) -> Result<Rc<clipboard::X11Clipboard>, NcStatus> {
        if let Some(service) = self.x11_clipboard.borrow().upgrade() {
            return Ok(service);
        }
        let service = Rc::new(clipboard::X11Clipboard::new(x11_display_name(window)?));
        self.x11_clipboard.replace(Rc::downgrade(&service));
        Ok(service)
    }

    /// The Win32 clipboard uses this hidden SDL window as its owner. It contains
    /// no graphics and remains live independently of application input routes.
    #[cfg(windows)]
    pub(super) fn clipboard_window(&self) -> Result<Rc<sdl2::video::Window>, NcStatus> {
        if let Some(owner) = self.clipboard_window.borrow().upgrade() {
            return Ok(owner);
        }
        let window = self.video.window("NeoCogi clipboard", 1, 1).hidden().build().map_err(|_| PLATFORM_E_BACKEND)?;
        let owner = Rc::new(window);
        self.clipboard_window.replace(Rc::downgrade(&owner));
        Ok(owner)
    }
    /// Routes native events to their own windows; global quit is broadcast to every live window.
    pub(super) fn poll(&self, id: u32) -> Result<Option<RoutedInput>, NcStatus> {
        for event in self.pump.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?.poll_iter() {
            // SDL may run event filters while pumping. Never hold a route
            // borrow while a filter could release a different window.
            let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            if matches!(event, Event::Quit { .. }) {
                queues.close_all();
            } else if let Some(queue) = event.get_window_id().and_then(|window| queues.get_mut(&window)) {
                queue.push(event);
            }
        }
        let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        Ok(queues.get_mut(&id).and_then(WindowQueue::pop))
    }
    /// Reserve one route. Allocation failure drops the provisional
    /// registration after the route table borrow has ended.
    pub(super) fn register(self: &Rc<Self>, id: u32) -> Result<ComBox<IWindowRegistrationAbi>, NcStatus> {
        self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?.register(id)?;
        ComBox::try_new(Registration { host: self.clone(), id })
    }
}

/// Copy the display name of SDL's actual X11 connection. SDL video may have already
/// been opened by the embedding application before its current DISPLAY was set.
#[cfg(target_os = "linux")]
fn x11_display_name(window: &sdl2::video::Window) -> Result<String, NcStatus> {
    use sdl2::sys;
    use std::{
        ffi::{CStr, c_char},
        ptr::NonNull,
    };

    // SAFETY: Zero is SDL_SYSWM_UNKNOWN and valid for every other field of this C structure.
    let mut info: sys::SDL_SysWMinfo = unsafe { std::mem::zeroed() };
    // SAFETY: The version and structure are writable. This live SDL window owns the returned display.
    let display = unsafe {
        sys::SDL_GetVersion(&mut info.version);
        if sys::SDL_GetWindowWMInfo(window.raw(), &mut info) != sys::SDL_bool::SDL_TRUE || info.subsystem != sys::SDL_SYSWM_TYPE::SDL_SYSWM_X11 {
            return Err(PLATFORM_E_BACKEND);
        }
        NonNull::new(info.info.x11.display).ok_or(PLATFORM_E_BACKEND)?
    };
    // SAFETY: SDL has already loaded the X11 client ABI for this connection. The extra
    // module reference pins XDisplayString through the call, without a link-time X11 dependency.
    unsafe {
        let library = NonNull::new(sys::SDL_LoadObject(c"libX11.so.6".as_ptr())).ok_or(PLATFORM_E_BACKEND)?;
        let symbol = sys::SDL_LoadFunction(library.as_ptr(), c"XDisplayString".as_ptr());
        let name = if symbol.is_null() {
            Err(PLATFORM_E_BACKEND)
        } else {
            // Xlib's XDisplayString takes this borrowed live Display and returns its C string.
            let display_string: unsafe extern "C" fn(*mut sys::Display) -> *const c_char = std::mem::transmute(symbol);
            let name = display_string(display.as_ptr());
            if name.is_null() {
                Err(PLATFORM_E_BACKEND)
            } else {
                CStr::from_ptr(name).to_str().map(str::to_owned).map_err(|_| PLATFORM_E_BACKEND)
            }
        };
        sys::SDL_UnloadObject(library.as_ptr());
        name
    }
}

impl PlatformObject {
    /// Constructs the concrete native owner used by COM activation and native lifetime acceptance tests.
    pub(super) fn window(&self, title: &str, size: Size) -> Result<(WindowObject, neocogi_com_sdk::ComBox<IRenderDeviceAbi>), RenderError> {
        let services = self.selection.services()?;
        let mut owner = self.host.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        if owner.is_none() {
            *owner = Some(NativeHost::new().map_err(|error| RenderError::new(PLATFORM_E_BACKEND, error))?);
        }
        let host = owner.as_ref().expect("host initialized").clone();
        drop(owner);
        let profile = binding::profile();
        let failure = |error: String| RenderError::new(PLATFORM_E_BACKEND, error);
        let window = window::sdl::create(&host.video, title, size, profile.drawable).map_err(failure)?;
        let source = window::sdl::source(&window, profile.drawable)?;
        #[cfg(test)]
        let observed = Observed {
            window: window.clone(),
            host: host.clone(),
        };
        let owner = ComArc::try_new(input::SdlHost {
            host,
            window,
            source,
            input: Cell::default(),
        })?;
        // SAFETY: the private SDL adapter owns this exact window and route.
        let (public, device) = unsafe { window::assemble(&services, owner) }?;
        #[cfg(test)]
        let public = WindowObject { observed: Some(observed), ..public };
        Ok((public, device))
    }
}

/// Exclusive route owner. Only this object removes the entry, so another
/// registration cannot succeed until this object's unique drop runs.
#[com_object(persist = false, interfaces(IWindowRegistration), ownership = exclusive)]
struct Registration {
    /// Pins the queue table independently of the public window.
    host: Rc<NativeHost>,
    /// The associated host pins the SDL window until after registration drop.
    id: u32,
}
impl IWindowRegistration for Registration {}
impl Drop for Registration {
    fn drop(&mut self) {
        self.host.queues.borrow_mut().remove(&self.id);
    }
}

/// Observe native test fixtures directly without exporting their privileged
/// hosts through QueryInterface or retaining them in the graphics endpoint.
#[cfg(test)]
pub(super) struct Observed {
    /// Physical SDL handle used to inject native events.
    pub(super) window: sdl2::video::Window,
    /// Route table inspected before and after public release.
    pub(super) host: Rc<NativeHost>,
}
#[cfg(test)]
impl WindowObject {
    /// Only SDL fixtures constructed by PlatformObject::window have a probe.
    pub(super) fn sdl(&self) -> &Observed {
        self.observed.as_ref().expect("SDL test fixture")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Shifts across the sorted route table preserve each pending FIFO.
    /// Reusing an ID after removal starts with no events or reserved close.
    #[test]
    fn route_registration_preserves_live_queues_and_rejects_duplicates() {
        let mut routes = Routes::default();
        for id in [20, 40, 10, 30] {
            routes.register(id).unwrap();
            routes.get_mut(&id).unwrap().push(Event::TextInput {
                timestamp: 0,
                window_id: id,
                text: id.to_string(),
            });
        }
        assert_eq!(routes.register(20), Err(PLATFORM_E_BUSY));
        routes.close_all();
        routes.close_all();
        routes.remove(&30);
        routes.remove(&30);
        assert!(routes.get_mut(&30).is_none());
        routes.register(30).unwrap();
        assert!(routes.get_mut(&30).unwrap().pop().is_none());
        for id in [40, 10, 20] {
            let queue = routes.get_mut(&id).unwrap();
            assert!(matches!(queue.pop(),Some(RoutedInput::Event(Event::TextInput{window_id,text,..})) if window_id==id && text==id.to_string()));
            assert!(matches!(queue.pop(), Some(RoutedInput::Close)));
            assert!(queue.pop().is_none());
            routes.remove(&id);
            assert!(!routes.contains_key(&id));
        }
        assert!(routes.contains_key(&30));
    }

    /// Invalid envelope values reject before SDL/window/device construction.
    #[test]
    fn invalid_window_requests_do_not_initialize_native_services() {
        let platform = PlatformObject::new();
        for size in [Size { width: 0, height: 8 }, Size { width: 8, height: -1 }] {
            assert_eq!(
                check_outcome(
                    &platform
                        .create_window_result(NcCopyFromBufferOffset::new(0, b"invalid"), size)
                        .into_result()
                        .unwrap(),
                    "create window"
                )
                .map_err(|error| error.status)
                .unwrap_err(),
                NC_E_INVALID_ARG
            );
        }
        assert_eq!(
            check_outcome(
                &platform
                    .create_window_result(NcCopyFromBufferOffset::new(0, &[0xff]), Size { width: 8, height: 8 })
                    .into_result()
                    .unwrap(),
                "create window"
            )
            .map_err(|error| error.status)
            .unwrap_err(),
            NC_E_INVALID_ARG
        );
        assert!(platform.host.borrow().is_none());
    }
}
