//! The interface icon set, compiled into the binary.
//!
//! 49 glyphs, dark and light variants, drawn on a 24x24 grid. Generated from
//! the masters in the brand pack; see `packaging/icons/ui-README.md` for the
//! drawing rules.
//!
//! Everything is embedded: a missing icon should be a compile error, not a hole
//! in the interface.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use gpui::{ImageSource, RenderImage};
use image::Frame;

use crate::brand::Artwork;

const DARK_ADD: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/add-96.png");
const LIGHT_ADD: &[u8] = include_bytes!("../../../packaging/icons/ui-light/add-96.png");
const DARK_ALIAS: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/alias-96.png");
const LIGHT_ALIAS: &[u8] = include_bytes!("../../../packaging/icons/ui-light/alias-96.png");
const DARK_APP: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/app-96.png");
const LIGHT_APP: &[u8] = include_bytes!("../../../packaging/icons/ui-light/app-96.png");
const DARK_ARCHIVE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/archive-96.png");
const LIGHT_ARCHIVE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/archive-96.png");
const DARK_AUDIO: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/audio-96.png");
const LIGHT_AUDIO: &[u8] = include_bytes!("../../../packaging/icons/ui-light/audio-96.png");
const DARK_CHECK: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/check-96.png");
const LIGHT_CHECK: &[u8] = include_bytes!("../../../packaging/icons/ui-light/check-96.png");
const DARK_CLIPBOARD: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/clipboard-96.png");
const LIGHT_CLIPBOARD: &[u8] = include_bytes!("../../../packaging/icons/ui-light/clipboard-96.png");
const DARK_CODE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/code-96.png");
const LIGHT_CODE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/code-96.png");
const DARK_CONFIG: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/config-96.png");
const LIGHT_CONFIG: &[u8] = include_bytes!("../../../packaging/icons/ui-light/config-96.png");
const DARK_COPY: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/copy-96.png");
const LIGHT_COPY: &[u8] = include_bytes!("../../../packaging/icons/ui-light/copy-96.png");
const DARK_DB: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/db-96.png");
const LIGHT_DB: &[u8] = include_bytes!("../../../packaging/icons/ui-light/db-96.png");
const DARK_DISK: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/disk-96.png");
const LIGHT_DISK: &[u8] = include_bytes!("../../../packaging/icons/ui-light/disk-96.png");
const DARK_DOC: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/doc-96.png");
const LIGHT_DOC: &[u8] = include_bytes!("../../../packaging/icons/ui-light/doc-96.png");
const DARK_ERROR: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/error-96.png");
const LIGHT_ERROR: &[u8] = include_bytes!("../../../packaging/icons/ui-light/error-96.png");
const DARK_EXECUTABLE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/executable-96.png");
const LIGHT_EXECUTABLE: &[u8] =
    include_bytes!("../../../packaging/icons/ui-light/executable-96.png");
const DARK_EXTERNAL: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/external-96.png");
const LIGHT_EXTERNAL: &[u8] = include_bytes!("../../../packaging/icons/ui-light/external-96.png");
const DARK_FILE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/file-96.png");
const LIGHT_FILE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/file-96.png");
const DARK_FOLDER: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/folder-96.png");
const LIGHT_FOLDER: &[u8] = include_bytes!("../../../packaging/icons/ui-light/folder-96.png");
const DARK_FOLDER_OPEN: &[u8] =
    include_bytes!("../../../packaging/icons/ui-dark/folder-open-96.png");
const LIGHT_FOLDER_OPEN: &[u8] =
    include_bytes!("../../../packaging/icons/ui-light/folder-open-96.png");
