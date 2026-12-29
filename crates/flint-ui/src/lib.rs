//! The launcher shell.
//!
//! Kept deliberately thin: `state` owns behaviour, `theme` owns appearance, and
//! `gpui_window` is the only file that knows a UI toolkit exists.

pub mod apps_provider;
pub mod brand;
pub mod file_icons;
pub mod highlight;
pub mod page;
pub mod page_store;
pub mod panel_store;
#[cfg(feature = "gui")]
pub mod plugin_hotkeys;
#[cfg(feature = "gui")]
pub mod plugin_window;
#[cfg(feature = "gui")]
pub mod plugin_windows;
pub mod plugins_provider;
pub mod query_history;
#[cfg(feature = "gui")]
pub mod quicklook;
pub mod recents;
pub mod settings_provider;
pub mod state;
pub mod system_provider;
pub mod theme;
#[cfg(feature = "gui")]
pub mod ui_icons;
#[cfg(feature = "gui")]
pub mod workspace;
#[cfg(feature = "gui")]
pub mod workspace_store;

#[cfg(feature = "gui")]
pub mod double_shift;
#[cfg(feature = "gui")]
pub mod gpui_window;
#[cfg(feature = "gui")]
pub mod hotkey;
#[cfg(feature = "gui")]
pub mod icons;
#[cfg(feature = "gui")]
pub mod kit_assets;
#[cfg(feature = "gui")]
pub mod list_adapter;
#[cfg(feature = "gui")]
pub mod theme_bridge;
#[cfg(feature = "gui")]
pub mod tray;

/// Native show/hide. GPUI 0.2.2 lacks a hide API, so this is the one file that
/// reaches past it. Kept separate so a future GPUI release makes it deletable.
#[cfg(all(feature = "gui", target_os = "macos"))]
pub mod mac_window;
#[cfg(all(feature = "gui", not(target_os = "macos")))]
#[path = "platform_window.rs"]
pub mod mac_window;

#[cfg(feature = "gui")]
pub use mac_window::NativeWindow;

pub use state::{LauncherState, WINDOW_ROWS};
pub use theme::{Appearance, GlassMode, Theme, rgba};

#[cfg(feature = "gui")]
pub use gpui_window::run;
