//! Actual opening-request COM failures retain normalized text independently of the request.
use super::*;
use neocogi_com_sdk::ComStringExt;

/// Failed takes and cancellation retain the first failure. The snapshot outlives the request.
#[test]
fn failed_opening_retains_bounded_owned_diagnostics_through_real_com() {
    for cancel in [false, true] {
        let mut storage = String::with_capacity(MAX_AUDIO_ERROR_BYTES * 32);
        storage.push_str(&"é".repeat(MAX_AUDIO_ERROR_BYTES));
        let error = AudioError::new(AUDIO_E_BACKEND, storage);
        assert!(error.message.capacity() <= MAX_AUDIO_ERROR_BYTES);
        let mut request: ComBox<IAudioOpenRequestAbi> = ComBox::new(OpenRequest { state: RequestState::Failed(error) });
        assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Failed(AUDIO_E_BACKEND.code()));
        let text = request.message().into_result().unwrap();
        assert_eq!(request.take_playback().into_result().err(), Some(AUDIO_E_BACKEND));
        assert_eq!(request.take_capture().into_result().err(), Some(AUDIO_E_BACKEND));
        assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Failed(AUDIO_E_BACKEND.code()));
        if cancel {
            request.cancel().into_result().unwrap();
            assert_eq!(request.poll().into_result().unwrap(), AudioOpenState::Failed(AUDIO_E_BACKEND.code()));
            assert_eq!(
                request.message().into_result().unwrap().to_string_bounded(MAX_AUDIO_ERROR_BYTES).unwrap(),
                "é".repeat(MAX_AUDIO_ERROR_BYTES / 2)
            );
        }
        drop(request);
        let retained = text.to_string_bounded(MAX_AUDIO_ERROR_BYTES).unwrap();
        assert_eq!(retained, "é".repeat(MAX_AUDIO_ERROR_BYTES / 2));
    }
}
