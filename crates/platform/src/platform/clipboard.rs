//! Platform clipboard transfer with copied completion facts and no retained UI borrows.
use neocogi_com_sdk::{ComResult, SharedBorrow};
use super::*;

#[cfg(windows)]
mod windows;
#[cfg(target_os = "linux")]
mod x11;
#[cfg(target_os = "linux")]
pub(super) use x11::X11Clipboard;

/// The driver selects clipboard capabilities independently of the renderer backend.
#[cfg(not(target_arch = "wasm32"))]
enum Backend {
    /// Isolated native test service for observable publication and synchronous reentry.
    #[cfg(test)]
    Fixture(Rc<RefCell<admission::Service>>),
    /// SDL video lifetime for desktop drivers using SDL's native clipboard receipts.
    Sdl(sdl2::clipboard::ClipboardUtil),
    /// SDL2 Wayland reads depend on a focused public input route. Writes are unavailable.
    Wayland {
        /// Keeps SDL video live independently of the public window.
        service: sdl2::clipboard::ClipboardUtil,
        /// Observes the current public route without keeping the host or window alive.
        host: Weak<NativeHost>,
    },
    /// Native Win32 clipboard with a private owner and checked transfer receipts.
    #[cfg(windows)]
    Win32(windows::Win32Clipboard),
    /// Independent X11 responder and requestor connections shared by the host's projections.
    #[cfg(target_os = "linux")]
    X11(Rc<X11Clipboard>),
}

#[com_object(persist = false, interfaces(ITextClipboard))]
/// Delegable clipboard with no renderer, factory, or window interface on its COM identity.
pub(super) struct Clipboard {
    /// Keeps the selected native clipboard service alive after window/root release.
    #[cfg(not(target_arch = "wasm32"))]
    backend: Backend,
}

impl Clipboard {
    /// Retains clipboard services independently of the application window and graphics objects.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn for_host(host: &Rc<NativeHost>, _window: &sdl2::video::Window) -> Result<ComArc<ITextClipboardAbi>, NcStatus> {
        let backend = match host.video.current_video_driver() {
            #[cfg(target_os = "linux")]
            "x11" => Backend::X11(host.x11_clipboard(_window)?),
            "wayland" => Backend::Wayland {
                service: host.video.clipboard(),
                host: Rc::downgrade(host),
            },
            #[cfg(windows)]
            "windows" => Backend::Win32(windows::Win32Clipboard::new(host.clipboard_window()?)?),
            _ => Backend::Sdl(host.video.clipboard()),
        };
        ComArc::try_new(Self { backend })
    }

    /// Browser clipboard operations resolve the navigator service without a canvas owner.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn browser() -> Result<ComArc<ITextClipboardAbi>, NcStatus> {
        ComArc::try_new(Self {})
    }
}

/// Validates bounded UTF-8 before handing text to a native or browser clipboard.
fn text(input: NcCopyFromBufferOffset<'_, u8>) -> Result<&str, NcStatus> {
    if input.offset() != 0 || input.as_slice().len() > MAX_CLIPBOARD_BYTES {
        return Err(NC_E_INVALID_ARG);
    }
    let text = std::str::from_utf8(input.as_slice()).map_err(|_| NC_E_INVALID_ARG)?;
    if text.contains('\0') {
        return Err(NC_E_INVALID_ARG);
    }
    Ok(text)
}

/// Attempt one delivery after admission. A receiver can retire or reenter during
/// dispatch. Its return cannot undo publication or make a retry appropriate.
fn complete(completion: ComRef<'_, IClipboardCompletionAbi>, result: Result<String, NcStatus>) {
    let result = result.and_then(|text| {
        if text.len() > MAX_CLIPBOARD_BYTES {
            Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE)
        } else {
            Ok(text)
        }
    });
    let (status, bytes) = match &result {
        Ok(text) => (0, text.as_bytes()),
        Err(error) => (error.code(), &[][..]),
    };
    let _ = completion.complete(status, NcCopyFromBufferOffset::new(0, bytes));
}

