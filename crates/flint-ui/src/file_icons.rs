//! Which glyph a file gets in the result list.
//!
//! The rule from the icon set's guide: one icon per kind of object. The
//! operating system already draws the best possible icon for an application
//! bundle - the real artwork of the app - so `.app` keeps it and everything
//! else uses the set.
//!
//! This is presentation, not protocol: a plugin asks for a *symbol*, a path
//! result gets a *kind*.

use std::path::Path;

/// The glyph for a path, or `None` when the system icon is the better answer.
pub fn glyph_for(path: &Path) -> Option<&'static str> {
    // Checked before `is_dir`: a bundle *is* a directory, and showing a folder
    // glyph for an application would be a lie about what it is.
    if has_extension(path, &["app"]) {
        return None;
    }
    // Windows: a program keeps its artwork in the file itself and a shortcut
    // shows its target's; the shell's icon is the real thing, the glyph only
    // a stand-in (see `icons::IconCache::get_or_request`).
    #[cfg(target_os = "windows")]
    if has_extension(path, &["exe", "lnk", "appref-ms"]) {
        return None;
    }

    if path.is_dir() {
        return Some("folder");
    }

    let Some(extension) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
    else {
        // No extension: an executable on Unix has no marker either, so the
        // honest answer is "a file".
        return Some("file");
    };

    Some(match extension.as_str() {
        "doc" | "docx" | "rtf" | "pages" | "odt" => "doc",
        "txt" | "md" | "markdown" | "log" | "text" | "rst" => "txt",
        "pdf" => "pdf",
        "xls" | "xlsx" | "numbers" | "csv" | "tsv" | "ods" => "sheet",
        "ppt" | "pptx" | "key" | "odp" => "slides",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "svg" | "bmp" | "tiff" | "tif" | "heic"
        | "ico" => "image",
        "mp4" | "mov" | "mkv" | "avi" | "webm" | "m4v" | "flv" | "wmv" => "video",
        "mp3" | "wav" | "flac" | "m4a" | "aac" | "ogg" | "opus" | "aiff" => "audio",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "tgz" | "zst" => "archive",
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "cjs" | "py" | "go" | "java" | "c" | "h"
        | "cpp" | "hpp" | "cc" | "swift" | "kt" | "rb" | "php" | "sh" | "bash" | "zsh" | "lua"
        | "sql" | "html" | "css" | "scss" => "code",
        "json" | "toml" | "yaml" | "yml" | "ini" | "xml" | "env" | "plist" | "conf" | "cfg" => {
            "config"
        }
        "ttf" | "otf" | "woff" | "woff2" | "ttc" => "font",
        "url" | "webloc" | "bookmark" => "link",
        "sqlite" | "sqlite3" | "db" | "realm" | "mdb" => "db",
        "dmg" | "pkg" | "msi" | "deb" | "rpm" | "appimage" | "iso" => "package",
        "exe" | "bin" | "so" | "dylib" | "dll" => "executable",
        _ => "file",
    })
}

fn has_extension(path: &Path, wanted: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            wanted
                .iter()
                .any(|want| extension.eq_ignore_ascii_case(want))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn glyph(name: &str) -> Option<&'static str> {
        glyph_for(&PathBuf::from(name))
    }

    #[test]
    fn an_application_bundle_keeps_the_system_icon() {
        // The real artwork of the app beats any generic glyph.
        assert_eq!(glyph("/Applications/Xcode.app"), None);
        assert_eq!(glyph("/Applications/Xcode.APP"), None);
    }

    #[test]
    fn documents_map_to_their_kind() {
        assert_eq!(glyph("notes.md"), Some("txt"));
        assert_eq!(glyph("report.pdf"), Some("pdf"));
        assert_eq!(glyph("budget.xlsx"), Some("sheet"));
        assert_eq!(glyph("deck.pptx"), Some("slides"));
        assert_eq!(glyph("letter.docx"), Some("doc"));
    }

    #[test]
    fn media_maps_to_its_kind() {
        assert_eq!(glyph("photo.JPG"), Some("image"));
        assert_eq!(glyph("clip.mp4"), Some("video"));
        assert_eq!(glyph("song.flac"), Some("audio"));
    }

    #[test]
    fn code_and_config_are_distinguished() {
        assert_eq!(glyph("main.rs"), Some("code"));
        assert_eq!(glyph("Cargo.toml"), Some("config"));
    }

    #[test]
    fn an_unknown_extension_falls_back_to_a_plain_file() {
        assert_eq!(glyph("thing.qqq"), Some("file"));
        assert_eq!(glyph("no-extension"), Some("file"));
    }

    #[test]
    fn a_directory_is_a_folder() {
        // `glyph_for` stats the path, so use one that exists.
        assert_eq!(
            glyph_for(Path::new(env!("CARGO_MANIFEST_DIR"))),
            Some("folder")
        );
    }
}
