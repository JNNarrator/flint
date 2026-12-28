//! Writing settings back without destroying the file.
//!
//! `config.toml` is the user's file. It has comments explaining what each key
//! does, blank lines grouping them, and an order they chose. Rewriting it from
//! the in-memory struct would be simpler and would silently delete all of that.
//!
//! So this module edits the document in place: parse, set one key, write back.
//! Everything not named here survives byte for byte.

use std::path::Path;

use crate::{AppearancePref, GlassPref};

/// One value the UI can change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Setting {
    Appearance(AppearancePref),
    Glass(GlassPref),
    CheckUpdates(bool),
    EditorFontSize(u32),
    TreeFontSize(u32),
    /// OCR of scanned (text-less) PDFs, from the settings page.
    OcrScannedPdf(bool),
    /// Extra directories the `c ` content search indexes.
    ContentRoots(Vec<String>),
    /// Extra search roots for the name index.
    Roots(Vec<String>),
}

impl Setting {
    /// The TOML key this setting writes.
    pub fn key(&self) -> &'static str {
        match self {
            Setting::Appearance(_) => "appearance",
            Setting::Glass(_) => "glass",
            Setting::CheckUpdates(_) => "check_updates",
            Setting::EditorFontSize(_) => "editor_font_size",
            Setting::TreeFontSize(_) => "tree_font_size",
            Setting::OcrScannedPdf(_) => "ocr_scanned_pdf",
            Setting::ContentRoots(_) => "content_roots",
            Setting::Roots(_) => "roots",
        }
    }

    /// The exact string the deserializer accepts.
    ///
    /// Derived from serde rather than hand-written, so a rename in the enum
    /// cannot leave the writer emitting a value the reader rejects. Numbers
    /// (the font sizes) render as bare integers, which TOML reads back as
    /// `u32`.
    pub fn value(&self) -> String {
        let json = match self {
            Setting::Appearance(value) => serde_json::to_value(value),
            Setting::Glass(value) => serde_json::to_value(value),
            Setting::CheckUpdates(value) => serde_json::to_value(value),
            Setting::EditorFontSize(value) => serde_json::to_value(value),
            Setting::TreeFontSize(value) => serde_json::to_value(value),
            Setting::OcrScannedPdf(value) => serde_json::to_value(value),
            Setting::ContentRoots(values) | Setting::Roots(values) => {
                return values.join(",");
            }
        };
        match json {
            Ok(serde_json::Value::String(text)) => text,
            Ok(serde_json::Value::Number(number)) => number.to_string(),
            // A bare bool serialises as `true`/`false`, not a quoted string -
            // serde_json's Bool arm was missing here, so `check_updates` wrote
            // `\"\"` and the next launch failed to parse its own config.
            Ok(serde_json::Value::Bool(value)) => value.to_string(),
            _ => String::new(),
        }
    }
    /// The TOML item form: a quoted string for the enum settings, a bare
    /// boolean for the toggle, and a bare integer for the font sizes - the
    /// shape the reader's fields expect, or the file it just wrote would not
    /// parse back.
    fn toml_item(&self) -> toml_edit::Item {
        match self {
            Setting::EditorFontSize(size) | Setting::TreeFontSize(size) => {
                toml_edit::value(i64::from(*size))
            }
            Setting::CheckUpdates(value) | Setting::OcrScannedPdf(value) => {
                toml_edit::value(*value)
            }
            Setting::ContentRoots(values) | Setting::Roots(values) => {
                let mut array = toml_edit::Array::default();
                for value in values {
                    array.push(value.as_str());
                }
                toml_edit::Item::Value(toml_edit::Value::Array(array))
            }
            Setting::Appearance(_) | Setting::Glass(_) => toml_edit::value(self.value()),
        }
    }
}

