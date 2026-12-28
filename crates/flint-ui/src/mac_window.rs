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
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, msg_send};
use objc2_app_kit::{NSEvent, NSScreen, NSWindowCollectionBehavior, NSWindowStyleMask};
use objc2_foundation::{NSPoint, NSRect};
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

/// Drop any IME composition the platform still has marked on this window.
///
/// Hiding an `NSPanel` with `orderOut:` does not resign its first responder, so
/// the input context can keep a preedit that the next summon would type into.
/// Called by the controller after the Input has committed its own state.
pub fn discard_marked_text(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let window = native.0 as *mut AnyObject;
        let view: *mut AnyObject = msg_send![window, contentView];
        if view.is_null() {
            return false;
        }
        let input_context: *mut AnyObject = msg_send![view, inputContext];
        if input_context.is_null() {
            return false;
        }
        let _: () = msg_send![input_context, discardMarkedText];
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

/// Close a window natively, going through GPUI's swizzled `close:` so the
/// view is dropped and the launcher's strip forgets it. Main thread only.
pub fn close_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let _: () = msg_send![native.0 as *mut AnyObject, close];
    }
    true
}

/// Frame of the window in AppKit screen coordinates: `(x, y, width, height)`.
pub fn window_frame(native: NativeWindow) -> Option<(f64, f64, f64, f64)> {
    if !native.is_valid() {
        return None;
    }
    unsafe {
        let frame: NSRect = msg_send![native.0 as *mut AnyObject, frame];
        Some((
            frame.origin.x,
            frame.origin.y,
            frame.size.width,
            frame.size.height,
        ))
    }
}

/// The mouse position in GPUI's window coordinate space: origin at the primary
/// screen's top-left, y increasing downward, in points. AppKit reports the
/// mouse from the primary screen's bottom-left with y up, so flip it here.
pub fn mouse_in_gpui_space() -> Option<(f64, f64)> {
    let point = NSEvent::mouseLocation();
    let mtm = MainThreadMarker::new()?;
    let screen = NSScreen::mainScreen(mtm)?;
    let main_height = screen.frame().size.height;
    Some((point.x, main_height - point.y))
}

/// Move the panel so its top-left sits at GPUI `(x, y)`. GPUI's origin is the
/// primary screen's top-left with y down; AppKit's is bottom-left with y up, so
/// convert with the primary screen height and the window height. Main thread
/// only.
pub fn move_panel_to_gpui(native: NativeWindow, x: f64, y: f64, window_height: f64) -> bool {
    if !native.is_valid() {
        return false;
    }
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(screen) = NSScreen::mainScreen(mtm) else {
        return false;
    };
    let main_height = screen.frame().size.height;
    let origin = NSPoint::new(x, main_height - (y + window_height));
    unsafe {
        let window = native.0 as *mut AnyObject;
        let _: () = msg_send![window, setFrameOrigin: origin];
    }
    true
}

/// Pin (float above normal windows) or unpin a plugin window, optionally
/// moving it to a screen-coordinate origin clamped to the visible screen
/// area. Returns the resulting frame. Main thread only.
pub fn pin_window(
    native: NativeWindow,
    pinned: bool,
    x: Option<f64>,
    y: Option<f64>,
) -> Option<(f64, f64, f64, f64)> {
    if !native.is_valid() {
        return None;
    }
    unsafe {
        let window = native.0 as *mut AnyObject;
        // NSFloatingWindowLevel = 3; NSNormalWindowLevel = 0.
        let level: isize = if pinned { 3 } else { 0 };
        let _: () = msg_send![window, setLevel: level];
        if let (Some(mut x), Some(mut y)) = (x, y) {
            let frame: NSRect = msg_send![window, frame];
            let mut screen: *mut AnyObject = msg_send![window, screen];
            if screen.is_null() {
                screen = msg_send![objc2::class!(NSScreen), mainScreen];
            }
            if !screen.is_null() {
                let visible: NSRect = msg_send![screen, visibleFrame];
                let min_x = visible.origin.x;
                let min_y = visible.origin.y;
                let max_x = min_x + visible.size.width - frame.size.width;
                let max_y = min_y + visible.size.height - frame.size.height;
                x = if max_x >= min_x {
                    x.clamp(min_x, max_x)
                } else {
                    min_x
                };
                y = if max_y >= min_y {
                    y.clamp(min_y, max_y)
                } else {
                    min_y
                };
            }
            let origin = NSPoint::new(x, y);
            let _: () = msg_send![window, setFrameOrigin: origin];
        }
        window_frame(native)
    }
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

/// Make a window resizable by the user.
///
/// GPUI 0.3.0 can drop `NSWindowStyleMask::Resizable` when it creates a
/// titlebar-less window, even though `WindowOptions::is_resizable` is true.
/// The window still resizes programmatically, but AppKit gives no edge/corner
/// resize handles, so the user cannot drag it larger or smaller. Add the
/// missing style bit back.
pub fn ensure_resizable(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe {
        let mask: NSWindowStyleMask = msg_send![native, styleMask];
        let _: () = msg_send![native, setStyleMask: mask | NSWindowStyleMask::Resizable];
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
    set_activation_policy(ACCESSORY)
}

/// `NSApplicationActivationPolicyAccessory`.
const ACCESSORY: isize = 1;

/// `setActivationPolicy:` with a name for the value.
///
/// AppKit refuses the change while the app is still starting up, which is
/// why the return value is reported rather than assumed.
fn set_activation_policy(policy: isize) -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let ok: bool = msg_send![app, setActivationPolicy: policy];
        ok
    }
}

