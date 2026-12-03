//! System-wide hotkey.
//!
//! Two things learned the hard way, both encoded here:
//!
//! 1. `GetApplicationEventTarget()` is the *application* event target. It only
//!    delivers to a process that has an NSApplication - which GPUI provides, but
//!    a plain CLI binary does not. That is why the first spike registered
//!    successfully and then never fired.
//! 2. Carbon delivers hotkey events through the main run loop. Blocking the
//!    main thread on a channel receive starves the handler.
//!
//! No Accessibility permission is involved: this is `RegisterEventHotKey`, not a
//! CGEventTap, which is also why it should not trip anti-virus heuristics.

use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Cmd+Shift+Space. Cmd+Space is Spotlight's and must not be taken.
pub fn default_hotkey() -> HotKey {
    HotKey::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::Space)
}

pub struct HotkeyManager {
    manager: GlobalHotKeyManager,
    hotkey: HotKey,
}

impl HotkeyManager {
    /// Must be called on the main thread: the handler is installed on the
    /// application event target, which lives there.
    pub fn new() -> anyhow::Result<Self> {
        let manager = GlobalHotKeyManager::new()?;
        let hotkey = default_hotkey();
        manager.register(hotkey)?;
        Ok(Self { manager, hotkey })
    }

    pub fn hotkey(&self) -> HotKey {
        self.hotkey
    }

    /// Drain pending events without blocking. Returns true when the hotkey was
    /// pressed, so the caller decides what "show the launcher" means.
    pub fn poll_pressed(&self) -> bool {
        let mut pressed = false;
        while let Ok(event) = GlobalHotKeyEvent::receiver().try_recv() {
            if event.id == self.hotkey.id() && event.state == HotKeyState::Pressed {
                pressed = true;
            }
        }
        pressed
    }
}

impl Drop for HotkeyManager {
    fn drop(&mut self) {
        let _ = self.manager.unregister(self.hotkey);
    }
}
