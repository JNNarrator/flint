//! The host facade: everything the application needs to run plugins.
//!
//! Registry, capability gate, plugin manager and audit log are only useful
//! together - an unload that updates the registry but not the gate leaves a
//! plugin with permissions and no way to use them, which is the kind of drift
//! that turns into a security bug. Bundling them behind one object means the
//! application cannot accidentally keep them out of step.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use crate::audit::AuditLog;
use crate::engine::Engine;
use crate::executor::{Executor, executor_paths};
use crate::gate::CapabilityGate;
use crate::lifecycle::{PluginInfo, PluginManager};
use crate::provider::ProviderRegistry;
use crate::quarantine::Quarantine;
use crate::safety::PathGuard;

/// How often the plugin directory is checked for changes.
///
/// Polling rather than a filesystem watcher: a watcher needs a platform backend
/// on each OS and is easy to get subtly wrong (rename events, editor temp
/// files). A two-second poll of one directory is a few hundred microseconds and
/// cannot miss a change - it can only notice it late, which for "drop a plugin
/// in and see it appear" is fine.
const WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// What one [`Host::sync`] pass changed.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct PluginChanges {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub reloaded: Vec<String>,
}

impl PluginChanges {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.reloaded.is_empty()
    }
}

pub struct Host {
    registry: Arc<ProviderRegistry>,
    gate: Arc<Mutex<CapabilityGate>>,
    plugins: Arc<PluginManager>,
    audit: Arc<Mutex<AuditLog>>,
    engine: Arc<Engine>,
    /// The only component that touches the user's disk. Behind a mutex because
    /// destructive work is serialised by design: two plans must never run at
    /// the same time.
    executor: Arc<Mutex<Executor>>,
    /// Where plugin storage lives. `None` for a host with no data directory,
    /// which makes `storage.kv` refuse rather than write somewhere unexpected.
    data_dir: Option<PathBuf>,
    /// Installed by the UI once it can draw a prompt. Until then a high-risk
    /// capability is refused rather than assumed.
    confirmer: Mutex<Option<crate::confirm::Confirmer>>,
    /// Where "always allow" answers are remembered.
    grants_path: Option<PathBuf>,
    /// Manifest mtimes, so a changed file triggers exactly one reload. Kept
    /// here rather than in `PluginManager`: it is watcher bookkeeping, and the
    /// manager should not need to know a poller exists.
    stamps: Mutex<HashMap<String, SystemTime>>,
    /// Host-wide clipboard watcher backing `clipboard.watch`.
    clipboard_monitor: Arc<crate::clipwatch::Monitor>,
    /// UI-installed hooks for capabilities that need the window system or the
    /// global shortcut manager.
    pin_service: Mutex<Option<crate::dispatch::HostService>>,
    hotkey_service: Mutex<Option<crate::dispatch::HostService>>,
}

impl Host {
    /// `plugin_dir` is where sidecar plugins live; `data_dir` is where the
    /// quarantine and undo journal go. Both are optional so tests can build a
    /// host with neither.
    pub fn new(plugin_dir: Option<PathBuf>, data_dir: Option<PathBuf>) -> Arc<Self> {
        let registry = Arc::new(ProviderRegistry::new());
        let gate = Arc::new(Mutex::new(CapabilityGate::new()));
        let mut manager = PluginManager::new(registry.clone(), gate.clone());
        if let Some(dir) = plugin_dir {
            manager = manager.with_dir(dir);
        }
        let engine = Arc::new(Engine::new(registry.clone()));
        let clipboard_monitor = crate::clipwatch::Monitor::new(engine.clone());

        let (quarantine_dir, journal_path) = match &data_dir {
            Some(dir) => executor_paths(dir),
            None => {
                let scratch = std::env::temp_dir().join("flint-host-scratch");
                executor_paths(&scratch)
            }
        };
        // One audit log, shared: the executor writes to it and the host reads
        // from it, so "what happened" has a single source of truth.
        let audit = Arc::new(Mutex::new(match &data_dir {
            Some(dir) => AuditLog::with_file(dir.join("audit.jsonl"), 10_000),
            None => AuditLog::new(10_000),
        }));
        let executor = Executor::new(
            PathGuard::standard(),
            Quarantine::new(quarantine_dir),
            journal_path,
        )
        .with_audit(audit.clone());

        let host = Arc::new(Self {
            registry,
            gate,
            plugins: Arc::new(manager),
            audit,
            engine,
            executor: Arc::new(Mutex::new(executor)),
            data_dir: data_dir.clone(),
            confirmer: Mutex::new(None),
            grants_path: data_dir.as_ref().map(|dir| dir.join("permissions.json")),
            stamps: Mutex::new(HashMap::new()),
            clipboard_monitor,
            pin_service: Mutex::new(None),
            hotkey_service: Mutex::new(None),
        });

        // "Always allow" answers are the user's, not the session's.
        host.load_always_grants();
        host
    }

