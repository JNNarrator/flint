//! The interface icon set: Flint's glyph names mapped onto Lucide.
//!
//! Every glyph is a Lucide SVG from `gpui_kit_assets` (the bundle the kit
//! components already render with), so the launcher, settings, plugin windows
//! and kit controls share one stroke style and one asset source. A missing
//! name is `None`, not a hole in the interface: plugins may ask for a symbol
//! the set does not carry, and a blank slot is better than a crashed launcher.

use gpui::{Hsla, Styled as _};
use gpui_kit_assets::IconName as Lucide;

/// The Lucide icon for a Flint glyph name, or `None` when unknown.
///
/// The names are the historical Flint symbol vocabulary (also what plugin
/// manifests ask for). The four old protocol names keep working.
pub fn lucide(name: &str) -> Option<Lucide> {
    Some(match name {
        "add" => Lucide::Plus,
        "alias" => Lucide::FileSymlink,
        "app" => Lucide::AppWindow,
        "archive" => Lucide::FileArchive,
        "audio" => Lucide::FileMusic,
        "calculator" => Lucide::Calculator,
        "camera" => Lucide::Camera,
        "check" => Lucide::Check,
        "clipboard" => Lucide::Clipboard,
        "clock" => Lucide::Clock,
        "code" => Lucide::FileCode,
        "config" => Lucide::Braces,
        "copy" => Lucide::Copy,
        "db" => Lucide::Database,
        "disk" => Lucide::HardDrive,
        "doc" => Lucide::FileText,
        "error" => Lucide::CircleX,
        "executable" => Lucide::FileTerminal,
        "external" => Lucide::ExternalLink,
        "file" => Lucide::File,
        "folder" => Lucide::Folder,
        "folder-open" => Lucide::FolderOpen,
        "font" => Lucide::Type,
        "globe" => Lucide::Globe,
        "history" => Lucide::ClockArrowUp,
        "image" => Lucide::FileImage,
        "info" => Lucide::Info,
        "keyboard" => Lucide::Keyboard,
        "layers" => Lucide::Layers,
        "link" => Lucide::Link,
        "monitor" => Lucide::Monitor,
        "moon" => Lucide::Moon,
        "more" => Lucide::Ellipsis,
        "network" => Lucide::Network,
        "package" => Lucide::Package,
        "pdf" => Lucide::FileText,
        "plugin" => Lucide::Puzzle,
        "power" => Lucide::Power,
        "refresh" => Lucide::RefreshCw,
        "remove" => Lucide::X,
        "reveal" => Lucide::FolderSearch,
        "search" => Lucide::Search,
        "settings" => Lucide::Settings,
        "sheet" => Lucide::FileSpreadsheet,
        "shield" => Lucide::Shield,
        "slides" => Lucide::Presentation,
        "star" => Lucide::Star,
        "sun" => Lucide::Sun,
        "terminal" => Lucide::SquareTerminal,
        "trash" => Lucide::Trash,
        "txt" => Lucide::FileText,
        "undo" => Lucide::Undo2,
        "video" => Lucide::FileVideoCamera,
        "warning" => Lucide::TriangleAlert,
        "window" => Lucide::AppWindow,
        // The names the protocol used before this set existed.
        "puzzlepiece" => Lucide::Puzzle,
        "braces" => Lucide::Braces,
        "gearshape" => Lucide::Settings,
        "magnifyingglass" => Lucide::Search,
        _ => return None,
    })
}

/// A Lucide icon element for a Flint glyph name, tinted with `color`.
///
/// The caller sets the size (`.with_size(px(..))`); the icon has no intrinsic
/// pixel size beyond the current text style.
pub fn icon(name: &str, color: impl Into<Hsla>) -> Option<gpui_component::Icon> {
    let lucide = lucide(name)?;
    let color = color.into();
    Some(gpui_component::Icon::new(lucide).text_color(color))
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
    fn every_name_maps_to_a_lucide_icon() {
        for name in NAMES {
            assert!(lucide(name).is_some(), "{name} has no Lucide mapping");
            assert!(icon(name, gpui::transparent_black()).is_some());
        }
    }

    #[test]
    fn an_unknown_name_is_none_not_a_panic() {
        assert!(icon("definitely-not-an-icon", gpui::transparent_black()).is_none());
    }

    #[test]
    fn the_old_protocol_names_still_work() {
        // Plugins in the wild ask for these.
        assert!(icon("puzzlepiece", gpui::transparent_black()).is_some());
        assert!(icon("braces", gpui::transparent_black()).is_some());
        assert!(icon("gearshape", gpui::transparent_black()).is_some());
        assert!(icon("magnifyingglass", gpui::transparent_black()).is_some());
    }
}
