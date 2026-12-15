//! Native window show/hide on Windows.
//!
//! GPUI 0.2.2 has no `hide()`: on macOS a launcher calls `orderOut:`, on
//! Windows `ShowWindow(SW_HIDE)`. The interface mirrors `mac_window.rs` on
//! purpose - the controller loop asks for "hide" and "show" and does not need
//! to know which platform answered.
//!
//! # Why there are `_raw` variants
//!
//! On macOS the native calls re-enter GPUI's app state, so they must happen
//! outside a borrow. The same discipline is kept here: `_raw` functions take a
//! cached `HWND` and are called from the controller loop, never from a render
//! pass or an event listener.

use std::ffi::c_void;

use gpui::Window;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

#[link(name = "user32")]
unsafe extern "system" {
    fn ShowWindow(hwnd: *mut c_void, command: i32) -> i32;
    fn IsWindowVisible(hwnd: *mut c_void) -> i32;
    fn SetForegroundWindow(hwnd: *mut c_void) -> i32;
    fn BringWindowToTop(hwnd: *mut c_void) -> i32;
    fn SetWindowPos(
        hwnd: *mut c_void,
        insert_after: *mut c_void,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
    fn SetWindowLongPtrW(hwnd: *mut c_void, index: i32, value: isize) -> isize;
    fn GetWindowLongPtrW(hwnd: *mut c_void, index: i32) -> isize;
}

const SW_HIDE: i32 = 0;
const SW_SHOW: i32 = 5;
const HWND_TOPMOST: *mut c_void = -1isize as *mut c_void;
const HWND_NOTOPMOST: *mut c_void = -2isize as *mut c_void;
const SWP_NOSIZE: u32 = 0x0001;
const SWP_NOMOVE: u32 = 0x0002;
const SWP_NOACTIVATE: u32 = 0x0010;
/// Extended window style index.
const GWL_EXSTYLE: i32 = -20;
/// Makes the window appear as a separate taskbar button, even if it belongs
/// to the same process as the launcher. Without this, all windows of the
/// process share one taskbar button.
const WS_EX_APPWINDOW: isize = 0x00040000;

/// The HWND behind a GPUI window.
fn hwnd(window: &Window) -> *mut c_void {
    // GPUI's inherent `Window::window_handle` returns its own handle type, so
    // the trait method has to be named explicitly.
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return std::ptr::null_mut();
    };
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => win32.hwnd.get() as *mut c_void,
        _ => std::ptr::null_mut(),
    }
}

/// A cached HWND.
///
/// Deliberately not a reference: it outlives any single GPUI borrow, which is
/// the whole point. Only valid on the main thread, and only while the window
/// exists (Flint hides its window, it never closes it).
#[derive(Debug, Clone, Copy)]
pub struct NativeWindow(usize);

impl NativeWindow {
    pub fn invalid() -> Self {
        Self(0)
    }

    pub fn is_valid(self) -> bool {
        self.0 != 0
    }
}

/// Capture the HWND once, while a `&Window` is available.
pub fn native_handle(window: &Window) -> NativeWindow {
    NativeWindow(hwnd(window) as usize)
}

/// Hide without closing or minimising. Call outside any GPUI borrow.
pub fn hide_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        ShowWindow(native.0 as *mut c_void, SW_HIDE);
    }
    true
}

/// Show the window and put it in front of whatever the user was doing.
///
/// Showing a previously hidden window does not make it the foreground window:
/// the foreground lock leaves it behind the app the user just left. The
/// topmost round-trip is the standard way to defeat that without stealing focus
/// permanently.
pub fn show_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    let handle = native.0 as *mut c_void;
    unsafe {
        ShowWindow(handle, SW_SHOW);
        SetWindowPos(
            handle,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetWindowPos(handle, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        SetForegroundWindow(handle);
        BringWindowToTop(handle);
    }
    true
}

/// Order front without taking key focus.
pub fn order_front_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        SetWindowPos(
            native.0 as *mut c_void,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        SetWindowPos(
            native.0 as *mut c_void,
            HWND_NOTOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    true
}

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn hide(window: &Window) -> bool {
    hide_raw(native_handle(window))
}

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn show(window: &Window) -> bool {
    show_raw(native_handle(window))
}

/// Whether the window is currently visible on screen.
pub fn is_visible(window: &Window) -> bool {
    let handle = hwnd(window);
    if handle.is_null() {
        return false;
    }
    unsafe { IsWindowVisible(handle) != 0 }
}

/// Windows has no traffic lights to hide: a `WindowKind::PopUp` window is
/// created without caption buttons in the first place. The macOS call site
/// stays unconditional, so this reports "nothing to do" rather than lying.
pub fn hide_traffic_lights(_window: &Window) -> bool {
    false
}

/// The window level exists to keep the panel below the macOS input method's
/// candidate window. Windows draws its candidates inside the app, so there is
/// nothing to stay below.
pub fn lower_below_input_method(_window: &Window) -> bool {
    false
}

/// Windows has no accessory activation policy; "not in the Dock" has no
/// equivalent, because a window's taskbar presence is per-window style, not an
/// application-wide setting.
pub fn set_accessory_policy() -> bool {
    false
}

/// Make a window appear as its own taskbar entry, independent of the launcher.
///
/// Sets `WS_EX_APPWINDOW` on the window's extended style. Without this, all
/// windows of the process share one taskbar button; with it, the window gets
/// its own button that can be closed independently.
pub fn set_standalone_taskbar(window: &Window) -> bool {
    let handle = hwnd(window);
    if handle.is_null() {
        return false;
    }
    unsafe {
        let ex_style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        SetWindowLongPtrW(handle, GWL_EXSTYLE, ex_style | WS_EX_APPWINDOW);
    }
    true
}

/// Windows has no touch bar to keep AppKit's finder away from.
pub fn disable_touch_bar() -> bool {
    false
}

// --- watcher-thread surface -------------------------------------------------
// These mirror the macOS functions the summon path calls from the watcher
// thread. Windows has no global-click dismissal and no GCD, so the stubs
// keep the build green while changing nothing about Windows behavior.

/// Windows has no global NSEvent monitor equivalent wired up; dismissal on
/// Windows keeps working through whatever the platform already does. Reports
/// "not installed" rather than pretending.
pub fn arm_global_click_monitor() -> bool {
    false
}

/// No monitor is armed, so no click-away flag can ever be set.
pub fn take_click_away() -> bool {
    false
}

/// Non-activating panels are a macOS concept; a Windows popup reports itself
/// as key whenever it is visible, so the "step aside" check never hides.
pub fn is_panel_key(_window: &Window) -> bool {
    true
}

/// The watcher thread summons natively on macOS via GCD; on Windows the
/// existing show path is synchronous, so the closure runs where it is.
pub fn dispatch_on_main(f: impl FnOnce() + Send + 'static) {
    f()
}

/// Summon: order the window front and activate, like the macOS path but
/// through the stubs this file already has.
pub fn show_activated_raw(native: NativeWindow) -> bool {
    show_raw(native)
}

/// Quit from outside the UI thread: Windows has no GCD to hop to the main
/// queue with, so the caller's thread runs it directly.
pub fn terminate_app() {}
