//! Plugin windows the host knows about, plus the `ui.pin` service.
//!
//! A plugin names the window it wants pinned by the id it was handed. The
//! host must not take that number on faith: every open detached window is
//! recorded here with the plugin that owns it, and `ui.pin` only accepts a
//! window whose owner matches the calling plugin. Window ids are per-launcher
//! (a counter), so a plugin cannot pin or move the launcher or another
//! plugin's window by guessing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use crate::mac_window::NativeWindow;

/// One live detached plugin window.
struct OwnedWindow {
    plugin: String,
    title: String,
    native: NativeWindow,
    alive: Arc<AtomicBool>,
    pinned: bool,
    /// True when the window is a tab inside the shared workspace: its
    /// `native` is the workspace window, and focus/close go through the
    /// workspace rather than raw AppKit calls on the shared window.
    embedded: bool,
}

impl OwnedWindow {
    fn is_alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }
}

fn windows() -> &'static Mutex<HashMap<u64, OwnedWindow>> {
    static WINDOWS: OnceLock<Mutex<HashMap<u64, OwnedWindow>>> = OnceLock::new();
    WINDOWS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Record a newly created detached window. Called on the main thread with
/// the NSWindow/HWND in hand.
pub(crate) fn register(
    plugin: &str,
    window: u64,
    title: &str,
    native: NativeWindow,
    alive: Arc<AtomicBool>,
) {
    insert(plugin, window, title, native, alive, false);
}

/// Record a tab in the shared workspace window. The native handle is the
/// workspace window; focusing or closing this tab is routed through it.
pub(crate) fn register_embedded(
    plugin: &str,
    window: u64,
    title: &str,
    native: NativeWindow,
    alive: Arc<AtomicBool>,
) {
    insert(plugin, window, title, native, alive, true);
}

fn insert(
    plugin: &str,
    window: u64,
    title: &str,
    native: NativeWindow,
    alive: Arc<AtomicBool>,
    embedded: bool,
) {
    windows().lock().unwrap_or_else(|e| e.into_inner()).insert(
        window,
        OwnedWindow {
            plugin: plugin.to_string(),
            title: title.to_string(),
            native,
            alive,
            pinned: false,
            embedded,
        },
    );
}

/// Forget a window when its view drops.
pub(crate) fn unregister(window: u64) {
    windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&window);
}

/// The native handle for a window, only if it belongs to `plugin` and is
/// still alive.
pub(crate) fn native_for(plugin: &str, window: u64) -> Option<NativeWindow> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.get(&window)?;
    (entry.plugin == plugin && entry.is_alive() && entry.native.is_valid()).then_some(entry.native)
}

/// A live window owned by `plugin`, if any, with whether it is embedded.
fn find_entry_by_plugin(plugin: &str) -> Option<(u64, NativeWindow, bool)> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .find(|(_, entry)| entry.plugin == plugin && entry.is_alive() && entry.native.is_valid())
        .map(|(id, entry)| (*id, entry.native, entry.embedded))
}

/// A live window owned by `plugin`, if any. Used by the hotkey service to
/// focus a window that is already open and to close it on toggle-off.
pub(crate) fn find_by_plugin(plugin: &str) -> Option<(u64, NativeWindow)> {
    find_entry_by_plugin(plugin).map(|(id, native, _)| (id, native))
}

/// Whether the plugin has a live window recorded. Used to decide whether a
/// hotkey should focus an existing window or open a new one.
pub(crate) fn has_window(plugin: &str) -> bool {
    find_by_plugin(plugin).is_some()
}

/// Ask the window to close natively. Runs on the main queue: the AppKit
/// `close` path re-enters GPUI's app state, so it must not run inside a
/// plugin capability thread or a GPUI borrow.
pub(crate) fn close_plugin_window(plugin: &str) -> bool {
    let Some((id, native, embedded)) = find_entry_by_plugin(plugin) else {
        return false;
    };
    if embedded {
        crate::workspace::queue_close(id);
        return true;
    }
    // Fire-and-forget: this is also called from the launcher's own UI thread
    // (window strip / switcher), where waiting for the main queue would
    // deadlock until the timeout.
    crate::mac_window::dispatch_on_main(move || {
        crate::mac_window::close_raw(native);
    });
    true
}

/// Bring an existing plugin window to the front and make it key.
pub(crate) fn focus_plugin_window(plugin: &str) -> bool {
    let Some((id, native, embedded)) = find_entry_by_plugin(plugin) else {
        return false;
    };
    if embedded {
        crate::workspace::queue_focus(id);
    }
    crate::mac_window::dispatch_on_main(move || {
        crate::mac_window::move_to_active_space_raw(native);
        crate::mac_window::show_activated_raw(native);
    });
    true
}

/// Focus a recorded plugin window by its id (used by the tray window list and
/// the launcher's window switcher).
pub(crate) fn focus_window_id(window: u64) -> bool {
    let entry = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&window)
        .filter(|entry| entry.is_alive() && entry.native.is_valid())
        .map(|entry| (entry.native, entry.embedded));
    let Some((native, embedded)) = entry else {
        return false;
    };
    if embedded {
        crate::workspace::queue_focus(window);
    }
    crate::mac_window::dispatch_on_main(move || {
        crate::mac_window::move_to_active_space_raw(native);
        crate::mac_window::show_activated_raw(native);
    });
    true
}

