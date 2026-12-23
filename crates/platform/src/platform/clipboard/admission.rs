//! Native admission through generated callers without accessing the system clipboard.
use super::*;
use neocogi_com_sdk::{NC_E_OUT_OF_RANGE, NC_OK};

/// Observed backend. End each mutable borrow before invoking foreign code.
#[derive(Default)]
pub(super) struct Service {
    /// Last successful publication or fixture read result.
    data: String,
    /// Simulate OS rejection after admission.
    fail: bool,
    /// Read attempts.
    reads: usize,
    /// Write attempts.
    writes: usize,
    /// Successful publications.
    publications: usize,
}
impl Service {
    /// Count each read even when the backend fails.
    pub(super) fn read(&mut self) -> Result<String, NcStatus> {
        self.reads += 1;
        if self.fail { Err(PLATFORM_E_BACKEND) } else { Ok(self.data.clone()) }
    }
    /// Leave the selection intact on failure.
    pub(super) fn write(&mut self, value: &str) -> Result<(), NcStatus> {
        self.writes += 1;
        if self.fail { return Err(PLATFORM_E_BACKEND); }
        self.publications += 1;
        self.data = value.to_owned();
        Ok(())
    }
}

/// Facts copied by the shared synchronous receiver for later inspection.
type Receipts = Rc<RefCell<Vec<(i32, Vec<u8>)>>>;

#[com_object(persist = false, interfaces(IClipboardCompletion))]
/// Can observe a receipt and reject delivery.
struct Receiver {
    /// Shared with the test after dispatch.
    results: Receipts,
    /// Simulate a recipient retiring during the call.
    reject: bool,
    /// Optional service for a nested read from a write completion.
    reenter: Option<ComArc<ITextClipboardAbi>>,
}
impl IClipboardCompletion for Receiver {
    /// Release the result borrow before reentering.
    fn complete(&self, status: i32, text: NcCopyFromBufferOffset<'_, u8>) -> ComResult<(), NcStatus> {
        if text.offset() != 0 { return ComResult::Err(NC_E_INVALID_ARG); }
        self.results.borrow_mut().push((status, text.as_slice().to_vec()));
        if let Some(service) = &self.reenter {
            let nested = ComArc::new(Receiver { results: self.results.clone(), reject: false, reenter: None });
            if let ComResult::Err(status) = service.read(SharedBorrow::from_arc(&nested)) {
                return ComResult::Err(status);
            }
        }
        if self.reject { ComResult::Err(NC_E_INVALID_ARG) } else { ComResult::Ok(()) }
    }
}

/// Invalid writes never reach the backend. Each admitted request owes one receipt.
#[test]
fn accepted_requests_survive_recipient_rejection() {
    for reject in [false, true] {
        let backend = Rc::new(RefCell::new(Service::default()));
        let service: ComArc<ITextClipboardAbi> = ComArc::new(Clipboard { backend: Backend::Fixture(backend.clone()) });
        let results = Receipts::default();
        let receiver = ComArc::new(Receiver { results: results.clone(), reject, reenter: None });
        let write = |offset, bytes: &[u8]| service.write(NcCopyFromBufferOffset::new(offset, bytes), SharedBorrow::from_arc(&receiver)).into_result();
        let read = || service.read(SharedBorrow::from_arc(&receiver)).into_result().unwrap();
        let limit = vec![b'x'; MAX_CLIPBOARD_BYTES + 1];
        for (offset, bytes) in [(0, &b"\xff"[..]), (0, b"a\0b"), (1, b""), (0, limit.as_slice())] {
            assert_eq!(write(offset, bytes), Err(NC_E_INVALID_ARG));
        }
        assert_eq!(backend.borrow().writes, 0);
        assert!(results.borrow().is_empty());
        read();
        write(0, &limit[..MAX_CLIPBOARD_BYTES]).unwrap();
        read();
        backend.borrow_mut().data.push('!');
        read();
        backend.borrow_mut().fail = true;
        read();
        write(0, b"rejected").unwrap();
        assert_eq!(results.take(), [
            (NC_OK.code(), vec![]), (NC_OK.code(), vec![]), (NC_OK.code(), limit[..MAX_CLIPBOARD_BYTES].to_vec()),
            (NC_E_OUT_OF_RANGE.code(), vec![]), (PLATFORM_E_BACKEND.code(), vec![]), (PLATFORM_E_BACKEND.code(), vec![]),
        ]);
        backend.borrow_mut().fail = false;
        let outer = ComArc::new(Receiver { results: results.clone(), reject, reenter: Some(service.clone()) });
        service.write(NcCopyFromBufferOffset::new(0, b"new"), SharedBorrow::from_arc(&outer)).into_result().unwrap();
        assert_eq!(results.take(), [(0, vec![]), (0, b"new".to_vec())]);
        let state = backend.borrow();
        assert_eq!((state.reads, state.writes, state.publications), (5, 3, 2));
    }
}
