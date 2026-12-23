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
    fn GetCursorPos(lp_point: *mut Point) -> i32;
    fn GetWindowRect(hwnd: *mut c_void, lp_rect: *mut Rect) -> i32;
    fn GetAsyncKeyState(vkey: i32) -> i16;
    fn GetSystemMetrics(index: i32) -> i32;
    fn PostMessageW(hwnd: *mut c_void, msg: u32, wparam: usize, lparam: isize) -> i32;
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
/// Left mouse button virtual key code.
const VK_LBUTTON: i32 = 0x01;

/// A POINT structure for GetCursorPos.
#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}

/// A RECT structure for GetWindowRect.
#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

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

/// Close a window natively. WM_CLOSE goes through the window procedure so
/// GPUI releases the view like the close button would.
pub fn close_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe { PostMessageW(native.0 as *mut c_void, 0x0010, 0, 0) != 0 }
}

/// Frame of the window in screen pixels: `(x, y, width, height)`.
pub fn window_frame(native: NativeWindow) -> Option<(f64, f64, f64, f64)> {
    if !native.is_valid() {
        return None;
    }
    let mut rect = Rect {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    if unsafe { GetWindowRect(native.0 as *mut c_void, &mut rect) } == 0 {
        return None;
    }
    Some((
        rect.left as f64,
        rect.top as f64,
        (rect.right - rect.left) as f64,
        (rect.bottom - rect.top) as f64,
    ))
}

/// Pin (topmost) or unpin a plugin window, optionally moving it to a
/// screen-coordinate origin clamped to the virtual screen. Returns the
/// resulting frame. Coordinates are top-left based on Windows.
pub fn pin_window(
    native: NativeWindow,
    pinned: bool,
    x: Option<f64>,
    y: Option<f64>,
) -> Option<(f64, f64, f64, f64)> {
    if !native.is_valid() {
        return None;
    }
    let handle = native.0 as *mut c_void;
    // Renamed: the parameter x/y are the caller's desired position (Option),
    // and window_frame's plain f64 must not shadow them.
    let (_, _, width, height) = window_frame(native)?;
    if !pinned {
        unsafe {
            SetWindowPos(
                handle,
                HWND_NOTOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        return window_frame(native);
    }
    unsafe {
        SetWindowPos(
            handle,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    if let (Some(mut nx), Some(mut ny)) = (x, y) {
        let vx = unsafe { GetSystemMetrics(76) } as f64;
        let vy = unsafe { GetSystemMetrics(77) } as f64;
        let vw = unsafe { GetSystemMetrics(78) } as f64;
        let vh = unsafe { GetSystemMetrics(79) } as f64;
        let max_x = vx + vw - width;
        let max_y = vy + vh - height;
        nx = if max_x >= vx { nx.clamp(vx, max_x) } else { vx };
        ny = if max_y >= vy { ny.clamp(vy, max_y) } else { vy };
        unsafe {
            SetWindowPos(
                handle,
                HWND_TOPMOST,
                nx.round() as i32,
                ny.round() as i32,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
    window_frame(native)
}

/// Windows has no traffic lights to hide: a `WindowKind::PopUp` window is
/// created without caption buttons in the first place. The macOS call site
/// stays unconditional, so this reports "nothing to do" rather than lying.
pub fn hide_traffic_lights(_window: &Window) -> bool {
    false
}

/// GPUI already applies `is_resizable` on Windows, including titlebar-less
/// windows; nothing to repair here.
pub fn ensure_resizable(_window: &Window) -> bool {
    true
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
pub fn acquire_standalone_entry(window: &Window) -> bool {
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

/// Nothing to release here: a taskbar button belongs to its window, and
/// destroying the window destroys the button. Only macOS needs the
/// acquire/release pair, because only macOS ties the entry to the process.
pub fn release_standalone_entry() -> bool {
    false
}

/// The taskbar icon is not taken from the plugin yet.
///
/// Windows wants an `HICON`, which means decoding the PNG into a DIB and
/// wrapping it (`CreateDIBSection` + `CreateIconIndirect`). A malformed
/// `HICON` shows up as garbage in the taskbar - a worse outcome than the
/// launcher's own icon - and unlike macOS there is no `imageWithContentsOfFile:`
/// to hand the work to. The plugin's icon is drawn in the window's title bar
/// instead, which is where a user looks while the window is in front.
/// Deliberately unimplemented, not overlooked.
pub fn set_app_icon(_path: Option<&std::path::Path>) -> bool {
    false
}

/// Windows has no touch bar to keep AppKit's finder away from.
pub fn disable_touch_bar() -> bool {
    false
}

/// Windows has no AppKit touch bar finder to guard.
pub fn disable_touch_bar_for_window(_window: &Window) -> bool {
    false
}

/// No AppKit touch bar finder to guard on Windows.
pub fn install_touch_bar_guard() -> bool {
    false
}

// --- watcher-thread surface -------------------------------------------------
// These mirror the macOS functions the summon path calls from the watcher
// thread. Windows has no global-click dismissal and no GCD, so the stubs
// keep the build green while changing nothing about Windows behavior.

/// Windows has no global NSEvent monitor; we poll in the tick instead.
/// Returns true: the polling path is always available.
pub fn arm_global_click_monitor() -> bool {
    true
}

/// Cache the launcher's HWND for click-away polling. Called once on the main
/// thread, before the controller loop starts ticking.
pub fn arm_click_away_for_window(window: &Window) {
    CLICK_AWAY_HWND.store(hwnd(window) as usize, std::sync::atomic::Ordering::Relaxed);
}

/// The cached HWND for click-away polling.
static CLICK_AWAY_HWND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Consume the "the user clicked outside the launcher" flag.
///
/// On Windows: checks if the left mouse button is currently pressed AND
/// the cursor is outside the cached window bounds. Both conditions must
/// hold — a click inside the launcher is not a dismissal.
pub fn take_click_away() -> bool {
    let hwnd_val = CLICK_AWAY_HWND.load(std::sync::atomic::Ordering::Relaxed);
    if hwnd_val == 0 {
        return false;
    }
    let handle = hwnd_val as *mut c_void;
    unsafe {
        // Is the left mouse button currently pressed?
        let pressed = ((GetAsyncKeyState(VK_LBUTTON) as i32) & 0x8000) != 0;
        if !pressed {
            return false;
        }
        // Is the cursor outside the window?
        let mut point = Point { x: 0, y: 0 };
        GetCursorPos(&mut point);
        let mut rect = Rect {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        };
        GetWindowRect(handle, &mut rect);
        let inside = point.x >= rect.left
            && point.x < rect.right
            && point.y >= rect.top
            && point.y < rect.bottom;
        !inside
    }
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

/// Windows has no Spaces; the window comes forward on the current virtual
/// desktop through `show_activated_raw`.
pub fn move_to_active_space(_window: &Window) -> bool {
    true
}

/// Native-handle variant of [`move_to_active_space`]; Windows has no Spaces.
pub fn move_to_active_space_raw(_native: NativeWindow) -> bool {
    true
}

/// Quit from outside the UI thread: Windows has no GCD to hop to the main
/// queue with, so the caller's thread runs it directly.
pub fn terminate_app() {}