const DARK_FONT: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/font-96.png");
const LIGHT_FONT: &[u8] = include_bytes!("../../../packaging/icons/ui-light/font-96.png");
const DARK_HISTORY: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/history-96.png");
const LIGHT_HISTORY: &[u8] = include_bytes!("../../../packaging/icons/ui-light/history-96.png");
const DARK_IMAGE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/image-96.png");
const LIGHT_IMAGE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/image-96.png");
const DARK_INFO: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/info-96.png");
const LIGHT_INFO: &[u8] = include_bytes!("../../../packaging/icons/ui-light/info-96.png");
const DARK_KEYBOARD: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/keyboard-96.png");
const LIGHT_KEYBOARD: &[u8] = include_bytes!("../../../packaging/icons/ui-light/keyboard-96.png");
const DARK_LAYERS: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/layers-96.png");
const LIGHT_LAYERS: &[u8] = include_bytes!("../../../packaging/icons/ui-light/layers-96.png");
const DARK_LINK: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/link-96.png");
const LIGHT_LINK: &[u8] = include_bytes!("../../../packaging/icons/ui-light/link-96.png");
const DARK_MOON: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/moon-96.png");
const LIGHT_MOON: &[u8] = include_bytes!("../../../packaging/icons/ui-light/moon-96.png");
const DARK_MORE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/more-96.png");
const LIGHT_MORE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/more-96.png");
const DARK_PACKAGE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/package-96.png");
const LIGHT_PACKAGE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/package-96.png");
const DARK_PDF: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/pdf-96.png");
const LIGHT_PDF: &[u8] = include_bytes!("../../../packaging/icons/ui-light/pdf-96.png");
const DARK_PLUGIN: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/plugin-96.png");
const LIGHT_PLUGIN: &[u8] = include_bytes!("../../../packaging/icons/ui-light/plugin-96.png");
const DARK_POWER: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/power-96.png");
const LIGHT_POWER: &[u8] = include_bytes!("../../../packaging/icons/ui-light/power-96.png");
const DARK_REFRESH: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/refresh-96.png");
const LIGHT_REFRESH: &[u8] = include_bytes!("../../../packaging/icons/ui-light/refresh-96.png");
const DARK_REMOVE: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/remove-96.png");
const LIGHT_REMOVE: &[u8] = include_bytes!("../../../packaging/icons/ui-light/remove-96.png");
const DARK_REVEAL: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/reveal-96.png");
const LIGHT_REVEAL: &[u8] = include_bytes!("../../../packaging/icons/ui-light/reveal-96.png");
const DARK_SEARCH: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/search-96.png");
const LIGHT_SEARCH: &[u8] = include_bytes!("../../../packaging/icons/ui-light/search-96.png");
const DARK_SETTINGS: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/settings-96.png");
const LIGHT_SETTINGS: &[u8] = include_bytes!("../../../packaging/icons/ui-light/settings-96.png");
const DARK_SHEET: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/sheet-96.png");
const LIGHT_SHEET: &[u8] = include_bytes!("../../../packaging/icons/ui-light/sheet-96.png");
const DARK_SHIELD: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/shield-96.png");
const LIGHT_SHIELD: &[u8] = include_bytes!("../../../packaging/icons/ui-light/shield-96.png");
const DARK_SLIDES: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/slides-96.png");
const LIGHT_SLIDES: &[u8] = include_bytes!("../../../packaging/icons/ui-light/slides-96.png");
const DARK_STAR: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/star-96.png");
const LIGHT_STAR: &[u8] = include_bytes!("../../../packaging/icons/ui-light/star-96.png");
const DARK_SUN: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/sun-96.png");
const LIGHT_SUN: &[u8] = include_bytes!("../../../packaging/icons/ui-light/sun-96.png");
const DARK_TERMINAL: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/terminal-96.png");
const LIGHT_TERMINAL: &[u8] = include_bytes!("../../../packaging/icons/ui-light/terminal-96.png");
const DARK_TRASH: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/trash-96.png");
const LIGHT_TRASH: &[u8] = include_bytes!("../../../packaging/icons/ui-light/trash-96.png");
const DARK_TXT: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/txt-96.png");
const LIGHT_TXT: &[u8] = include_bytes!("../../../packaging/icons/ui-light/txt-96.png");
const DARK_UNDO: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/undo-96.png");
const LIGHT_UNDO: &[u8] = include_bytes!("../../../packaging/icons/ui-light/undo-96.png");
const DARK_VIDEO: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/video-96.png");
const LIGHT_VIDEO: &[u8] = include_bytes!("../../../packaging/icons/ui-light/video-96.png");
const DARK_WARNING: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/warning-96.png");
const LIGHT_WARNING: &[u8] = include_bytes!("../../../packaging/icons/ui-light/warning-96.png");
const DARK_WINDOW: &[u8] = include_bytes!("../../../packaging/icons/ui-dark/window-96.png");
const LIGHT_WINDOW: &[u8] = include_bytes!("../../../packaging/icons/ui-light/window-96.png");

