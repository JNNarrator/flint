//! Which glyph a file gets in the result list.
//!
//! The rule from the icon set's guide: one icon per kind of object. The
//! operating system already draws the best possible icon for an application
//! bundle - the real artwork of the app - so `.app` keeps it and everything
//! else uses the set.
//!
//! This is presentation, not protocol: a plugin asks for a *symbol*, a path
//! result gets a *kind*.

use std::path::{Path, PathBuf};

/// Whether the operating system draws a better icon than any glyph we ship.
///
/// macOS: only an application bundle, whose `.icns` is read straight out of
/// the bundle. Windows: every path, because the shell knows the icon of every
/// file type - that is the whole point of asking it.
pub fn wants_system_icon(path: &Path) -> bool {
    if has_extension(path, &["app"]) {
        return true;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = path;
        true
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = path;
        false
    }
}

/// The key a shell icon is cached under.
///
/// The shell draws the same icon for every `.pdf` in the world unless the file
/// carries artwork of its own, which only programs and shortcuts do. Keying by
/// path would put one entry per document in a 512-entry cache and empty it on
/// the next query; keying by type keeps it to a few dozen and makes the second
/// `.pdf` free.
///
/// The leading NUL keeps these from ever colliding with a real path, which
/// cannot contain one.
pub fn shell_icon_key(path: &Path) -> PathBuf {
    // Per file: the artwork lives in the file itself (a shortcut's comes from
    // its target, so it varies too). A bundle is a directory but must be
    // checked first, or it would be filed under "folder".
    if has_extension(path, &["app", "exe", "lnk", "appref-ms", "ico", "msi"]) {
        return path.to_path_buf();
    }
    if path.is_dir() {
        return PathBuf::from("\0folder");
    }
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
    {
        Some(extension) => PathBuf::from(format!("\0ext:{extension}")),
        None => PathBuf::from("\0file"),
    }
}

/// The glyph for a path, or `None` when the system icon is the better answer.
pub fn glyph_for(path: &Path) -> Option<&'static str> {
    (!wants_system_icon(path)).then(|| kind_glyph(path))
}

/// The glyph for what the path *is*, whoever draws the icon for it.
///
/// A row shows this until the shell's icon arrives, so it has to answer for
/// every path - including the ones whose real icon wins.
pub fn kind_glyph(path: &Path) -> &'static str {
    // Checked before `is_dir`: a bundle *is* a directory, and showing a folder
    // glyph for an application would be a lie about what it is.
    if has_extension(path, &["app"]) {
        return "app";
    }

    if path.is_dir() {
        return "folder";
    }

    let Some(extension) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
    else {
        // No extension: an executable on Unix has no marker either, so the
        // honest answer is "a file".
        return "file";
    };

    match extension.as_str() {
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
    }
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

    fn glyph(name: &str) -> &'static str {
        kind_glyph(&PathBuf::from(name))
    }

    #[test]
    fn an_application_bundle_is_an_app_not_a_folder() {
        // A bundle *is* a directory on disk; the glyph must not say so.
        assert_eq!(glyph("/Applications/Xcode.app"), "app");
        assert_eq!(glyph("/Applications/Xcode.APP"), "app");
    }

    #[test]
    fn documents_map_to_their_kind() {
        assert_eq!(glyph("notes.md"), "txt");
        assert_eq!(glyph("report.pdf"), "pdf");
        assert_eq!(glyph("budget.xlsx"), "sheet");
        assert_eq!(glyph("deck.pptx"), "slides");
        assert_eq!(glyph("letter.docx"), "doc");
    }

    #[test]
    fn media_maps_to_its_kind() {
        assert_eq!(glyph("photo.JPG"), "image");
        assert_eq!(glyph("clip.mp4"), "video");
        assert_eq!(glyph("song.flac"), "audio");
    }

    #[test]
    fn code_and_config_are_distinguished() {
        assert_eq!(glyph("main.rs"), "code");
        assert_eq!(glyph("Cargo.toml"), "config");
    }

    #[test]
    fn an_unknown_extension_falls_back_to_a_plain_file() {
        assert_eq!(glyph("thing.qqq"), "file");
        assert_eq!(glyph("no-extension"), "file");
    }

    #[test]
    fn a_directory_is_a_folder() {
        // `kind_glyph` stats the path, so use one that exists.
        assert_eq!(kind_glyph(Path::new(env!("CARGO_MANIFEST_DIR"))), "folder");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_asks_the_system_only_about_bundles() {
        assert!(!wants_system_icon(Path::new("/tmp/notes.md")));
        assert!(wants_system_icon(Path::new("/Applications/Xcode.app")));
        assert_eq!(glyph_for(Path::new("notes.md")), Some("txt"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_asks_the_system_about_everything() {
        // The shell knows the icon of every file type; the glyph is only the
        // stand-in until the answer arrives.
        assert!(wants_system_icon(Path::new(
            r"C:
otes.md"
        )));
        assert!(wants_system_icon(Path::new(
            r"C:\Windows
otepad.exe"
        )));
        assert_eq!(
            glyph_for(Path::new(
                r"C:
otes.md"
            )),
            None
        );
        assert_eq!(
            kind_glyph(Path::new(
                r"C:
otes.md"
            )),
            "txt"
        );
    }

    #[test]
    fn an_icon_is_cached_per_file_type() {
        // Every .pdf shares one shell icon, so the cache must not grow with
        // the number of documents.
        assert_eq!(
            shell_icon_key(Path::new("a/report.PDF")),
            shell_icon_key(Path::new("b/other.pdf"))
        );
        assert_ne!(
            shell_icon_key(Path::new("a/report.pdf")),
            shell_icon_key(Path::new("a/report.docx"))
        );
    }

    #[test]
    fn a_program_or_shortcut_is_cached_per_file() {
        // These carry their own artwork, so two of them cannot share an entry.
        for name in ["a.exe", "b.exe", "a.lnk", "b.lnk", "a.appref-ms"] {
            assert_eq!(shell_icon_key(Path::new(name)), PathBuf::from(name));
        }
        assert_ne!(
            shell_icon_key(Path::new("a.exe")),
            shell_icon_key(Path::new("b.exe"))
        );
        // A bundle is a directory on disk, but its icon is its own.
        assert_eq!(
            shell_icon_key(Path::new("/Applications/Xcode.app")),
            PathBuf::from("/Applications/Xcode.app")
        );
    }

    #[test]
    fn an_icon_key_can_never_collide_with_a_real_path() {
        // Every synthetic key starts with a NUL, which no path may contain.
        let keys = [
            shell_icon_key(Path::new("no-extension")),
            shell_icon_key(Path::new("a.pdf")),
            shell_icon_key(Path::new(env!("CARGO_MANIFEST_DIR"))),
        ];
        for key in keys {
            let text = key.to_string_lossy().into_owned();
            assert!(text.starts_with('\0'), "key was {text:?}");
        }
    }
}
