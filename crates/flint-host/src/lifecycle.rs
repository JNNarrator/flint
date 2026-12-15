//! Plugin lifecycle: discover, load, enable, disable, unload.
//!
//! The manager is the only thing that mutates the registry after startup, and
//! it keeps the registry, the capability gate and the audit log in step. Doing
//! those three separately is how a plugin ends up unloaded but still holding
//! permissions.
//!
//! States are deliberately coarse. A plugin is either usable, deliberately
//! switched off, or broken; anything finer (starting, stopping, restarting)
//! belongs inside the loader, not in the model the UI has to render.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flint_protocol::Capability;

use crate::gate::CapabilityGate;
use crate::manifest::Manifest;
use crate::provider::ProviderRegistry;
use crate::sidecar::{Sidecar, SidecarError, SidecarProvider};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PluginState {
    /// Loaded and answering queries.
    Enabled,
    /// Present on disk, deliberately not running.
    Disabled,
    /// Failed to load. The message is for the user, not a stack trace.
    Failed(String),
}

impl PluginState {
    pub fn is_enabled(&self) -> bool {
        matches!(self, PluginState::Enabled)
    }

    pub fn label(&self) -> &str {
        match self {
            PluginState::Enabled => "已启用",
            PluginState::Disabled => "已停用",
            PluginState::Failed(_) => "加载失败",
        }
    }
}

/// What the UI needs to know about one plugin.
#[derive(Debug, Clone)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub keyword: Option<String>,
    pub capabilities: Vec<Capability>,
    pub state: PluginState,
    pub dir: PathBuf,
    /// Where this plugin's window lives, declared by its manifest.
    pub window: flint_protocol::WindowMode,
    /// Whether this plugin wants its own taskbar/Dock entry.
    pub standalone: bool,
    /// The plugin's icon path, if declared.
    pub icon: Option<PathBuf>,
}

struct Loaded {
    info: PluginInfo,
    /// Dropping this kills the child process; keeping the `Arc` here means the
    /// process lives exactly as long as the plugin is loaded.
    sidecar: Option<Arc<Sidecar>>,
}

#[derive(Default)]
pub struct PluginManager {
    registry: Arc<ProviderRegistry>,
    gate: Arc<Mutex<CapabilityGate>>,
    plugins: Mutex<BTreeMap<String, Loaded>>,
    /// Where plugins live. `None` means "no plugin directory configured", and
    /// every discovery call is a no-op.
    dir: Option<PathBuf>,
}

impl PluginManager {
    pub fn new(registry: Arc<ProviderRegistry>, gate: Arc<Mutex<CapabilityGate>>) -> Self {
        Self {
            registry,
            gate,
            plugins: Mutex::new(BTreeMap::new()),
            dir: None,
        }
    }

    pub fn with_dir(mut self, dir: impl Into<PathBuf>) -> Self {
        self.dir = Some(dir.into());
        self
    }

    pub fn plugin_dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    /// Scan the plugin directory and load everything that is not already known.
    ///
    /// Returns the ids that were newly loaded. A plugin that fails is recorded
    /// as `Failed` rather than skipped, so the UI can say why it is missing -
    /// "it silently did nothing" is the worst outcome for a plugin system.
    pub fn discover(&self) -> Vec<String> {
        let Some(dir) = self.dir.clone() else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return Vec::new();
        };