/// The PNG bytes for one icon.
fn bytes(name: &str, artwork: Artwork) -> Option<&'static [u8]> {
    let pair = match name {
        "add" => Some((DARK_ADD, LIGHT_ADD)),
        "alias" => Some((DARK_ALIAS, LIGHT_ALIAS)),
        "app" => Some((DARK_APP, LIGHT_APP)),
        "archive" => Some((DARK_ARCHIVE, LIGHT_ARCHIVE)),
        "audio" => Some((DARK_AUDIO, LIGHT_AUDIO)),
        "check" => Some((DARK_CHECK, LIGHT_CHECK)),
        "clipboard" => Some((DARK_CLIPBOARD, LIGHT_CLIPBOARD)),
        "code" => Some((DARK_CODE, LIGHT_CODE)),
        "config" => Some((DARK_CONFIG, LIGHT_CONFIG)),
        "copy" => Some((DARK_COPY, LIGHT_COPY)),
        "db" => Some((DARK_DB, LIGHT_DB)),
        "disk" => Some((DARK_DISK, LIGHT_DISK)),
        "doc" => Some((DARK_DOC, LIGHT_DOC)),
        "error" => Some((DARK_ERROR, LIGHT_ERROR)),
        "executable" => Some((DARK_EXECUTABLE, LIGHT_EXECUTABLE)),
        "external" => Some((DARK_EXTERNAL, LIGHT_EXTERNAL)),
        "file" => Some((DARK_FILE, LIGHT_FILE)),
        "folder" => Some((DARK_FOLDER, LIGHT_FOLDER)),
        "folder-open" => Some((DARK_FOLDER_OPEN, LIGHT_FOLDER_OPEN)),
        "font" => Some((DARK_FONT, LIGHT_FONT)),
        "history" => Some((DARK_HISTORY, LIGHT_HISTORY)),
        "image" => Some((DARK_IMAGE, LIGHT_IMAGE)),
        "info" => Some((DARK_INFO, LIGHT_INFO)),
        "keyboard" => Some((DARK_KEYBOARD, LIGHT_KEYBOARD)),
        "layers" => Some((DARK_LAYERS, LIGHT_LAYERS)),
        "link" => Some((DARK_LINK, LIGHT_LINK)),
        "moon" => Some((DARK_MOON, LIGHT_MOON)),
        "more" => Some((DARK_MORE, LIGHT_MORE)),
        "package" => Some((DARK_PACKAGE, LIGHT_PACKAGE)),
        "pdf" => Some((DARK_PDF, LIGHT_PDF)),
        "plugin" => Some((DARK_PLUGIN, LIGHT_PLUGIN)),
        "power" => Some((DARK_POWER, LIGHT_POWER)),
        "refresh" => Some((DARK_REFRESH, LIGHT_REFRESH)),
        "remove" => Some((DARK_REMOVE, LIGHT_REMOVE)),
        "reveal" => Some((DARK_REVEAL, LIGHT_REVEAL)),
        "search" => Some((DARK_SEARCH, LIGHT_SEARCH)),
        "settings" => Some((DARK_SETTINGS, LIGHT_SETTINGS)),
        "sheet" => Some((DARK_SHEET, LIGHT_SHEET)),
        "shield" => Some((DARK_SHIELD, LIGHT_SHIELD)),
        "slides" => Some((DARK_SLIDES, LIGHT_SLIDES)),
        "star" => Some((DARK_STAR, LIGHT_STAR)),
        "sun" => Some((DARK_SUN, LIGHT_SUN)),
        "terminal" => Some((DARK_TERMINAL, LIGHT_TERMINAL)),
        "trash" => Some((DARK_TRASH, LIGHT_TRASH)),
        "txt" => Some((DARK_TXT, LIGHT_TXT)),
        "undo" => Some((DARK_UNDO, LIGHT_UNDO)),
        "video" => Some((DARK_VIDEO, LIGHT_VIDEO)),
        "warning" => Some((DARK_WARNING, LIGHT_WARNING)),
        "window" => Some((DARK_WINDOW, LIGHT_WINDOW)),
        _ => return None,
    };
    let pair = pair.unwrap();
    Some(match artwork {
        Artwork::Dark => pair.0,
        Artwork::Light => pair.1,
    })
}

