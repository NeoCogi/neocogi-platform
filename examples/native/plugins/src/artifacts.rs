//! Target library naming shared with the staging build script.

/// Library filename convention follows the application target, not its build-script host.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum System {
    /// Windows libraries have no prefix and use the DLL suffix.
    Windows,
    /// macOS libraries use the lib prefix and dylib suffix.
    Macos,
    /// Other supported native targets use the lib prefix and so suffix.
    Unix,
}
impl System {
    /// Uses the application target's OS, which may differ from the build-script host.
    pub fn from_os(os: &str) -> Self {
        match os {
            "windows" => Self::Windows,
            "macos" => Self::Macos,
            _ => Self::Unix,
        }
    }
}
/// One normal Cargo cdylib filename on each native target, independent of its compiled backend.
pub const fn library_filename(system: System) -> &'static str {
    match system {
        System::Windows => "nc_platform.dll",
        System::Macos => "libnc_platform.dylib",
        System::Unix => "libnc_platform.so",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Native targets use exactly the public library target's filename, with no backend suffix.
    #[test]
    fn platform_filenames_follow_target_conventions() {
        for (system, prefix, suffix) in [(System::Windows, "", ".dll"), (System::Macos, "lib", ".dylib"), (System::Unix, "lib", ".so")] {
            assert_eq!(library_filename(system), format!("{prefix}nc_platform{suffix}"));
        }
    }
}
