//! Remembering where the launcher panel sits on each screen.
//!
//! The panel is a floating bar, not a document window: its size is decided by
//! the result list, but its **corner** is the user's choice. Remembering one
//! corner for the whole machine means dragging it to a second monitor and back
//! loses the first position, so positions are keyed by display.
//!
//! Restoring is deliberately conservative: a corner saved on a display that is
//! no longer attached is dropped (the panel opens centred on a live screen),
//! and a corner that no longer fits after a resolution change is clamped. A
//! panel that opens half off-screen reads as "the launcher is broken".

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Bumped when the on-disk shape changes incompatibly.
pub const VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Point {
    pub x: f32,
    pub y: f32,
}

impl Point {
    fn is_usable(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

/// A display's usable area, in the same coordinate space the window uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DisplayFrame {
    pub id: u64,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl DisplayFrame {
    fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.width / 2.0, self.y + self.height / 2.0)
    }
}

/// Which display contains a point (in the window coordinate space), if any.
pub fn display_at(displays: &[DisplayFrame], x: f32, y: f32) -> Option<u64> {
    displays
        .iter()
        .find(|display| display.contains(x, y))
        .map(|display| display.id)
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct PanelPositions {
    #[serde(default)]
    version: u32,
    /// The display the panel was last used on, so a summon can reopen there.
    #[serde(default)]
    last: Option<u64>,
    #[serde(default)]
    positions: BTreeMap<u64, Point>,
}

pub fn path_in(dir: &Path) -> PathBuf {
    dir.join("launcher.json")
}

pub fn load(path: &Path) -> PanelPositions {
    let Ok(text) = std::fs::read_to_string(path) else {
        return PanelPositions::default();
    };
    let Ok(mut saved) = serde_json::from_str::<PanelPositions>(&text) else {
        return PanelPositions::default();
    };
    if saved.version != VERSION {
        return PanelPositions::default();
    }
    saved.positions.retain(|_, point| point.is_usable());
    saved
}

pub fn save(path: &Path, positions: &PanelPositions) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(positions)
        .map_err(|error| std::io::Error::other(error.to_string()))?;
    std::fs::write(path, text)
}

impl PanelPositions {
    /// Which display a summon should appear on: the last one used, if it is
    /// still attached, otherwise the first.
    pub fn preferred_display(&self, displays: &[DisplayFrame]) -> Option<u64> {
        if let Some(last) = self.last
            && displays.iter().any(|display| display.id == last)
        {
            return Some(last);
        }
        displays.first().map(|display| display.id)
    }

    /// The saved corner for that display, clamped so the panel stays visible.
    ///
    /// `None` means "open centred": no history for this display, or the saved
    /// one belongs to a monitor that is gone.
    pub fn corner(&self, displays: &[DisplayFrame], width: f32, height: f32) -> Option<Point> {
        let id = self.preferred_display(displays)?;
        let display = displays.iter().find(|display| display.id == id)?;
        let saved = self.positions.get(&id)?;
        Some(Point {
            x: saved.x.clamp(
                display.x,
                (display.x + display.width - width).max(display.x),
            ),
            y: saved.y.clamp(
                display.y,
                (display.y + display.height - height).max(display.y),
            ),
        })
    }

    /// The display the panel was last used on, if any.
    pub fn last(&self) -> Option<u64> {
        self.last
    }

    /// The saved corner on a specific display, clamped to keep the panel
    /// visible. `None` when that display has no saved corner yet.
    pub fn corner_on(
        &self,
        displays: &[DisplayFrame],
        id: u64,
        width: f32,
        height: f32,
    ) -> Option<Point> {
        let display = displays.iter().find(|display| display.id == id)?;
        let saved = self.positions.get(&id)?;
        Some(Point {
            x: saved.x.clamp(
                display.x,
                (display.x + display.width - width).max(display.x),
            ),
            y: saved.y.clamp(
                display.y,
                (display.y + display.height - height).max(display.y),
            ),
        })
    }

    /// Record where the panel is now. The display is found from the panel's
    /// centre, so a drag that crosses screens is stored on the screen it
    /// actually ended up on.
    pub fn remember(&mut self, displays: &[DisplayFrame], corner: Point, width: f32, height: f32) {
        if !corner.is_usable() {
            return;
        }
        let center = (corner.x + width / 2.0, corner.y + height / 2.0);
        let display = displays
            .iter()
            .find(|display| display.contains(center.0, center.1))
            .or_else(|| {
                // Off every screen (mid-drag or a stale frame): keep it on the
                // nearest one by centre distance rather than dropping it.
                displays.iter().min_by(|a, b| {
                    let (ax, ay) = a.center();
                    let (bx, by) = b.center();
                    let da = (ax - center.0).powi(2) + (ay - center.1).powi(2);
                    let db = (bx - center.0).powi(2) + (by - center.1).powi(2);
                    da.total_cmp(&db)
                })
            });
        let Some(display) = display else {
            return;
        };
        self.version = VERSION;
        self.last = Some(display.id);
        self.positions.insert(display.id, corner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("flint-panel-{}-{name}", std::process::id()))
    }

