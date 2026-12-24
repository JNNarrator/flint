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
//!
//! Besides showing the launcher, the menu lists every open plugin window so a
//! window dragged to another desktop is never lost, and offers explicit
//! "全部收起" / "全部关闭" actions. Summoning the launcher never hides plugin
//! windows by itself; putting them away is always the user's choice.

use std::cell::RefCell;

use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tray_icon::{TrayIcon, TrayIconBuilder, TrayIconEvent};

const ID_SHOW: &str = "show";
const ID_PLUGINS: &str = "plugins";
const ID_HIDE_ALL: &str = "hide-all";
const ID_CLOSE_ALL: &str = "close-all";
const ID_QUIT: &str = "quit";
const WINDOW_PREFIX: &str = "window:";

/// What a menu click asks the application to do. Parsed from the crate-global
/// `MenuEvent` channel on the watcher thread, where the tray object itself is
/// out of reach (it is not `Send`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Show,
    ShowPlugins,
    FocusWindow(u64),
    HideAll,
    CloseAll,
    Quit,
}

pub fn parse_menu_id(id: &str) -> Option<TrayCommand> {
    match id {
        ID_SHOW => Some(TrayCommand::Show),
        ID_PLUGINS => Some(TrayCommand::ShowPlugins),
        ID_HIDE_ALL => Some(TrayCommand::HideAll),
        ID_CLOSE_ALL => Some(TrayCommand::CloseAll),
        ID_QUIT => Some(TrayCommand::Quit),
        other => other
            .strip_prefix(WINDOW_PREFIX)
            .and_then(|rest| rest.parse::<u64>().ok())
            .map(TrayCommand::FocusWindow),
    }
}

fn build_menu(windows: &[(u64, String)]) -> Result<Menu, Box<dyn std::error::Error>> {
    let menu = Menu::new();
    let show = MenuItem::with_id(ID_SHOW, "显示 Flint", true, None);
    let plugins = MenuItem::with_id(ID_PLUGINS, "插件…", true, None);
    let hide_all = MenuItem::with_id(ID_HIDE_ALL, "全部收起", !windows.is_empty(), None);
    let close_all = MenuItem::with_id(ID_CLOSE_ALL, "全部关闭", !windows.is_empty(), None);
    let quit = MenuItem::with_id(ID_QUIT, "退出", true, None);

    let windows_menu = Submenu::new("打开的窗口", true);
    if windows.is_empty() {
        let empty = MenuItem::new("没有打开的窗口", false, None);
        windows_menu.append(&empty)?;
    } else {
        for (id, title) in windows {
            let item = MenuItem::with_id(format!("{WINDOW_PREFIX}{id}"), title.clone(), true, None);
            windows_menu.append(&item)?;
        }
    }

    menu.append(&show)?;
    menu.append(&plugins)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&windows_menu)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&hide_all)?;
    menu.append(&close_all)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&quit)?;
    Ok(menu)
}

pub struct Tray {
    /// Dropping this removes the icon from the menu bar, so it lives as long as
    /// the application does.
    icon: TrayIcon,
    /// The window list baked into the current menu, to rebuild only on change.
    windows: RefCell<WindowList>,
}

/// The list of windows the menu was last built from.
///
/// Kept separate from the `TrayIcon` so the "did anything change?" decision is
/// testable without a menu bar.
#[derive(Debug, Default)]
struct WindowList {
    windows: Vec<(u64, String)>,
}

impl WindowList {
    /// Replace the list and report whether it actually differed. A plugin tab
    /// repainting its title must not rebuild the menu.
    fn update(&mut self, next: &[(u64, String)]) -> bool {
        if self.windows == next {
            return false;
        }
        self.windows = next.to_vec();
        true
    }
}