/// One SDL-owned clipboard result. Every non-null return must be released with SDL_free.
#[cfg(not(target_arch = "wasm32"))]
struct SdlText(std::ptr::NonNull<std::ffi::c_char>);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for SdlText {
    fn drop(&mut self) {
        // SAFETY: This pointer came from SDL_GetClipboardText and is still owned here.
        unsafe { sdl2::sys::SDL_free(self.0.as_ptr().cast()) };
    }
}

/// Reads while SDL's video service is live, treating a fresh SDL error as a failed transfer.
#[cfg(not(target_arch = "wasm32"))]
fn read_sdl_text(_video: &sdl2::clipboard::ClipboardUtil) -> Result<String, NcStatus> {
    sdl2::clear_error();
    // SAFETY: The retained ClipboardUtil keeps SDL video initialized on this thread.
    let native = unsafe { sdl2::sys::SDL_GetClipboardText() };
    // SAFETY: SDL_GetError returns a NUL-terminated thread-local string. Read only its
    // first byte before another SDL call can change it. Error text need not decode as UTF-8.
    let failed = unsafe { *sdl2::sys::SDL_GetError() != 0 };
    let native = SdlText(std::ptr::NonNull::new(native).ok_or(PLATFORM_E_BACKEND)?);
    // SDL can retain an allocated prefix when a later transfer step fails.
    if failed {
        return Err(PLATFORM_E_BACKEND);
    }
    // SAFETY: SDL returns an owned, NUL-terminated C string on every non-null path.
    let text = unsafe { std::ffi::CStr::from_ptr(native.0.as_ptr()) };
    if text.count_bytes() > MAX_CLIPBOARD_BYTES {
        return Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE);
    }
    text.to_str().map(str::to_owned).map_err(|_| PLATFORM_E_BACKEND)
}

/// Reads through SDL only while its focused window still belongs to a live public input route.
#[cfg(not(target_arch = "wasm32"))]
fn read_wayland_text(service: &sdl2::clipboard::ClipboardUtil, host: &Weak<NativeHost>) -> Result<String, NcStatus> {
    let host = host.upgrade().ok_or(PLATFORM_E_BACKEND)?;
    let focused = host.video.sdl().keyboard().focused_window_id().ok_or(PLATFORM_E_BACKEND)?;
    let live_route = host.queues.try_borrow().map_err(|_| PLATFORM_E_BACKEND)?.contains_key(&focused);
    if !live_route {
        return Err(PLATFORM_E_BACKEND);
    }
    // SDL can service the current selection with a live focused route. No route borrow spans
    // the native read, and this function releases the host before invoking the completion.
    read_sdl_text(service)
}

#[cfg(not(target_arch = "wasm32"))]
impl ITextClipboard for Clipboard {
    /// Native drivers complete synchronously with a detached copied receipt.
    fn read(&self, completion: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let completion = completion.query_ref()?;
            let result = match &self.backend {
                #[cfg(test)]
                Backend::Fixture(service) => service.borrow_mut().read(),
                Backend::Sdl(service) => read_sdl_text(service),
                Backend::Wayland { service, host } => read_wayland_text(service, host),
                #[cfg(windows)]
                Backend::Win32(service) => service.read(),
                #[cfg(target_os = "linux")]
                Backend::X11(service) => service.read(),
            };
            complete(completion, result);
            Ok(())
        })
    }
    /// Never acknowledge a cut until the OS accepted the entire validated selection.
    fn write(&self, input: NcCopyFromBufferOffset<'_, u8>, completion: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        ComResult::from_fn(|| {
            let text = text(input)?;
            let completion = completion.query_ref()?;
            let result = match &self.backend {
                #[cfg(test)]
                Backend::Fixture(service) => service.borrow_mut().write(text),
                Backend::Sdl(service) => service.set_clipboard_text(text).map_err(|_| PLATFORM_E_BACKEND),
                // SDL2 cannot acknowledge compositor ownership. Avoid even a deferred SDL offer.
                Backend::Wayland { .. } => Err(PLATFORM_E_BACKEND),
                #[cfg(windows)]
                Backend::Win32(service) => service.write(text),
                #[cfg(target_os = "linux")]
                Backend::X11(service) => service.write(text),
            };
            complete(completion, result.map(|()| String::new()));
            Ok(())
        })
    }
}

