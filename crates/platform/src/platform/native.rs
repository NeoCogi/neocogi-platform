//! SDL subsystem initialization and native event routing remain local to this assembly.
use super::*;
use crate::render::platform::assembly::{IWindowRegistration, IWindowRegistrationAbi, IWindowRegistrationVtblFor};
use neocogi_com_sdk::ComBox;
use super::input_backlog::{Backlog, Delivery};
use sdl2::event::{Event, WindowEvent};

/// Position of the first outstanding close, whose delivery survives any input overflow.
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
    /// Repeated native close notifications need only one outstanding delivery.
    close: Option<ClosePosition>,
}

/// One detached native transition delivered without borrowing the shared event pump.
pub(super) enum RoutedInput {
    Event(Event),
    Cancel,
    Close,
}

impl WindowQueue {
    /// Mark the position at which the first native close was observed.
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
    #[cfg(test)]
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Revoke exactly one input route before its device drops.
    fn remove(&mut self, id: &u32) {
        if let Ok(index) = self.find(*id) {
            self.0.remove(index);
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

/// SDL normally turns a close on the last window into an additional
/// application quit. The application alone chooses that policy.
const LAST_WINDOW_HINT: &str = "SDL_QUIT_ON_LAST_WINDOW_CLOSE";

/// Native host lifetime and per-window event queues, owned entirely within this binary.
pub(super) struct NativeHost {
    /// Pending events are routed by SDL window identity rather than consumed by another window.
    pub(super) queues: RefCell<Routes>,
    /// SDL event filters can call back during polling. Reject recursive
    /// pumping and never hold a route borrow across the native call.
    pump: RefCell<sdl2::EventPump>,
    /// Any window can pump input. Only the host consumes application quit.
    quit: Cell<bool>,
    /// Restore the embedding process's effective setting on release.
    previous_close_hint: Option<String>,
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

impl Drop for NativeHost {
    fn drop(&mut self) {
        // The pump is still ours. Reset the override before restoring the
        // old value so an ordinary environment setting works again.
        // SAFETY: SDL supplies a static NUL-terminated hint name.
        unsafe { sdl2::sys::SDL_ResetHint(sdl2::sys::SDL_HINT_QUIT_ON_LAST_WINDOW_CLOSE.as_ptr().cast()) };
        if let Some(value) = &self.previous_close_hint
            && sdl2::hint::get(LAST_WINDOW_HINT).as_ref() != Some(value)
        {
            sdl2::hint::set_with_priority(LAST_WINDOW_HINT, value, &sdl2::hint::Hint::Override);
        }
    }
}

impl NativeHost {
    /// Initializes native services once for this platform instance.
    fn new() -> Result<Rc<Self>, String> {
        let sdl = sdl2::init()?;
        let video = sdl.video()?;
        let pump = sdl.event_pump()?;
        let previous_close_hint = sdl2::hint::get(LAST_WINDOW_HINT);
        if !sdl2::hint::set_with_priority(LAST_WINDOW_HINT, "0", &sdl2::hint::Hint::Override) {
            return Err("could not disable automatic quit on last window close".into());
        }
        Ok(Rc::new(Self {
            previous_close_hint,
            queues: RefCell::default(),
            pump: RefCell::new(pump),
            quit: Cell::new(false),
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
    /// Route window input without duplicating global quit on every window.
    fn route_events(&self) -> Result<(), NcStatus> {
        let mut pump = self.pump.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        for event in pump.poll_iter() {
            // SDL may run event filters while pumping. Never hold a route
            // borrow while a filter could release a different window.
            let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            if matches!(event, Event::Quit { .. }) {
                self.quit.set(true);
            } else if let Some(queue) = event.get_window_id().and_then(|window| queues.get_mut(&window)) {
                queue.push(event);
            }
        }
        Ok(())
    }

    /// Window close is returned in FIFO order on this route alone.
    pub(super) fn poll(&self, id: u32) -> Result<Option<RoutedInput>, NcStatus> {
        self.route_events()?;
        let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        Ok(queues.get_mut(&id).and_then(WindowQueue::pop))
    }

    /// Add the new route atomically. Registration from an event filter
    /// cannot change the set of destinations during pumping.
    pub(super) fn register(self: &Rc<Self>, id: u32) -> Result<ComBox<IWindowRegistrationAbi>, NcStatus> {
        {
            let _pump = self.pump.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?.register(id)?;
        }
        // From here, dropping the registration rolls back the route even
        // if allocating the COM object or the creation report fails.
        let registration = Registration { host: self.clone(), id };
        #[cfg(test)]
        WindowAllocation::Registration.check()?;
        ComBox::try_new(registration)
    }

    /// Releasing a peer during an event filter never borrows the pump.
    fn unregister(&self, id: u32) {
        self.queues.borrow_mut().remove(&id);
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

/// Installed immediately after creation so all failed setup paths also
/// hide this window. Caller-owned attachments never receive this guard.
pub(super) struct CreatedWindow(sdl2::video::Window);

impl Drop for CreatedWindow {
    fn drop(&mut self) {
        self.0.hide();
    }
}

/// The application keeps SDL and the one graphics context alive even
/// between closing its last window and creating another.
pub(super) struct Desktop {
    /// Only physical drawables own the context after setup. Its final
    /// release must run before SDL destroys the last OpenGL window.
    #[cfg(feature = "glow")]
    context: Weak<sdl2::video::GLContext>,
    /// One event pump, quit request and set of independent input queues.
    host: Rc<NativeHost>,
}

impl Desktop {
    /// Coalesce notifications until the runner asks for a decision.
    pub(super) fn poll_quit(&self) -> Result<bool, NcStatus> {
        self.host.route_events()?;
        Ok(self.host.quit.replace(false))
    }

    /// Prepare a peer without opening a device or changing the current selection.
    pub(super) fn peer(&self, device: &mut endpoint::NativeDevice, title: &str, size: Size) -> Result<WindowObject, RenderError> {
        let created = self.host.create(title, size)?;
        let owner = self.owner(&created)?;
        let source = owner.drawable_source().into_result()?;
        let mut report = source.acquire_result(binding::profile().drawable).into_result()?;
        check_outcome(&report, "acquire peer drawable")?;
        let drawable = report.take_drawable().into_result()?;
        // SAFETY: this private source reserved the exact SDL window and
        // uses the same video host and, for GLES, the same live context.
        let binding = unsafe { device.open_window(drawable) }?;
        let mut parts = window::register(owner, binding.state.extent.clone())?;
        self.adopt(&mut parts, created);
        Ok(WindowObject { parts, binding })
    }

    /// Input and presentation receive clones of exactly the same physical window.
    fn owner(&self, created: &CreatedWindow) -> Result<ComArc<crate::render::platform::assembly::IHostWindowAbi>, NcStatus> {
        let window = &created.0;
        let request = binding::profile().drawable;
        #[cfg(feature = "glow")]
        let source = window::sdl::shared_source(window, request, self.context.upgrade().ok_or(RENDER_E_STATE)?)?;
        #[cfg(not(feature = "glow"))]
        let source = window::sdl::source(window, request)?;
        ComArc::try_new(input::SdlHost {
            host: self.host.clone(),
            window: window.clone(),
            source,
            input: Cell::default(),
        })
    }

    /// Transfer the hide-on-close guard after setup and registration.
    fn adopt(&self, parts: &mut WindowParts, created: CreatedWindow) {
        #[cfg(test)]
        {
            parts.observed = Some(Observed {
                window: created.0.clone(),
                host: self.host.clone(),
            });
        }
        parts._created = Some(created);
    }
}

impl NativeHost {
    /// Install rollback immediately after the physical window is created.
    fn create(&self, title: &str, size: Size) -> Result<CreatedWindow, RenderError> {
        #[cfg(test)]
        WindowAllocation::NativeWindow.check()?;
        window::sdl::create(&self.video, title, size, binding::profile().drawable)
            .map(CreatedWindow)
            .map_err(|error| RenderError::new(PLATFORM_E_BACKEND, error))
    }
}

impl PlatformObject {
    /// Build the first drawable before selecting the device. Failed
    /// construction drops the provisional window and releases the pump.
    pub(super) fn window(&self, title: &str, size: Size) -> Result<Opened, RenderError> {
        let services = self.selection.services()?;
        let create = || NativeHost::new().map_err(|error| RenderError::new(PLATFORM_E_BACKEND, error));
        #[cfg(not(test))]
        let host = create()?;
        #[cfg(test)]
        let host = {
            let mut owner = self.host.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            let host = match owner.upgrade() {
                Some(host) => host,
                None => {
                    let host = create()?;
                    *owner = Rc::downgrade(&host);
                    host
                }
            };
            host
        };
        let created = host.create(title, size)?;
        #[cfg(test)]
        WindowAllocation::Device.check()?;
        // Declared after the physical window so rollback deletes the
        // context first, even before the first drawable has been created.
        #[cfg(feature = "glow")]
        let context = Rc::new(created.0.gl_create_context().map_err(|error| RenderError::new(PLATFORM_E_BACKEND, error))?);
        let desktop = Desktop {
            #[cfg(feature = "glow")]
            context: Rc::downgrade(&context),
            host,
        };
        let owner = desktop.owner(&created)?;
        // SAFETY: the private SDL adapter owns this exact window and route.
        let mut opened = unsafe { window::assemble(&services, owner) }?;
        desktop.adopt(&mut opened.parts, created);
        opened.native = Some(desktop);
        Ok(opened)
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
        self.host.unregister(self.id);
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
impl Opened {
    /// Only SDL fixtures constructed by PlatformObject::window have a probe.
    pub(super) fn sdl(&self) -> &Observed {
        self.parts.observed.as_ref().expect("SDL test fixture")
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
        for (_, queue) in &mut routes.0 {
            queue.close();
            queue.close();
        }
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

    /// Failed publication must allow retry. One successful run consumes
    /// the platform root and retains SDL through zero windows.
    #[test]
    #[ignore = "requires native SDL and a renderer"]
    fn event_pump_handoff_after_failure_abandonment_and_last_window() {
        let _session = crate::platform::tests::native_session();
        let root = PlatformObject::new();
        let size = Size { width: 32, height: 24 };
        let title = NcCopyFromBufferOffset::new(0, b"session");
        let open = |root: &PlatformObject| root.create_host_result(title, size).into_result()?.take_host().into_result();
        for stage in [
            WindowAllocation::NativeWindow,
            WindowAllocation::Device,
            WindowAllocation::Registration,
            WindowAllocation::Owner,
            WindowAllocation::Report,
        ] {
            FAIL_ALLOCATION.set(Some(stage));
            assert_eq!(open(&root).err(), Some(neocogi_com_sdk::NC_E_OUT_OF_MEMORY));
            assert!(FAIL_ALLOCATION.get().is_none());
            assert!(root.host.borrow().upgrade().is_none());
            drop(open(&PlatformObject::new()).unwrap());
        }
        let untaken = root.create_host_result(title, size).into_result().unwrap();
        check_outcome(&untaken, "pending host").unwrap();
        assert_eq!(open(&root).err(), Some(RENDER_E_STATE));
        assert_eq!(open(&PlatformObject::new()).err(), Some(PLATFORM_E_BACKEND));
        drop(untaken);
        assert_eq!(open(&root).err(), Some(RENDER_E_STATE));

        let mut host = open(&PlatformObject::new()).unwrap();
        let first = host.take_initial_window().into_result().unwrap();
        assert_eq!(host.take_initial_window().into_result().err(), Some(RENDER_E_STATE));
        let clipboard = first.clipboard().into_result().unwrap();
        FAIL_ALLOCATION.set(Some(WindowAllocation::Registration));
        assert_eq!(host.create_window(title, size).err().unwrap().status, neocogi_com_sdk::NC_E_OUT_OF_MEMORY);
        let second = host.create_window(title, size).unwrap();
        drop(first);
        assert!(second.size().into_result().is_ok());
        drop(second);
        assert_eq!(open(&PlatformObject::new()).err(), Some(PLATFORM_E_BACKEND));
        let events = sdl2::init().unwrap().event().unwrap();
        events.push_event(Event::Quit { timestamp: 0 }).unwrap();
        events.push_event(Event::Quit { timestamp: 0 }).unwrap();
        assert!(host.poll_quit().into_result().unwrap());
        assert!(!host.poll_quit().into_result().unwrap());
        drop(host.create_window(title, size).unwrap());
        drop(host);
        drop(open(&PlatformObject::new()).unwrap());
        drop(clipboard);
    }

    /// Pushing a synthetic SDL event bypasses SDL_SendWindowEvent's
    /// automatic final-window behavior. Check the effective policy itself,
    /// including a competing host and a preexisting explicit override.
    #[test]
    #[ignore = "requires SDL video, offscreen is sufficient"]
    fn last_window_close_is_local_even_with_an_override() {
        let _session = crate::platform::tests::native_session();
        let _sdl = sdl2::init().unwrap();
        assert!(sdl2::hint::set_with_priority(LAST_WINDOW_HINT, "1", &sdl2::hint::Hint::Override));
        let host = NativeHost::new().unwrap();
        assert!(NativeHost::new().is_err());
        assert_eq!(sdl2::hint::get(LAST_WINDOW_HINT).as_deref(), Some("0"));
        drop(host);
        assert_eq!(sdl2::hint::get(LAST_WINDOW_HINT).as_deref(), Some("1"));
    }

    /// Hold the same slot borrow as poll while SDL synchronously dispatches
    /// a native event watch. Releasing a peer removes only that peer's queue.
    #[test]
    #[ignore = "requires SDL video, offscreen is sufficient"]
    fn event_pump_reentry_and_peer_release_preserve_live_routes() {
        let _session = crate::platform::tests::native_session();
        let host = NativeHost::new().unwrap();
        assert!(NativeHost::new().is_err());
        let queues = host.queues.borrow();
        assert_eq!(host.register(1).err(), Some(PLATFORM_E_BUSY));
        drop(queues);
        let active = host.register(1).unwrap();
        let peer = host.register(2).unwrap();
        assert_eq!(host.register(1).err(), Some(PLATFORM_E_BUSY));
        let events = host._sdl.event().unwrap();
        let mut peer = Some(peer);
        let mut rejected = None;
        {
            let _pumping = host.pump.borrow_mut();
            let _watch = events.add_event_watch(|event: Event| {
                if matches!(event, Event::Quit { .. }) {
                    drop(peer.take());
                    rejected = Some((host.register(3).err(), host.poll(1).err()));
                }
            });
            events.push_event(Event::Quit { timestamp: 0 }).unwrap();
        }
        assert!(peer.is_none());
        assert_eq!(rejected, Some((Some(PLATFORM_E_BUSY), Some(PLATFORM_E_BUSY))));
        assert!(!host.queues.borrow().contains_key(&2));
        assert!(host.poll(1).unwrap().is_none());
        assert!(host.quit.get());
        drop(active);
        assert!(host.queues.borrow().is_empty());
        drop(host);
        drop(NativeHost::new().unwrap());
    }

    /// Invalid envelope values reject before SDL/window/device construction.
    #[test]
    fn invalid_window_requests_do_not_initialize_native_services() {
        let platform = PlatformObject::new();
        for size in [Size { width: 0, height: 8 }, Size { width: 8, height: -1 }] {
            assert_eq!(
                check_outcome(
                    &platform
                        .create_host_result(NcCopyFromBufferOffset::new(0, b"invalid"), size)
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
                    .create_host_result(NcCopyFromBufferOffset::new(0, &[0xff]), Size { width: 8, height: 8 })
                    .into_result()
                    .unwrap(),
                "create window"
            )
            .map_err(|error| error.status)
            .unwrap_err(),
            NC_E_INVALID_ARG
        );
        assert!(platform.host.borrow().upgrade().is_none());
        let mut failed = platform
            .create_host_result(NcCopyFromBufferOffset::new(0, b"first\0window"), Size { width: 8, height: 8 })
            .into_result()
            .unwrap();
        assert_eq!(failed.take_host().into_result().err(), Some(NC_E_INVALID_ARG));
        assert!(platform.host.borrow().upgrade().is_none());
    }
}
