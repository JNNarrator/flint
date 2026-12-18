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
use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::{Code, HotKey};
pub use global_hotkey::{GlobalHotKeyEvent, HotKeyState};

/// The process's one Carbon hotkey manager, shared with the plugin hotkeys.
///
/// On macOS `InstallEventHandler` succeeds once per process: a second live
/// `GlobalHotKeyManager` fails with a stale errno (`No such file or
/// directory`). The launcher's own hotkey and the per-plugin shortcuts must
/// therefore share one manager. It is installed by `HotkeyManager::new` (the
/// first manager created) and read by `crate::plugin_hotkeys`; a process with
/// no launcher hotkey leaves it empty and the plugin side owns its own.
///
/// The manager holds a raw platform handle that is neither Send nor Sync;
/// it is only ever touched on the main thread, so the wrapper tells the
/// static the truth the compiler cannot see.
pub(crate) struct MainThread<T> {
    pub(crate) inner: T,
}
unsafe impl<T> Send for MainThread<T> {}
unsafe impl<T> Sync for MainThread<T> {}

pub(crate) fn shared_manager() -> &'static std::sync::Mutex<Option<MainThread<GlobalHotKeyManager>>>
{
    static SHARED: std::sync::OnceLock<std::sync::Mutex<Option<MainThread<GlobalHotKeyManager>>>> =
        std::sync::OnceLock::new();
    SHARED.get_or_init(|| std::sync::Mutex::new(None))
}

/// The platform's primary modifier plus Shift and Space.
///
/// Cmd+Space is Spotlight's and must not be taken; Win+Shift+Space is the same
/// kind of mistake on Windows, where the Windows key belongs to the shell. So
/// the primary modifier is Command on macOS and Control on Windows.
pub fn default_chord() -> Chord {
    Chord {
        modifiers: if cfg!(target_os = "macos") {
            Modifiers::CMD_SHIFT
        } else {
            Modifiers::CTRL_SHIFT
        },
        key: "space".to_string(),
    }
}

/// Combinations to try when the configured hotkey is refused.
///
/// `RegisterHotKey` fails outright when another program already owns the
/// combination - which is exactly what happened on the first Windows run, where
/// Win+Shift+Space was taken and the launcher ended up with no way to open at
/// all. A launcher whose only door is jammed is worse than one that opens on a
/// slightly different key, so registration walks a short list and reports the
/// one that worked.
pub fn fallbacks() -> Vec<Chord> {
    let primary = if cfg!(target_os = "macos") {
        Modifiers::CMD
    } else {
        Modifiers::CTRL
    };
    let mut out = Vec::new();
    for (modifiers, key) in [
        (
            Modifiers {
                shift: true,
                ..primary
            },
            "space",
        ),
        (
            Modifiers {
                alt: true,
                ..primary
            },
            "space",
        ),
        (
            Modifiers {
                shift: true,
                ..primary
            },
            "f1",
        ),
    ] {
        out.push(Chord {
            modifiers,
            key: key.to_string(),
        });
    }
    out
}

/// Translate a config chord into a system hotkey.
///
/// Only the keys a launcher hotkey plausibly uses are mapped; anything else
/// returns `None` so the caller can report it instead of registering a dead
/// binding.
pub(crate) fn to_hotkey(chord: &Chord) -> Option<HotKey> {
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
    hotkey: HotKey,
    chord: Chord,
}

impl HotkeyManager {
    /// Must be called on the main thread: the handler is installed on the
    /// application event target, which lives there.
    pub fn new(chord: Chord) -> anyhow::Result<Self> {
        let hotkey =
            to_hotkey(&chord).ok_or_else(|| anyhow::anyhow!("unsupported hotkey {chord}"))?;
        // Take the shared manager out (creating it on first use), register
        // outside the lock, then put it back. Nothing that talks to Carbon
        // runs under the lock: the Carbon event handler dispatches on the
        // main thread and re-entering the lock there deadlocks.
        let manager = {
            let mut shared = shared_manager().lock().unwrap_or_else(|e| e.into_inner());
            match shared.take() {
                Some(MainThread { inner: manager }) => manager,
                None => GlobalHotKeyManager::new()?,
            }
        };
        manager.register(hotkey)?;
        *shared_manager().lock().unwrap_or_else(|e| e.into_inner()) =
            Some(MainThread { inner: manager });
        Ok(Self { hotkey, chord })
    }

    /// Register the preferred chord, falling back to the first combination the
    /// system will actually give us.
    ///
    /// Returns the manager along with the chord that was registered, which may
    /// differ from `preferred`; the caller reports that rather than silently
    /// binding something the user did not ask for.
    pub fn register(preferred: Chord, fallbacks: Vec<Chord>) -> anyhow::Result<Self> {
        let mut last_error = None;
        for candidate in std::iter::once(preferred).chain(fallbacks) {
            match Self::new(candidate.clone()) {
                Ok(manager) => return Ok(manager),
                Err(error) => {
                    tracing::warn!(target: "flint", %candidate, %error, "hotkey rejected");
                    last_error = Some(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| anyhow::anyhow!("no hotkey candidates")))
    }

    pub fn chord(&self) -> &Chord {
        &self.chord
    }

    /// The registered hotkey's id, for polling the crate-global event
    /// channel from a thread that cannot own the manager (it is not Send).
    pub fn hotkey_id(&self) -> u32 {
        self.hotkey.id()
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
        // Unregister through the shared manager: dropping it would take the
        // plugin shortcuts down with it.
        if let Some(manager) = shared_manager()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
        {
            let _ = manager.inner.unregister(self.hotkey);
        }
    }
}
