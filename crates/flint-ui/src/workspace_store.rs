//! Remembering where the plugin workspace window was.
//!
//! Geometry is not a setting: it belongs to the machine's screens, not to the
//! user's preferences, so it lives in its own small file instead of the
//! commented TOML config. A missing or unreadable file just means "open
//! centred", which is always safe.
//!
//! The saved frame is validated on load. A window last used on a display that
//! is now unplugged would otherwise open entirely off screen, which reads as
//! "the workspace is broken" rather than "the monitor is gone".

use std::path::{Path, PathBuf};

/// Bumped when the on-disk shape changes incompatibly.
pub const VERSION: u32 = 1;

/// The smallest frame worth restoring. Below this a title bar and a tab bar do
/// not fit, and the window is effectively lost.
pub const MIN_WIDTH: f32 = 480.0;
pub const MIN_HEIGHT: f32 = 320.0;
/// A ceiling so a corrupt file cannot ask for a 10,000-pixel window.
pub const MAX_WIDTH: f32 = 6000.0;
pub const MAX_HEIGHT: f32 = 4000.0;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Bounds {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Bounds {
    pub fn is_usable(&self) -> bool {
        [self.x, self.y, self.width, self.height]
            .iter()
            .all(|value| value.is_finite())
            && (MIN_WIDTH..=MAX_WIDTH).contains(&self.width)
            && (MIN_HEIGHT..=MAX_HEIGHT).contains(&self.height)
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Snapshot {
    version: u32,
    bounds: Bounds,
}

pub fn path_in(dir: &Path) -> PathBuf {
    dir.join("workspace.json")
}

/// Read the saved frame. Anything suspicious is treated as "no saved frame".
pub fn load(path: &Path) -> Option<Bounds> {
    let text = std::fs::read_to_string(path).ok()?;
    let snapshot: Snapshot = serde_json::from_str(&text).ok()?;
    (snapshot.version == VERSION && snapshot.bounds.is_usable()).then_some(snapshot.bounds)
}

pub fn save(path: &Path, bounds: Bounds) -> std::io::Result<()> {
    if !bounds.is_usable() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let snapshot = Snapshot {
        version: VERSION,
        bounds,
    };
    let text = serde_json::to_string_pretty(&snapshot)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    std::fs::write(path, text)
}

/// Keep a restored frame on a screen that exists right now.
///
/// A frame whose centre is still on a display is kept as-is (size clipped to
/// that display). Anything else is centred on the first display.
pub fn clamp_to_displays(bounds: Bounds, displays: &[Bounds]) -> Bounds {
    let (cx, cy) = bounds.center();
    if let Some(display) = displays.iter().find(|display| {
        cx >= display.x
            && cx <= display.x + display.width
            && cy >= display.y
            && cy <= display.y + display.height
    }) {
        let width = bounds
            .width
            .clamp(MIN_WIDTH, (display.width * 0.95).max(MIN_WIDTH));
        let height = bounds
            .height
            .clamp(MIN_HEIGHT, (display.height * 0.95).max(MIN_HEIGHT));
        let x = bounds.x.clamp(
            display.x,
            (display.x + display.width - width).max(display.x),
        );
        let y = bounds.y.clamp(
            display.y,
            (display.y + display.height - height).max(display.y),
        );
        return Bounds {
            x,
            y,
            width,
            height,
        };
    }

    let Some(display) = displays.first() else {
        return bounds;
    };
    let width = bounds
        .width
        .clamp(MIN_WIDTH, (display.width * 0.9).max(MIN_WIDTH));
    let height = bounds
        .height
        .clamp(MIN_HEIGHT, (display.height * 0.9).max(MIN_HEIGHT));
    Bounds {
        x: display.x + (display.width - width) / 2.0,
        y: display.y + (display.height - height) / 2.0,
        width,
        height,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "flint-workspace-store-{}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn a_frame_round_trips() {
        let path = temp("roundtrip.json");
        let _ = std::fs::remove_file(&path);
        let bounds = Bounds {
            x: 120.0,
            y: 80.0,
            width: 1100.0,
            height: 720.0,
        };
        save(&path, bounds).unwrap();
        assert_eq!(load(&path), Some(bounds));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_missing_or_corrupt_file_means_open_centred() {
        assert_eq!(load(&temp("absent.json")), None);
        let path = temp("corrupt.json");
        std::fs::write(&path, "not json").unwrap();
        assert_eq!(load(&path), None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn an_unusable_frame_is_ignored() {
        let path = temp("bad.json");
        for bounds in [
            Bounds {
                x: 0.0,
                y: 0.0,
                width: 0.0,
                height: 700.0,
            },
            Bounds {
                x: f32::NAN,
                y: 0.0,
                width: 900.0,
                height: 700.0,
            },
            Bounds {
                x: 0.0,
                y: 0.0,
                width: 99_000.0,
                height: 700.0,
            },
        ] {
            save(&path, bounds).unwrap();
            assert_eq!(load(&path), None, "{bounds:?} must not be restored");
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_frame_on_a_removed_display_is_centred_on_a_live_one() {
        let displays = [Bounds {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        }];
        let restored = clamp_to_displays(
            Bounds {
                x: 3000.0,
                y: 2000.0,
                width: 1000.0,
                height: 700.0,
            },
            &displays,
        );
        assert_eq!(restored.x, 220.0);
        assert_eq!(restored.y, 100.0);
        assert_eq!(restored.width, 1000.0);
        assert_eq!(restored.height, 700.0);
    }

    #[test]
    fn a_frame_still_on_screen_keeps_its_position() {
        let displays = [Bounds {
            x: 0.0,
            y: 0.0,
            width: 1440.0,
            height: 900.0,
        }];
        let restored = clamp_to_displays(
            Bounds {
                x: 100.0,
                y: 120.0,
                width: 1000.0,
                height: 700.0,
            },
            &displays,
        );
        assert_eq!(
            restored,
            Bounds {
                x: 100.0,
                y: 120.0,
                width: 1000.0,
                height: 700.0,
            }
        );
    }
}
