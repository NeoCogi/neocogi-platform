//! Controlled browser properties around real generated clipboard calls.
use super::*;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, SharedBorrow};
use wasm_bindgen::prelude::*;

#[wasm_bindgen(inline_js = r#"
export function invokeClipboard(mode, write, invoke) {
    const service = navigator.clipboard;
    const key = write ? "writeText" : "readText";
    const [object, property] = mode === "navigator" ? [window,"navigator"]
        : mode === "clipboard" ? [navigator,"clipboard"] : [service,key];
    const old = Object.getOwnPropertyDescriptor(object, property);
    let calls = 0;
    let valid = true;
    const fail = () => { throw new Error(mode); };
    function method(...args) {
        ++calls;
        valid &&= this === service && (write ? args.length === 1 && args[0] === "cut" : !args.length);
        if (mode === "throw") fail();
        if (mode === "nonpromise") return {};
        // Caller release precedes the next task, including on rejection.
        return new Promise((resolve,reject) => setTimeout(() => {
            if (mode === "reject") reject("denied");
            else resolve(mode === "wrong" ? 42 : mode === "overflow" ? "é".repeat(524289)
                : mode === "empty" ? "" : "paste");
        }, 0));
    }
    try {
        Object.defineProperty(object, property, {configurable:true, get() {
            if (["navigator","clipboard","getter"].includes(mode)) fail();
            return mode === "missing" ? undefined : mode === "number" ? 3 : method;
        }});
        invoke();
        return valid ? calls : -1;
    } finally {
        if (old) Object.defineProperty(object, property, old);
        else delete object[property];
    }
}
export function settled() { return new Promise(resolve => setTimeout(resolve, 10)); }
"#)]
extern "C" {
    /// Only the synchronous call runs under the injected property.
    #[wasm_bindgen(js_name = invokeClipboard)]
    fn invoke_clipboard(mode: &str, write: bool, invoke: &dyn Fn()) -> i32;
    /// Yield through the timer that resolves the mocked Promise and its microtasks.
    fn settled() -> js_sys::Promise;
}

/// COM and the test observe the same state across asynchronous delivery.
#[derive(Default)]
struct Trace {
    /// Copies only, with no borrow crossing a JS call.
    receipts: RefCell<Vec<(i32, String)>>,
    /// Distinguishes final callback release from temporary reference releases.
    drops: Cell<u32>,
}

#[com_object(persist = false, interfaces(IClipboardCompletion))]
/// A delivery can itself fail after the application observes its receipt.
struct Completion {
    /// Independent observations outlive the COM object.
    trace: Rc<Trace>,
    /// Simulate a retired receiver.
    reject: bool,
}
impl Drop for Completion {
    fn drop(&mut self) {
        self.trace.drops.set(self.trace.drops.get() + 1);
    }
}
impl IClipboardCompletion for Completion {
    fn complete(&self, status: i32, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        assert_eq!(text.offset(), 0);
        self.trace
            .receipts
            .borrow_mut()
            .push((status, std::str::from_utf8(text.as_slice()).unwrap().to_owned()));
        if self.reject { ComResult::Err(NC_E_INVALID_ARG) } else { ComResult::Ok(()) }
    }
}

