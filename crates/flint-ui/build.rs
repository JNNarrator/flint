//! Compile the tiny Objective-C guard for the macOS 27 touch bar finder bug.
//!
//! The guard wraps `-[_NSTouchBarFinderObservation invalidate]` in
//! `@try/@catch`: removeObserver on an unregistered observation raises
//! NSRangeException out of AppKit and aborts the process. Only macOS has
//! AppKit, so the other platforms get no build step.

fn main() {
    #[cfg(target_os = "macos")]
    {
        println!("cargo:rerun-if-changed=src/touchbar_guard.m");
        cc::Build::new()
            .file("src/touchbar_guard.m")
            .flag_if_supported("-fobjc-exceptions")
            .compile("flint_touchbar_guard");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
