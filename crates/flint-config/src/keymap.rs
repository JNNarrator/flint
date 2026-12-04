//! The set of things the launcher can do, and which key does each.
//!
//! Every key the shell reacts to is looked up here. Nothing in the UI layer
//! names a key directly, which is what makes a settings panel possible later
//! without touching the input handling.

use std::collections::BTreeMap;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::chord::Chord;

/// Actions the launcher understands. Serialised as `snake_case` in the config
/// file's `[keys]` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    Open,
    /// Enter a plugin's second-level page. Enter itself always opens the
    /// selected item, so this has to be a separate key.
    OpenSecondary,
    Reveal,
    CopyPath,
    MoveUp,
    MoveDown,
    Dismiss,
    Quit,
    /// Open the settings page.
    OpenSettings,
    /// Close the page currently being shown.
    ClosePage,
    /// List every open window and switch between them.
    SwitchWindow,
    ToggleAppearance,
    CycleGlass,
}

impl Action {
    pub const ALL: [Action; 13] = [
        Action::Open,
        Action::OpenSecondary,
        Action::Reveal,
        Action::CopyPath,
        Action::MoveUp,
        Action::MoveDown,
        Action::Dismiss,
        Action::Quit,
        Action::OpenSettings,
        Action::ClosePage,
        Action::SwitchWindow,
        Action::ToggleAppearance,
        Action::CycleGlass,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Action::Open => "open",
            Action::OpenSecondary => "open_secondary",
            Action::Reveal => "reveal",
            Action::CopyPath => "copy_path",
            Action::MoveUp => "move_up",
            Action::MoveDown => "move_down",
            Action::Dismiss => "dismiss",
            Action::Quit => "quit",
            Action::OpenSettings => "open_settings",
            Action::ClosePage => "close_page",
            Action::SwitchWindow => "switch_window",
            Action::ToggleAppearance => "toggle_appearance",
            Action::CycleGlass => "cycle_glass",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Action::ALL.into_iter().find(|a| a.as_str() == value)
    }
}

/// Parsed bindings, ready to match keystrokes.
#[derive(Debug, Clone)]
pub struct Keymap {
    bindings: Vec<(Chord, Action)>,
}

impl Keymap {
    pub fn from_pairs(pairs: impl IntoIterator<Item = (Action, String)>) -> (Self, Vec<String>) {
        let mut bindings = Vec::new();
        let mut problems = Vec::new();
        for (action, text) in pairs {
            match Chord::from_str(&text) {
                Ok(chord) => bindings.push((chord, action)),
                Err(error) => problems.push(format!("{} = {:?}: {error}", action.as_str(), text)),
            }
        }
        (Self { bindings }, problems)
    }

    /// The action bound to this keystroke, if any.
    pub fn resolve(&self, key: &str, modifiers: crate::chord::Modifiers) -> Option<Action> {
        self.bindings
            .iter()
            .find(|(chord, _)| chord.matches(key, modifiers))
            .map(|(_, a)| *a)
    }

    pub fn bindings(&self) -> &[(Chord, Action)] {
        &self.bindings
    }

    pub fn chord_for(&self, action: Action) -> Option<&Chord> {
        self.bindings
            .iter()
            .find(|(_, a)| *a == action)
            .map(|(c, _)| c)
    }
}

impl Default for Keymap {
    fn default() -> Self {
        let (keymap, problems) = Self::from_pairs(default_pairs());
        debug_assert!(
            problems.is_empty(),
            "default bindings must parse: {problems:?}"
        );
        keymap
    }
}

/// The platform's primary modifier, spelled the way the config file spells it.
///
/// Two sets of bindings, one source: macOS gets the Command key it expects,
/// Windows gets Control. Writing `cmd` on Windows would bind the Windows key,
/// which is a system-level modifier no launcher should claim.
pub fn primary_modifier() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    }
}

fn default_pairs() -> Vec<(Action, String)> {
    let p = primary_modifier();
    vec![
        (Action::Open, "enter".into()),
        (Action::OpenSecondary, format!("{p}+enter")),
        // Reveal moved off the primary+enter binding, which now means "go
        // deeper"; alt+enter is free on both platforms.
        (Action::Reveal, "alt+enter".into()),
        (Action::CopyPath, format!("{p}+shift+c")),
        (Action::MoveUp, "up".into()),
        (Action::MoveDown, "down".into()),
        (Action::Dismiss, "escape".into()),
        (Action::Quit, format!("{p}+q")),
        (Action::OpenSettings, format!("{p}+,")),
        (Action::ClosePage, format!("{p}+w")),
        (Action::SwitchWindow, format!("{p}+shift+p")),
        (Action::ToggleAppearance, "tab".into()),
        (Action::CycleGlass, format!("{p}+g")),
    ]
}

