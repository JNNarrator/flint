//! Per-plugin global shortcuts.
//!
//! Plugins register an action (`register`), and the host owns the real
//! shortcut: the plugin never touches the OS shortcut API. The effective
//! chord comes from `<plugin id>.<action>` in `config.toml`'s `[plugin_keys]`
//! table when present, otherwise the plugin's default. The settings page can
//! change or clear those overrides live.
//!
//! Pressed shortcuts are observed on the watcher thread (the crate-global
//! `GlobalHotKeyEvent` channel works while the launcher is hidden) and turned
//! into a plugin `hotkey_event` call. The plugin can ask for its window to
//! open or close; opening a not-yet-open window is queued for the controller
//! tick because `open_window` only completes inside a frame tick.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use flint_config::Chord;
use flint_host::Engine;
use flint_host::dispatch::HostService;
use flint_host::provider::HotkeyOutcome;
use global_hotkey::GlobalHotKeyManager;
use global_hotkey::hotkey::HotKey;
#[cfg(target_os = "windows")]
use gpui::App;
use serde_json::{Value, json};

/// The one Carbon hotkey manager of the process, shared with the launcher's
/// own hotkey (see `crate::hotkey::shared_manager`): on macOS a second live
/// `GlobalHotKeyManager` cannot exist. This handle is how the state reaches
/// it: construction either found the launcher's manager in the shared slot
/// or put its own there.
///
/// SAFETY: every access goes through `State`'s mutex, and on macOS
/// registration is dispatched to the main thread as Carbon requires.
struct SharedHandle;

impl SharedHandle {
    fn with<T>(self, f: impl FnOnce(&GlobalHotKeyManager) -> T) -> Option<T> {
        let shared = crate::hotkey::shared_manager()
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        shared.as_ref().map(|m| f(&m.inner))
    }

    /// Like `with`, but the closure already returns an `Option` and the
    /// manager's presence is folded into it.
    fn and_then<T>(self, f: impl FnOnce(&GlobalHotKeyManager) -> Option<T>) -> Option<T> {
        self.with(f).flatten()
    }
}

/// The UI thread's executor, installed once by `install_ui_executor`.
///
/// Windows is the reason it exists: `RegisterHotKey` must run on the thread
/// that owns the hotkey window, and the shared manager's window belongs to
/// the UI thread that created it. `plugin_windows::on_main` runs inline on
/// Windows, so without this hop a capability call would register from a
/// sidecar reader thread and fail with ERROR_INVALID_WINDOW_HANDLE (1408).
#[cfg(target_os = "windows")]
static UI_EXECUTOR: std::sync::OnceLock<gpui::SendForegroundExecutor> = std::sync::OnceLock::new();

/// Remember the UI thread's executor. Call once, on the UI thread.
#[cfg(target_os = "windows")]
pub fn install_ui_executor(cx: &App) {
    let _ = UI_EXECUTOR.set(cx.foreground_executor().to_send());
}

/// Run `f` on the UI thread and wait briefly for its result.
///
/// A process without the executor (a CLI, a test) runs `f` inline, which is
/// what `plugin_windows::on_main` does there anyway.
#[cfg(target_os = "windows")]
fn on_ui_thread<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let Some(executor) = UI_EXECUTOR.get().cloned() else {
        return Some(f());
    };
    let (tx, rx) = std::sync::mpsc::channel();
    executor
        .spawn(async move {
            let _ = tx.send(f());
        })
        .detach();
    rx.recv_timeout(std::time::Duration::from_secs(3)).ok()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeySource {
    Default,
    Config,
}

impl HotkeySource {
    pub fn label(self) -> &'static str {
        match self {
            HotkeySource::Default => "默认",
            HotkeySource::Config => "配置",
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            HotkeySource::Default => "default",
            HotkeySource::Config => "config",
        }
    }
}

/// One registered action, as the settings page shows it.
#[derive(Debug, Clone)]
pub struct HotkeyRecord {
    pub entry_key: String,
    pub plugin: String,
    pub action: String,
    pub title: String,
    /// The effective chord string, if enabled.
    pub key: Option<String>,
    /// The raw value that produced `key` (may be "none" / "").
    pub raw_key: String,
    pub source: HotkeySource,
    pub error: Option<String>,
    pub disabled: bool,
}