thread_local! {
    /// The tray icon on the UI thread.
    ///
    /// It lives here rather than in the controller so that a tab opening or
    /// closing can ask for a menu refresh from any thread: the request is
    /// dispatched to the main queue, which is the only thread allowed to touch
    /// an `NSStatusItem` / `Shell_NotifyIcon` item.
    static ACTIVE: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Adopt the tray icon. Must run on the UI thread; the icon stays for the life
/// of the process.
pub fn install(tray: Tray) {
    ACTIVE.with(|slot| *slot.borrow_mut() = Some(tray));
}

/// Rebuild the "打开的窗口" submenu from the current registry. Must run on the
/// UI thread.
pub fn refresh() {
    ACTIVE.with(|slot| {
        if let Some(tray) = slot.borrow().as_ref() {
            tray.set_windows(&crate::plugin_windows::live_windows());
        }
    });
}

/// Ask the UI thread to refresh the menu. Safe from the watcher thread and from
/// a tab opening or closing while the launcher is hidden.
pub fn request_refresh() {
    crate::mac_window::dispatch_on_main(refresh);
}

impl Tray {
    /// Must be called on the main thread: both platforms require it for the
    /// status item / notification icon.
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let empty: Vec<(u64, String)> = Vec::new();
        let menu = build_menu(&empty)?;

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
            icon,
            windows: RefCell::new(WindowList::default()),
        })
    }

    /// Rebuild the menu when the open plugin windows changed. Called on the
    /// main thread.
    pub fn set_windows(&self, windows: &[(u64, String)]) {
        if !self.windows.borrow_mut().update(windows) {
            return;
        }
        match build_menu(windows) {
            Ok(menu) => {
                self.icon.set_menu(Some(Box::new(menu)));
            }
            Err(error) => {
                // The menu still shows the old list; clear the snapshot so the
                // next change (or the next tick) tries again.
                self.windows.borrow_mut().windows.clear();
                tracing::warn!(target: "flint", %error, "could not update tray menu");
            }
        }
    }
}

/// Drain the tray event channels on the watcher thread. Left click on the icon
/// means "show me" on both platforms; menu entries are handled by the caller
/// through [`parse_menu_id`].
pub fn take_icon_click() -> bool {
    let mut clicked = false;
    while let Ok(event) = TrayIconEvent::receiver().try_recv() {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: tray_icon::MouseButton::Left,
                button_state: tray_icon::MouseButtonState::Up,
                ..
            }
        ) {
            clicked = true;
        }
    }
    clicked
}

/// Non-blocking drain of tray menu ids for callers that do not share the
/// watcher's channels (kept for tests / future single-threaded polling).
#[allow(dead_code)]
pub fn take_menu_commands() -> Vec<TrayCommand> {
    let mut commands = Vec::new();
    while let Ok(event) = MenuEvent::receiver().try_recv() {
        if let Some(command) = parse_menu_id(&event.id.0) {
            commands.push(command);
        }
    }
    commands
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_round_trip_to_commands() {
        assert_eq!(parse_menu_id("show"), Some(TrayCommand::Show));
        assert_eq!(parse_menu_id("plugins"), Some(TrayCommand::ShowPlugins));
        assert_eq!(parse_menu_id("hide-all"), Some(TrayCommand::HideAll));
        assert_eq!(parse_menu_id("close-all"), Some(TrayCommand::CloseAll));
        assert_eq!(parse_menu_id("quit"), Some(TrayCommand::Quit));
        assert_eq!(
            parse_menu_id("window:1003"),
            Some(TrayCommand::FocusWindow(1003))
        );
        assert_eq!(parse_menu_id("window:not-a-number"), None);
        assert_eq!(parse_menu_id("unknown"), None);
    }

    #[test]
    fn a_window_title_with_a_colon_is_not_mistaken_for_an_id() {
        // Titles are labels only; the id keeps its own prefix and numeric tail.
        assert_eq!(parse_menu_id("window:7"), Some(TrayCommand::FocusWindow(7)));
    }

    #[test]
    fn the_window_list_only_reports_real_changes() {
        let mut list = WindowList::default();
        assert!(list.update(&[(1, "编辑 json".to_string())]));
        assert!(
            !list.update(&[(1, "编辑 json".to_string())]),
            "an unchanged list must not rebuild the menu"
        );
        assert!(
            list.update(&[(1, "编辑 json".to_string()), (2, "剪贴板".to_string())]),
            "a new tab is a change"
        );
        assert!(
            list.update(&[(1, "改过的标题".to_string()), (2, "剪贴板".to_string())]),
            "a changed title is a change"
        );
        assert!(list.update(&[]), "closing the last tab is a change");
        assert!(!list.update(&[]));
    }
}