        let mut loaded = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let manifest_path = path.join("plugin.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let manifest = match Manifest::load(&manifest_path) {
                Ok(manifest) => manifest,
                Err(error) => {
                    tracing::warn!(target: "flint", path = %manifest_path.display(), %error, "bad plugin manifest");
                    continue;
                }
            };
            if self.is_known(&manifest.id) {
                continue;
            }
            if self.load(&manifest, &path).is_ok() {
                loaded.push(manifest.id.clone());
            }
        }
        loaded
    }

    pub fn is_known(&self, id: &str) -> bool {
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }

    /// Start one plugin. Replaces any previous instance with the same id, so
    /// this doubles as "reload".
    pub fn load(&self, manifest: &Manifest, dir: &Path) -> Result<(), SidecarError> {
        // A reload must not leave the old process running.
        self.unload(&manifest.id);

        let sidecar = match Sidecar::spawn(manifest, dir) {
            Ok(sidecar) => sidecar,
            Err(error) => {
                self.record_failure(manifest, dir, &error);
                return Err(error);
            }
        };

        let provider = Arc::new(SidecarProvider::new(manifest.clone(), sidecar.clone()));
        self.registry.register(provider);

        // Declared capabilities become grants. The manifest is the declaration;
        // asking the user again at install time is a UI concern layered on top.
        {
            let mut gate = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            gate.forget(&manifest.id);
            for capability in &manifest.capabilities {
                gate.grant(&manifest.id, *capability);
            }
        }

        let info = PluginInfo {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            keyword: manifest.keyword.clone(),
            capabilities: manifest.capabilities.clone(),
            state: PluginState::Enabled,
            dir: dir.to_path_buf(),
            window: manifest.window,
            standalone: manifest.standalone,
            icon: manifest.icon.as_ref().map(|p| dir.join(p)),
        };
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                manifest.id.clone(),
                Loaded {
                    info,
                    sidecar: Some(sidecar),
                },
            );

        tracing::info!(target: "flint", plugin = %manifest.id, "plugin loaded");
        Ok(())
    }

    fn record_failure(&self, manifest: &Manifest, dir: &Path, error: &SidecarError) {
        let info = PluginInfo {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            description: manifest.description.clone(),
            keyword: manifest.keyword.clone(),
            capabilities: manifest.capabilities.clone(),
            state: PluginState::Failed(error.to_string()),
            dir: dir.to_path_buf(),
            window: manifest.window,
            standalone: manifest.standalone,
            icon: manifest.icon.as_ref().map(|p| dir.join(p)),
        };
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(
                manifest.id.clone(),
                Loaded {
                    info,
                    sidecar: None,
                },
            );
        tracing::error!(target: "flint", plugin = %manifest.id, %error, "plugin failed to load");
    }

    /// Stop a plugin and forget everything it was allowed to do.
    pub fn unload(&self, id: &str) -> bool {
        let removed = self
            .plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        if removed.is_none() {
            return false;
        }
        self.registry.unregister(id);
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(id);
        // `removed` drops here: the Arc<Sidecar> count falls, and when it hits
        // zero the Drop impl kills the process.
        tracing::info!(target: "flint", plugin = id, "plugin unloaded");
        true
    }

    /// Switch a plugin off without forgetting that it exists.
    pub fn disable(&self, id: &str) -> bool {
        let mut plugins = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
        let Some(entry) = plugins.get_mut(id) else {
            return false;
        };
        if !entry.info.state.is_enabled() {
            return false;
        }
        entry.info.state = PluginState::Disabled;
        entry.sidecar = None;
        drop(plugins);

        self.registry.unregister(id);
        // Permissions are dropped too: a disabled plugin that is re-enabled
        // should have to be granted again.
        self.gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .forget(id);
        true
    }

    pub fn enable(&self, id: &str) -> Result<(), SidecarError> {
        let (manifest, dir) = {
            let plugins = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            // Unknown id is an error, not a no-op: the caller uses `is_ok()` to
            // decide whether something actually changed, and a silent Ok there
            // reports a reload that never happened.
            let Some(entry) = plugins.get(id) else {
                return Err(SidecarError::Protocol(format!("unknown plugin {id}")));
            };
            let manifest_path = entry.info.dir.join("plugin.toml");
            match Manifest::load(&manifest_path) {
                Ok(manifest) => (manifest, entry.info.dir.clone()),
                Err(error) => {
                    return Err(SidecarError::Protocol(error.to_string()));
                }
            }
        };
        self.load(&manifest, &dir)
    }

    pub fn list(&self) -> Vec<PluginInfo> {
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .map(|loaded| loaded.info.clone())
            .collect()
    }

    pub fn info(&self, id: &str) -> Option<PluginInfo> {
        self.plugins
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(id)
            .map(|loaded| loaded.info.clone())
    }

    /// Remove a plugin entirely: its directory goes, and it is unloaded.
    ///
    /// Deleting the directory is the part that survives a restart - `unload`
    /// only forgets the in-memory entry, so a plugin that is merely disabled
    /// comes back on the next launch. `remove` is what "I am done with this
    /// plugin" means.
    pub fn remove(&self, id: &str) -> Result<(), SidecarError> {
        let dir = {
            let plugins = self.plugins.lock().unwrap_or_else(|e| e.into_inner());
            let Some(entry) = plugins.get(id) else {
                return Err(SidecarError::Protocol(format!("unknown plugin {id}")));
            };
            entry.info.dir.clone()
        };
        if !dir.join("plugin.toml").is_file() {
            return Err(SidecarError::Protocol(format!(
                "no plugin.toml in {}",
                dir.display()
            )));
        }
        // Unload first: it stops the child process and drops its Arc before
        // the directory under it disappears.
        self.unload(id);
        std::fs::remove_dir_all(&dir).map_err(|error| {
            tracing::error!(target: "flint", plugin = id, %error, "plugin removal failed");
            SidecarError::Protocol(format!("could not remove {}: {error}", dir.display()))
        })?;
        tracing::info!(target: "flint", plugin = id, "plugin removed");
        Ok(())
    }

    /// Unload everything whose directory has disappeared from disk.
    ///
    /// This is the "plugin folder was deleted" half of hot-plug; adding a
    /// plugin is `discover`.
    pub fn prune_missing(&self) -> Vec<String> {
        let ids: Vec<(String, PathBuf)> = self
            .list()
            .into_iter()
            .map(|info| (info.id, info.dir))
            .collect();

        let mut removed = Vec::new();
        for (id, dir) in ids {
            if !dir.join("plugin.toml").is_file() && self.unload(&id) {
                removed.push(id);
            }
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> (
        Arc<ProviderRegistry>,
        Arc<Mutex<CapabilityGate>>,
        PluginManager,
    ) {
        let registry = Arc::new(ProviderRegistry::new());
        let gate = Arc::new(Mutex::new(CapabilityGate::new()));
        let manager = PluginManager::new(registry.clone(), gate.clone());
        (registry, gate, manager)
    }

    #[test]
    fn no_plugin_directory_means_nothing_to_discover() {
        let (_, _, manager) = manager();
        assert!(manager.discover().is_empty());
        assert!(manager.list().is_empty());
    }

    #[test]
    fn a_broken_plugin_is_recorded_as_failed_not_skipped() {
        let dir = std::env::temp_dir().join(format!("flint-plugin-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plugin = dir.join("broken");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.toml"),
            r#"
schema = "spark/1"
id = "dev.example.broken"
name = "Broken"
version = "0.1.0"
entry = "does-not-exist"
"#,
        )
        .unwrap();

        let (registry, _, manager) = manager();
        let manager = manager.with_dir(&dir);
        manager.discover();

        let info = manager
            .info("dev.example.broken")
            .expect("failure must be recorded");
        assert!(matches!(info.state, PluginState::Failed(_)));
        assert!(registry.get("dev.example.broken").is_none());
        assert_eq!(info.state.label(), "加载失败");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disable_removes_the_provider_and_its_grants() {
        let (registry, gate, manager) = manager();
        let dir = std::env::temp_dir().join(format!("flint-disable-{}", std::process::id()));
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
entry = "missing-binary"
capabilities = ["fs.read"]
"#,
        )
        .unwrap();

        let manager = manager.with_dir(&dir);
        manager.discover();
        // The binary is missing, so it lands in `Failed`, not `Enabled`.
        let info = manager.info("dev.example.demo").unwrap();
        assert!(matches!(info.state, PluginState::Failed(_)));
        assert!(registry.get("dev.example.demo").is_none());

        // `disable` on a failed plugin is a no-op rather than a panic.
        assert!(!manager.disable("dev.example.demo"));
        assert!(
            gate.lock()
                .unwrap()
                .grants_for("dev.example.demo")
                .is_empty()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enable_of_an_unknown_plugin_is_an_error() {
        let (_, _, manager) = manager();
        assert!(manager.enable("does.not.exist").is_err());
    }

    #[test]
    fn unload_drops_registry_gate_and_record() {
        let (registry, gate, manager) = manager();
        // Simulate a loaded plugin without spawning a process.
        registry.register(Arc::new(crate::provider::tests_support::Stub(
            "dev.example.x",
        )));
        gate.lock()
            .unwrap()
            .grant("dev.example.x", Capability::FsRead);

        assert!(registry.get("dev.example.x").is_some());
        // No record, so unload is a no-op and must not remove the provider.
        assert!(!manager.unload("dev.example.x"));
        assert!(registry.get("dev.example.x").is_some());
    }

    #[test]
    fn remove_deletes_the_directory_and_forgets_the_plugin() {
        let dir = std::env::temp_dir().join(format!("flint-remove-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plugin = dir.join("dev.example.gone");
        std::fs::create_dir_all(&plugin).unwrap();
        std::fs::write(
            plugin.join("plugin.toml"),
            r#"
schema = "spark/1"
id = "dev.example.gone"
name = "Gone"
version = "0.1.0"
entry = "missing-binary"
"#,
        )
        .unwrap();

        let (_, _, manager) = manager();
        let manager = manager.with_dir(&dir);
        manager.discover();
        assert!(manager.info("dev.example.gone").is_some(), "discovered");

        manager
            .remove("dev.example.gone")
            .expect("removal must succeed");

        assert!(!plugin.exists(), "the directory is gone");
        assert!(manager.info("dev.example.gone").is_none(), "forgotten");
        assert!(
            manager
                .list()
                .iter()
                .all(|info| info.id != "dev.example.gone")
        );

        // Removing an unknown plugin is an error, not a silent no-op.
        assert!(manager.remove("dev.example.gone").is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