    pub fn engine(&self) -> Arc<Engine> {
        self.engine.clone()
    }

    pub fn registry(&self) -> &Arc<ProviderRegistry> {
        &self.registry
    }

    pub fn gate(&self) -> &Arc<Mutex<CapabilityGate>> {
        &self.gate
    }

    /// Give every loaded plugin the handler for its requests to the host.
    ///
    /// Called after discovery and after every hot-plug sync, because a plugin
    /// that was just (re)loaded has a fresh sidecar with no handler installed -
    /// and an unwired sidecar refuses everything.
    fn wire_request_handlers(&self) {
        for info in self.plugins.list() {
            if let Some(provider) = self.registry.get(&info.id) {
                provider.set_request_handler(self.request_handler(&info.id));
            }
        }
    }

    /// The handler every plugin gets.
    ///
    /// It captures the gate and the audit log rather than `self`: the handler
    /// runs on a plugin's thread and must not reach back into the host while
    /// the host is holding a lock.
    pub fn request_handler(&self, plugin: &str) -> crate::sidecar::RequestHandler {
        let dispatcher = crate::dispatch::Dispatcher {
            gate: self.gate.clone(),
            audit: self.audit.clone(),
            data_dir: self.data_dir.clone(),
            confirmer: self
                .confirmer
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            executor: Some(self.executor.clone()),
            clipboard_watch: Some(self.clipboard_monitor.clone()),
            pin_service: self
                .pin_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            hotkey_service: self
                .hotkey_service
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
            notifier: None,
            http: None,
            persist_always: {
                let path = self.grants_path.clone();
                let gate = self.gate.clone();
                path.map(|path| {
                    std::sync::Arc::new(move |_: &str, _: flint_protocol::Capability| {
                        let snapshot = gate.lock().unwrap_or_else(|e| e.into_inner()).always_all();
                        if let Err(error) = save_always_grants(&path, &snapshot) {
                            tracing::warn!(target: "flint", %error, "could not save permissions");
                        }
                    }) as crate::dispatch::PersistAlways
                })
            },
        };
        // The plugin's identity is captured here, not read from the request.
        // A plugin that could name itself could claim another's capabilities.
        let plugin = plugin.to_string();
        // The name shown to the user is the manifest's, not the id: a prompt
        // that says "dev.flint.example wants to delete your files" makes the
        // user work to answer it.
        let display_name = self
            .plugins
            .list()
            .iter()
            .find(|info| info.id == plugin)
            .map(|info| info.name.clone())
            .unwrap_or_else(|| plugin.clone());
        std::sync::Arc::new(move |method: &str, params: &serde_json::Value| {
            if method != "host" {
                return Err(format!("unknown host method {method:?}"));
            }
            let capability = params
                .get("capability")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default();
            let args = params
                .get("args")
                .cloned()
                .unwrap_or(serde_json::Value::Null);
            dispatcher.dispatch_named(&plugin, &display_name, capability, &args)
        })
    }

    /// Turn a plugin on or off at runtime.
    ///
    /// Disabling drops its grants with it: a plugin that is off must not keep
    /// permissions it can no longer use, or re-enabling would silently restore
    /// authority the user never re-granted.
    pub fn set_plugin_enabled(&self, id: &str, enabled: bool) -> bool {
        if enabled {
            self.plugins.enable(id).is_ok()
        } else {
            self.plugins.disable(id)
        }
    }

    /// Remove a plugin entirely: its directory is deleted and it is unloaded.
    ///
    /// Unlike disabling, this survives a restart - the plugin is gone, not
    /// merely switched off. Errors if the id is unknown or the directory cannot
    /// be removed.
    pub fn remove_plugin(&self, id: &str) -> Result<(), String> {
        self.plugins.remove(id).map_err(|error| error.to_string())
    }

    /// Install the prompt used for high-risk capabilities.
    ///
    /// Without one, such a capability is refused: a prompt nobody can see must
    /// not be answered by default.
    pub fn set_confirmer(&self, confirmer: crate::confirm::Confirmer) {
        *self.confirmer.lock().unwrap_or_else(|e| e.into_inner()) = Some(confirmer);
    }