/// Serde shape of the `[keys]` table: action name -> binding string.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RawKeymap(pub BTreeMap<String, String>);

impl Default for RawKeymap {
    fn default() -> Self {
        Self(
            default_pairs()
                .into_iter()
                .map(|(a, s)| (a.as_str().to_string(), s))
                .collect(),
        )
    }
}

impl RawKeymap {
    /// Build the live keymap.
    ///
    /// Starts from the defaults and lets the file override them. That ordering
    /// matters: when a new action is added to Flint, an existing config file
    /// will not mention it, and starting from the file alone would leave the
    /// new feature silently unbound.
    pub fn to_keymap(&self) -> (Keymap, Vec<String>) {
        let mut pairs: Vec<(Action, String)> = default_pairs();
        let mut problems = Vec::new();

        for (name, text) in &self.0 {
            match Action::parse(name) {
                Some(action) => {
                    // Override rather than append: one binding per action.
                    pairs.retain(|(existing, _)| *existing != action);
                    pairs.push((action, text.clone()));
                }
                None => problems.push(format!("unknown action {name:?}")),
            }
        }

        let (keymap, mut parse_problems) = Keymap::from_pairs(pairs);
        problems.append(&mut parse_problems);
        (keymap, problems)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chord::Modifiers;

    #[test]
    fn defaults_resolve_expected_actions() {
        let keymap = Keymap::default();
        assert_eq!(keymap.resolve("enter", Modifiers::NONE), Some(Action::Open));
        // Enter always opens; going deeper is a separate key by design.
        assert_eq!(
            keymap.resolve("enter", Modifiers::PRIMARY),
            Some(Action::OpenSecondary)
        );
        assert_eq!(
            keymap.resolve("enter", Modifiers::ALT),
            Some(Action::Reveal)
        );
        assert_eq!(
            keymap.resolve("escape", Modifiers::NONE),
            Some(Action::Dismiss)
        );
        assert_eq!(
            keymap.resolve("g", Modifiers::PRIMARY),
            Some(Action::CycleGlass)
        );
    }

    #[test]
    fn unbound_keystroke_resolves_to_nothing() {
        assert_eq!(Keymap::default().resolve("z", Modifiers::NONE), None);
    }

    #[test]
    fn every_action_has_a_default_binding() {
        let keymap = Keymap::default();
        for action in Action::ALL {
            assert!(
                keymap.chord_for(action).is_some(),
                "{action:?} has no binding"
            );
        }
    }

    #[test]
    fn custom_binding_replaces_the_default() {
        let raw = RawKeymap(
            [("dismiss".to_string(), "alt+w".to_string())]
                .into_iter()
                .collect(),
        );
        let (keymap, problems) = raw.to_keymap();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(keymap.resolve("w", Modifiers::ALT), Some(Action::Dismiss));
    }

    #[test]
    fn bad_binding_is_reported_not_swallowed() {
        let raw = RawKeymap(
            [("dismiss".to_string(), "cmd+spcae".to_string())]
                .into_iter()
                .collect(),
        );
        let (_, problems) = raw.to_keymap();
        assert_eq!(problems.len(), 1);
        assert!(problems[0].contains("dismiss"));
    }

    #[test]
    fn actions_missing_from_the_file_keep_their_default() {
        // A config written before `open_secondary` existed must still bind it.
        let raw = RawKeymap(
            [("dismiss".to_string(), "alt+w".to_string())]
                .into_iter()
                .collect(),
        );
        let (keymap, _) = raw.to_keymap();
        assert!(keymap.chord_for(Action::OpenSecondary).is_some());
        assert_eq!(keymap.resolve("w", Modifiers::ALT), Some(Action::Dismiss));
    }

    #[test]
    fn unknown_action_name_is_reported() {
        let raw = RawKeymap(
            [("teleport".to_string(), "cmd+t".to_string())]
                .into_iter()
                .collect(),
        );
        let (_, problems) = raw.to_keymap();
        assert!(problems.iter().any(|p| p.contains("teleport")));
    }
}