#[derive(Clone)]
struct Entry {
    plugin: String,
    action: String,
    title: String,
    default_raw: String,
    raw_key: String,
    source: HotkeySource,
    effective: Option<Chord>,
    hotkey: Option<HotKey>,
    error: Option<String>,
}

impl Entry {
    fn entry_key(&self) -> String {
        format!("{}.{}", self.plugin, self.action)
    }
}

struct State {
    /// Whether the shared Carbon manager exists for this process. The manager
    /// itself lives in `crate::hotkey::shared_manager`; only its presence is
    /// tracked here so a process without any manager can explain itself.
    manager: bool,
    manager_error: Option<String>,
    entries: BTreeMap<String, Entry>,
    overrides: BTreeMap<String, String>,
    main_chord: Option<Chord>,
}

/// What happened when a registered hotkey fired. The watcher thread decides
/// whether the launcher must be summoned so the controller tick can open a
/// new window.
#[derive(Debug)]
pub enum HotkeyEffect {
    None,
    Closed,
    Focused,
    /// A new window was queued; the caller must show the launcher so its
    /// frame tick drains the queue.
    NeedSummon,
}

struct Inner {
    engine: Arc<Engine>,
    config_path: PathBuf,
    state: Mutex<State>,
    pending_opens: Mutex<Vec<(String, flint_protocol::WindowRequest)>>,
}

#[derive(Clone)]
pub struct PluginHotkeys {
    inner: Arc<Inner>,
}

