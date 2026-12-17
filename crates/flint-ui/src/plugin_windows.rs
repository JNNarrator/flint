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

/// A live window owned by `plugin`, if any. Used by the hotkey service to
/// focus a window that is already open and to close it on toggle-off.
pub(crate) fn find_by_plugin(plugin: &str) -> Option<(u64, NativeWindow)> {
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

/// Ask the window to close natively. Runs on the main queue: the AppKit
/// `close` path re-enters GPUI's app state, so it must not run inside a
/// plugin capability thread or a GPUI borrow.
pub(crate) fn close_plugin_window(plugin: &str) -> bool {
    let Some((_id, native)) = find_by_plugin(plugin) else {
        return false;
    };
    on_main(move || crate::mac_window::close_raw(native)).unwrap_or(false)
}

/// Bring an existing plugin window to the front and make it key.
pub(crate) fn focus_plugin_window(plugin: &str) -> bool {
    let Some((_id, native)) = find_by_plugin(plugin) else {
        return false;
    };
    on_main(move || crate::mac_window::show_activated_raw(native)).unwrap_or(false)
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
