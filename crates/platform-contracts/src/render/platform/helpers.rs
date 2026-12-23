//! Rust validation conveniences layered over the generated platform ABI.

use crate::render::platform::*;
use neocogi_com_sdk::{NC_E_INVALID_ARG, NcCopyFromBufferOffset, NcStatus};

impl Default for Point {
    /// Returns the coordinate-system origin.
    fn default() -> Self {
        Self { x: 0, y: 0 }
    }
}

impl KeyStroke {
    /// Rejects invalid scalar/function payloads and unknown modifier bits.
    pub fn validate(self) -> Result<(), NcStatus> {
        // The enum carries only the applicable payload; value validation stays
        // beside the owning contract so producers and consumers share a domain.
        let value_valid = match self.key {
            KeyCode::Character(scalar) => char::from_u32(scalar).is_some(),
            KeyCode::Function(number) => (1..=24).contains(&number),
            KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Enter
            | KeyCode::Escape
            | KeyCode::Space
            | KeyCode::Tab
            | KeyCode::Insert
            | KeyCode::Home
            | KeyCode::End
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::ArrowUp
            | KeyCode::ArrowDown
            | KeyCode::ArrowLeft
            | KeyCode::ArrowRight
            | KeyCode::Alt
            | KeyCode::Control
            | KeyCode::Shift
            | KeyCode::Super => true,
        };
        if value_valid && self.modifiers & !15 == 0 {
            Ok(())
        } else {
            Err(NC_E_INVALID_ARG)
        }
    }
}

impl UiInput {
    /// Validate a decoded callback before the sink publishes the event.
    /// The complete buffer is borrowed for this call only. The producer reports its
    /// own over-limit events through poll without reaching this boundary.
    pub fn validate(self, text: NcCopyFromBufferOffset<'_, u8>) -> Result<(), NcStatus> {
        if text.offset() != 0 {
            return Err(NC_E_INVALID_ARG);
        }
        let bytes = text.as_slice();
        match self {
            Self::Text if bytes.len() <= MAX_TEXT_INPUT_BYTES => core::str::from_utf8(bytes).map(|_| ()).map_err(|_| NC_E_INVALID_ARG),
            Self::Text => Err(NC_E_INVALID_ARG),
            _ if !bytes.is_empty() => Err(NC_E_INVALID_ARG),
            Self::Key(key) => key.validate(),
            _ => Ok(()),
        }
    }
}

/// An operation is forbidden in the current platform phase or would reenter polling.
pub const PLATFORM_E_BUSY: NcStatus = NcStatus::from_code(-1001);

/// Native window, event-pump, or browser integration failed; errors retain detail.
pub const PLATFORM_E_BACKEND: NcStatus = NcStatus::from_code(-1005);

/// One text event exceeded the platform's byte limit. Poll again to receive later input.
pub const PLATFORM_E_INPUT_LIMIT: NcStatus = NcStatus::from_code(-1008);

/// Maximum complete UTF-8 payload carried by one text event.
pub const MAX_TEXT_INPUT_BYTES: usize = 4 * 1024 * 1024;

/// Maximum UTF-8 bytes transferred by one clipboard request or successful read.
pub const MAX_CLIPBOARD_BYTES: usize = 1024 * 1024;
