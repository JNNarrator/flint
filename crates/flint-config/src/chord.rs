//! Keystroke parsing and matching.
//!
//! Strings like `"cmd+shift+space"` are the user-facing format; this module is
//! the only place that knows how to read them. Keeping it separate from GPUI
//! means the same strings can drive a settings UI, a validation error, or a
//! future Windows port without a rewrite.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Modifiers {
    #[serde(default)]
    pub cmd: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
}

impl Modifiers {
    pub const NONE: Self = Self {
        cmd: false,
        ctrl: false,
        alt: false,
        shift: false,
    };
    pub const ALT: Self = Self {
        cmd: false,
        ctrl: false,
        alt: true,
        shift: false,
    };
    pub const CTRL: Self = Self {
        cmd: false,
        ctrl: true,
        alt: false,
        shift: false,
    };
    pub const CMD: Self = Self {
        cmd: true,
        ctrl: false,
        alt: false,
        shift: false,
    };
    pub const CMD_SHIFT: Self = Self {
        cmd: true,
        ctrl: false,
        alt: false,
        shift: true,
    };
    pub const CTRL_SHIFT: Self = Self {
        cmd: false,
        ctrl: true,
        alt: false,
        shift: true,
    };

    /// The modifier that means "the launcher's primary key" on this platform:
    /// Command on macOS, Control on Windows. Defaults and tests are written
    /// against this rather than against a symbol, so one keymap source produces
    /// the right bindings on both platforms.
    #[cfg(target_os = "macos")]
    pub const PRIMARY: Self = Self::CMD;
    #[cfg(not(target_os = "macos"))]
    pub const PRIMARY: Self = Self::CTRL;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chord {
    pub modifiers: Modifiers,
    /// Normalised key name: lowercase, with common aliases folded
    /// (`"esc"` -> `"escape"`, `"return"` -> `"enter"`).
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ChordError {
    #[error("empty key binding")]
    Empty,
    #[error("binding {0:?} has no key, only modifiers")]
    ModifiersOnly(String),
    #[error("unknown modifier {0:?}")]
    UnknownModifier(String),
    #[error("binding {0:?} has more than one key")]
    MultipleKeys(String),
}

/// Aliases people actually type, mapped to the canonical name GPUI reports.
fn canonical_key(raw: &str) -> String {
    match raw {
        "esc" | "escape" => "escape",
        "return" | "enter" | "ret" => "enter",
        "del" | "delete" | "backspace" => "backspace",
        "up" | "arrowup" => "up",
        "down" | "arrowdown" => "down",
        "left" | "arrowleft" => "left",
        "right" | "arrowright" => "right",
        "space" | "spacebar" => "space",
        "tab" => "tab",
        other => other,
    }
    .to_string()
}

impl FromStr for Chord {
    type Err = ChordError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Err(ChordError::Empty);
        }

        let mut modifiers = Modifiers::NONE;
        let mut key: Option<String> = None;

        for part in trimmed.split('+').map(str::trim).filter(|p| !p.is_empty()) {
            match part.to_ascii_lowercase().as_str() {
                "cmd" | "command" | "super" | "meta" | "win" => modifiers.cmd = true,
                "ctrl" | "control" => modifiers.ctrl = true,
                "alt" | "option" | "opt" => modifiers.alt = true,
                "shift" => modifiers.shift = true,
                other => {
                    if key.is_some() {
                        return Err(ChordError::MultipleKeys(trimmed.to_string()));
                    }
                    if other.chars().count() != 1 && canonical_key(other) == other {
                        // Multi-character names must be known keys; a typo like
                        // "spcae" should not silently become a dead binding.
                        const KNOWN: &[&str] = &[
                            "escape",
                            "enter",
                            "backspace",
                            "tab",
                            "space",
                            "up",
                            "down",
                            "left",
                            "right",
                            "home",
                            "end",
                            "pageup",
                            "pagedown",
                            "insert",
                            "f1",
                            "f2",
                            "f3",
                            "f4",
                            "f5",
                            "f6",
                            "f7",
                            "f8",
                            "f9",
                            "f10",
                            "f11",
                            "f12",
                        ];
                        if !KNOWN.contains(&other) {
                            return Err(ChordError::UnknownModifier(part.to_string()));
                        }
                    }
                    key = Some(canonical_key(other));
                }
            }
        }

        let Some(key) = key else {
            return Err(ChordError::ModifiersOnly(trimmed.to_string()));
        };
        Ok(Self { modifiers, key })
    }
}

impl fmt::Display for Chord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut parts: Vec<&str> = Vec::new();
        if self.modifiers.cmd {
            parts.push("cmd");
        }
        if self.modifiers.ctrl {
            parts.push("ctrl");
        }
        if self.modifiers.alt {
            parts.push("alt");
        }
        if self.modifiers.shift {
            parts.push("shift");
        }
        parts.push(&self.key);
        write!(f, "{}", parts.join("+"))
    }
}