impl PluginHotkeys {
    /// Created on the main thread after the launcher's own hotkey: on macOS
    /// only one Carbon hotkey manager can be alive per process, so this
    /// shares the one `HotkeyManager::new` installed rather than creating
    /// its own.
    pub fn new(engine: Arc<Engine>, config_path: PathBuf) -> Self {
        let (config, _) = flint_config::Config::load_or_default(&config_path);
        let main_chord = config.hotkey.parse::<Chord>().ok();
        // Fill the shared slot when the launcher registered no hotkey and
        // left it empty. The manager is created outside the lock: Carbon
        // calls under the lock deadlock with the main-thread event handler.
        let (has_manager, manager_error) = {
            let shared = crate::hotkey::shared_manager()
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if shared.is_some() {
                (true, None)
            } else {
                drop(shared);
                match GlobalHotKeyManager::new() {
                    Ok(manager) => {
                        let mut shared = crate::hotkey::shared_manager()
                            .lock()
                            .unwrap_or_else(|e| e.into_inner());
                        *shared = Some(crate::hotkey::MainThread { inner: manager });
                        (true, None)
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flint",
                            %error,
                            "plugin hotkey manager unavailable"
                        );
                        (false, Some(error.to_string()))
                    }
                }
            }
        };
        Self {
            inner: Arc::new(Inner {
                engine,
                config_path,
                state: Mutex::new(State {
                    manager: has_manager,
                    manager_error,
                    entries: BTreeMap::new(),
                    overrides: config.plugin_keys,
                    main_chord,
                }),
                pending_opens: Mutex::new(Vec::new()),
            }),
        }
    }

    /// The `hotkey` capability hook for the host.
    pub fn service(&self) -> HostService {
        let inner = self.inner.clone();
        Arc::new(move |plugin: &str, args: &Value| {
            let plugin = plugin.to_string();
            let args = args.clone();
            let inner = inner.clone();
            // OS registration must happen on the UI thread: on macOS Carbon
            // requires it, on Windows the shared manager's hotkey window
            // belongs to that thread. The capability call itself arrives on a
            // sidecar reader thread.
            let work = move || {
                let mut state = inner.state.lock().unwrap_or_else(|e| e.into_inner());
                handle_capability(&inner, &mut state, &plugin, &args)
            };
            // `on_main` runs inline on Windows, so that platform hops through
            // the UI executor instead.
            #[cfg(target_os = "windows")]
            let result = on_ui_thread(work);
            #[cfg(not(target_os = "windows"))]
            let result = crate::plugin_windows::on_main(work);
            result.ok_or_else(|| "the hotkey service did not answer in time".to_string())?
        })
    }

    /// Drain window-open requests produced by hotkey events. Called from the
    /// controller tick on the main thread.
    pub fn take_pending_opens(&self) -> Vec<(String, flint_protocol::WindowRequest)> {
        std::mem::take(
            &mut *self
                .inner
                .pending_opens
                .lock()
                .unwrap_or_else(|e| e.into_inner()),
        )
    }

    /// One of our registered ids was pressed on the watcher thread.
    pub fn invoke(&self, id: u32) -> HotkeyEffect {
        let target = {
            let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
            state
                .entries
                .values()
                .find(|entry| {
                    entry.effective.is_some()
                        && entry.hotkey.is_some_and(|hotkey| hotkey.id() == id)
                })
                .map(|entry| (entry.plugin.clone(), entry.action.clone()))
        };
        let Some((plugin, action)) = target else {
            return HotkeyEffect::None;
        };
        let Some(provider) = self.inner.engine.registry().get(&plugin) else {
            return HotkeyEffect::None;
        };
        match provider.hotkey_event(&action) {
            HotkeyOutcome::None => HotkeyEffect::None,
            HotkeyOutcome::Close => {
                crate::plugin_windows::close_plugin_window(&plugin);
                HotkeyEffect::Closed
            }
            HotkeyOutcome::Open(request) => {
                if crate::plugin_windows::has_window(&plugin) {
                    crate::plugin_windows::focus_plugin_window(&plugin);
                    HotkeyEffect::Focused
                } else {
                    self.inner
                        .pending_opens
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push((plugin, request));
                    HotkeyEffect::NeedSummon
                }
            }
        }
    }

    /// All registered actions, sorted by plugin then title.
    pub fn records(&self) -> Vec<HotkeyRecord> {
        let state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out: Vec<HotkeyRecord> = state
            .entries
            .values()
            .map(|entry| HotkeyRecord {
                entry_key: entry.entry_key(),
                plugin: entry.plugin.clone(),
                action: entry.action.clone(),
                title: entry.title.clone(),
                key: entry.effective.as_ref().map(Chord::to_string),
                raw_key: entry.raw_key.clone(),
                source: entry.source,
                error: entry.error.clone(),
                disabled: entry.effective.is_none() && entry.error.is_none(),
            })
            .collect();
        drop(state);
        out.sort_by(|a, b| {
            a.plugin
                .cmp(&b.plugin)
                .then_with(|| a.title.cmp(&b.title))
                .then_with(|| a.action.cmp(&b.action))
        });
        out
    }

    /// Apply a new override (or clear it) from the settings UI, then persist
    /// it into `config.toml`. Must be called on the main thread. Conflicts
    /// and write failures leave both the registration and the file untouched.
    pub fn apply_override(&self, entry_key: &str, chord: Option<&str>) -> Result<(), String> {
        let normalized = match chord {
            Some(raw) if !raw.trim().is_empty() => {
                let parsed: Chord =
                    raw.trim()
                        .parse()
                        .map_err(|error: flint_config::ChordError| {
                            format!("无法识别按键组合: {error}")
                        })?;
                if crate::hotkey::to_hotkey(&parsed).is_none() {
                    return Err(format!("不支持的按键组合: {parsed}"));
                }
                Some(parsed)
            }
            _ => None,
        };

        let mut state = self.inner.state.lock().unwrap_or_else(|e| e.into_inner());
        let existing = state
            .entries
            .get(entry_key)
            .cloned()
            .ok_or_else(|| "没有这个插件快捷键".to_string())?;

        let (raw_key, source, parsed) = match &normalized {
            Some(chord) => (chord.to_string(), HotkeySource::Config, Some(chord.clone())),
            None => {
                let parsed = parse_key(&existing.default_raw)?;
                (existing.default_raw.clone(), HotkeySource::Default, parsed)
            }
        };

        if let Some(chord) = &parsed {
            if state.main_chord.as_ref() == Some(chord) {
                return Err("该组合已被启动器主热键占用".to_string());
            }
            if let Some(other) = state.entries.iter().find(|(key, entry)| {
                key.as_str() != entry_key && entry.effective.as_ref() == Some(chord)
            }) {
                return Err(format!("该组合已被「{}」占用", other.1.title));
            }
        }

        let new_hotkey = match &parsed {
            Some(chord) => match crate::hotkey::to_hotkey(chord) {
                Some(hotkey) => Some(hotkey),
                None => return Err(format!("不支持的按键组合: {chord}")),
            },
            None => None,
        };

        // Registration is swapped while the old one is still remembered so a
        // failure can restore it without touching the config file.
        if !state.manager {
            return Err(state
                .manager_error
                .clone()
                .unwrap_or_else(|| "无法访问系统快捷键".to_string()));
        }
        let swap = |old: Option<HotKey>, new: Option<HotKey>| -> Result<(), String> {
            let Some(error) = SharedHandle.with(|manager| {
                if let Some(old) = old {
                    let _ = manager.unregister(old);
                }
                match new {
                    Some(new) => match manager.register(new) {
                        Ok(()) => None,
                        Err(error) => Some(error.to_string()),
                    },
                    None => None,
                }
            }) else {
                return Err("无法访问系统快捷键".to_string());
            };
            match error {
                None => Ok(()),
                Some(error) => Err(format!("快捷键无法注册（可能已被占用）: {error}")),
            }
        };
        swap(existing.hotkey, new_hotkey)?;

        let saved = if normalized.is_some() {
            normalized.as_ref().map(Chord::to_string)
        } else {
            None
        };
        if let Err(error) = flint_config::persist::save_plugin_key(
            &self.inner.config_path,
            entry_key,
            saved.as_deref(),
        ) {
            let _ = swap(new_hotkey, existing.hotkey);
            return Err(format!("无法写入 config.toml: {error}"));
        }

        match &saved {
            Some(value) => {
                state.overrides.insert(entry_key.to_string(), value.clone());
            }
            None => {
                state.overrides.remove(entry_key);
            }
        }
        if let Some(entry) = state.entries.get_mut(entry_key) {
            entry.raw_key = raw_key;
            entry.source = source;
            entry.effective = parsed;
            entry.hotkey = new_hotkey;
            entry.error = None;
        }
        Ok(())
    }
}