/// Close a recorded plugin window by its id.
pub(crate) fn close_window_id(window: u64) -> bool {
    let entry = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&window)
        .filter(|entry| entry.is_alive() && entry.native.is_valid())
        .map(|entry| (entry.native, entry.embedded));
    let Some((native, embedded)) = entry else {
        return false;
    };
    if embedded {
        crate::workspace::queue_close(window);
        return true;
    }
    crate::mac_window::dispatch_on_main(move || {
        crate::mac_window::close_raw(native);
    });
    true
}

/// Every live plugin window id and title, oldest first. Drives the tray's
/// "打开的窗口" submenu and the window switcher.
pub(crate) fn live_windows() -> Vec<(u64, String)> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    let mut items: Vec<(u64, String)> = guard
        .iter()
        .filter(|(_, entry)| entry.is_alive() && entry.native.is_valid())
        .map(|(id, entry)| (*id, entry.title.clone()))
        .collect();
    items.sort_by_key(|(id, _)| *id);
    items
}

/// Hide every open plugin window (including the shared workspace). Returns the
/// number of windows that were asked to hide.
pub(crate) fn hide_all_windows() -> usize {
    let natives: Vec<NativeWindow> = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter(|entry| entry.is_alive() && entry.native.is_valid())
        .map(|entry| entry.native)
        .collect();
    let count = natives.len();
    for native in natives {
        crate::mac_window::dispatch_on_main(move || {
            crate::mac_window::hide_raw(native);
        });
    }
    count
}

/// Close every open plugin window. Embedded tabs are closed through the
/// workspace so the workspace window goes away with its last tab.
pub(crate) fn close_all_windows() -> usize {
    let entries: Vec<(u64, NativeWindow, bool)> = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, entry)| entry.is_alive() && entry.native.is_valid())
        .map(|(id, entry)| (*id, entry.native, entry.embedded))
        .collect();
    let count = entries.len();
    for (id, native, embedded) in entries {
        if embedded {
            crate::workspace::queue_close(id);
        } else {
            crate::mac_window::dispatch_on_main(move || {
                crate::mac_window::close_raw(native);
            });
        }
    }
    count
}

/// Run a closure on the UI main thread and wait briefly for its result.
///
/// On macOS this uses GCD's main queue; window/view calls that re-enter GPUI
/// must never run inside a GPUI borrow, which the main queue avoids. On
/// Windows `dispatch_on_main` runs inline, so this is just a direct call.
pub(crate) fn on_main<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    crate::mac_window::dispatch_on_main(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(std::time::Duration::from_secs(3)).ok()
}

/// The `ui.pin` capability hook for the host.
pub fn pin_service() -> flint_host::dispatch::HostService {
    Arc::new(|plugin: &str, args: &Value| -> Result<Value, String> {
        let window = args
            .get("window")
            .and_then(Value::as_u64)
            .ok_or("ui.pin needs a \"window\" number")?;
        let op = args
            .get("op")
            .and_then(Value::as_str)
            .ok_or("ui.pin needs an \"op\" of pin, unpin or state")?;

        // Ownership is checked before any native call: a plugin may only move
        // or query its own window.
        let native = native_for(plugin, window)
            .ok_or_else(|| format!("window {window} is not an open window owned by {plugin}"))?;

        match op {
            "pin" | "unpin" => {
                let x = args.get("x").and_then(Value::as_f64);
                let y = args.get("y").and_then(Value::as_f64);
                if x.is_some() != y.is_some() {
                    return Err("ui.pin needs both \"x\" and \"y\", or neither".to_string());
                }
                let pinned = op == "pin";
                let frame = on_main(move || {
                    let frame = crate::mac_window::pin_window(native, pinned, x, y);
                    if frame.is_some()
                        && let Some(entry) = windows()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get_mut(&window)
                    {
                        entry.pinned = pinned;
                    }
                    frame
                })
                .ok_or("the window did not answer in time")?;
                let (x, y, width, height) = frame.ok_or("could not update the window")?;
                Ok(json!({
                    "pinned": pinned,
                    "x": x,
                    "y": y,
                    "width": width,
                    "height": height,
                }))
            }
            "state" => {
                let pinned = windows()
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(&window)
                    .is_some_and(|entry| entry.pinned);
                let frame = on_main(move || crate::mac_window::window_frame(native))
                    .ok_or("the window did not answer in time")?;
                let (x, y, width, height) =
                    frame.ok_or_else(|| format!("window {window} is no longer open"))?;
                Ok(json!({
                    "pinned": pinned,
                    "x": x,
                    "y": y,
                    "width": width,
                    "height": height,
                }))
            }
            other => Err(format!("unknown ui.pin operation {other:?}")),
        }
    })
}

/// Title of a live plugin window, for diagnostics.
#[allow(dead_code)]
pub(crate) fn title_of(plugin: &str) -> Option<String> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .values()
        .find(|entry| entry.plugin == plugin && entry.is_alive())
        .map(|entry| entry.title.clone())
}
