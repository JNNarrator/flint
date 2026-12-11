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
//!
//! # Why there are `_raw` variants
//!
//! `orderOut:` and `makeKeyAndOrderFront:` fire NSWindow delegate callbacks
//! *synchronously*. GPUI installs those callbacks, and they re-enter the app
//! state - so calling these methods while GPUI holds a borrow (inside a
//! `window.update`, a render, or an event listener) panics with
//! "RefCell already borrowed".
//!
//! The `_raw` functions take a cached `NativeWindow` and are meant to be called
//! from a task that is *not* inside a borrow. `NativeWindow` is only valid on
//! the main thread, which is where GPUI runs its foreground executor.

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

/// A cached NSWindow pointer.
///
/// Deliberately not a reference: it outlives any single GPUI borrow, which is
/// the whole point. Only valid on the main thread, and only while the window
/// exists (Flint never closes its window, it hides it).
#[derive(Debug, Clone, Copy)]
pub struct NativeWindow(usize);

impl NativeWindow {
    /// Placeholder used before the window exists.
    pub fn invalid() -> Self {
        Self(0)
    }

    pub fn is_valid(self) -> bool {
        self.0 != 0
    }
}

/// Capture the NSWindow once, while a `&Window` is available.
pub fn native_handle(window: &Window) -> NativeWindow {
    NativeWindow(ns_window(window) as usize)
}

/// Hide without closing or minimising. Call outside any GPUI borrow.
pub fn hide_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let _: () =
            msg_send![native.0 as *mut AnyObject, orderOut: std::ptr::null_mut::<AnyObject>()];
    }
    true
}

/// Order the window back in. Call outside any GPUI borrow.
pub fn show_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let _: () = msg_send![
            native.0 as *mut AnyObject,
            makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()
        ];
    }
    true
}

/// Order front without taking key focus - used before the app itself is
/// activated, to avoid an activation round-trip.
pub fn order_front_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let _: () = msg_send![
            native.0 as *mut AnyObject,
            orderFront: std::ptr::null_mut::<AnyObject>()
        ];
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

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn hide(window: &Window) -> bool {
    hide_raw(native_handle(window))
}

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn show(window: &Window) -> bool {
    show_raw(native_handle(window))
}

/// Whether the window is currently ordered in (visible on screen).
pub fn is_visible(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe { msg_send![native, isVisible] }
}

/// Put the panel above ordinary windows but **below the input method**.
///
/// GPUI opens a `PopUp` window at level 101, which is high enough to sit on
/// top of everything - including the candidate window macOS draws at level 20
/// when you type Chinese. The candidates were positioned correctly and then
/// covered by the panel.
///
/// 8 is `NSModalPanelWindowLevel`: above normal windows, below the candidates.
pub fn lower_below_input_method(window: &Window) -> bool {
    unsafe {
        let native = native_handle(window);
        if !native.is_valid() {
            return false;
        }
        let _: () = msg_send![native.0 as *mut AnyObject, setLevel: 8isize];
        true
    }
}

/// Whether the window is currently occluded (covered, minimised, or on another
/// Space). `isVisible` stays true in all of those - AppKit keeps the window
/// ordered in - so dismissal has to ask the occlusion state, which is what
/// `observe_window_visibility` delivers and what this reads directly.
pub fn is_occluded(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return true;
    }
    unsafe {
        // NSWindowOcclusionStateVisible is 2 (1 << 1); anything else means
        // the window is not actually on screen.
        let state: u64 = msg_send![native, occlusionState];
        state & 2 == 0
    }
}

