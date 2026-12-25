//! Compile the tiny Objective-C guard for the macOS 27 touch bar finder bug.
//!
//! The guard wraps `-[_NSTouchBarFinderObservation invalidate]` in
//! `@try/@catch`: removeObserver on an unregistered observation raises
//! NSRangeException out of AppKit and aborts the process. Only macOS has
//! AppKit, so the other platforms get no build step.

fn main() {
    // The *target*, not the host: a build script compiles for the host, so
    // `cfg!(target_os = "macos")` stayed true when cross-compiling to Windows
    // and handed an Objective-C file to a Windows compiler.
    let target = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target != "macos" {
        return;
    }
    println!("cargo:rerun-if-changed=src/touchbar_guard.m");
    cc::Build::new()
        .file("src/touchbar_guard.m")
        .flag_if_supported("-fobjc-exceptions")
        .compile("flint_touchbar_guard");
    println!("cargo:rustc-link-lib=framework=Foundation");
}
