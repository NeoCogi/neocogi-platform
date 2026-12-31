//! CPU scene interchange for example loaders and viewers. No format or renderer dependency.
#![deny(missing_docs)]
extern crate self as neocogi_scene_contracts;

/// Generated, format-independent types shared by the plugin and the viewer.
pub mod abi {
    include!(env!("SCENE_BINDINGS"));
}

/// One primitive can reference at most this many joint transforms.
pub const MAX_JOINTS: usize = 64;

/// Maximum decoded image accepted by the scene providers and viewer.
pub const MAX_IMAGE_BYTES: usize = 64 * 1024 * 1024;

/// Maximum UTF-8 payload of a scene, conversion or viewer failure.
pub const MAX_DIAGNOSTIC_BYTES: usize = 16 * 1024;

/// A prefix writer stops formatting at the first omitted scalar. A very long path
/// cannot displace the operation and cause or require a path-sized allocation.
struct Detail(String);
impl std::fmt::Write for Detail {
    fn write_str(&mut self, part: &str) -> std::fmt::Result {
        let remaining = MAX_DIAGNOSTIC_BYTES - self.0.len();
        let end = part.floor_char_boundary(remaining);
        self.0.push_str(&part[..end]);
        if end == part.len() { Ok(()) } else { Err(std::fmt::Error) }
    }
}

/// Format the operation and cause first, then as much context as fits.
pub fn diagnostic(args: std::fmt::Arguments<'_>) -> String {
    let mut result = Detail(String::new());
    let _ = std::fmt::write(&mut result, args);
    if result.0.is_empty() { "example operation failed".into() } else { result.0 }
}

/// Apply the same limit at publication to messages from third-party decoders.
/// Keep small owned strings by move and release oversized backing allocations.
pub fn failure(message: String) -> String {
    if message.is_empty() || message.capacity() > MAX_DIAGNOSTIC_BYTES {
        diagnostic(format_args!("{message}"))
    } else {
        message
    }
}

/// Truncation keeps a contiguous UTF-8 prefix, including across formatting arguments.
#[test]
fn diagnostics_preserve_complete_scalars_and_nonempty_errors() {
    let full = "a".repeat(MAX_DIAGNOSTIC_BYTES);
    assert_eq!(failure(full.clone()), full);
    assert_eq!(failure(format!("{full}x")), full);
    for missing in 1..=4 {
        let prefix = &full[..full.len() - missing];
        let text = diagnostic(format_args!("{prefix}🦀{}", "suffix"));
        assert_eq!(text, if missing == 4 { format!("{prefix}🦀") } else { prefix.to_owned() });
    }
    assert!(!failure(String::new()).is_empty());
    let mut large = String::with_capacity(MAX_DIAGNOSTIC_BYTES * 4);
    large.push_str("tiny");
    let small = failure(large);
    assert_eq!(small, "tiny");
    assert!(small.capacity() <= MAX_DIAGNOSTIC_BYTES);
}