/// Check synchronous errors, settlement payloads and final callback destruction
/// after releasing the caller reference before the first asynchronous turn.
pub async fn run_platform_clipboard_tests() {
    let mut owner = window("clipboard", Size { width: 8, height: 8 }).unwrap();
    let peer = owner.host.take_initial_window().into_result().unwrap();
    let clipboard = peer.clipboard().into_result().unwrap();
    for write in [false, true] {
        for mode in [
            "navigator",
            "clipboard",
            "getter",
            "missing",
            "number",
            "throw",
            "nonpromise",
            "reject",
            "success",
            "delivery",
            "empty",
            "wrong",
            "overflow",
            "invalid",
        ] {
            if write && matches!(mode, "wrong" | "overflow" | "empty") || !write && mode == "invalid" {
                continue;
            }
            let trace = Rc::<Trace>::default();
            let callback = ComArc::<IClipboardCompletionAbi>::new(Completion {
                trace: trace.clone(),
                reject: mode == "delivery",
            });
            let expected = match mode {
                "invalid" => Err(NC_E_INVALID_ARG),
                "navigator" | "clipboard" | "getter" | "missing" | "number" | "throw" | "nonpromise" => Err(PLATFORM_E_BACKEND),
                _ => Ok(()),
            };
            let calls = invoke_clipboard(mode, write, &|| {
                let completion = SharedBorrow::from_arc(&callback);
                if mode == "invalid" {
                    for (offset, bytes) in [(1, &b"cut"[..]), (0, b"a\0b"), (0, &[255]), (0, &vec![b'x'; MAX_CLIPBOARD_BYTES + 1])] {
                        assert_eq!(
                            clipboard
                                .write(NcCopyFromBufferOffset::new(offset, bytes), SharedBorrow::from_arc(&callback))
                                .into_result(),
                            expected
                        );
                    }
                } else {
                    let result = if write {
                        clipboard.write(NcCopyFromBufferOffset::new(0, b"cut"), completion)
                    } else {
                        clipboard.read(completion)
                    };
                    assert_eq!(result.into_result(), expected, "{mode}");
                }
            });
            assert_eq!(calls, i32::from(expected.is_ok() || matches!(mode, "throw" | "nonpromise")), "{mode}");
            drop(callback);
            assert!(trace.receipts.borrow().is_empty());
            assert_eq!(trace.drops.get(), u32::from(expected.is_err()));
            wasm_bindgen_futures::JsFuture::from(settled()).await.unwrap();
            assert_eq!(trace.drops.get(), 1, "{mode}");
            if expected.is_ok() {
                let (status, text) = match mode {
                    "reject" | "wrong" => (PLATFORM_E_BACKEND.code(), ""),
                    "overflow" => (NC_E_OUT_OF_RANGE.code(), ""),
                    _ if write || mode == "empty" => (0, ""),
                    _ => (0, "paste"),
                };
                assert_eq!(*trace.receipts.borrow(), [(status, text.to_owned())], "{mode}");
            } else {
                assert!(trace.receipts.borrow().is_empty());
            }
        }
    }

    // The browser resolves this request only after the submitting window
    // and its clipboard have gone away. Start a distinct request from
    // the new window before either callback runs.
    let retired = Rc::<Trace>::default();
    let request = |clipboard: &ComArc<ITextClipboardAbi>, trace: &Rc<Trace>, mode: &str| {
        let callback = ComArc::<IClipboardCompletionAbi>::new(Completion { trace: trace.clone(), reject: false });
        let calls = invoke_clipboard(mode, false, &|| {
            clipboard.read(SharedBorrow::from_arc(&callback)).into_result().unwrap();
        });
        assert_eq!(calls, 1);
    };
    request(&clipboard, &retired, "success");
    let probe = owner.probe.clone();
    drop((clipboard, peer, owner));
    assert!(!probe.is_alive());
    let mut next = window("clipboard next", Size { width: 8, height: 8 }).unwrap();
    let peer = next.host.take_initial_window().into_result().unwrap();
    let clipboard = peer.clipboard().into_result().unwrap();
    let current = Rc::<Trace>::default();
    request(&clipboard, &current, "empty");
    assert_eq!(retired.drops.get(), 0);
    assert_eq!(current.drops.get(), 0);
    wasm_bindgen_futures::JsFuture::from(settled()).await.unwrap();
    assert_eq!(retired.drops.get(), 1);
    assert_eq!(*retired.receipts.borrow(), [(0, "paste".to_owned())]);
    assert!(next.probe.is_alive());
    assert_eq!(current.drops.get(), 1);
    assert_eq!(*current.receipts.borrow(), [(0, String::new())]);
}
