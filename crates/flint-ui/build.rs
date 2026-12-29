//! Compile the tiny Objective-C guard for the macOS 27 touch bar finder bug.
//!
//! The guard wraps `-[_NSTouchBarFinderObservation invalidate]` in
//! `@try/@catch`: removeObserver on an unregistered observation raises
//! NSRangeException out of AppKit and aborts the process. Only macOS has
//! AppKit, so the other platforms get no build step.

fn main() {
    // `cc` is a macOS build-dependency, so the block has to stay gated on the
    // *host*: on a Windows runner the crate is not there to name. Inside it,
    // the *target* decides - a build script compiles for the host, so the host
    // gate alone stayed true when cross-compiling to Windows and handed an
    // Objective-C file to a Windows compiler.
    #[cfg(target_os = "macos")]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
            return;
        }
        println!("cargo:rerun-if-changed=src/touchbar_guard.m");
        cc::Build::new()
            .file("src/touchbar_guard.m")
            .flag_if_supported("-fobjc-exceptions")
            .compile("flint_touchbar_guard");
        // Quick Look bridge: Objective-C wrapper around QLPreviewPanel.
        println!("cargo:rerun-if-changed=src/quicklook_bridge.m");
        cc::Build::new()
            .file("src/quicklook_bridge.m")
            .flag_if_supported("-fobjc-exceptions")
            .compile("flint_quicklook_bridge");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=QuickLookUI");
    }
}
