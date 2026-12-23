//! User configuration and keybindings.
//!
//! Deliberately free of UI and platform dependencies: this is the file format,
//! the defaults, and the parsing rules. The shell asks "what does Enter mean?"
//! and the config answers; the shell never hardcodes a key.

pub mod chord;
pub mod keymap;
pub mod persist;

pub use chord::{Chord, ChordError, Modifiers};
pub use keymap::{Action, Keymap};

use serde::{Deserialize, Serialize};

/// How the panel decides light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearancePref {
    /// Follow the OS.
    #[default]
    Auto,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GlassPref {
    Solid,
    #[default]
    Frosted,
    Glass,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub appearance: AppearancePref,
    pub glass: GlassPref,
    /// The system-wide show/hide shortcut, e.g. `"cmd+shift+space"`.
    pub hotkey: String,
    /// Search roots. Empty means "the platform default".
    pub roots: Vec<String>,
    /// Skip directories whose name matches any of these.
    pub exclude: Vec<String>,
    /// The raw `[keys]` table, exactly as written in the file.
    pub keys: keymap::RawKeymap,
    /// Legacy plugin window placement setting, kept so existing files parse.
    ///
    /// Plugin windows are declared detached or attached by the plugin itself;
    /// the user-facing choice is now [`Config::plugin_window_layout`]. This
    /// field is accepted for backwards compatibility and no longer read.
    pub plugin_windows: PluginWindowMode,
    /// How detached plugin windows are presented: tabs in one workspace
    /// window, or separate OS windows.
    #[serde(default)]
    pub plugin_window_layout: PluginWindowLayout,
    /// Whether to ask GitHub once a day whether a newer release exists.
    ///
    /// On by default, because most people want to know. Off is a single
    /// setting away, because a launcher making an unrequested network call is
    /// the kind of thing that deserves an off switch.
    #[serde(default = "default_true")]
    pub check_updates: bool,
    /// Font size for the editor pane in detached plugin windows.
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: u32,
    /// Font size for the tree pane in detached plugin windows.
    #[serde(default = "default_tree_font_size")]
    pub tree_font_size: u32,
    /// Per-plugin global shortcuts, keyed `<plugin id>.<action>`.
    ///
    /// Value is a chord string; `"none"` / empty disables that action.
    #[serde(default)]
    pub plugin_keys: std::collections::BTreeMap<String, String>,
}

fn default_true() -> bool {
    true
}

fn default_editor_font_size() -> u32 {
    13
}

fn default_tree_font_size() -> u32 {
    12
}

/// How detached plugin windows are laid out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginWindowLayout {
    /// One workspace window with a tab per plugin. Shortcuts switch tabs.
    #[default]
    Tabs,
    /// Every plugin gets its own OS window.
    Windows,
}

impl PluginWindowLayout {
    pub fn label(self) -> &'static str {
        match self {
            PluginWindowLayout::Tabs => "多标签",
            PluginWindowLayout::Windows => "独立窗口",
        }
    }

    pub fn next(self) -> Self {
        match self {
            PluginWindowLayout::Tabs => PluginWindowLayout::Windows,
            PluginWindowLayout::Windows => PluginWindowLayout::Tabs,
        }
    }
}

/// Where a plugin's window appears.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PluginWindowMode {
    /// Inside the launcher, below the search box. One window on screen.
    #[default]
    Attached,
    /// Its own OS window: movable, and independent of the launcher.
    Detached,
}

impl PluginWindowMode {
    pub fn label(self) -> &'static str {
        match self {
            PluginWindowMode::Attached => "附着",
            PluginWindowMode::Detached => "独立",
        }
    }

    pub fn next(self) -> Self {
        match self {
            PluginWindowMode::Attached => PluginWindowMode::Detached,
            PluginWindowMode::Detached => PluginWindowMode::Attached,
        }
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            appearance: AppearancePref::default(),
            glass: GlassPref::default(),
            // Platform-specific: Command+Shift+Space on macOS,
            // Control+Shift+Space on Windows. The Windows key belongs to the
            // system, and a launcher that grabs it fights the OS.
            hotkey: format!("{}+shift+space", keymap::primary_modifier()),
            roots: Vec::new(),
            exclude: Vec::new(),
            keys: keymap::RawKeymap::default(),
            plugin_windows: PluginWindowMode::default(),
            plugin_window_layout: PluginWindowLayout::default(),
            check_updates: true,
            editor_font_size: 13,
            tree_font_size: 12,
            plugin_keys: std::collections::BTreeMap::new(),
        }
    }
}