impl Chord {
    /// Compact symbol form for the UI: `cmd+shift+space` -> `⌘⇧Space`.
    /// The footer has to show whatever the user actually bound, not a hardcoded
    /// key, so it asks the chord rather than the source code.
    pub fn display(&self) -> String {
        let mut out = String::new();
        // Two presentations, chosen by platform rather than by preference: a Mac
        // user reads "⌘⇧Space" instantly and would find "Cmd+Shift+Space" noisy;
        // a Windows user has no ⌘ key and expects words. The footer shows what
        // is actually bound, so it has to be legible where it is rendered.
        #[cfg(target_os = "macos")]
        {
            if self.modifiers.ctrl {
                out.push('⌃');
            }
            if self.modifiers.alt {
                out.push('⌥');
            }
            if self.modifiers.shift {
                out.push('⇧');
            }
            if self.modifiers.cmd {
                out.push('⌘');
            }
            out.push_str(&self.key_label(true));
        }
        #[cfg(not(target_os = "macos"))]
        {
            if self.modifiers.ctrl {
                out.push_str("Ctrl+");
            }
            if self.modifiers.alt {
                out.push_str("Alt+");
            }
            if self.modifiers.shift {
                out.push_str("Shift+");
            }
            if self.modifiers.cmd {
                out.push_str("Win+");
            }
            out.push_str(&self.key_label(false));
        }
        out
    }

    /// The key half of display: symbols on macOS, words elsewhere.
    fn key_label(&self, symbols: bool) -> String {
        match self.key.as_str() {
            "space" => "Space".to_string(),
            "enter" => {
                if symbols {
                    "⏎".to_string()
                } else {
                    "Enter".to_string()
                }
            }
            "escape" => "Esc".to_string(),
            "tab" => "Tab".to_string(),
            "backspace" => {
                if symbols {
                    "⌫".to_string()
                } else {
                    "Backspace".to_string()
                }
            }
            "up" => "↑".to_string(),
            "down" => "↓".to_string(),
            "left" => "←".to_string(),
            "right" => "→".to_string(),
            other if other.len() == 1 => other.to_uppercase(),
            other => {
                let mut chars = other.chars();
                match chars.next() {
                    Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                    None => String::new(),
                }
            }
        }
    }

    /// Does this chord describe the given keystroke? Modifiers must match
    /// exactly: `cmd+enter` should not fire on plain `enter`.
    pub fn matches(&self, key: &str, modifiers: Modifiers) -> bool {
        self.key == canonical_key(&key.to_ascii_lowercase()) && self.modifiers == modifiers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> Chord {
        s.parse().expect("should parse")
    }

    #[test]
    fn parses_simple_key() {
        let chord = parse("enter");
        assert_eq!(chord.key, "enter");
        assert_eq!(chord.modifiers, Modifiers::NONE);
    }

    #[test]
    fn parses_modifier_combination() {
        let chord = parse("cmd+shift+space");
        assert_eq!(chord.key, "space");
        assert!(chord.modifiers.cmd && chord.modifiers.shift);
        assert!(!chord.modifiers.alt);
    }

    #[test]
    fn aliases_are_folded() {
        assert_eq!(parse("esc").key, "escape");
        assert_eq!(parse("return").key, "enter");
        assert_eq!(parse("option+x").key, "x");
        assert!(parse("option+x").modifiers.alt);
    }

    #[test]
    fn rejects_bindings_without_a_key() {
        assert_eq!(
            parse_err("cmd+shift"),
            ChordError::ModifiersOnly("cmd+shift".into())
        );
        assert_eq!(parse_err("   "), ChordError::Empty);
    }

    #[test]
    fn rejects_typos_in_key_names() {
        // "spcae" must not become a silently dead binding.
        assert!(matches!(
            parse_err("cmd+spcae"),
            ChordError::UnknownModifier(_)
        ));
    }

    #[test]
    fn matching_is_modifier_exact() {
        let chord = parse("cmd+enter");
        assert!(chord.matches("enter", Modifiers::CMD));
        assert!(
            !chord.matches("enter", Modifiers::NONE),
            "plain enter must not match cmd+enter"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn display_uses_symbols() {
        assert_eq!(parse("cmd+g").display(), "⌘G");
        // Apple's HIG order is ⌃⌥⇧⌘ - shift sits before command.
        assert_eq!(parse("cmd+shift+space").display(), "⇧⌘Space");
        assert_eq!(parse("escape").display(), "Esc");
        assert_eq!(parse("up").display(), "↑");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn display_uses_words_off_macos() {
        // There is no ⌘ key on Windows, so the footer must not print one.
        assert_eq!(parse("ctrl+g").display(), "Ctrl+G");
        assert_eq!(parse("ctrl+shift+space").display(), "Ctrl+Shift+Space");
        assert_eq!(parse("alt+enter").display(), "Alt+Enter");
        assert_eq!(parse("escape").display(), "Esc");
        assert_eq!(parse("up").display(), "↑");
    }

    #[test]
    fn display_round_trips() {
        let chord = parse("cmd+shift+space");
        assert_eq!(chord.to_string(), "cmd+shift+space");
        assert_eq!(parse(&chord.to_string()), chord);
    }

    fn parse_err(s: &str) -> ChordError {
        s.parse::<Chord>().expect_err("should fail")
    }
}
