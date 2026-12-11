//! The menu bar / notification area icon.
//!
//! A launcher that lives only in a hotkey has no discoverable presence: once
//! the window is hidden there is nothing on screen to say it is running, and
//! nothing to click when the hotkey is forgotten or stolen by another app. The
//! tray icon is that presence.
//!
//! Built on `tray-icon`, which is a thin layer over `NSStatusItem` on macOS and
//! `Shell_NotifyIcon` on Windows. Writing those by hand would mean declaring an
//! Objective-C class and a window procedure just to receive two menu clicks.

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

/// What a menu click asks the application to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayAction {
    Show,
    /// Show the launcher on the plugin manager page.
    ShowPlugins,
    Quit,
}

pub struct Tray {
    /// Dropping this removes the icon from the menu bar, so it lives as long as
    /// the application does.
    _icon: TrayIcon,
    show_id: MenuId,
    plugins_id: MenuId,
    quit_id: MenuId,
}

impl Tray {
    /// Must be called on the main thread: both platforms require it for the
    /// status item / notification icon.
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let menu = Menu::new();
        let show = MenuItem::new("显示 Flint", true, None);
        let plugins = MenuItem::new("插件…", true, None);
        let quit = MenuItem::new("退出", true, None);
        // `menu::Error` and `tray_icon::Error` are separate types; boxing keeps
        // the caller from having to care which half failed.
        menu.append(&show)?;
        menu.append(&plugins)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&quit)?;

        // The flame mark, as a template image: macOS recolours a template for
        // light and dark menu bars, so one asset covers both instead of us
        // guessing which theme the menu bar is in.
        let (rgba, width, height) = crate::brand::tray_rgba();
        let icon = tray_icon::Icon::from_rgba(rgba, width, height)?;

        let icon = TrayIconBuilder::new()
            .with_icon(icon)
            .with_icon_as_template(cfg!(target_os = "macos"))
            .with_tooltip("Flint")
            .with_menu(Box::new(menu))
            .build()?;

        Ok(Self {
            _icon: icon,
            show_id: show.id().clone(),
            plugins_id: plugins.id().clone(),
            quit_id: quit.id().clone(),
        })
    }

    /// Non-blocking poll. Called from the controller loop, never blocks the UI.
    /// The menu item ids, for polling the crate-global event channels from
    /// a thread that cannot own the tray (it is not Send). Order:
    /// (show, plugins, quit).
    pub fn action_ids(&self) -> (MenuId, MenuId, MenuId) {
        (
            self.show_id.clone(),
            self.plugins_id.clone(),
            self.quit_id.clone(),
        )
    }

    pub fn poll(&self) -> Option<TrayAction> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.show_id {
                return Some(TrayAction::Show);
            }
            if event.id == self.plugins_id {
                return Some(TrayAction::ShowPlugins);
            }
            if event.id == self.quit_id {
                return Some(TrayAction::Quit);
            }
        }
        // A left click on the icon itself means "show me" on both platforms.
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: tray_icon::MouseButton::Left,
                    button_state: tray_icon::MouseButtonState::Up,
                    ..
                }
            ) {
                return Some(TrayAction::Show);
            }
        }
        None
    }
}
