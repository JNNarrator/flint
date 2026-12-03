//! Native window show/hide.
//!
//! GPUI 0.2.2 has no `hide()`: `Window` exposes `minimize_window()` (which
//! miniaturises into the Dock) but a launcher needs the window to disappear
//! entirely. That is `orderOut:` on the NSWindow, and there is no way around
//! reaching for objc here.
//!
//! This is the one place where platform code leaks into the UI crate. It is
//! kept to a single module with a narrow interface so that swapping the shell
//! means rewriting this file and nothing else.

use gpui::Window;
use objc2::msg_send;
use objc2::runtime::AnyObject;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

/// The NSWindow backing a GPUI window.
///
/// GPUI hands out the AppKit *view*; the window is one message away. Returns
/// null when the handle is not AppKit (another platform) or the view has no
/// window yet.
fn ns_window(window: &Window) -> *mut AnyObject {
    // GPUI's inherent `Window::window_handle` returns its own handle type, so
    // the trait method has to be named explicitly.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return std::ptr::null_mut();
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return std::ptr::null_mut();
    };
    let view = appkit.ns_view.as_ptr() as *mut AnyObject;
    unsafe {
        let ns_window: *mut AnyObject = msg_send![view, window];
        ns_window
    }
}

/// Hide the window without closing or minimising it.
pub fn hide(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe {
        let _: () = msg_send![native, orderOut: std::ptr::null_mut::<AnyObject>()];
    }
    true
}

/// Bring the window back and make it key.
pub fn show(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe {
        let _: () = msg_send![native, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
    }
    true
}

/// Hide the close / minimise / zoom buttons.
///
/// A launcher is a transient panel, not a document window: Alfred, Raycast and
/// Spotlight all ship without traffic lights, and the reason is not laziness.
/// The window's lifetime is managed by the hotkey and Escape, so the buttons are
/// redundant controls occupying the most valuable strip of the panel - the left
/// edge of the search field.
///
/// GPUI positions these buttons with `setFrame` on the same three
/// `standardWindowButton:` objects, so hiding them is the same call with
/// `setHidden:`.
pub fn hide_traffic_lights(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    const BUTTONS: [isize; 3] = [
        0, // NSWindowCloseButton
        1, // NSWindowMiniaturizeButton
        2, // NSWindowZoomButton
    ];
    unsafe {
        for which in BUTTONS {
            let button: *mut AnyObject = msg_send![native, standardWindowButton: which];
            if button.is_null() {
                continue;
            }
            let _: () = msg_send![button, setHidden: true];
        }
    }
    true
}

/// Run as an accessory app: no Dock icon, no app switcher entry.
///
/// `LSUIElement` in Info.plist asks for this, but GPUI overrides it by calling
/// `setActivationPolicy(NSApplicationActivationPolicyRegular)` during startup.
/// A launcher that sits in the Dock and the app switcher is in the way, so the
/// policy is set again after the app has initialised.
///
/// `NSApplicationActivationPolicyAccessory = 1`.
pub fn set_accessory_policy() -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let ok: bool = msg_send![app, setActivationPolicy: 1isize];
        ok
    }
}

/// Whether the window is currently ordered in (visible on screen).
pub fn is_visible(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe { msg_send![native, isVisible] }
}