/// Parse a raw shortcut value. Empty / "none" disables it.
fn parse_key(raw: &str) -> Result<Option<Chord>, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    let chord: Chord = trimmed.parse().map_err(|error: flint_config::ChordError| {
        format!("无法解析快捷键 {trimmed:?}: {error}")
    })?;
    if crate::hotkey::to_hotkey(&chord).is_none() {
        return Err(format!("不支持的按键组合: {chord}"));
    }
    Ok(Some(chord))
}

fn handle_capability(
    inner: &Inner,
    state: &mut State,
    plugin: &str,
    args: &Value,
) -> Result<Value, String> {
    let op = args.get("op").and_then(Value::as_str).unwrap_or("");
    match op {
        "register" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .ok_or("hotkey register needs an \"action\" string")?;
            let default_raw = args.get("default").and_then(Value::as_str).unwrap_or("");
            let title = args.get("title").and_then(Value::as_str).unwrap_or("");
            register_entry(inner, state, plugin, action, default_raw, title)
        }
        "unregister" => {
            let action = args
                .get("action")
                .and_then(Value::as_str)
                .ok_or("hotkey unregister needs an \"action\" string")?;
            let entry_key = format!("{plugin}.{action}");
            if let Some(entry) = state.entries.remove(&entry_key)
                && let Some(hotkey) = entry.hotkey
            {
                let _ = SharedHandle.with(|manager| manager.unregister(hotkey));
            }
            Ok(json!({ "ok": true, "action": action }))
        }
        "list" => {
            let hotkeys: Vec<Value> = state
                .entries
                .values()
                .filter(|entry| entry.plugin == plugin)
                .map(|entry| {
                    json!({
                        "action": entry.action,
                        "title": entry.title,
                        "key": entry.effective.as_ref().map(Chord::to_string),
                        "configured": entry.raw_key,
                        "source": entry.source.as_str(),
                        "disabled": entry.effective.is_none() && entry.error.is_none(),
                        "error": entry.error,
                    })
                })
                .collect();
            Ok(json!({ "hotkeys": hotkeys }))
        }
        other => Err(format!("unknown hotkey operation {other:?}")),
    }
}

