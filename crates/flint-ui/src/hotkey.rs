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

use flint_config::{Chord, Modifiers};
use global_hotkey::hotkey::{Code, HotKey};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};

/// Cmd+Shift+Space. Cmd+Space is Spotlight's and must not be taken.
pub fn default_chord() -> Chord {
    Chord {
        modifiers: Modifiers::CMD_SHIFT,
        key: "space".to_string(),
    }
}

/// Translate a config chord into a system hotkey.
///
/// Only the keys a launcher hotkey plausibly uses are mapped; anything else
/// returns `None` so the caller can report it instead of registering a dead
/// binding.
fn to_hotkey(chord: &Chord) -> Option<HotKey> {
    let key = chord.key.as_str();
    let code = match key {
        "space" => Code::Space,
        "enter" => Code::Enter,
        "tab" => Code::Tab,
        "escape" => Code::Escape,
        "backspace" => Code::Backspace,
        "up" => Code::ArrowUp,
        "down" => Code::ArrowDown,
        "left" => Code::ArrowLeft,
        "right" => Code::ArrowRight,
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        single if single.len() == 1 => {
            let ch = single.chars().next()?;
            match ch {
                'a'..='z' => letter_code(ch)?,
                '0'..='9' => digit_code(ch)?,
                _ => return None,
            }
        }
        _ => return None,
    };

    let mut mods = global_hotkey::hotkey::Modifiers::empty();
    if chord.modifiers.cmd {
        mods |= global_hotkey::hotkey::Modifiers::SUPER;
    }
    if chord.modifiers.ctrl {
        mods |= global_hotkey::hotkey::Modifiers::CONTROL;
    }
    if chord.modifiers.alt {
        mods |= global_hotkey::hotkey::Modifiers::ALT;
    }
    if chord.modifiers.shift {
        mods |= global_hotkey::hotkey::Modifiers::SHIFT;
    }
    Some(HotKey::new(Some(mods), code))
}

fn letter_code(ch: char) -> Option<Code> {
    use Code::*;
    Some(match ch {
        'a' => KeyA,
        'b' => KeyB,
        'c' => KeyC,
        'd' => KeyD,
        'e' => KeyE,
        'f' => KeyF,
        'g' => KeyG,
        'h' => KeyH,
        'i' => KeyI,
        'j' => KeyJ,
        'k' => KeyK,
        'l' => KeyL,
        'm' => KeyM,
        'n' => KeyN,
        'o' => KeyO,
        'p' => KeyP,
        'q' => KeyQ,
        'r' => KeyR,
        's' => KeyS,
        't' => KeyT,
        'u' => KeyU,
        'v' => KeyV,
        'w' => KeyW,
        'x' => KeyX,
        'y' => KeyY,
        'z' => KeyZ,
        _ => return None,
    })
}

fn digit_code(ch: char) -> Option<Code> {
    use Code::*;
    Some(match ch {
        '0' => Digit0,
        '1' => Digit1,
        '2' => Digit2,
        '3' => Digit3,
        '4' => Digit4,
        '5' => Digit5,
        '6' => Digit6,
        '7' => Digit7,
        '8' => Digit8,
        '9' => Digit9,
        _ => return None,
    })
}

pub struct HotkeyManager {
    manager: GlobalHotKeyManager,
    hotkey: HotKey,
    chord: Chord,
}

impl HotkeyManager {
    /// Must be called on the main thread: the handler is installed on the
    /// application event target, which lives there.
    pub fn new(chord: Chord) -> anyhow::Result<Self> {
        let hotkey = to_hotkey(&chord).ok_or_else(|| {
            anyhow::anyhow!("unsupported hotkey {chord}; falling back is not attempted")
        })?;
        let manager = GlobalHotKeyManager::new()?;
        manager.register(hotkey)?;
        Ok(Self {
            manager,
            hotkey,
            chord,
        })
    }

    pub fn chord(&self) -> &Chord {
        &self.chord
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