/// Decoded icons, one per (name, theme).
///
/// Decoding a PNG on every frame would be absurd, and the set is immutable, so
/// the first use pays for it and the rest are clones of an Arc.
/// Keyed by name and theme.
type Cache = HashMap<(String, bool), Arc<RenderImage>>;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// An icon ready to hand to `gpui::img`, or `None` for an unknown name.
///
/// Unknown names are not an error: a plugin may ask for a glyph that does not
/// exist in this set, and a blank slot is better than a crashed launcher.
pub fn icon(name: &str, artwork: Artwork) -> Option<ImageSource> {
    let Some(bytes) = bytes(name, artwork) else {
        // The names the protocol used before this set existed.
        return match name {
            "puzzlepiece" => icon("plugin", artwork),
            "braces" => icon("config", artwork),
            "gearshape" => icon("settings", artwork),
            "magnifyingglass" => icon("search", artwork),
            _ => None,
        };
    };

    let key = (name.to_string(), artwork == Artwork::Dark);
    let mut cache = cache().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(render) = cache.get(&key) {
        return Some(ImageSource::Render(render.clone()));
    }

    let mut image = image::load_from_memory(bytes).ok()?.to_rgba8();
    // GPUI uploads BGRA; skipping the swap renders a different colour.
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut frames: smallvec::SmallVec<[Frame; 1]> = smallvec::SmallVec::new();
    frames.push(Frame::new(image));
    let render = Arc::new(RenderImage::new(frames));
    cache.insert(key, render.clone());
    Some(ImageSource::Render(render))
}

/// Every name in the set, for tests that check the mapping stays complete.
pub const NAMES: &[&str] = &[
    "add",
    "alias",
    "app",
    "archive",
    "audio",
    "check",
    "clipboard",
    "code",
    "config",
    "copy",
    "db",
    "disk",
    "doc",
    "error",
    "executable",
    "external",
    "file",
    "folder",
    "folder-open",
    "font",
    "history",
    "image",
    "info",
    "keyboard",
    "layers",
    "link",
    "moon",
    "more",
    "package",
    "pdf",
    "plugin",
    "power",
    "refresh",
    "remove",
    "reveal",
    "search",
    "settings",
    "sheet",
    "shield",
    "slides",
    "star",
    "sun",
    "terminal",
    "trash",
    "txt",
    "undo",
    "video",
    "warning",
    "window",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_name_resolves_in_both_themes() {
        for name in NAMES {
            for artwork in [Artwork::Dark, Artwork::Light] {
                assert!(
                    icon(name, artwork).is_some(),
                    "{name} is missing from the {artwork:?} set"
                );
            }
        }
    }

    #[test]
    fn an_unknown_name_is_none_not_a_panic() {
        assert!(icon("definitely-not-an-icon", Artwork::Dark).is_none());
    }

    #[test]
    fn the_old_protocol_names_still_work() {
        // Plugins in the wild ask for these.
        assert!(icon("puzzlepiece", Artwork::Dark).is_some());
        assert!(icon("braces", Artwork::Dark).is_some());
    }
}
