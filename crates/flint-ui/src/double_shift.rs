//! Double-tap Shift to summon the launcher.
//!
//! Raycast and Alfred both offer this because it costs the user no dedicated
//! key: Shift alone does nothing, so pressing it twice is a free gesture.
//!
//! # Why a keyboard hook
//!
//! `RegisterHotKey` cannot express "the same modifier twice". The only way to
//! see a bare Shift press system-wide is a low-level keyboard hook
//! (`WH_KEYBOARD_LL`), which is installed on a thread with its own message
//! loop and never blocks the UI thread.
//!
//! Trade-off, recorded deliberately: a low-level hook is the same class of
//! mechanism some anti-virus products watch, and the macOS side of this project
//! avoided `CGEventTap` for exactly that reason. It is used here only because
//! the alternative is not having the feature at all, and the hook is passive:
//! it reads two virtual-key codes and forwards every event untouched.

use std::time::{Duration, Instant};

/// How close together the two taps have to be.
///
/// 400 ms is the same window Raycast uses. Shorter and a deliberate double-tap
/// misses; longer and typing "Shift, pause, Shift" fires by accident.
pub const TAP_WINDOW: Duration = Duration::from_millis(400);

/// The timing rule, isolated from the OS so it can be tested.
#[derive(Debug, Default)]
pub struct DoubleTap {
    last: Option<Instant>,
    down: bool,
}

impl DoubleTap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one key-down transition. Returns true when this press completes a
    /// double tap.
    ///
    /// Auto-repeat is ignored: holding Shift produces a stream of key-downs,
    /// and without the `down` guard that stream would fire the launcher
    /// immediately.
    pub fn press(&mut self, now: Instant) -> bool {
        if self.down {
            return false;
        }
        self.down = true;
        let fire = self
            .last
            .is_some_and(|last| now.duration_since(last) <= TAP_WINDOW);
        // Consume the pair: a third tap starts a new sequence rather than
        // firing again.
        self.last = if fire { None } else { Some(now) };
        fire
    }

    pub fn release(&mut self) {
        self.down = false;
    }

    /// Any other key cancels the gesture: the user was typing, not tapping.
    pub fn cancel(&mut self) {
        self.last = None;
    }
}

/// Install the listener. Returns false when the platform cannot provide one.
///
/// The callback runs on the hook thread, so it must be cheap and non-blocking:
/// the caller only pushes a message onto a channel.
pub fn start(on_summon: impl Fn() + Send + 'static) -> bool {
    imp::start(Box::new(on_summon))
}

