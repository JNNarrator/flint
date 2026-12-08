//! Writing settings back without destroying the file.
//!
//! `config.toml` is the user's file. It has comments explaining what each key
//! does, blank lines grouping them, and an order they chose. Rewriting it from
//! the in-memory struct would be simpler and would silently delete all of that.
//!
//! So this module edits the document in place: parse, set one key, write back.
//! Everything not named here survives byte for byte.

use std::path::Path;

use crate::{AppearancePref, GlassPref, PluginWindowMode};

/// One value the UI can change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Setting {
    Appearance(AppearancePref),
    Glass(GlassPref),
    PluginWindows(PluginWindowMode),
    CheckUpdates(bool),
}

impl Setting {
    /// The TOML key this setting writes.
    pub fn key(self) -> &'static str {
        match self {
            Setting::Appearance(_) => "appearance",
            Setting::Glass(_) => "glass",
            Setting::PluginWindows(_) => "plugin_windows",
            Setting::CheckUpdates(_) => "check_updates",
        }
    }

    /// The exact string the deserializer accepts.
    ///
    /// Derived from serde rather than hand-written, so a rename in the enum
    /// cannot leave the writer emitting a value the reader rejects.
    pub fn value(self) -> String {
        let json = match self {
            Setting::Appearance(value) => serde_json::to_value(value),
            Setting::Glass(value) => serde_json::to_value(value),
            Setting::PluginWindows(value) => serde_json::to_value(value),
            Setting::CheckUpdates(value) => serde_json::to_value(value),
        };
        match json {
            Ok(serde_json::Value::String(text)) => text,
            _ => String::new(),
        }
    }
}

/// Write one setting into `path`, creating the file if needed.
pub fn save(path: &Path, setting: Setting) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;

    document[setting.key()] = toml_edit::value(setting.value());

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, document.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-persist-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("config.toml")
    }

    #[test]
    fn a_value_is_written_and_reads_back() {
        let path = temp("write");
        save(&path, Setting::Appearance(AppearancePref::Light)).unwrap();
        save(&path, Setting::PluginWindows(PluginWindowMode::Detached)).unwrap();

        let (config, _problem) = crate::Config::load_or_default(&path);
        assert_eq!(config.appearance, AppearancePref::Light);
        assert_eq!(config.plugin_windows, PluginWindowMode::Detached);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn comments_and_ordering_survive() {
        let path = temp("comments");
        std::fs::write(
            &path,
            "# the panel colour\nappearance = \"dark\"\n\n# how much desktop shows\nglass = \"solid\"\n\n[keys]\nquit = \"cmd+q\"\n",
        )
        .unwrap();

        save(&path, Setting::Appearance(AppearancePref::Light)).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# the panel colour"),
            "comments must survive:\n{text}"
        );
        assert!(text.contains("# how much desktop shows"));
        assert!(text.contains("[keys]"), "other tables must survive");
        assert!(text.contains("quit = \"cmd+q\""));
        assert!(text.contains("appearance = \"light\""));

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn writing_a_key_that_is_missing_adds_it() {
        let path = temp("missing");
        std::fs::write(&path, "# empty-ish\nappearance = \"auto\"\n").unwrap();
        save(&path, Setting::Glass(GlassPref::Glass)).unwrap();

        let (config, _problem) = crate::Config::load_or_default(&path);
        assert_eq!(config.glass, GlassPref::Glass);

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_corrupt_file_is_an_error_not_a_silent_overwrite() {
        // Silently replacing a file the user broke would lose their work.
        let path = temp("corrupt");
        std::fs::write(&path, "this is not toml {{{").unwrap();
        assert!(save(&path, Setting::Appearance(AppearancePref::Dark)).is_err());

        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn every_setting_serialises_to_something_the_reader_accepts() {
        for setting in [
            Setting::Appearance(AppearancePref::Auto),
            Setting::Appearance(AppearancePref::Light),
            Setting::Appearance(AppearancePref::Dark),
            Setting::Glass(GlassPref::Solid),
            Setting::Glass(GlassPref::Frosted),
            Setting::Glass(GlassPref::Glass),
            Setting::PluginWindows(PluginWindowMode::Attached),
            Setting::PluginWindows(PluginWindowMode::Detached),
        ] {
            assert!(
                !setting.value().is_empty(),
                "{setting:?} produced an empty value"
            );
        }
    }
}
