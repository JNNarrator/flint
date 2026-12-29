//! External QuickLook bridge — Objective-C `flint_quicklook_*` functions compiled
//! by build.rs via `cc`. On non-macOS everything is a no-op.

// Force-link the static library produced by `cc::Build::compile()` so that
// FFI functions are not treated as "private". The touchbar-guard in
// `mac_window.rs` uses this same pattern; see that file for details.
#[cfg(target_os = "macos")]
#[link(name = "flint_quicklook_bridge", kind = "static")]
unsafe extern "C" {
    fn flint_quicklook_open(path: *const std::os::raw::c_char);
    fn flint_quicklook_close();
    fn flint_quicklook_is_open() -> bool;
}

/// Open the native QLPreviewPanel for an absolute file path.
#[cfg(target_os = "macos")]
pub fn open(path: &std::path::Path) {
    let cstr =
        std::ffi::CString::new(path.to_string_lossy().as_bytes()).expect("path contains NUL bytes");
    unsafe { flint_quicklook_open(cstr.as_ptr()) };
}

/// Close the panel if it is open.
#[cfg(target_os = "macos")]
pub fn close() {
    unsafe { flint_quicklook_close() };
}

/// Returns true when a preview panel is currently visible.
#[cfg(target_os = "macos")]
pub fn is_open() -> bool {
    // SAFETY: called only on macOS where the symbol exists.
    #[allow(unused_unsafe)]
    unsafe {
        flint_quicklook_is_open()
    }
}

// ── Stub implementations for non-macOS platforms ───────────────────────────

#[cfg(not(target_os = "macos"))]
pub fn open(_path: &std::path::Path) {}
#[cfg(not(target_os = "macos"))]
pub fn close() {}
#[cfg(not(target_os = "macos"))]
pub fn is_open() -> bool {
    false
}