#[cfg(windows)]
mod imp {
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};

    use super::DoubleTap;

    type Handle = *mut c_void;

    const WH_KEYBOARD_LL: i32 = 13;
    const WM_KEYDOWN: usize = 0x0100;
    const WM_KEYUP: usize = 0x0101;
    const WM_SYSKEYDOWN: usize = 0x0104;
    const WM_SYSKEYUP: usize = 0x0105;
    const VK_SHIFT: u32 = 0x10;
    const VK_LSHIFT: u32 = 0xA0;
    const VK_RSHIFT: u32 = 0xA1;

    #[repr(C)]
    struct KbdLlHookStruct {
        vk_code: u32,
        scan_code: u32,
        flags: u32,
        time: u32,
        extra_info: usize,
    }

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: Handle,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
        private: u32,
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn SetWindowsHookExW(
            id_hook: i32,
            callback: Option<unsafe extern "system" fn(i32, usize, isize) -> isize>,
            module: Handle,
            thread_id: u32,
        ) -> Handle;
        fn CallNextHookEx(hook: Handle, code: i32, wparam: usize, lparam: isize) -> isize;
        fn UnhookWindowsHookEx(hook: Handle) -> i32;
        fn GetMessageW(msg: *mut Msg, hwnd: Handle, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetModuleHandleW(name: *const u16) -> Handle;
    }

    struct HookState {
        tap: DoubleTap,
        on_summon: Box<dyn Fn() + Send>,
    }

    // The hook callback has no user-data parameter, so the state lives here.
    static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

    unsafe extern "system" fn hook_proc(code: i32, wparam: usize, lparam: isize) -> isize {
        if code >= 0 && lparam != 0 {
            // SAFETY: the system guarantees a KBDLLHOOKSTRUCT for WH_KEYBOARD_LL.
            let info = unsafe { &*(lparam as *const KbdLlHookStruct) };
            let vk = info.vk_code;
            let is_shift = vk == VK_SHIFT || vk == VK_LSHIFT || vk == VK_RSHIFT;
            let down = wparam == WM_KEYDOWN || wparam == WM_SYSKEYDOWN;
            let up = wparam == WM_KEYUP || wparam == WM_SYSKEYUP;

            let mut fire = false;
            if let Some(state) = STATE.get() {
                if let Ok(mut state) = state.lock() {
                    if is_shift {
                        if down {
                            fire = state.tap.press(std::time::Instant::now());
                        } else if up {
                            state.tap.release();
                        }
                    } else if down {
                        state.tap.cancel();
                    }
                }
                if fire {
                    // Fire outside the lock: the callback pushes onto a channel,
                    // but holding a lock across arbitrary code is how hook
                    // threads deadlock.
                    if let Ok(state) = state.lock() {
                        (state.on_summon)();
                    }
                }
            }
        }
        unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
    }

    pub fn start(on_summon: Box<dyn Fn() + Send>) -> bool {
        if STATE
            .set(Mutex::new(HookState {
                tap: DoubleTap::new(),
                on_summon,
            }))
            .is_err()
        {
            return false;
        }

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();
        std::thread::Builder::new()
            .name("flint-double-shift".to_string())
            .spawn(move || unsafe {
                let module = GetModuleHandleW(std::ptr::null());
                let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), module, 0);
                if hook.is_null() {
                    let _ = ready_tx.send(false);
                    return;
                }
                let _ = ready_tx.send(true);
                // Low-level hooks are dispatched by the installing thread's
                // message loop; without this pump the callback never runs.
                let mut msg: Msg = std::mem::zeroed();
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                UnhookWindowsHookEx(hook);
            })
            .ok();

        ready_rx
            .recv_timeout(std::time::Duration::from_secs(2))
            .unwrap_or(false)
    }
}

#[cfg(not(windows))]
mod imp {
    /// macOS needs Accessibility permission to observe a bare modifier press
    /// system-wide (CGEventTap or a global NSEvent monitor). This project's
    /// promise is that the launcher works without that permission, so the
    /// gesture is reported as unavailable rather than silently doing nothing.
    pub fn start(_on_summon: Box<dyn Fn() + Send>) -> bool {
        tracing::warn!(
            target: "flint",
            "double-Shift is not available on this platform yet: it needs Accessibility permission, which Flint does not ask for"
        );
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_quick_taps_fire() {
        let base = Instant::now();
        let mut tap = DoubleTap::new();
        assert!(!tap.press(base));
        tap.release();
        assert!(tap.press(base + Duration::from_millis(120)));
    }

    #[test]
    fn slow_taps_do_not_fire() {
        let base = Instant::now();
        let mut tap = DoubleTap::new();
        assert!(!tap.press(base));
        tap.release();
        assert!(!tap.press(base + Duration::from_millis(900)));
    }

    #[test]
    fn holding_shift_does_not_fire() {
        // Auto-repeat arrives as key-downs without a key-up in between.
        let base = Instant::now();
        let mut tap = DoubleTap::new();
        assert!(!tap.press(base));
        assert!(!tap.press(base + Duration::from_millis(30)));
        assert!(!tap.press(base + Duration::from_millis(60)));
    }

    #[test]
    fn a_third_tap_starts_over() {
        let base = Instant::now();
        let mut tap = DoubleTap::new();
        assert!(!tap.press(base));
        tap.release();
        assert!(tap.press(base + Duration::from_millis(100)));
        tap.release();
        // The pair was consumed, so a third quick tap is the first of a new one.
        assert!(!tap.press(base + Duration::from_millis(150)));
    }

    #[test]
    fn another_key_cancels_the_gesture() {
        let base = Instant::now();
        let mut tap = DoubleTap::new();
        assert!(!tap.press(base));
        tap.release();
        tap.cancel();
        assert!(!tap.press(base + Duration::from_millis(80)));
    }
}