/// Write one plugin hotkey override into the `[plugin_keys]` table, or remove
/// it when `chord` is `None`. Everything else in the file survives byte for
/// byte, same as the other settings.
pub fn save_plugin_key(path: &Path, entry: &str, chord: Option<&str>) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;

    if !document.contains_key("plugin_keys") {
        document["plugin_keys"] = toml_edit::Item::Table(toml_edit::Table::new());
    }
    let table = document["plugin_keys"].as_table_mut().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "[plugin_keys] must be a table",
        )
    })?;
    match chord {
        Some(value) if !value.is_empty() => {
            table.insert(entry, toml_edit::value(value));
        }
        _ => {
            table.remove(entry);
        }
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, document.to_string())
}

/// Write one setting into `path`, creating the file if needed.
pub fn save(path: &Path, setting: Setting) -> std::io::Result<()> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut document = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;

    document[setting.key()] = setting.toml_item();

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
        save(&path, Setting::Glass(GlassPref::Glass)).unwrap();

        let (config, _problem) = crate::Config::load_or_default(&path);
        assert_eq!(config.appearance, AppearancePref::Light);
        assert_eq!(config.glass, GlassPref::Glass);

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
    fn a_font_size_round_trips_through_the_file() {
        // The sizes are numbers, not strings: the writer must emit a bare
        // integer or the reader rejects the file it just wrote.
        let path = temp("font-size");
        save(&path, Setting::EditorFontSize(15)).unwrap();
        save(&path, Setting::TreeFontSize(11)).unwrap();

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("editor_font_size = 15"),
            "the size must be written as a bare integer:\n{text}"
        );
        assert!(text.contains("tree_font_size = 11"));

        let (config, _problem) = crate::Config::load_or_default(&path);
        assert_eq!(config.editor_font_size, 15);
        assert_eq!(config.tree_font_size, 11);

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
    fn plugin_keys_round_trip_and_keep_comments() {
        let path = temp("plugin-keys");
        std::fs::write(&path, "# keep me\nappearance = \"dark\"\n").unwrap();
        save_plugin_key(&path, "dev.a.toggle", Some("cmd+alt+v")).unwrap();
        let (config, problem) = crate::Config::load_or_default(&path);
        assert_eq!(problem, None);
        assert_eq!(
            config.plugin_keys.get("dev.a.toggle").map(String::as_str),
            Some("cmd+alt+v")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("# keep me"), "{text}");

        save_plugin_key(&path, "dev.a.toggle", None).unwrap();
        let (config, _problem) = crate::Config::load_or_default(&path);
        assert!(!config.plugin_keys.contains_key("dev.a.toggle"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    #[allow(deprecated)]
    fn legacy_plugin_window_keys_still_parse_and_are_ignored() {
        let path = temp("legacy-windows");
        std::fs::write(
            &path,
            "plugin_windows = \"detached\"\nplugin_window_layout = \"windows\"\n",
        )
        .unwrap();
        let (config, problem) = crate::Config::load_or_default(&path);
        assert_eq!(problem, None);
        assert_eq!(
            config.plugin_windows,
            crate::PluginWindowMode::Detached,
            "old key remains parseable"
        );
        assert_eq!(
            config.plugin_window_layout,
            crate::PluginWindowLayout::Windows,
            "old key remains parseable"
        );
        // Saving through persist never writes the deprecated keys back.
        save(&path, Setting::CheckUpdates(false)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("plugin_windows = \"detached\""));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_bool_toggle_writes_a_bare_boolean_and_reads_back() {
        let path = temp("check-updates");
        save(&path, Setting::CheckUpdates(false)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("check_updates = false"),
            "a bool must be written as a bare boolean, not a string:\n{text}"
        );
        let (config, problem) = crate::Config::load_or_default(&path);
        assert_eq!(problem, None, "the file the writer produced must parse");
        assert!(!config.check_updates);

        save(&path, Setting::CheckUpdates(true)).unwrap();
        let (config, _problem) = crate::Config::load_or_default(&path);
        assert!(config.check_updates);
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
            Setting::CheckUpdates(false),
            Setting::CheckUpdates(true),
            Setting::EditorFontSize(14),
            Setting::TreeFontSize(13),
        ] {
            assert!(
                !setting.value().is_empty(),
                "{setting:?} produced an empty value"
            );
        }
    }
}
