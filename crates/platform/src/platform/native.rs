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
    /// The shared pump is needed only while this table has a live route.
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
    /// Revoke exactly one input route before its device drops.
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
    /// Present from the first registered route through the last removal.
    /// SDL may call filters while acquiring or polling. The exclusive slot
    /// borrow rejects reentrant pumping or registration during those calls.
    pump: RefCell<Option<sdl2::EventPump>>,
    /// Windows clipboard projections share one lazy private owner while any projection is live.
    #[cfg(windows)]
    clipboard_window: RefCell<Weak<sdl2::video::Window>>,
    /// The host shares one selection service while retaining no clipboard projection itself.
    #[cfg(target_os = "linux")]
    x11_clipboard: RefCell<Weak<clipboard::X11Clipboard>>,
    /// Video subsystem remains alive until all windows have been destroyed.
    pub(super) video: sdl2::VideoSubsystem,
    /// Root SDL guard is dropped after the pump and video subsystem.
    sdl: sdl2::Sdl,
}

impl NativeHost {
    /// Initializes native services once for this platform instance.
    fn new() -> Result<Rc<Self>, String> {
        let sdl = sdl2::init()?;
        let video = sdl.video()?;
        Ok(Rc::new(Self {
            queues: RefCell::default(),
            pump: RefCell::default(),
            #[cfg(windows)]
            clipboard_window: RefCell::default(),
            #[cfg(target_os = "linux")]
            x11_clipboard: RefCell::default(),
            video,
            sdl,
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
        let mut slot = self.pump.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        let Some(pump) = slot.as_mut() else { return Ok(None) };
        for event in pump.poll_iter() {
            // SDL may run event filters while pumping. Never hold a route
            // borrow while a filter could release a different window.
            let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            if matches!(event, Event::Quit { .. }) {
                queues.close_all();
            } else if let Some(queue) = event.get_window_id().and_then(|window| queues.get_mut(&window)) {
                queue.push(event);
            }
        }
        drop(slot);
        let mut queues = self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        Ok(queues.get_mut(&id).and_then(WindowQueue::pop))
    }
    /// Acquire only on the transition from zero routes to one. An error
    /// acquiring SDL's pump cannot be classified further by its message.
    pub(super) fn register(self: &Rc<Self>, id: u32) -> Result<ComBox<IWindowRegistrationAbi>, NcStatus> {
        // Declare the candidate first so a rejected insertion releases
        // both borrows before dropping an unpublished SDL pump.
        let mut candidate = None;
        {
            let mut slot = self.pump.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
            if slot.is_none() {
                candidate = Some(self.sdl.event_pump().map_err(|_| PLATFORM_E_BACKEND)?);
            }
            self.queues.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?.register(id)?;
            if let Some(pump) = candidate.take() {
                *slot = Some(pump);
            }
        }
        // From here, dropping the registration rolls back the route even
        // if allocating the COM object or the creation report fails.
        let registration = Registration { host: self.clone(), id };
        #[cfg(test)]
        WindowAllocation::Registration.check()?;
        ComBox::try_new(registration)
    }

    /// Filters may close other windows during SDL polling. The window
    /// lending its route to poll stays borrowed for that whole call, so
    /// last-route removal cannot coincide with a borrowed pump.
    fn unregister(&self, id: u32) {
        let last = {
            let mut routes = self.queues.borrow_mut();
            routes.remove(&id);
            routes.is_empty()
        };
        if last {
            let pump = self.pump.borrow_mut().take();
            drop(pump);
        }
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

impl PlatformObject {
    /// Constructs the concrete native owner used by COM activation and native lifetime acceptance tests.
    #[cfg(any(test, all(feature = "test-support", target_arch = "wasm32")))]
    pub(super) fn window(&self, title: &str, size: Size) -> Result<WindowObject, RenderError> {
        self.window_with_budget(title, size, RenderBudget::default())
    }

    /// Validate the immutable limits before acquiring a window, input or graphics context.
    pub(super) fn window_with_budget(&self, title: &str, size: Size, budget: RenderBudget) -> Result<WindowObject, RenderError> {
        crate::gpu::budget::Account::validate(budget)?;
        let services = self.selection.services()?;
        let mut owner = self.host.try_borrow_mut().map_err(|_| PLATFORM_E_BUSY)?;
        if owner.is_none() {
            *owner = Some(NativeHost::new().map_err(|error| RenderError::new(PLATFORM_E_BACKEND, error))?);
        }
        let host = owner.as_ref().expect("host initialized").clone();
        drop(owner);
        let profile = binding::profile();
        let failure = |error: String| RenderError::new(PLATFORM_E_BACKEND, error);
        #[cfg(test)]
        WindowAllocation::NativeWindow.check()?;
        let window = window::sdl::create(&host.video, title, size, profile.drawable).map_err(failure)?;
        let created = CreatedWindow(window.clone());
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
        #[cfg(test)]
        WindowAllocation::Device.check()?;
        // SAFETY: the private SDL adapter owns this exact window and route.
        let public = unsafe { window::assemble(&services, owner, budget) }?;
        Ok(WindowObject {
            _created: Some(created),
            #[cfg(test)]
            observed: Some(observed),
            ..public
        })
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

    /// Route ownership is independent of the video host and any private
    /// clipboard. Exercise real SDL contention without touching clipboard data.
    #[test]
    #[ignore = "requires native SDL and a renderer"]
    fn event_pump_handoff_after_failure_abandonment_and_last_window() {
        let _session = crate::platform::tests::native_session();
        let a = PlatformObject::new();
        let b = PlatformObject::new();
        let size = Size { width: 32, height: 24 };
        let create = |root: &PlatformObject| {
            root.create_window_result(NcCopyFromBufferOffset::new(0, b"session"), size, Default::default())
                .into_result()
        };
        let open = |root: &PlatformObject| create(root).unwrap().take_window().into_result();
        let busy = |root: &PlatformObject| {
            let mut report = create(root).unwrap();
            assert_eq!(report.take_window().into_result().err(), Some(PLATFORM_E_BACKEND));
            assert_eq!(check_outcome(&report, "competing root").unwrap_err().status, PLATFORM_E_BACKEND);
        };
        let invalid = a
            .create_window_result(NcCopyFromBufferOffset::new(0, b"bad\0title"), size, Default::default())
            .into_result()
            .unwrap();
        assert_eq!(check_outcome(&invalid, "invalid title").unwrap_err().status, NC_E_INVALID_ARG);
        assert!(a.host.borrow().is_none());
        drop(open(&b).unwrap());
        for stage in [
            WindowAllocation::NativeWindow,
            WindowAllocation::Device,
            WindowAllocation::Registration,
            WindowAllocation::Owner,
            WindowAllocation::Report,
        ] {
            FAIL_ALLOCATION.set(Some(stage));
            let status = match create(&a) {
                Ok(mut report) => report.take_window().into_result().err(),
                Err(status) => Some(status),
            };
            assert_eq!(status, Some(neocogi_com_sdk::NC_E_OUT_OF_MEMORY));
            assert!(FAIL_ALLOCATION.get().is_none());
            let host = a.host.borrow().as_ref().unwrap().clone();
            assert!(host.queues.borrow().is_empty());
            assert!(host.pump.borrow().is_none());
            assert!(host.poll(1).unwrap().is_none());
            drop(open(&b).unwrap());
        }
        let untaken = create(&a).unwrap();
        check_outcome(&untaken, "pending window").unwrap();
        busy(&b);
        drop(untaken);
        drop(open(&b).unwrap());

        let first = open(&a).unwrap();
        let clipboard = first.clipboard().into_result().unwrap();
        FAIL_ALLOCATION.set(Some(WindowAllocation::Registration));
        assert_eq!(open(&a).err(), Some(neocogi_com_sdk::NC_E_OUT_OF_MEMORY));
        busy(&b);
        let second = open(&a).unwrap();
        drop(first);
        busy(&b);
        assert!(second.size().into_result().is_ok());
        drop(second);
        for _ in 0..3 {
            let window = open(&b).unwrap();
            busy(&a);
            drop(window);
            drop(open(&a).unwrap());
        }
        drop(clipboard);
    }

    /// Device configuration is per window even when the Platform object and input pump are shared.
    #[test]
    #[ignore = "requires a native display and graphics adapter"]
    fn windows_from_one_root_have_independent_budgets() {
        let _session = crate::platform::tests::native_session();
        let root = PlatformObject::new();
        let size = Size { width: 16, height: 16 };
        let first = root.window("standard", size).unwrap();
        let budget = RenderBudget {
            frame_draws: 7,
            query_count: 0,
            transfer_bytes: 0,
            ..Default::default()
        };
        let mut second = root
            .create_window_result(NcCopyFromBufferOffset::new(0, b"custom"), size, budget)
            .into_result()
            .unwrap()
            .take_window()
            .into_result()
            .unwrap();
        assert_eq!(second.device().into_result().unwrap().render_budget().into_result().unwrap(), budget);
        assert_eq!(first.device.render_budget().into_result().unwrap(), RenderBudget::default());
    }

    /// Hold the same slot borrow as poll while SDL synchronously dispatches
    /// a native event watch. Releasing a peer removes only that peer's queue.
    #[test]
    #[ignore = "requires SDL video, offscreen is sufficient"]
    fn event_pump_reentry_and_peer_release_preserve_live_routes() {
        let _session = crate::platform::tests::native_session();
        let host = NativeHost::new().unwrap();
        let other = NativeHost::new().unwrap();
        // Fail insertion after acquiring the provisional pump.
        let queues = host.queues.borrow();
        assert_eq!(host.register(1).err(), Some(PLATFORM_E_BUSY));
        drop(queues);
        drop(other.register(2).unwrap());
        let active = host.register(1).unwrap();
        let peer = host.register(2).unwrap();
        assert_eq!(host.register(1).err(), Some(PLATFORM_E_BUSY));
        let events = host.sdl.event().unwrap();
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
        assert_eq!(other.register(4).err(), Some(PLATFORM_E_BACKEND));
        assert!(matches!(host.poll(1).unwrap(), Some(RoutedInput::Close)));
        drop(active);
        assert!(host.pump.borrow().is_none());
        drop(other.register(4).unwrap());
    }

    /// Invalid envelope values reject before SDL/window/device construction.
    #[test]
    fn invalid_window_requests_do_not_initialize_native_services() {
        let platform = PlatformObject::new();
        for size in [Size { width: 0, height: 8 }, Size { width: 8, height: -1 }] {
            assert_eq!(
                check_outcome(
                    &platform
                        .create_window_result(NcCopyFromBufferOffset::new(0, b"invalid"), size, Default::default())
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
                    .create_window_result(NcCopyFromBufferOffset::new(0, &[0xff]), Size { width: 8, height: 8 }, Default::default())
                    .into_result()
                    .unwrap(),
                "create window"
            )
            .map_err(|error| error.status)
            .unwrap_err(),
            NC_E_INVALID_ARG
        );
        // A valid title and size isolate budget rejection. No native host should be opened.
        let invalid = RenderBudget { live_bytes: 1, ..Default::default() };
        let mut failure = platform
            .create_window_result(NcCopyFromBufferOffset::new(0, b"budget"), Size { width: 8, height: 8 }, invalid)
            .into_result()
            .unwrap();
        assert_eq!(check_outcome(&failure, "budget").unwrap_err().status, neocogi_com_sdk::NC_E_OUT_OF_RANGE);
        assert_eq!(failure.take_window().into_result().err(), Some(neocogi_com_sdk::NC_E_OUT_OF_RANGE));
        assert!(platform.host.borrow().is_none());
        let mut failed = platform
            .create_window_result(
                NcCopyFromBufferOffset::new(0, b"first\0window"),
                Size { width: 8, height: 8 },
                Default::default(),
            )
            .into_result()
            .unwrap();
        assert_eq!(failed.take_window().into_result().err(), Some(NC_E_INVALID_ARG));
        assert!(platform.host.borrow().is_none());
    }
}