impl Config {
    /// Parse from TOML. Unknown keys are rejected rather than ignored: a typo
    /// in a keybinding should be reported, not silently produce a launcher
    /// where the key does nothing.
    pub fn from_toml(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    pub fn to_toml(&self) -> String {
        toml::to_string_pretty(self).unwrap_or_default()
    }

    /// Load, falling back to defaults. A broken config must never prevent the
    /// launcher from starting - it is the thing you use to fix the config.
    pub fn load_or_default(path: &std::path::Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(text) => match Self::from_toml(&text) {
                Ok(config) => (config, None),
                Err(error) => (Self::default(), Some(error.to_string())),
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Self::default(), None),
            Err(error) => (Self::default(), Some(error.to_string())),
        }
    }

    /// Parse the `[keys]` table into something the shell can match against.
    /// Problems are returned rather than logged so the caller decides how loud
    /// to be; a bad binding should not stop the launcher from opening.
    pub fn keymap(&self) -> (Keymap, Vec<String>) {
        self.keys.to_keymap()
    }

    pub fn save(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, self.to_toml())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_round_trip_through_toml() {
        let config = Config::default();
        let text = config.to_toml();
        let parsed = Config::from_toml(&text).expect("defaults must parse");
        assert_eq!(parsed.hotkey, config.hotkey);
        assert_eq!(parsed.keys.0.get("open"), config.keys.0.get("open"));
        assert_eq!(parsed.plugin_window_layout, PluginWindowLayout::Tabs);
    }

    #[test]
    fn unknown_top_level_keys_are_rejected() {
        // `deny_unknown_fields` catches typos in the schema itself, e.g.
        // `glasss = "glass"`, which would otherwise silently do nothing.
        let text = "glasss = \"glass\"\n";
        assert!(Config::from_toml(text).is_err());
    }

    #[test]
    fn unknown_action_names_are_reported_not_rejected() {
        // The `[keys]` table is an open map, so an unknown action is not a
        // schema error - it is reported when the keymap is built, so the
        // launcher still starts with its other bindings intact.
        let text = "[keys]\nopen = \"enter\"\nnonsense = \"x\"\n";
        let config = Config::from_toml(text).expect("open map must parse");
        let (keymap, problems) = config.keymap();
        assert!(
            problems.iter().any(|p| p.contains("nonsense")),
            "{problems:?}"
        );
        assert_eq!(keymap.chord_for(Action::Open).unwrap().key, "enter");
    }

    #[test]
    fn missing_file_yields_defaults_silently() {
        let (config, error) =
            Config::load_or_default(std::path::Path::new("/nope/flint/config.toml"));
        assert!(error.is_none());
        assert_eq!(config.hotkey, Config::default().hotkey);
    }

    #[test]
    fn broken_file_yields_defaults_and_reports() {
        let dir = std::env::temp_dir().join("flint-config-broken");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "this is not toml [[[").unwrap();
        let (config, error) = Config::load_or_default(&path);
        assert!(error.is_some(), "a broken config must be reported");
        assert_eq!(
            config.hotkey,
            Config::default().hotkey,
            "but must not block startup"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join("flint-config-roundtrip");
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");
        let config = Config {
            hotkey: "cmd+alt+space".to_string(),
            glass: GlassPref::Glass,
            ..Config::default()
        };
        config.save(&path).unwrap();
        let (loaded, error) = Config::load_or_default(&path);
        assert!(error.is_none());
        assert_eq!(loaded.hotkey, "cmd+alt+space");
        assert_eq!(loaded.glass, GlassPref::Glass);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
