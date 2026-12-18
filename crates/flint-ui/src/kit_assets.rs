//! The application asset source: the kit's default component icons plus the
//! extra Lucide glyphs Flint's interface uses.
//!
//! The kit's default `Assets` carries only the component glyphs (101 SVGs);
//! the launcher additionally draws file-kind, notice and pin symbols from the
//! wider Lucide catalog, so those are embedded explicitly here and composed
//! over the defaults.

use std::borrow::Cow;

use gpui::{AssetSource, Result, SharedString};

gpui_kit_assets::icon_assets!(
    ExtraIcons,
    [
        AppWindow,
        Braces,
        Check,
        CircleX,
        Clipboard,
        ClockArrowUp,
        Copy,
        Database,
        Ellipsis,
        ExternalLink,
        File,
        FileArchive,
        FileCode,
        FileImage,
        FileMusic,
        FileSpreadsheet,
        FileSymlink,
        FileTerminal,
        FileText,
        FileVideoCamera,
        Folder,
        FolderOpen,
        FolderSearch,
        HardDrive,
        Info,
        Keyboard,
        Layers,
        Link,
        Moon,
        Package,
        Pin,
        PinOff,
        Plus,
        Power,
        Presentation,
        Puzzle,
        RefreshCw,
        Settings,
        Shield,
        SquareTerminal,
        Star,
        Sun,
        Trash,
        TriangleAlert,
        Type,
        Undo2,
        X,
    ]
);

/// Flint's asset source: selected extras first, then the kit's default set.
pub struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = ExtraIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit_assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut paths = gpui_kit_assets::Assets.list(path)?;
        paths.extend(ExtraIcons.list(path)?);
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}