/// Keep AppKit's NSTouchBarFinder out of the way.
///
/// macOS 27's touch bar finder registers KVO on the app's window state and
/// crashes (`_NSTouchBarFinderObservation invalidate` → removeObserver on an
/// unregistered path → abort) when a window activation churns that state -
/// every summon of the launcher was a coin flip on this system bug. An
/// accessory launcher has no touch bar by construction, so the app states
/// that plainly and the finder has nothing to observe.
pub fn disable_touch_bar() -> bool {
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        if app.is_null() {
            return false;
        }
        let _: () = msg_send![app, setTouchBar: std::ptr::null_mut::<AnyObject>()];
        true
    }
}

/// The same, on one window: the finder observes per-window state too, and a
/// plugin window created after the app-level disable still wakes it. Called
/// from a plugin window's build callback, where a `&Window` is in hand.
pub fn disable_touch_bar_for_window(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe {
        let _: () = msg_send![native, setTouchBar: std::ptr::null_mut::<AnyObject>()];
        true
    }
}

/// Swallow the touch bar finder's KVO exception at the one call site that
/// raises it (macOS 27 bug).
///
/// Closing or activating a window can make `_NSTouchBarFinderObservation
/// -invalidate` call `removeObserver:forKeyPath:` for an observer that is no
/// longer registered; AppKit does not catch the NSRangeException and the
/// process aborts. `touchbar_guard.m` wraps that method in `@try/@catch`.
/// Returns false when the private class is absent (no-op on other versions).
pub fn install_touch_bar_guard() -> bool {
    unsafe extern "C" {
        fn flint_install_touchbar_guard() -> i32;
    }
    unsafe { flint_install_touchbar_guard() != 0 }
}

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn hide(window: &Window) -> bool {
    hide_raw(native_handle(window))
}

/// Convenience for call sites that hold a `&Window` outside a borrow.
pub fn show(window: &Window) -> bool {
    show_raw(native_handle(window))
}