fn register_entry(
    _inner: &Inner,
    state: &mut State,
    plugin: &str,
    action: &str,
    default_raw: &str,
    title: &str,
) -> Result<Value, String> {
    let entry_key = format!("{plugin}.{action}");
    let existing = state.entries.get(&entry_key).cloned();
    let default_raw = if default_raw.trim().is_empty() {
        existing
            .as_ref()
            .map(|entry| entry.default_raw.clone())
            .unwrap_or_default()
    } else {
        default_raw.to_string()
    };
    let title = if title.trim().is_empty() {
        existing
            .as_ref()
            .map(|entry| entry.title.clone())
            .unwrap_or_else(|| action.to_string())
    } else {
        title.to_string()
    };
    let (raw_key, source) = match state.overrides.get(&entry_key) {
        Some(value) => (value.clone(), HotkeySource::Config),
        None => (default_raw.clone(), HotkeySource::Default),
    };

    let mut error: Option<String> = None;
    let mut parsed: Option<Chord> = None;
    let mut new_hotkey: Option<HotKey> = None;

    match parse_key(&raw_key) {
        Ok(None) => {}
        Ok(Some(chord)) => {
            if state.main_chord.as_ref() == Some(&chord) {
                error = Some("该组合已被启动器主热键占用".to_string());
            } else if let Some(other) = state.entries.iter().find(|(key, entry)| {
                key.as_str() != entry_key && entry.effective.as_ref() == Some(&chord)
            }) {
                error = Some(format!("该组合已被「{}」占用", other.1.title));
            } else {
                match crate::hotkey::to_hotkey(&chord) {
                    Some(hotkey) => {
                        parsed = Some(chord);
                        new_hotkey = Some(hotkey);
                    }
                    None => {
                        error = Some(format!("不支持的按键组合: {chord}"));
                    }
                }
            }
        }
        Err(reason) => {
            error = Some(reason);
        }
    }

    if let Some(reason) = &error {
        // Drop any previous binding so a broken override does not leave the
        // old shortcut quietly active.
        if let Some(old) = existing.as_ref().and_then(|entry| entry.hotkey) {
            let _ = SharedHandle.with(|manager| manager.unregister(old));
        }
        state.entries.insert(
            entry_key,
            Entry {
                plugin: plugin.to_string(),
                action: action.to_string(),
                title,
                default_raw,
                raw_key: raw_key.clone(),
                source,
                effective: None,
                hotkey: None,
                error: Some(reason.clone()),
            },
        );
        return Err(reason.clone());
    }

    if let Some(hotkey) = new_hotkey {
        if !state.manager {
            return Err(state
                .manager_error
                .clone()
                .unwrap_or_else(|| "无法访问系统快捷键".to_string()));
        }
        let old = existing.as_ref().and_then(|entry| entry.hotkey);
        let failure = SharedHandle.and_then(|manager| {
            if let Some(old) = old {
                let _ = manager.unregister(old);
            }
            manager
                .register(hotkey)
                .err()
                .map(|error| error.to_string())
        });
        if let Some(reason) = failure {
            if let Some(old) = old {
                let _ = SharedHandle.with(|manager| manager.register(old));
            }
            return Err(format!("快捷键无法注册（可能已被占用）: {reason}"));
        }
    } else if let Some(old) = existing.as_ref().and_then(|entry| entry.hotkey) {
        let _ = SharedHandle.with(|manager| manager.unregister(old));
    }

    let key_for_json = parsed
        .as_ref()
        .map(Chord::to_string)
        .unwrap_or_else(|| raw_key.clone());
    let disabled = parsed.is_none();
    state.entries.insert(
        entry_key,
        Entry {
            plugin: plugin.to_string(),
            action: action.to_string(),
            title,
            default_raw,
            raw_key,
            source,
            effective: parsed,
            hotkey: new_hotkey,
            error: None,
        },
    );
    Ok(json!({
        "action": action,
        "key": key_for_json,
        "source": source.as_str(),
        "disabled": disabled,
    }))
}
