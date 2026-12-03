//! The launcher shell.
//!
//! Kept deliberately thin and toolkit-agnostic: `state` owns all behaviour and
//! `theme` owns all appearance, so swapping the drawing layer does not touch
//! either. The GPUI view itself is still to come - the design document
//! schedules it after the M0 spike validates hotkey, focus, IME and frame time.

pub mod state;
pub mod theme;

pub use state::{LauncherState, WINDOW_ROWS};
pub use theme::{Appearance, Theme, rgba};