/// Whether the launcher panel is the application's key window. It resigns
/// key to a plugin window the moment one opens (same app), which is the
/// reliable "the launcher must now step aside" signal.
pub fn is_panel_key(window: &Window) -> bool {
    let native = ns_window(window);
    if native.is_null() {
        return false;
    }
    unsafe { msg_send![native, isKeyWindow] }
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

/// Whether the window is the key window *and* its application is frontmost.
///
/// This is the click-away signal: when the user clicks another app's window
/// or the desktop, the panel resigns key and the app deactivates. It is what
/// `observe_window_activation` used to deliver (through a task that never
/// runs in this gpui build), read directly instead.
///
/// Deliberately NOT the occlusion state: a panel merely covered by another
/// window is not a dismissal - at launch the panel can sit under a fullscreen
/// app, and occlusion-based polling would hide it before the user ever saw
/// it.
/// Click-away dismissal: a global mouse monitor.
///
/// The panel is a non-activating NSPanel (that is what gpui's PopUp kind
/// builds), so neither key-window state (per-app, and it never resigns while
/// the app is background) nor the frontmost application (unchanged while the
/// user works in the panel) can tell a click away from normal use. The
/// mechanism Spotlight uses is the one that works: watch every mouse-down on
/// the system, and dismiss on any press that is not ours.
///
/// Global monitors only see *other* applications' events - clicks on the
/// launcher itself arrive as ordinary events and never reach the handler, so
/// no hit-testing is needed.
static CLICK_AWAY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Install the system-wide mouse-down monitor. Call once, on the main
/// thread; the monitor is intentionally leaked - it must live as long as the
/// app.
pub fn arm_global_click_monitor() -> bool {
    use std::sync::atomic::Ordering;

    let block: block2::RcBlock<dyn Fn(std::ptr::NonNull<objc2_app_kit::NSEvent>)> =
        block2::RcBlock::new(|_event: std::ptr::NonNull<objc2_app_kit::NSEvent>| {
            CLICK_AWAY.store(true, Ordering::Relaxed);
        });
    {
        use objc2_app_kit::NSEvent;
        // Left and right mouse-downs: either is a deliberate press.
        let mask = objc2_app_kit::NSEventMask::LeftMouseDown
            | objc2_app_kit::NSEventMask::RightMouseDown
            | objc2_app_kit::NSEventMask::OtherMouseDown
            | objc2_app_kit::NSEventMask::KeyDown;
        let monitor = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(mask, &block);
        monitor.is_some() && {
            std::mem::forget(block);
            true
        }
    }
}

/// Consume the "the user pressed the mouse outside the launcher" flag.
pub fn take_click_away() -> bool {
    CLICK_AWAY.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Run a closure on the main queue, asynchronously.
///
/// The controller thread (hotkey, tray, summon watching) may not touch
/// AppKit: those calls belong to the main thread. This hands the closure to
/// GCD's main queue. `Send + 'static` bounds are what GCD requires anyway.
pub fn dispatch_on_main(f: impl FnOnce() + Send + 'static) {
    // On Apple targets libdispatch lives inside libSystem; the main queue
    // is the exported `_dispatch_main_q` object (dispatch_get_main_queue is
    // a header inline, not a symbol - this is how the dispatch2 crate does
    // it too).
    // `_dispatch_main_q` is the queue *object itself*, not a pointer to
    // one: the queue argument is its address. (Reading the static's value
    // hands GCD the object's first field as a queue, which dispatches the
    // block onto garbage and crashes.)
    #[cfg(target_vendor = "apple")]
    unsafe extern "C" {
        static _dispatch_main_q: std::ffi::c_void;
    }
    #[cfg(not(target_vendor = "apple"))]
    unsafe extern "C" {
        fn dispatch_get_main_queue() -> *const std::ffi::c_void;
    }
    unsafe extern "C" {
        fn dispatch_async_f(
            queue: *const std::ffi::c_void,
            context: *mut std::ffi::c_void,
            work: unsafe extern "C" fn(*mut std::ffi::c_void),
        );
    }
    extern "C" fn trampoline(ctx: *mut std::ffi::c_void) {
        // The context points at a Box<Box<dyn FnOnce>>: the outer box is
        // thin (so it survives the `c_void` round-trip), the inner fat box
        // keeps the vtable in memory. Rebuilding the outer box drops the
        // inner one, which runs the closure.
        let inner = unsafe { Box::from_raw(ctx as *mut Box<dyn FnOnce() + Send>) };
        inner();
    }
    let raw =
        Box::into_raw(Box::new(Box::new(f) as Box<dyn FnOnce() + Send>)) as *mut std::ffi::c_void;
    #[cfg(target_vendor = "apple")]
    let queue: *const std::ffi::c_void = std::ptr::addr_of!(_dispatch_main_q);
    #[cfg(not(target_vendor = "apple"))]
    let queue = unsafe { dispatch_get_main_queue() };
    unsafe {
        dispatch_async_f(queue, raw, trampoline);
    }
}

/// Let macOS move this window to whichever Space is active when it is shown.
///
/// Flint runs as an accessory app and creates its plugin windows outside the
/// usual app activation flow. Without this collection behavior a window that
/// was left on another Space stays there when the launcher opens or focuses
/// it, which makes the window look like it never opened at all. Moving to the
/// active Space is deliberate: the user asked for a pin to follow them, not to
/// copy the window onto every Space.
pub fn move_to_active_space_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    unsafe {
        let window = native.0 as *mut AnyObject;
        let behavior: NSWindowCollectionBehavior = msg_send![window, collectionBehavior];
        // CanJoinAllSpaces and MoveToActiveSpace are mutually exclusive in
        // AppKit (it throws NSInternalInconsistencyException). Drop the former
        // if something set it, then move to the active Space.
        let behavior = behavior & !NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::MoveToActiveSpace;
        let _: () = msg_send![window, setCollectionBehavior: behavior];
    }
    true
}

/// Compute the NSWindow pointer into a NativeWindow for the space fix.
pub fn move_to_active_space(window: &Window) -> bool {
    move_to_active_space_raw(native_handle(window))
}

/// Show the window and bring the application to the front - the summon path
/// for when the controller tick is not running (the launcher is hidden and
/// its frame source stopped). Call on the main thread only.
pub fn show_activated_raw(native: NativeWindow) -> bool {
    if !native.is_valid() {
        return false;
    }
    // Do not touch collectionBehavior here: the launcher panel joins every
    // Space (CanJoinAllSpaces), and AppKit throws when a window asks for both
    // that and MoveToActiveSpace. Plugin windows get the behavior applied by
    // the plugin-window focus path instead.
    unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, activateIgnoringOtherApps: true];
        let _: () = msg_send![native.0 as *mut AnyObject, makeKeyAndOrderFront: std::ptr::null_mut::<AnyObject>()];
        let _: () = msg_send![native.0 as *mut AnyObject, orderFrontRegardless];
    }
    true
}

/// Terminate the app from outside the UI thread. Runs on the main queue.
pub fn terminate_app() {
    dispatch_on_main(|| unsafe {
        let app: *mut AnyObject = msg_send![objc2::class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, terminate: std::ptr::null_mut::<AnyObject>()];
    });
}