    fn two_screens() -> Vec<DisplayFrame> {
        vec![
            DisplayFrame {
                id: 1,
                x: 0.0,
                y: 0.0,
                width: 1440.0,
                height: 900.0,
            },
            DisplayFrame {
                id: 2,
                x: 1440.0,
                y: 0.0,
                width: 1920.0,
                height: 1080.0,
            },
        ]
    }

    #[test]
    fn display_at_finds_the_screen_under_a_point() {
        let screens = two_screens();
        assert_eq!(display_at(&screens, 100.0, 100.0), Some(1));
        assert_eq!(display_at(&screens, 2000.0, 500.0), Some(2));
        // Outside every screen.
        assert_eq!(display_at(&screens, 5000.0, 500.0), None);
    }

    #[test]
    fn corner_on_clamps_to_the_named_display() {
        let screens = two_screens();
        let mut positions = PanelPositions::default();
        // Saved far to the right on display 2; corner_on must clamp it there.
        positions.positions.insert(2, Point { x: 99999.0, y: 0.0 });
        let corner = positions.corner_on(&screens, 2, 720.0, 227.0).unwrap();
        assert_eq!(corner.x, 1440.0 + 1920.0 - 720.0);
        assert_eq!(corner.y, 0.0);
        // No saved corner on display 1.
        assert!(positions.corner_on(&screens, 1, 720.0, 227.0).is_none());
    }

    #[test]
    fn positions_are_remembered_per_display() {
        let mut positions = PanelPositions::default();
        positions.remember(&two_screens(), Point { x: 100.0, y: 60.0 }, 720.0, 227.0);
        positions.remember(
            &two_screens(),
            Point {
                x: 1600.0,
                y: 300.0,
            },
            720.0,
            227.0,
        );
        assert_eq!(positions.preferred_display(&two_screens()), Some(2));
        assert_eq!(
            positions.corner(&two_screens(), 720.0, 227.0),
            Some(Point {
                x: 1600.0,
                y: 300.0
            })
        );
        // Back to the first screen: its own corner is still there.
        positions.last = Some(1);
        assert_eq!(
            positions.corner(&two_screens(), 720.0, 227.0),
            Some(Point { x: 100.0, y: 60.0 })
        );
    }

    #[test]
    fn a_corner_on_a_removed_display_means_open_centred() {
        let mut positions = PanelPositions::default();
        positions.remember(
            &two_screens(),
            Point {
                x: 1600.0,
                y: 300.0,
            },
            720.0,
            227.0,
        );
        let only_first = vec![two_screens()[0]];
        assert_eq!(positions.corner(&only_first, 720.0, 227.0), None);
        assert_eq!(positions.preferred_display(&only_first), Some(1));
    }

    #[test]
    fn a_corner_that_no_longer_fits_is_clamped() {
        let mut positions = PanelPositions::default();
        positions.remember(
            &two_screens(),
            Point {
                x: 3000.0,
                y: 2000.0,
            },
            720.0,
            227.0,
        );
        assert_eq!(
            positions.corner(&two_screens(), 720.0, 227.0),
            Some(Point {
                x: 1440.0 + 1920.0 - 720.0,
                y: 1080.0 - 227.0
            })
        );
    }

    #[test]
    fn a_round_trip_keeps_the_corner() {
        let path = temp("roundtrip.json");
        let _ = std::fs::remove_file(&path);
        let mut positions = PanelPositions::default();
        positions.remember(&two_screens(), Point { x: 120.0, y: 90.0 }, 720.0, 227.0);
        save(&path, &positions).unwrap();
        let loaded = load(&path);
        assert_eq!(
            loaded.corner(&two_screens(), 720.0, 227.0),
            Some(Point { x: 120.0, y: 90.0 })
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_corrupt_or_future_file_means_open_centred() {
        let path = temp("corrupt.json");
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(load(&path).corner(&two_screens(), 720.0, 227.0), None);

        std::fs::write(&path, br#"{"version":99,"last":1}"#).unwrap();
        assert_eq!(load(&path).corner(&two_screens(), 720.0, 227.0), None);
        let _ = std::fs::remove_file(&path);
    }
}
