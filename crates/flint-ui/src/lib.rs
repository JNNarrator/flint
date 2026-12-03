//! The launcher shell.
//!
//! Kept deliberately thin: `state` owns behaviour, `theme` owns appearance, and
//! `gpui_window` is the only file that knows a UI toolkit exists.

pub mod state;
pub mod theme;

#[cfg(feature = "gui")]
pub mod gpui_window;
#[cfg(feature = "gui")]
pub mod hotkey;

pub use state::{LauncherState, WINDOW_ROWS};
pub use theme::{Appearance, Theme, rgba};

#[cfg(feature = "gui")]
pub use gpui_window::run;