    /// Install the UI service that pins/positions plugin windows (`ui.pin`).
    pub fn set_pin_service(&self, service: crate::dispatch::HostService) {
        *self.pin_service.lock().unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    /// Install the UI service that owns plugin global shortcuts (`hotkey`).
    pub fn set_hotkey_service(&self, service: crate::dispatch::HostService) {
        *self
            .hotkey_service
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = Some(service);
    }

    /// Re-read the permanent permissions from disk.
    fn load_always_grants(&self) {
        let Some(path) = &self.grants_path else {
            return;
        };
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(saved) =
            serde_json::from_str::<Vec<(String, Vec<flint_protocol::Capability>)>>(&text)
        else {
            tracing::warn!(target: "flint", path = %path.display(), "permissions file is unreadable");
            return;
        };

        let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
        for (plugin, capabilities) in saved {
            for capability in capabilities {
                gate.grant_always(&plugin, capability);
            }
        }
    }

    /// Open a plugin's window, if it declared `ui.window`.
    ///
    /// The gate lives here rather than in the sidecar adapter because this is
    /// where the audit log is: a refusal nobody can read is not a control.
    pub fn open_window(
        &self,
        item: &flint_protocol::LauncherItem,
    ) -> Option<flint_protocol::WindowRequest> {
        let source = item.source.as_deref()?;

        // Built-in providers are the host itself and are not subject to the
        // manifest gate; they never reach here anyway, but the check is cheap.
        if let Some(info) = self.plugins.list().iter().find(|info| info.id == source)
            && !info
                .capabilities
                .contains(&flint_protocol::Capability::UiWindow)
        {
            self.audit().record(crate::audit::AuditRecord::now(
                source,
                flint_protocol::Capability::UiWindow,
                crate::audit::ACTION_REFUSE,
                false,
                format!("plugin {} did not declare ui.window", source),
            ));
            tracing::warn!(
                target: "flint",
                plugin = source,
                "window request refused: ui.window not declared"
            );
            return None;
        }

        self.engine.open_window(item)
    }

    /// Build a plan, recording a refusal if it is rejected.
    ///
    /// Plan building is where most refusals happen (a protected path never
    /// reaches the executor), so auditing only in the executor would leave the
    /// most interesting events out of the log.
    pub fn plan(
        &self,
        plugin: &str,
        operation: crate::plan::Operation,
    ) -> Result<crate::plan::Plan, crate::plan::PlanError> {
        let capability = operation.capability();
        match crate::plan::Plan::build(plugin, operation, &PathGuard::standard()) {
            Ok(plan) => Ok(plan),
            Err(error) => {
                self.audit().record(crate::audit::AuditRecord::now(
                    plugin,
                    capability,
                    crate::audit::ACTION_REFUSE,
                    false,
                    error.to_string(),
                ));
                Err(error)
            }
        }
    }

    /// The destructive-operation executor. Serialised on purpose: one plan at
    /// a time, always.
    pub fn executor(&self) -> std::sync::MutexGuard<'_, Executor> {
        self.executor.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn audit(&self) -> std::sync::MutexGuard<'_, AuditLog> {
        self.audit.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The audit log handle, for components that need to record asynchronously.
    pub fn audit_handle(&self) -> Arc<Mutex<AuditLog>> {
        self.audit.clone()
    }

    /// Load every plugin that is not already known.
    pub fn discover(&self) -> Vec<String> {
        let loaded = self.plugins.discover();
        // A freshly loaded sidecar has no handler; without this every request
        // from it would be refused until the next hot-plug.
        self.wire_request_handlers();
        // Stamp what was just loaded; otherwise the reload pass below sees an
        // unknown timestamp and reloads every new plugin a second time.
        for id in &loaded {
            if let Some(modified) = self.plugins.info(id).and_then(|info| {
                std::fs::metadata(info.dir.join("plugin.toml"))
                    .and_then(|m| m.modified())
                    .ok()
            }) {
                self.record_stamp(id, modified);
            }
        }
        loaded
    }

    /// Unload plugins whose directory has gone away, and reload the ones whose
    /// manifest changed.
    ///
    /// The three outcomes are reported separately: "a plugin appeared", "a
    /// plugin was removed" and "a plugin changed" are different events, and
    /// lumping them into one "touched" list produced log lines claiming a
    /// reload that never happened.
    pub fn sync(&self) -> PluginChanges {
        let removed = self.plugins.prune_missing();
        // `self.discover` rather than `self.plugins.discover`: it also records
        // the manifest stamp, without which the reload pass below immediately
        // reloads whatever was just loaded.
        let added = self.discover();
        let mut reloaded = Vec::new();

        for info in self.plugins.list() {
            if added.contains(&info.id) {
                continue;
            }
            let manifest_path = info.dir.join("plugin.toml");
            let Ok(modified) = std::fs::metadata(&manifest_path).and_then(|m| m.modified()) else {
                continue;
            };
            if self
                .stamp_of(&info.id)
                .is_some_and(|known| known >= modified)
            {
                continue;
            }
            // Record the new stamp before reloading so a manifest that fails to
            // parse does not cause a reload attempt on every tick.
            self.record_stamp(&info.id, modified);
            if info.state.is_enabled() && self.plugins.enable(&info.id).is_ok() {
                reloaded.push(info.id);
            }
        }

        // A reloaded plugin is a new sidecar with no handler, exactly like a
        // freshly loaded one.
        if !reloaded.is_empty() {
            self.wire_request_handlers();
        }

        PluginChanges {
            added,
            removed,
            reloaded,
        }
    }

    fn stamp_of(&self, id: &str) -> Option<SystemTime> {
        self.stamps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .copied()
    }

    fn record_stamp(&self, id: &str, at: SystemTime) {
        self.stamps
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_string(), at);
    }

