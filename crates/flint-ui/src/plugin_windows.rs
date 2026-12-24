//! Plugin tabs the host knows about, plus the `ui.pin` service.
//!
//! Every plugin window lives as a tab in the shared workspace window. A plugin
//! names its window by the id it was handed; the host records each live tab
//! with its plugin and the shared window's native handle, and routes focus and
//! close through the workspace. `ui.pin` only accepts a window whose owner
//! matches the calling plugin, and pins the shared window it lives in.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use serde_json::{Value, json};

use crate::mac_window::NativeWindow;

/// One live plugin tab in the shared workspace.
struct OwnedWindow {
    plugin: String,
    title: String,
    /// The shared workspace window's native handle.
    native: NativeWindow,
    alive: Arc<AtomicBool>,
    pinned: bool,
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

/// Record a tab in the shared workspace window. The native handle is the
/// workspace window; focusing or closing this tab is routed through it.
pub(crate) fn register(
    plugin: &str,
    window: u64,
    title: &str,
    native: NativeWindow,
    alive: Arc<AtomicBool>,
) {
    windows().lock().unwrap_or_else(|e| e.into_inner()).insert(
        window,
        OwnedWindow {
            plugin: plugin.to_string(),
            title: title.to_string(),
            native,
            alive,
            pinned: false,
        },
    );
    // The tray's window list is a second view of this registry. Ask the main
    // thread to rebuild it; the launcher may be hidden, so a frame tick is not
    // something to rely on.
    crate::tray::request_refresh();
}

/// Forget a window when its view drops.
pub(crate) fn unregister(window: u64) {
    windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&window);
    crate::tray::request_refresh();
}

/// The native handle for a window, only if it belongs to `plugin` and is
/// still alive.
pub(crate) fn native_for(plugin: &str, window: u64) -> Option<NativeWindow> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    let entry = guard.get(&window)?;
    (entry.plugin == plugin && entry.is_alive() && entry.native.is_valid()).then_some(entry.native)
}

/// A live window owned by `plugin`, if any.
fn find_by_plugin(plugin: &str) -> Option<(u64, NativeWindow)> {
    let guard = windows().lock().unwrap_or_else(|e| e.into_inner());
    guard
        .iter()
        .find(|(_, entry)| entry.plugin == plugin && entry.is_alive() && entry.native.is_valid())
        .map(|(id, entry)| (*id, entry.native))
}

/// Whether the plugin has a live window recorded. Used to decide whether a
/// hotkey should focus an existing window or open a new one.
pub(crate) fn has_window(plugin: &str) -> bool {
    find_by_plugin(plugin).is_some()
}

/// Ask the tab to close through the workspace, which also closes the shared
/// window when it was the last tab.
pub(crate) fn close_plugin_window(plugin: &str) -> bool {
    let Some((id, _native)) = find_by_plugin(plugin) else {
        return false;
    };
    crate::workspace::queue_close(id);
    true
}

/// Bring an existing plugin window to the front and make it key.
pub(crate) fn focus_plugin_window(plugin: &str) -> bool {
    let Some((id, native)) = find_by_plugin(plugin) else {
        return false;
    };
    crate::workspace::queue_focus(id);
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
        .map(|entry| entry.native);
    let Some(native) = entry else {
        return false;
    };
    crate::workspace::queue_focus(window);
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
        .map(|entry| entry.native);
    if entry.is_none() {
        return false;
    }
    crate::workspace::queue_close(window);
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

/// Close every open plugin tab. They are closed through the workspace so the
/// workspace window goes away with its last tab.
pub(crate) fn close_all_windows() -> usize {
    let entries: Vec<u64> = windows()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .filter(|(_, entry)| entry.is_alive() && entry.native.is_valid())
        .map(|(id, _)| *id)
        .collect();
    let count = entries.len();
    for id in entries {
        crate::workspace::queue_close(id);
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