#[cfg(target_arch = "wasm32")]
/// Only the synchronous invocation may borrow application text.
enum Operation<'a> {
    /// Resolve one bounded UTF-8 string.
    Read,
    /// Copy this validated text into a JavaScript string.
    Write(&'a str),
}

#[cfg(target_arch = "wasm32")]
impl Operation<'_> {
    /// Reflect every fallible lookup, including navigator itself. A throwing
    /// call can already have side effects, so never retry an uncertain write.
    fn invoke(&self) -> Result<js_sys::Promise, wasm_bindgen::JsValue> {
        use js_sys::{Function, Reflect};
        use wasm_bindgen::{JsCast, JsValue};
        let window = web_sys::window().ok_or(JsValue::UNDEFINED)?;
        let navigator = Reflect::get(&window, &"navigator".into())?.dyn_into::<web_sys::Navigator>()?;
        let clipboard = Reflect::get(&navigator, &"clipboard".into())?.dyn_into::<web_sys::Clipboard>()?;
        let name = match self {
            Self::Read => "readText",
            Self::Write(_) => "writeText",
        };
        let method = Reflect::get(&clipboard, &name.into())?.dyn_into::<Function>()?;
        let result = match self {
            Self::Read => method.call0(&clipboard)?,
            Self::Write(value) => method.call1(&clipboard, &JsValue::from_str(value))?,
        };
        result.dyn_into()
    }

    /// Only an actual Promise transfers the retained callback to the task.
    /// Earlier failures release it here and owe no asynchronous receipt.
    fn start(self, completion: SharedBorrow<'_, IClipboardCompletionAbi>) -> Result<(), NcStatus> {
        let completion = completion.try_retain()?;
        let promise = self.invoke().map_err(|_| PLATFORM_E_BACKEND)?;
        let read = matches!(self, Self::Read);
        wasm_bindgen_futures::spawn_local(async move {
            let result = match wasm_bindgen_futures::JsFuture::from(promise).await {
                Ok(value) if read => {
                    use wasm_bindgen::JsCast;
                    match value.dyn_into::<js_sys::JsString>() {
                        // Bound conversion first. complete also checks the resulting UTF-8 byte count.
                        Ok(text) if text.length() as usize <= MAX_CLIPBOARD_BYTES => Ok(String::from(text)),
                        Ok(_) => Err(neocogi_com_sdk::NC_E_OUT_OF_RANGE),
                        Err(_) => Err(PLATFORM_E_BACKEND),
                    }
                }
                Ok(_) => Ok(String::new()),
                Err(_) => Err(PLATFORM_E_BACKEND),
            };
            // A retired editor may reject delivery. No retry is owed.
            complete(completion.as_com_ref(), result);
        });
        Ok(())
    }
}

#[cfg(target_arch = "wasm32")]
impl ITextClipboard for Clipboard {
    fn read(&self, completion: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        Operation::Read.start(completion).into()
    }
    fn write(&self, input: NcCopyFromBufferOffset<'_, u8>, completion: SharedBorrow<'_, IClipboardCompletionAbi>) -> ComResult<(), NcStatus> {
        text(input).and_then(|value| Operation::Write(value).start(completion)).into()
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod admission;

#[cfg(test)]
mod tests {
    use super::*;

    /// Invalid native strings fail before SDL's interior-NUL panic path or any OS mutation.
    #[test]
    fn clipboard_write_validation_precedes_native_access() {
        for bytes in [&b"a\0b"[..], &b"\xff"[..]] {
            assert!(text(NcCopyFromBufferOffset::new(0, bytes)).is_err());
        }
        assert!(text(NcCopyFromBufferOffset::new(1, b"text")).is_err());
        let oversized = vec![b'a'; MAX_CLIPBOARD_BYTES + 1];
        assert!(text(NcCopyFromBufferOffset::new(0, &oversized)).is_err());
        assert_eq!(text(NcCopyFromBufferOffset::new(0, b"valid\ntext")).unwrap(), "valid\ntext");
    }
}