    pub fn plugins(&self) -> Vec<PluginInfo> {
        self.plugins.list()
    }

    /// What the provider with this id wants to say about itself right now, for
    /// the line under the search box. Cheap enough for the render path: it is
    /// a flag read, not a query.
    pub fn plugin_status(&self, id: &str) -> Option<String> {
        self.registry.get(id)?.status()
    }

    pub fn plugin_dir(&self) -> Option<&Path> {
        self.plugins.plugin_dir()
    }

    /// Watch the plugin directory in the background until the process exits.
    ///
    /// The thread is detached on purpose: it lives as long as the host, and the
    /// host lives as long as the application.
    pub fn start_watcher(self: &Arc<Self>) {
        if self.plugins.plugin_dir().is_none() {
            return;
        }
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("flint-plugins".to_string())
            .spawn(move || {
                loop {
                    std::thread::sleep(WATCH_INTERVAL);
                    let Some(host) = weak.upgrade() else {
                        // The application is shutting down.
                        return;
                    };
                    let changes = host.sync();
                    for id in changes.added {
                        tracing::info!(target: "flint", plugin = %id, "plugin appeared");
                    }
                    for id in changes.removed {
                        tracing::info!(target: "flint", plugin = %id, "plugin disappeared");
                    }
                    for id in changes.reloaded {
                        tracing::info!(target: "flint", plugin = %id, "plugin manifest changed, reloaded");
                    }
                }
            })
            .ok();
    }
}

/// Write the permanent permissions, atomically.
fn save_always_grants(
    path: &Path,
    grants: &[(String, Vec<flint_protocol::Capability>)],
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(grants)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    // Beside-then-rename: a crash mid-write leaves the old file rather than
    // half of a new one that would silently drop permissions.
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, json)?;
    std::fs::rename(&temporary, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_without_a_plugin_directory_still_serves_queries() {
        let host = Host::new(None, None);
        assert!(host.plugins().is_empty());
        assert!(
            host.engine()
                .search(&flint_protocol::Query::new("x"))
                .items
                .is_empty()
        );
    }

    #[test]
    fn discover_loads_a_plugin_and_sync_removes_it() {
        let dir = std::env::temp_dir().join(format!("flint-host-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plugin = dir.join("demo");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.toml"),
            r#"
schema = "spark/1"
id = "dev.example.demo"
name = "Demo"
version = "0.1.0"
entry = "/bin/cat"
"#,
        )
        .unwrap();

        let host = Host::new(Some(dir.clone()), None);
        // `/bin/cat` is not a protocol speaker, so loading will fail - but it
        // must fail as a recorded plugin, not as a panic.
        host.discover();
        let plugins = host.plugins();
        assert_eq!(plugins.len(), 1);
        assert_eq!(plugins[0].id, "dev.example.demo");

        std::fs::remove_dir_all(&plugin).unwrap();
        let changes = host.sync();
        assert_eq!(changes.removed, vec!["dev.example.demo".to_string()]);
        assert!(host.plugins().is_empty(), "a deleted plugin must disappear");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
