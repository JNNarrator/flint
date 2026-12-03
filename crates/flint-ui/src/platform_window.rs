//! Placeholder for platforms without a native hide implementation yet.
//!
//! Windows will need `ShowWindow(SW_HIDE)` / `SW_SHOW`; until there is a machine
//! to test on, these are honest no-ops rather than untested FFI.

use gpui::Window;

pub fn hide(_window: &Window) -> bool {
    false
}

pub fn show(_window: &Window) -> bool {
    false
}

pub fn is_visible(_window: &Window) -> bool {
    true
}

/// Windows will need `ShowWindow`/`SetWindowLong` to drop the caption buttons.
/// A no-op until there is a machine to verify on.
pub fn hide_traffic_lights(_window: &Window) -> bool {
    false
}

/// Windows has no equivalent: a hidden taskbar entry is a per-window style,
/// not an application-wide policy.
pub fn set_accessory_policy() -> bool {
    false
}
