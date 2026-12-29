//! What happens when a plugin asks the host to do something.
//!
//! Four steps, in this order, every time:
//!
//! 1. **Parse** the capability name. An unknown string is refused, never passed
//!    through - a typo must not become an unhandled code path.
//! 2. **Check the gate.** Not declared, needs confirmation, safe mode.
//! 3. **Execute.**
//! 4. **Audit.** Every outcome, including the refusals. A control nobody can
//!    read afterwards is not a control.
//!
//! Step 3 is deliberately the shortest part of this file: the interesting
//! behaviour is what happens before it.

use std::str::FromStr;
use std::sync::{Arc, Mutex};

use flint_protocol::Capability;
use serde_json::Value;

use crate::audit::{ACTION_CALL, ACTION_REFUSE, AuditLog, AuditRecord};

/// How long a `shell.exec` command may run.
///
/// Long enough for a real task, short enough that a hung program cannot hold
/// the plugin's request thread forever.
const COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Ceiling on `fs.read`. A capability that can pull a gigabyte into memory is a
/// capability that can take the launcher down.
const MAX_READ_BYTES: usize = 1024 * 1024;

/// `fs.list` ceilings. A directory listing is for a person choosing a file,
/// not for mirroring a home directory.
const MAX_LIST_ENTRIES: usize = 1000;
const DEFAULT_LIST_ENTRIES: usize = 500;

/// `fs.scan` ceilings. A disk-usage walk is bounded so one call cannot pin a
/// core or a plugin's request thread for minutes; past the cap it stops and
/// says so rather than running away.
const MAX_SCAN_ENTRIES: usize = 1_000_000;
const DEFAULT_SCAN_ENTRIES: usize = 200_000;
const MAX_SCAN_DEPTH: usize = 12;
const DEFAULT_SCAN_DEPTH: usize = 8;

use crate::gate::CapabilityGate;

/// Called when a permanent permission should be written down.
pub type PersistAlways = Arc<dyn Fn(&str, Capability) + Send + Sync>;

/// A UI-installed service backing a capability that needs the window system or
/// the global-shortcut manager (`ui.pin`, `hotkey`). The plugin identity is
/// supplied by the host, never read from plugin-controlled arguments.
pub type HostService = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

/// Shows a system notification. Injectable so tests never pop one on the
/// developer's screen.
pub type Notifier = Arc<dyn Fn(&str, &str) -> Result<(), String> + Send + Sync>;

/// Runs one HTTP request. Injectable for the same reason, and so a test can
/// inspect the request the dispatcher built without a network.
pub type HttpExecutor = Arc<
    dyn Fn(&flint_platform::net::Request) -> Result<flint_platform::net::Response, String>
        + Send
        + Sync,
>;

/// Everything a dispatch needs, bundled so the signature stays readable.
pub struct Dispatcher {
    pub gate: Arc<Mutex<CapabilityGate>>,
    pub audit: Arc<Mutex<AuditLog>>,
    /// Where per-plugin storage lives. `None` in tests that only exercise the
    /// gate.
    pub data_dir: Option<std::path::PathBuf>,
    /// Installed by the UI. `None` means high-risk capabilities are refused:
    /// a prompt nobody can see must not be answered by default.
    pub confirmer: Option<crate::confirm::Confirmer>,
    /// The same executor the command line uses. `None` in tests.
    pub executor: Option<Arc<Mutex<crate::executor::Executor>>>,
    /// Called when the user says "always allow", so the answer survives a
    /// restart. `None` keeps it in memory only.
    pub persist_always: Option<PersistAlways>,
    /// Host-wide clipboard watcher for `clipboard.watch`.
    pub clipboard_watch: Option<Arc<crate::clipwatch::Monitor>>,
    /// UI service for `ui.pin` (window placement / always-on-top).
    pub pin_service: Option<HostService>,
    /// UI service for `hotkey` (per-plugin global shortcuts).
    pub hotkey_service: Option<HostService>,
    /// How `notify` reaches the screen. `None` uses the platform default.
    pub notifier: Option<Notifier>,
    /// How `net.http` reaches the network. `None` uses the real curl client.
    pub http: Option<HttpExecutor>,
}

impl Dispatcher {
    /// Answer one `host` request from a plugin.
    pub fn dispatch(&self, plugin: &str, capability: &str, args: &Value) -> Result<Value, String> {
        self.dispatch_named(plugin, plugin, capability, args)
    }

    /// Same as [`dispatch`](Self::dispatch) with the name the user should see.
    pub fn dispatch_named(
        &self,
        plugin: &str,
        plugin_name: &str,
        capability: &str,
        args: &Value,
    ) -> Result<Value, String> {
        // 1. Parse. An unknown capability is a refusal, not a crash and not a
        //    passthrough.
        let Ok(parsed) = Capability::from_str(capability) else {
            self.audit.lock().unwrap_or_else(|e| e.into_inner()).record(
                AuditRecord::now(
                    plugin,
                    Capability::FsRead,
                    ACTION_REFUSE,
                    false,
                    format!("unknown capability {capability:?}"),
                )
                .with_plan(""),
            );
            return Err(format!("unknown capability {capability:?}"));
        };

        // 1b. Arguments are checked before the user is asked. Prompting for
        //     approval of something that cannot work wastes the one resource
        //     this system depends on: the user reading the prompt.
        if let Err(reason) = self.precheck(parsed, args) {
            self.record_refusal(plugin, parsed, reason.clone());
            return Err(reason);
        }

        // 2. The gate is the only place that decides.
        //
        //    `confirmed: false` because there is no confirmation flow yet: a
        //    high-risk capability is refused outright rather than quietly
        //    allowed.
        let checked = self
            .gate
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .check(plugin, parsed, false);
        if let Err(denial) = checked {
            // A high-risk capability is not refused outright any more: it asks.
            // Everything else is a hard no.
            if matches!(denial, crate::gate::Denial::NeedsConfirmation { .. }) {
                self.ask(plugin, plugin_name, parsed, args, &denial.to_string())?;
            } else {
                self.audit
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .record(AuditRecord::now(
                        plugin,
                        parsed,
                        ACTION_REFUSE,
                        false,
                        denial.to_string(),
                    ));
                return Err(denial.to_string());
            }
        }

        // 3. Execute.
        let outcome = self.execute(plugin, parsed, args);

        // 4. Audit, whatever happened.
        {
            let mut log = self.audit.lock().unwrap_or_else(|e| e.into_inner());
            match &outcome {
                Ok(_) => log.record(AuditRecord::now(
                    plugin,
                    parsed,
                    ACTION_CALL,
                    true,
                    summarise(parsed, args),
                )),
                Err(error) => log.record(AuditRecord::now(
                    plugin,
                    parsed,
                    ACTION_CALL,
                    false,
                    format!("{}: {error}", summarise(parsed, args)),
                )),
            }
        }
        outcome
    }

    /// Reject malformed requests before anything is shown to the user.
    fn precheck(&self, capability: Capability, args: &Value) -> Result<(), String> {
        match capability {
            Capability::AppUninstall => {
                let bundle = args
                    .get("bundle")
                    .and_then(Value::as_str)
                    .ok_or("app.uninstall needs a \"bundle\" string")?;
                let path = std::path::PathBuf::from(bundle);
                let is_bundle = path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                    && path.is_dir();
                if !is_bundle {
                    return Err(format!("{bundle} is not an application bundle"));
                }
                Ok(())
            }
            Capability::FsTrash => {
                let has_paths = args
                    .get("paths")
                    .and_then(Value::as_array)
                    .is_some_and(|paths| !paths.is_empty());
                if !has_paths {
                    return Err("fs.trash needs a non-empty \"paths\" array".to_string());
                }
                Ok(())
            }
            Capability::FsQuarantine => {
                let has_path = args.get("path").and_then(Value::as_str).is_some();
                let has_paths = args
                    .get("paths")
                    .and_then(Value::as_array)
                    .is_some_and(|paths| !paths.is_empty());
                if !has_path && !has_paths {
                    return Err(
                        "fs.quarantine needs a \"path\" or a non-empty \"paths\" array".to_string(),
                    );
                }
                Ok(())
            }
            Capability::FsRead => {
                if args.get("path").and_then(Value::as_str).is_none() {
                    return Err("fs.read needs a \"path\" string".to_string());
                }
                Ok(())
            }
            Capability::ProcessKill => {
                let pid = args
                    .get("pid")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "process.kill needs a \"pid\" number".to_string())?;
                if pid <= 1 || pid == u64::from(std::process::id()) {
                    return Err(format!("refusing to kill pid {pid}"));
                }
                Ok(())
            }
            Capability::ShellExec => {
                let program = args
                    .get("program")
                    .and_then(Value::as_str)
                    .ok_or("shell.exec needs a \"program\" string")?;
                if program.trim().is_empty() {
                    return Err("shell.exec needs a program to run".to_string());
                }
                // Resolved here so a missing program is refused before the user
                // is asked to approve running it.
                if flint_platform::which(program).is_none() {
                    return Err(format!("{program} was not found"));
                }
                Ok(())
            }
            Capability::ClipboardWrite => {
                let has_text = args.get("text").and_then(Value::as_str).is_some();
                let has_image = args.get("image_png").and_then(Value::as_str).is_some();
                if !has_text && !has_image {
                    return Err(
                        "clipboard.write needs a \"text\" or \"image_png\" string".to_string()
                    );
                }
                Ok(())
            }
            Capability::ClipboardWatch => match args.get("op").and_then(Value::as_str) {
                Some("start" | "stop") => Ok(()),
                _ => Err("clipboard.watch needs an \"op\" of \"start\" or \"stop\"".to_string()),
            },
            Capability::StorageBlob => {
                let op = args.get("op").and_then(Value::as_str).unwrap_or("");
                match op {
                    "put" => {
                        if args.get("key").and_then(Value::as_str).is_none()
                            || args.get("data").and_then(Value::as_str).is_none()
                        {
                            return Err(
                                "storage.blob put needs \"key\" and \"data\" strings".to_string()
                            );
                        }
                        Ok(())
                    }
                    "get" | "delete" => {
                        if args.get("key").and_then(Value::as_str).is_none() {
                            return Err(format!("storage.blob {op} needs a \"key\" string"));
                        }
                        Ok(())
                    }
                    "list" => Ok(()),
                    other => Err(format!("unknown storage.blob operation {other:?}")),
                }
            }
            Capability::UiPin => {
                if args.get("window").and_then(Value::as_u64).is_none() {
                    return Err("ui.pin needs a \"window\" number".to_string());
                }
                match args.get("op").and_then(Value::as_str) {
                    Some("pin" | "unpin" | "state") => Ok(()),
                    _ => Err("ui.pin needs an \"op\" of pin, unpin or state".to_string()),
                }
            }
            Capability::Hotkey => {
                let op = args.get("op").and_then(Value::as_str).unwrap_or("");
                match op {
                    "register" => {
                        if args.get("action").and_then(Value::as_str).is_none() {
                            return Err("hotkey register needs an \"action\" string".to_string());
                        }
                        Ok(())
                    }
                    "unregister" | "list" => Ok(()),
                    other => Err(format!("unknown hotkey operation {other:?}")),
                }
            }
            Capability::FsList => {
                if args.get("path").and_then(Value::as_str).is_none() {
                    return Err("fs.list needs a \"path\" string".to_string());
                }
                if let Some(limit) = args.get("limit") {
                    let limit = limit
                        .as_u64()
                        .ok_or_else(|| "fs.list \"limit\" must be a number".to_string())?;
                    if limit == 0 || limit > MAX_LIST_ENTRIES as u64 {
                        return Err(format!(
                            "fs.list \"limit\" must be between 1 and {MAX_LIST_ENTRIES}"
                        ));
                    }
                }
                Ok(())
            }
            Capability::FsHash => {
                if args.get("path").and_then(Value::as_str).is_none() {
                    return Err("fs.hash needs a \"path\" string".to_string());
                }
                if let Some(algorithm) = args.get("algorithm") {
                    let algorithm = algorithm
                        .as_str()
                        .ok_or_else(|| "fs.hash \"algorithm\" must be a string".to_string())?;
                    if !algorithm.eq_ignore_ascii_case("sha256") {
                        return Err(format!("fs.hash only supports sha256, not {algorithm:?}"));
                    }
                }
                Ok(())
            }
            Capability::Notify => {
                let title = args
                    .get("title")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "notify needs a \"title\" string".to_string())?;
                let body = match args.get("body") {
                    None | Some(Value::Null) => "",
                    Some(Value::String(text)) => text.as_str(),
                    Some(_) => return Err("notify \"body\" must be a string".to_string()),
                };
                flint_platform::notify::check(title, body).map_err(|error| error.to_string())
            }
            Capability::FsScan => {
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("fs.scan needs a \"path\" string")?;
                if path.trim().is_empty() {
                    return Err("fs.scan needs a directory path".to_string());
                }
                if let Some(depth) = args.get("depth") {
                    let depth = depth
                        .as_u64()
                        .ok_or_else(|| "fs.scan \"depth\" must be a number".to_string())?;
                    if depth > MAX_SCAN_DEPTH as u64 {
                        return Err(format!(
                            "fs.scan \"depth\" must be at most {MAX_SCAN_DEPTH}"
                        ));
                    }
                }
                if let Some(max) = args.get("max_entries") {
                    let max = max
                        .as_u64()
                        .ok_or_else(|| "fs.scan \"max_entries\" must be a number".to_string())?;
                    if max == 0 || max > MAX_SCAN_ENTRIES as u64 {
                        return Err(format!(
                            "fs.scan \"max_entries\" must be between 1 and {MAX_SCAN_ENTRIES}"
                        ));
                    }
                }
                Ok(())
            }
            Capability::AppLaunch => {
                let has_path = args.get("path").and_then(Value::as_str).is_some();
                let has_id = args.get("id").and_then(Value::as_str).is_some();
                if !has_path && !has_id {
                    return Err("app.launch needs a \"path\" or \"id\" string".to_string());
                }
                Ok(())
            }
            Capability::ProcessSetPriority => {
                let pid = args
                    .get("pid")
                    .and_then(Value::as_u64)
                    .ok_or_else(|| "process.set_priority needs a \"pid\" number".to_string())?;
                if pid <= 1 {
                    return Err(format!("refusing to reprioritise pid {pid}"));
                }
                let level = args
                    .get("level")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "process.set_priority needs a \"level\" string".to_string())?;
                if flint_platform::Priority::parse(level).is_none() {
                    return Err(format!(
                        "unknown priority level {level:?} (idle / below / normal / above / high)"
                    ));
                }
                Ok(())
            }
            Capability::NetHttp => http_request(args).map(|_| ()),
            _ => Ok(()),
        }
    }

    /// Show a prompt and wait for the answer.
    ///
    /// Returns `Ok(())` only when the user said yes. Every other path - no
    /// confirmer, a denial, a timeout, a dropped channel - is a refusal, and
    /// all of them are recorded.
    fn ask(
        &self,
        plugin: &str,
        plugin_name: &str,
        capability: Capability,
        args: &Value,
        reason: &str,
    ) -> Result<(), String> {
        let Some(confirmer) = &self.confirmer else {
            self.record_refusal(
                plugin,
                capability,
                format!("{reason} (no prompt available)"),
            );
            return Err(format!(
                "{reason}; the host has no way to ask the user right now"
            ));
        };

        let (reply, answer) = std::sync::mpsc::channel();
        let (headline, details) = describe(capability, args);
        confirmer(crate::confirm::ConfirmationRequest {
            plugin: plugin.to_string(),
            plugin_name: plugin_name.to_string(),
            capability,
            risk: capability.risk(),
            headline,
            details,
            consequence: capability.consequence().to_string(),
            reply,
        });

        let decision = answer.recv_timeout(crate::confirm::CONFIRM_TIMEOUT);
        match decision {
            Ok(crate::confirm::Decision::AllowOnce) | Ok(crate::confirm::Decision::AllowAlways) => {
                if matches!(decision, Ok(crate::confirm::Decision::AllowAlways)) {
                    // Remember it, and say so in the audit log: a permanent
                    // allowance is a security decision, not a UI detail.
                    self.gate
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .grant_always(plugin, capability);
                    if let Some(persist) = &self.persist_always {
                        persist(plugin, capability);
                    }
                }
                // The gate is re-checked with the confirmation in hand: the
                // grant could have been revoked while the prompt was open.
                let recheck = self
                    .gate
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .check(plugin, capability, true);
                match recheck {
                    Ok(()) => Ok(()),
                    Err(denial) => {
                        self.record_refusal(plugin, capability, denial.to_string());
                        Err(denial.to_string())
                    }
                }
            }
            Ok(crate::confirm::Decision::Deny) => {
                self.record_refusal(plugin, capability, format!("{reason}: user declined"));
                Err(format!("{reason}: user declined"))
            }
            Err(_) => {
                self.record_refusal(plugin, capability, format!("{reason}: no answer in time"));
                Err(format!("{reason}: nobody answered in time"))
            }
        }
    }

    fn record_refusal(&self, plugin: &str, capability: Capability, detail: String) {
        self.audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(AuditRecord::now(
                plugin,
                capability,
                ACTION_REFUSE,
                false,
                detail,
            ));
    }

    /// Run the capability.
    ///
    /// Everything not implemented says so explicitly. Silence would let a
    /// plugin believe its request was honoured.
    fn execute(&self, plugin: &str, capability: Capability, args: &Value) -> Result<Value, String> {
        match capability {
            Capability::StorageKv => self.storage(plugin, args),
            Capability::FsTrash => self.trash(plugin, args),
            Capability::FsQuarantine => self.fs_quarantine(plugin, args),
            Capability::AppUninstall => self.uninstall(plugin, args),
            Capability::ProcessList => flint_platform::list_processes()
                .map(|processes| {
                    serde_json::json!({
                        "processes": processes
                            .iter()
                            .map(|process| serde_json::json!({
                                "pid": process.pid,
                                "name": process.name,
                            }))
                            .collect::<Vec<_>>()
                    })
                })
                .map_err(|error| format!("could not list processes: {error}")),
            Capability::ProcessKill => self.kill_process(args),
            Capability::ShellExec => self.run(args),
            Capability::FsRead => self.read_file(args),
            Capability::ClipboardRead => {
                let content = flint_platform::clipboard_read()
                    .map_err(|error| format!("could not read the clipboard: {error}"))?;
                let count = flint_platform::clipboard_change_count().unwrap_or(0);
                let source = flint_platform::frontmost_app();
                crate::clipwatch::clipboard_payload(count, &content, source.as_ref(), None)
            }
            Capability::ClipboardWrite => {
                use base64::Engine as _;
                // `sequence` is the clipboard's change counter right after
                // the write. A plugin that also watches the clipboard gets
                // the counter with every change event, so it can tell its
                // own write coming back from a copy the user made - without
                // guessing by content, which a DIB round trip alters.
                let written = if let Some(image) = args.get("image_png").and_then(Value::as_str) {
                    let bytes = base64::engine::general_purpose::STANDARD
                        .decode(image)
                        .map_err(|error| format!("image_png is not valid base64: {error}"))?;
                    if bytes.len() > crate::clipwatch::MAX_IMAGE_BYTES {
                        return Err(format!(
                            "clipboard image is {} bytes; the limit is {}",
                            bytes.len(),
                            crate::clipwatch::MAX_IMAGE_BYTES
                        ));
                    }
                    flint_platform::clipboard_write_image(&bytes)
                        .map_err(|error| format!("could not write the clipboard: {error}"))?;
                    bytes.len()
                } else {
                    let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                    flint_platform::copy_to_clipboard(text)
                        .map_err(|error| format!("could not write the clipboard: {error}"))?;
                    text.chars().count()
                };
                let sequence = flint_platform::clipboard_change_count().unwrap_or(0);
                Ok(serde_json::json!({ "written": written, "sequence": sequence }))
            }
            Capability::ClipboardWatch => {
                let Some(monitor) = &self.clipboard_watch else {
                    return Err("clipboard watching is not available in this host".to_string());
                };
                match args.get("op").and_then(Value::as_str).unwrap_or("") {
                    "start" => {
                        monitor.start(plugin);
                        Ok(serde_json::json!({ "watching": true }))
                    }
                    "stop" => {
                        monitor.stop(plugin);
                        Ok(serde_json::json!({ "watching": false }))
                    }
                    other => Err(format!("unknown clipboard.watch operation {other:?}")),
                }
            }
            Capability::StorageBlob => self.blob(plugin, args),
            Capability::UiPin => {
                let Some(service) = &self.pin_service else {
                    return Err("window pinning is not available in this host".to_string());
                };
                service(plugin, args)
            }
            Capability::Hotkey => {
                let Some(service) = &self.hotkey_service else {
                    return Err("plugin hotkeys are not available in this host".to_string());
                };
                service(plugin, args)
            }
            Capability::FsList => self.list_dir(args),
            Capability::FsHash => self.hash_file(args),
            Capability::FsScan => self.scan_dir(args),
            Capability::AppList => Ok(serde_json::json!({
                "apps": flint_platform::list_apps()
                    .iter()
                    .map(|app| serde_json::json!({
                        "name": app.name,
                        "path": app.path.to_string_lossy(),
                        "id": app.id,
                        "version": app.version,
                    }))
                    .collect::<Vec<_>>()
            })),
            Capability::AppLaunch => self.launch_app(args),
            Capability::ProcessSetPriority => self.set_priority(args),
            Capability::Notify => self.notify(args),
            Capability::NetHttp => self.http(args),
            _ => Err(format!(
                "capability not implemented yet: {} (risk {:?})",
                capability.as_str(),
                capability.risk()
            )),
        }
    }

    /// `fs.list`: one directory, bounded.
    fn list_dir(&self, args: &Value) -> Result<Value, String> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("fs.list needs a \"path\" string")?;
        let limit = args
            .get("limit")
            .and_then(Value::as_u64)
            .map(|limit| limit as usize)
            .unwrap_or(DEFAULT_LIST_ENTRIES)
            .clamp(1, MAX_LIST_ENTRIES);

        let path = std::path::PathBuf::from(path);
        crate::safety::PathGuard::standard()
            .check(&path)
            .map_err(|refusal| refusal.to_string())?;

        let metadata =
            std::fs::metadata(&path).map_err(|error| format!("could not inspect: {error}"))?;
        if !metadata.is_dir() {
            return Err(format!("{} is not a directory", path.display()));
        }

        let mut entries = Vec::new();
        let mut truncated = false;
        let read_dir =
            std::fs::read_dir(&path).map_err(|error| format!("could not list: {error}"))?;
        for entry in read_dir {
            let Ok(entry) = entry else { continue };
            if entries.len() >= limit {
                truncated = true;
                break;
            }
            let entry_path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let kind = match entry.file_type() {
                Ok(file_type) if file_type.is_dir() => "dir",
                Ok(file_type) if file_type.is_file() => "file",
                Ok(file_type) if file_type.is_symlink() => "symlink",
                _ => "other",
            };
            // Metadata can fail for a dangling symlink or a permission edge;
            // the name is still worth returning.
            let metadata = entry.metadata().ok();
            let size = metadata.as_ref().map(|meta| meta.len()).unwrap_or(0);
            let modified_ms = metadata
                .and_then(|meta| meta.modified().ok())
                .and_then(|time| {
                    time.duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .map(|since| since.as_millis() as u64)
                });
            entries.push(serde_json::json!({
                "name": name,
                "path": entry_path.to_string_lossy(),
                "kind": kind,
                "size": size,
                "modified_ms": modified_ms,
            }));
        }
        entries.sort_by(|left, right| {
            left["name"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase()
                .cmp(&right["name"].as_str().unwrap_or("").to_ascii_lowercase())
        });

        Ok(serde_json::json!({
            "path": path.to_string_lossy(),
            "entries": entries,
            "truncated": truncated,
        }))
    }

    /// `fs.hash`: the SHA-256 of one file, streamed so size does not matter.
    fn hash_file(&self, args: &Value) -> Result<Value, String> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("fs.hash needs a \"path\" string")?;
        let path = std::path::PathBuf::from(path);
        crate::safety::PathGuard::standard()
            .check(&path)
            .map_err(|refusal| refusal.to_string())?;

        let metadata =
            std::fs::metadata(&path).map_err(|error| format!("could not inspect: {error}"))?;
        if !metadata.is_file() {
            return Err(format!("{} is not a file", path.display()));
        }

        use std::io::Read as _;
        let mut file =
            std::fs::File::open(&path).map_err(|error| format!("could not open: {error}"))?;
        let mut hasher = crate::sha256::Sha256::new();
        let mut buffer = [0u8; 64 * 1024];
        let mut size = 0u64;
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| format!("could not read: {error}"))?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            size += read as u64;
        }

        Ok(serde_json::json!({
            "path": path.to_string_lossy(),
            "algorithm": "sha256",
            "size": size,
            "sha256": hasher.hex(),
        }))
    }

    /// `fs.scan`: aggregate size / type over a directory tree, bounded.
    fn scan_dir(&self, args: &Value) -> Result<Value, String> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("fs.scan needs a \"path\" string")?;
        let path = std::path::PathBuf::from(path);
        let depth = args
            .get("depth")
            .and_then(Value::as_u64)
            .map(|depth| depth as usize)
            .unwrap_or(DEFAULT_SCAN_DEPTH)
            .clamp(0, MAX_SCAN_DEPTH);
        let max_entries = args
            .get("max_entries")
            .and_then(Value::as_u64)
            .map(|max| max as usize)
            .unwrap_or(DEFAULT_SCAN_ENTRIES)
            .clamp(1, MAX_SCAN_ENTRIES);

        crate::safety::PathGuard::standard()
            .check(&path)
            .map_err(|refusal| refusal.to_string())?;
        let metadata =
            std::fs::metadata(&path).map_err(|error| format!("could not inspect: {error}"))?;
        if !metadata.is_dir() {
            return Err(format!("{} is not a directory", path.display()));
        }

        let mut total_bytes = 0u64;
        let mut files = 0u64;
        let mut dirs = 0u64;
        let mut truncated = false;
        let mut by_ext: std::collections::BTreeMap<String, (u64, u64)> =
            std::collections::BTreeMap::new();
        let mut stack: Vec<(std::path::PathBuf, usize)> = vec![(path.clone(), 0)];
        'walk: while let Some((dir, level)) = stack.pop() {
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                if files + dirs >= max_entries as u64 {
                    truncated = true;
                    break 'walk;
                }
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let child = entry.path();
                if file_type.is_dir() {
                    dirs += 1;
                    if level < depth {
                        stack.push((child, level + 1));
                    }
                } else if file_type.is_file() {
                    let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
                    files += 1;
                    total_bytes += size;
                    let ext = child
                        .extension()
                        .and_then(|ext| ext.to_str())
                        .map(|ext| ext.to_ascii_lowercase())
                        .unwrap_or_default();
                    let slot = by_ext.entry(ext).or_insert((0, 0));
                    slot.0 += 1;
                    slot.1 += size;
                }
            }
        }

        let by_extension: Vec<Value> = by_ext
            .into_iter()
            .map(|(ext, (count, bytes))| {
                serde_json::json!({ "ext": ext, "count": count, "bytes": bytes })
            })
            .collect();
        Ok(serde_json::json!({
            "path": path.to_string_lossy(),
            "files": files,
            "dirs": dirs,
            "total_bytes": total_bytes,
            "by_extension": by_extension,
            "truncated": truncated,
        }))
    }

    /// `app.launch`: open an installed application by path or bundle id.
    ///
    /// The target has to look like an application (a `.app` / shortcut / packed
    /// app), so a plugin cannot turn "launch an app" into "open an arbitrary
    /// file with whatever handler is registered for it".
    fn launch_app(&self, args: &Value) -> Result<Value, String> {
        let path = if let Some(path) = args.get("path").and_then(Value::as_str) {
            std::path::PathBuf::from(path)
        } else {
            let id = args
                .get("id")
                .and_then(Value::as_str)
                .ok_or("app.launch needs a \"path\" or \"id\" string")?;
            flint_platform::list_apps()
                .into_iter()
                .find(|app| app.id.as_deref() == Some(id))
                .map(|app| app.path)
                .ok_or_else(|| format!("no installed application with id {id:?}"))?
        };

        let text = path.to_string_lossy();
        let packed = text.starts_with("shell:AppsFolder\\");
        let is_app = packed
            || path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("app")
                        || ext.eq_ignore_ascii_case("lnk")
                        || ext.eq_ignore_ascii_case("url")
                });
        if !is_app {
            return Err(format!("{} is not an application", path.display()));
        }
        if !packed && !path.exists() {
            return Err(format!("{} does not exist", path.display()));
        }

        flint_platform::open_path(&path)
            .map_err(|error| format!("could not launch {}: {error}", path.display()))?;
        Ok(serde_json::json!({ "launched": text }))
    }

    /// `process.set_priority`: change a process's CPU priority level.
    fn set_priority(&self, args: &Value) -> Result<Value, String> {
        let pid = args
            .get("pid")
            .and_then(Value::as_u64)
            .ok_or("process.set_priority needs a \"pid\" number")?;
        let pid = u32::try_from(pid).map_err(|_| "pid is out of range".to_string())?;
        if pid <= 1 {
            return Err(format!("refusing to reprioritise pid {pid}"));
        }
        let level_text = args
            .get("level")
            .and_then(Value::as_str)
            .ok_or("process.set_priority needs a \"level\" string")?;
        let level = flint_platform::Priority::parse(level_text)
            .ok_or_else(|| format!("unknown priority level {level_text:?}"))?;
        flint_platform::set_process_priority(pid, level)
            .map_err(|error| format!("could not set priority for pid {pid}: {error}"))?;
        Ok(serde_json::json!({
            "pid": pid,
            "level": level_text.to_ascii_lowercase(),
        }))
    }

    /// `notify`: a title and an optional body, straight to the system.
    fn notify(&self, args: &Value) -> Result<Value, String> {
        let title = args
            .get("title")
            .and_then(Value::as_str)
            .ok_or("notify needs a \"title\" string")?;
        let body = args.get("body").and_then(Value::as_str).unwrap_or("");

        if let Some(notifier) = &self.notifier {
            notifier(title, body)?;
        } else {
            flint_platform::notify::send(title, body).map_err(|error| error.to_string())?;
        }
        Ok(serde_json::json!({ "shown": true }))
    }

    /// `net.http`: one bounded HTTP request.
    fn http(&self, args: &Value) -> Result<Value, String> {
        let request = http_request(args)?;
        let response = match &self.http {
            Some(executor) => executor(&request)?,
            None => flint_platform::net::execute(&request)?,
        };

        let body_text = String::from_utf8_lossy(&response.body).into_owned();
        let body_base64 = if std::str::from_utf8(&response.body).is_err() {
            use base64::Engine as _;
            Some(base64::engine::general_purpose::STANDARD.encode(&response.body))
        } else {
            None
        };

        Ok(serde_json::json!({
            "status": response.status,
            "url": response.url,
            "headers": response
                .headers
                .iter()
                .map(|(name, value)| serde_json::json!({ "name": name, "value": value }))
                .collect::<Vec<_>>(),
            "content_type": response.content_type,
            "body": body_text,
            "body_base64": body_base64,
            "bytes": response.body.len(),
            "truncated": response.truncated,
        }))
    }

    /// `fs.trash`: the whole Plan → quarantine → undo pipeline, finally driven
    /// by a plugin instead of by the command line.
    ///
    /// Everything is reused: the same path guard, the same quarantine, the same
    /// undo journal. A plugin does not get a shortcut around any of it.
    fn trash(&self, plugin: &str, args: &Value) -> Result<Value, String> {
        let Some(executor) = &self.executor else {
            return Err("trash is not available in this host".to_string());
        };

        let paths: Vec<std::path::PathBuf> = args
            .get("paths")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(std::path::PathBuf::from)
                    .collect()
            })
            .unwrap_or_default();
        if paths.is_empty() {
            return Err("fs.trash needs a non-empty \"paths\" array".to_string());
        }

        let operation = crate::plan::Operation::Trash { paths };
        let plan =
            crate::plan::Plan::build(plugin, operation, &crate::safety::PathGuard::standard())
                .map_err(|error| error.to_string())?;

        let mut executor = executor.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = executor.apply(&plan).map_err(|error| error.to_string())?;

        Ok(serde_json::json!({
            "plan": plan.id,
            "trashed": outcome.applied.len(),
            "skipped": outcome.skipped.len(),
            "bytes": outcome.bytes,
            "undo": outcome.record_id,
        }))
    }

    /// `fs.quarantine`: move a path into the quarantine so it can be restored
    /// from the 隔离区 page. Medium risk (granted at install), so there is no
    /// per-call prompt - but it reuses the same Plan → quarantine → undo path
    /// as `fs.trash`, so a plugin gets no shortcut around the guard or journal.
    fn fs_quarantine(&self, plugin: &str, args: &Value) -> Result<Value, String> {
        let mut paths: Vec<std::path::PathBuf> = Vec::new();
        if let Some(path) = args.get("path").and_then(Value::as_str) {
            paths.push(std::path::PathBuf::from(path));
        }
        if let Some(items) = args.get("paths").and_then(Value::as_array) {
            paths.extend(
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(std::path::PathBuf::from),
            );
        }
        if paths.is_empty() {
            return Err(
                "fs.quarantine needs a \"path\" or a non-empty \"paths\" array".to_string(),
            );
        }

        let Some(executor) = &self.executor else {
            return Err("quarantine is not available in this host".to_string());
        };
        let operation = crate::plan::Operation::Trash { paths };
        let plan =
            crate::plan::Plan::build(plugin, operation, &crate::safety::PathGuard::standard())
                .map_err(|error| error.to_string())?;

        let mut executor = executor.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = executor.apply(&plan).map_err(|error| error.to_string())?;

        Ok(serde_json::json!({
            "plan": plan.id,
            "quarantined": outcome.applied.len(),
            "skipped": outcome.skipped.len(),
            "bytes": outcome.bytes,
            "undo": outcome.record_id,
        }))
    }

    /// `shell.exec`: run one program, without a shell.
    ///
    /// The argv is passed through as an array. There is no string to parse, so
    /// there is nothing to inject into - and the prompt the user approved is the
    /// same argv that runs.
    fn run(&self, args: &Value) -> Result<Value, String> {
        let program = args
            .get("program")
            .and_then(Value::as_str)
            .ok_or("shell.exec needs a \"program\" string")?;
        let argv: Vec<String> = args
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let cwd = args
            .get("cwd")
            .and_then(Value::as_str)
            .map(std::path::PathBuf::from);

        let output = flint_platform::run_command(program, &argv, cwd.as_deref(), COMMAND_TIMEOUT)
            .map_err(|error| format!("could not run {program}: {error}"))?;

        Ok(serde_json::json!({
            "code": output.code,
            "stdout": output.stdout,
            "stderr": output.stderr,
            "timed_out": output.timed_out,
        }))
    }

    /// `process.kill`: stop one process.
    ///
    /// Three pids are never allowed, whatever the plugin says: init (1), pid 0,
    /// and this process. The first two would take the machine down, and the
    /// third would let a plugin commit suicide by proxy.
    fn kill_process(&self, args: &Value) -> Result<Value, String> {
        let pid = args
            .get("pid")
            .and_then(Value::as_u64)
            .ok_or("process.kill needs a \"pid\" number")?;

        let pid = u32::try_from(pid).map_err(|_| "pid is out of range".to_string())?;
        if pid <= 1 {
            return Err(format!("refusing to kill pid {pid}"));
        }
        if pid == std::process::id() {
            return Err("refusing to kill the launcher itself".to_string());
        }

        flint_platform::kill_process(pid)
            .map(|()| serde_json::json!({ "signalled": pid }))
            .map_err(|error| format!("could not signal pid {pid}: {error}"))
    }

    /// `app.uninstall`: the bundle goes to the quarantine, like anything else.
    fn uninstall(&self, plugin: &str, args: &Value) -> Result<Value, String> {
        let Some(executor) = &self.executor else {
            return Err("uninstall is not available in this host".to_string());
        };
        let bundle = args
            .get("bundle")
            .and_then(Value::as_str)
            .ok_or("app.uninstall needs a \"bundle\" string")?;

        let operation = crate::plan::Operation::Uninstall {
            bundle: std::path::PathBuf::from(bundle),
        };
        let plan =
            crate::plan::Plan::build(plugin, operation, &crate::safety::PathGuard::standard())
                .map_err(|error| error.to_string())?;

        let mut executor = executor.lock().unwrap_or_else(|e| e.into_inner());
        let outcome = executor.apply(&plan).map_err(|error| error.to_string())?;

        Ok(serde_json::json!({
            "plan": plan.id,
            "uninstalled": outcome.applied.len(),
            "bytes": outcome.bytes,
            "undo": outcome.record_id,
            "warnings": plan.warnings,
        }))
    }

    /// `fs.read`: the contents of one file, capped.
    ///
    /// The path goes through the same guard the destructive operations use: a
    /// plugin may not read `/etc/shadow` just because reading is "low risk".
    fn read_file(&self, args: &Value) -> Result<Value, String> {
        let path = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or("fs.read needs a \"path\" string")?;
        let max_bytes = args
            .get("max_bytes")
            .and_then(Value::as_u64)
            .unwrap_or(MAX_READ_BYTES as u64)
            .min(MAX_READ_BYTES as u64) as usize;

        let path = std::path::PathBuf::from(path);
        crate::safety::PathGuard::standard()
            .check(&path)
            .map_err(|refusal| refusal.to_string())?;

        let bytes = std::fs::read(&path).map_err(|error| format!("could not read: {error}"))?;
        let truncated = bytes.len() > max_bytes;
        let slice = &bytes[..bytes.len().min(max_bytes)];

        Ok(serde_json::json!({
            // Lossy on purpose: a plugin asking for a text file should get the
            // best text we have rather than an error about encoding.
            "content": String::from_utf8_lossy(slice),
            "bytes": bytes.len(),
            "truncated": truncated,
        }))
    }

    /// `storage.kv`: get, set, delete, list.
    fn blob(&self, plugin: &str, args: &Value) -> Result<Value, String> {
        use base64::Engine as _;
        let Some(data_dir) = &self.data_dir else {
            return Err("blob storage is not available in this host".to_string());
        };
        let op = args.get("op").and_then(Value::as_str).unwrap_or("");
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");
        match op {
            "put" => {
                let encoded = args.get("data").and_then(Value::as_str).unwrap_or("");
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(encoded)
                    .map_err(|error| format!("data is not valid base64: {error}"))?;
                crate::blob::put(data_dir, plugin, key, &bytes)?;
                Ok(serde_json::json!({ "ok": true, "bytes": bytes.len() }))
            }
            "get" => match crate::blob::get(data_dir, plugin, key)? {
                Some(bytes) => Ok(serde_json::json!({
                    "data": base64::engine::general_purpose::STANDARD.encode(&bytes),
                    "bytes": bytes.len(),
                })),
                None => Ok(serde_json::json!({ "data": null })),
            },
            "delete" => Ok(serde_json::json!({
                "deleted": crate::blob::delete(data_dir, plugin, key)?
            })),
            "list" => {
                let files = crate::blob::list(data_dir, plugin)?;
                Ok(serde_json::json!({
                    "files": files
                        .iter()
                        .map(|(key, bytes)| serde_json::json!({ "key": key, "bytes": bytes }))
                        .collect::<Vec<_>>()
                }))
            }
            other => Err(format!("unknown storage.blob operation {other:?}")),
        }
    }

    fn storage(&self, plugin: &str, args: &Value) -> Result<Value, String> {
        let Some(data_dir) = &self.data_dir else {
            return Err("storage is not available in this host".to_string());
        };
        let op = args.get("op").and_then(Value::as_str).unwrap_or("");
        let key = args.get("key").and_then(Value::as_str).unwrap_or("");

        let mut store = crate::kv::KvStore::open(data_dir, plugin)
            .map_err(|error| format!("could not open storage: {error}"))?;

        match op {
            "get" => Ok(serde_json::json!({
                "value": store.get(key).cloned().unwrap_or(Value::Null)
            })),
            "set" => {
                let value = args.get("value").cloned().unwrap_or(Value::Null);
                store.set(key, value)?;
                Ok(serde_json::json!({ "ok": true }))
            }
            "delete" => Ok(serde_json::json!({ "deleted": store.delete(key)? })),
            "list" => Ok(serde_json::json!({ "keys": store.keys() })),
            other => Err(format!("unknown storage operation {other:?}")),
        }
    }
}

/// Build and validate a `net.http` request from plugin arguments.
///
/// Shared by precheck, execute and describe so the three cannot disagree about
/// what a valid request is.
fn http_request(args: &Value) -> Result<flint_platform::net::Request, String> {
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .ok_or_else(|| "net.http needs a \"url\" string".to_string())?;
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();

    let mut headers = Vec::new();
    match args.get("headers") {
        None | Some(Value::Null) => {}
        Some(Value::Object(map)) => {
            for (name, value) in map {
                let value = value
                    .as_str()
                    .ok_or_else(|| format!("header {name:?} must be a string"))?;
                headers.push((name.clone(), value.to_string()));
            }
        }
        Some(_) => return Err("net.http \"headers\" must be an object of strings".to_string()),
    }

    let body = match args.get("body") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_bytes().to_vec()),
        Some(_) => return Err("net.http \"body\" must be a string".to_string()),
    };

    let default_timeout = flint_platform::net::DEFAULT_TIMEOUT.as_millis() as u64;
    let timeout_ms = match args.get("timeout_ms") {
        None | Some(Value::Null) => default_timeout,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| "net.http \"timeout_ms\" must be a number".to_string())?,
    };
    if timeout_ms == 0 || timeout_ms > flint_platform::net::MAX_TIMEOUT.as_millis() as u64 {
        return Err(format!(
            "net.http \"timeout_ms\" must be between 1 and {}",
            flint_platform::net::MAX_TIMEOUT.as_millis()
        ));
    }

    let max_bytes = match args.get("max_bytes") {
        None | Some(Value::Null) => flint_platform::net::DEFAULT_RESPONSE_BYTES,
        Some(value) => value
            .as_u64()
            .ok_or_else(|| "net.http \"max_bytes\" must be a number".to_string())?
            as usize,
    };

    let request = flint_platform::net::Request {
        url: url.to_string(),
        method,
        headers,
        body,
        timeout: std::time::Duration::from_millis(timeout_ms),
        max_bytes,
    };
    flint_platform::net::validate(&request)?;
    Ok(request)
}

/// Replace the parts of a URL a person should not see in a log or a prompt:
/// the userinfo, and the values of query parameters that name a credential.
fn redact_url(url: &str) -> String {
    let (before_fragment, fragment) = match url.split_once('#') {
        Some((head, tail)) => (head, Some(tail)),
        None => (url, None),
    };
    let (base, query) = match before_fragment.split_once('?') {
        Some((head, tail)) => (head, Some(tail)),
        None => (before_fragment, None),
    };

    let mut out = redact_userinfo(base);
    if let Some(query) = query {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| {
                let (key, value) = match pair.split_once('=') {
                    Some((key, value)) => (key, Some(value)),
                    None => (pair, None),
                };
                if is_sensitive_name(key) {
                    format!("{key}=[REDACTED]")
                } else if let Some(value) = value {
                    format!("{key}={value}")
                } else {
                    key.to_string()
                }
            })
            .collect();
        out.push('?');
        out.push_str(&pairs.join("&"));
    }
    if fragment.is_some() {
        // A fragment can carry a token too, and it is never sent to the
        // server; dropping its value is safer than copying it into a log.
        out.push_str("#[REDACTED]");
    }
    out
}

fn redact_userinfo(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let authority_start = scheme_end + 3;
    let authority_end = url[authority_start..]
        .find('/')
        .map(|index| authority_start + index)
        .unwrap_or(url.len());
    let authority = &url[authority_start..authority_end];
    let Some(at) = authority.rfind('@') else {
        return url.to_string();
    };
    format!(
        "{}[REDACTED]@{}{}",
        &url[..authority_start],
        &authority[at + 1..],
        &url[authority_end..]
    )
}

fn is_sensitive_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "key"
        || lower.ends_with("_key")
        || lower.ends_with("-key")
        || [
            "token",
            "secret",
            "password",
            "passwd",
            "authorization",
            "auth",
            "apikey",
            "api_key",
            "api-key",
            "credential",
            "session",
            "signature",
            "cookie",
            "sig",
        ]
        .iter()
        .any(|needle| lower.contains(needle))
}

/// Turn a capability and its arguments into a sentence and a list.
///
/// The user is deciding whether to let something happen to their files. That
/// decision needs the objects, not the JSON: "移入隔离区：/Users/me/a.txt" is
/// answerable, `{"paths":["/Users/me/a.txt"]}` is a puzzle.
fn describe(capability: Capability, args: &Value) -> (String, Vec<String>) {
    match capability {
        Capability::FsTrash => {
            let paths = string_list(args, "paths");
            let headline = if paths.len() == 1 {
                "把这个文件移入隔离区".to_string()
            } else {
                format!("把这 {} 个文件移入隔离区", paths.len())
            };
            (headline, paths)
        }
        Capability::AppUninstall => {
            let bundle = args
                .get("bundle")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let name = std::path::Path::new(bundle)
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_else(|| bundle.to_string());
            (
                format!("卸载 {name}"),
                vec![
                    bundle.to_string(),
                    "~/Library 下的偏好、缓存与容器不会清理".to_string(),
                ],
            )
        }
        Capability::ShellExec => {
            let program = args
                .get("program")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let argv: Vec<String> = args
                .get("args")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();

            // Show the resolved path, not just the name: "git" is not enough to
            // decide on when the question is "may this run a program".
            let resolved = flint_platform::which(program)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| format!("{program}（未找到）"));
            let mut details = vec![resolved];
            if !argv.is_empty() {
                details.push(format!("参数：{}", argv.join(" ")));
            }
            (format!("运行 {program}"), details)
        }
        Capability::NetHttp => {
            let request =
                http_request(args).unwrap_or_else(|_| flint_platform::net::Request::get(""));
            let header_names: Vec<String> = request
                .headers
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            let headline = format!("发送 {} 请求", request.method);
            let mut details = vec![redact_url(&request.url)];
            details.push(if header_names.is_empty() {
                "请求头：无".to_string()
            } else {
                format!("请求头：{}", header_names.join(", "))
            });
            details.push(format!(
                "请求体：{} 字节，超时 {} ms，最多接收 {} 字节",
                request.body.as_ref().map(|body| body.len()).unwrap_or(0),
                request.timeout.as_millis(),
                request.max_bytes
            ));
            (headline, details)
        }
        _ => (
            format!("执行 {}", capability.as_str()),
            vec![summarise(capability, args)],
        ),
    }
}

/// Pull a list of strings out of `args[key]`.
fn string_list(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// A short, log-safe description of the arguments.
///
/// Truncated on purpose: an audit log that can be filled with a plugin's
/// megabyte payload is an audit log that stops being readable.
fn summarise(capability: Capability, args: &Value) -> String {
    if capability == Capability::NetHttp {
        return summarise_http(args);
    }
    let text = args.to_string();
    truncate_chars(&text, 120)
}

/// `net.http` never puts a header value or a body into the log. The method,
/// the redacted URL, the header *names* and the body size are enough to know
/// what happened without copying a credential into a text file.
fn summarise_http(args: &Value) -> String {
    let method = args
        .get("method")
        .and_then(Value::as_str)
        .unwrap_or("GET")
        .to_ascii_uppercase();
    let url = args
        .get("url")
        .and_then(Value::as_str)
        .map(redact_url)
        .unwrap_or_default();
    let names: Vec<String> = args
        .get("headers")
        .and_then(Value::as_object)
        .map(|headers| headers.keys().cloned().collect())
        .unwrap_or_default();
    let body_bytes = args
        .get("body")
        .and_then(Value::as_str)
        .map(|body| body.len())
        .unwrap_or(0);
    truncate_chars(
        &format!(
            "{method} {url} headers=[{}] body_bytes={body_bytes}",
            names.join(",")
        ),
        240,
    )
}

fn truncate_chars(text: &str, limit: usize) -> String {
    let mut out: String = text.chars().take(limit).collect();
    if text.chars().count() > limit {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audit::AuditLog;
    use flint_protocol::Risk;
    use std::path::PathBuf;

    /// The system clipboard is one global resource: two tests writing it in
    /// parallel read each other's text. Serialise them.
    static CLIPBOARD: Mutex<()> = Mutex::new(());

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flint-dispatch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn dispatcher(granted: &[Capability], data_dir: Option<PathBuf>) -> Dispatcher {
        let gate = Arc::new(Mutex::new(CapabilityGate::new()));
        for capability in granted {
            gate.lock().unwrap().grant("dev.demo", *capability);
        }
        Dispatcher {
            gate,
            audit: Arc::new(Mutex::new(AuditLog::new(100))),
            data_dir,
            confirmer: None,
            executor: None,
            persist_always: None,
            clipboard_watch: None,
            pin_service: None,
            hotkey_service: None,
            notifier: None,
            http: None,
        }
    }

    #[test]
    fn an_unknown_capability_is_refused_and_audited() {
        let d = dispatcher(&[], None);
        let result = d.dispatch("dev.demo", "fs.teleport", &Value::Null);

        assert!(result.unwrap_err().contains("unknown capability"));
        let records = d.audit.lock().unwrap();
        assert_eq!(records.len(), 1);
        assert!(!records.records()[0].allowed);
    }

    #[test]
    fn an_undeclared_capability_is_refused_by_the_gate() {
        let d = dispatcher(&[], None);
        let result = d.dispatch("dev.demo", "storage.kv", &Value::Null);

        assert!(result.unwrap_err().contains("did not declare"));
        let records = d.audit.lock().unwrap();
        assert_eq!(records.len(), 1, "a refusal must be recorded");
        assert_eq!(records.records()[0].capability, Capability::StorageKv);
    }

    #[test]
    fn fs_quarantine_is_medium_and_needs_no_prompt() {
        assert_eq!(Capability::FsQuarantine.risk(), Risk::Medium);
        let d = dispatcher(&[Capability::FsQuarantine], None);
        // No executor in the test host: reaching "not available" proves the
        // gate let the medium-risk call through without a confirmation prompt.
        let error = d
            .dispatch(
                "dev.demo",
                "fs.quarantine",
                &serde_json::json!({ "path": "/tmp/flint-probe" }),
            )
            .unwrap_err();
        assert!(error.contains("not available"), "got {error}");

        // A missing path is rejected before anything else happens.
        let error = d
            .dispatch("dev.demo", "fs.quarantine", &serde_json::json!({}))
            .unwrap_err();
        assert!(error.contains("path"), "got {error}");
    }

    #[test]
    fn a_high_risk_capability_without_confirmation_is_refused() {
        let d = dispatcher(&[Capability::FsTrash], None);
        let error = d
            .dispatch(
                "dev.demo",
                "fs.trash",
                &serde_json::json!({ "paths": ["/tmp/flint-probe"] }),
            )
            .unwrap_err();
        assert!(error.contains("confirmation"), "got {error}");
        assert_eq!(Capability::FsTrash.risk(), Risk::High);
    }

    fn with_confirmer(answer: Option<bool>) -> Dispatcher {
        let mut d = dispatcher(&[Capability::FsTrash], None);
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                match answer {
                    Some(value) => {
                        let _ = request.reply.send(match value {
                            true => crate::confirm::Decision::AllowOnce,
                            false => crate::confirm::Decision::Deny,
                        });
                    }
                    // Dropping the sender simulates "nobody is listening".
                    None => drop(request.reply),
                }
            },
        ));
        d
    }

    #[test]
    fn a_high_risk_capability_asks_and_runs_when_approved() {
        let d = with_confirmer(Some(true));
        let result = d.dispatch(
            "dev.demo",
            "fs.trash",
            &serde_json::json!({ "paths": ["/tmp/flint-probe"] }),
        );

        // This test host has no executor, so reaching "not available" is
        // exactly the proof that the prompt said yes and the gate reopened.
        let error = result.unwrap_err();
        assert!(error.contains("not available"), "got {error}");
    }

    #[test]
    fn a_declined_prompt_refuses_and_is_audited() {
        let d = with_confirmer(Some(false));
        let error = d
            .dispatch(
                "dev.demo",
                "fs.trash",
                &serde_json::json!({ "paths": ["/tmp/flint-probe"] }),
            )
            .unwrap_err();
        assert!(error.contains("user declined"), "got {error}");

        let records = d.audit.lock().unwrap();
        assert!(
            records
                .records()
                .iter()
                .any(|record| !record.allowed && record.detail.contains("declined")),
            "a denial must be auditable"
        );
    }

    #[test]
    fn an_unanswered_prompt_is_a_refusal() {
        let d = with_confirmer(None);
        let error = d
            .dispatch(
                "dev.demo",
                "fs.trash",
                &serde_json::json!({ "paths": ["/tmp/flint-probe"] }),
            )
            .unwrap_err();
        assert!(error.contains("nobody answered"), "got {error}");
    }

    #[test]
    fn without_a_confirmer_high_risk_is_still_refused() {
        // The default must never be "yes".
        let d = dispatcher(&[Capability::FsTrash], None);
        let error = d
            .dispatch(
                "dev.demo",
                "fs.trash",
                &serde_json::json!({ "paths": ["/tmp/flint-probe"] }),
            )
            .unwrap_err();
        assert!(error.contains("no way to ask"), "got {error}");
    }

    #[test]
    fn a_medium_risk_capability_passes_on_a_standing_grant() {
        // No prompt is shown for medium risk: the grant was the consent.
        let _guard = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let d = dispatcher(&[Capability::ClipboardWrite], None);
        let value = d
            .dispatch(
                "dev.demo",
                "clipboard.write",
                &serde_json::json!({ "text": "medium risk" }),
            )
            .expect("a standing grant is enough");
        assert_eq!(value["written"], serde_json::json!(11));
    }

    #[test]
    fn storage_round_trips_through_the_dispatcher() {
        let dir = temp("storage");
        let d = dispatcher(&[Capability::StorageKv], Some(dir.clone()));

        d.dispatch(
            "dev.demo",
            "storage.kv",
            &serde_json::json!({ "op": "set", "key": "last", "value": "chrome" }),
        )
        .unwrap();

        let value = d
            .dispatch(
                "dev.demo",
                "storage.kv",
                &serde_json::json!({ "op": "get", "key": "last" }),
            )
            .unwrap();
        assert_eq!(value["value"], serde_json::json!("chrome"));

        let keys = d
            .dispatch(
                "dev.demo",
                "storage.kv",
                &serde_json::json!({ "op": "list" }),
            )
            .unwrap();
        assert_eq!(keys["keys"], serde_json::json!(["last"]));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn storage_refuses_without_a_data_directory() {
        let d = dispatcher(&[Capability::StorageKv], None);
        let error = d
            .dispatch(
                "dev.demo",
                "storage.kv",
                &serde_json::json!({ "op": "get", "key": "k" }),
            )
            .unwrap_err();
        assert!(error.contains("not available"), "got {error}");
    }

    #[test]
    fn an_unknown_storage_operation_is_refused() {
        let dir = temp("badop");
        let d = dispatcher(&[Capability::StorageKv], Some(dir.clone()));
        let error = d
            .dispatch(
                "dev.demo",
                "storage.kv",
                &serde_json::json!({ "op": "drop" }),
            )
            .unwrap_err();
        assert!(error.contains("unknown storage operation"), "got {error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_read_returns_the_file_and_caps_the_size() {
        let dir = temp("read");
        let path = dir.join("note.txt");
        std::fs::write(&path, b"hello").unwrap();
        let d = dispatcher(&[Capability::FsRead], None);

        let value = d
            .dispatch(
                "dev.demo",
                "fs.read",
                &serde_json::json!({ "path": path.to_string_lossy() }),
            )
            .unwrap();
        assert_eq!(value["content"], serde_json::json!("hello"));
        assert_eq!(value["truncated"], serde_json::json!(false));

        // The cap is honoured, and says so.
        let capped = d
            .dispatch(
                "dev.demo",
                "fs.read",
                &serde_json::json!({ "path": path.to_string_lossy(), "max_bytes": 2 }),
            )
            .unwrap();
        assert_eq!(capped["content"], serde_json::json!("he"));
        assert_eq!(capped["truncated"], serde_json::json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_read_refuses_a_path_the_guard_rejects() {
        // Reading is "low risk" but not unlimited: the same guard applies.
        //
        // The path is the filesystem root, which every platform has and every
        // platform's guard refuses. An earlier version used /etc/passwd, which
        // Windows reports as "not absolute" instead - the test failed for the
        // wrong reason.
        let here = std::env::current_dir().expect("a working directory");
        let root = here.ancestors().last().expect("a filesystem root");

        let d = dispatcher(&[Capability::FsRead], None);
        let error = d
            .dispatch(
                "dev.demo",
                "fs.read",
                &serde_json::json!({ "path": root.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(
            error.contains("root") || error.contains("protected"),
            "the guard must refuse a filesystem root, got {error}"
        );
    }

    #[test]
    fn fs_read_needs_a_path() {
        let d = dispatcher(&[Capability::FsRead], None);
        assert!(d.dispatch("dev.demo", "fs.read", &Value::Null).is_err());
    }

    #[test]
    fn clipboard_write_round_trips_through_the_system() {
        let _guard = CLIPBOARD.lock().unwrap_or_else(|e| e.into_inner());
        let d = dispatcher(
            &[Capability::ClipboardWrite, Capability::ClipboardRead],
            None,
        );
        // Chinese, quotes, a newline and an emoji: text that the shell-based
        // Windows path mangled through the console code page.
        let marker = format!(
            "flint-剪贴板探针-{}-\u{1F680}\n第二行 \"'` \u{1F600}",
            std::process::id()
        );

        let written = d
            .dispatch(
                "dev.demo",
                "clipboard.write",
                &serde_json::json!({ "text": marker }),
            )
            .unwrap();

        let read = d
            .dispatch("dev.demo", "clipboard.read", &Value::Null)
            .unwrap();
        assert_eq!(
            read["text"].as_str().unwrap_or(""),
            marker,
            "the clipboard must hold exactly what was just written"
        );
        // The write reports the change counter, and it is the one a watcher
        // would echo for this very change.
        let sequence = written["sequence"]
            .as_i64()
            .expect("clipboard.write reports a sequence number");
        assert_eq!(read["change_count"].as_i64(), Some(sequence));
    }

    #[test]
    fn uninstall_quarantines_a_bundle_and_says_what_it_left() {
        let dir = temp("uninstall");
        let bundle = dir.join("Fake.app");
        std::fs::create_dir_all(bundle.join("Contents")).unwrap();
        std::fs::write(bundle.join("Contents/payload"), b"1234").unwrap();

        let host = crate::host::Host::new(None, Some(dir.join("data")));
        host.gate()
            .lock()
            .unwrap()
            .grant("dev.demo", Capability::AppUninstall);
        host.set_confirmer(Arc::new(|request: crate::confirm::ConfirmationRequest| {
            let _ = request.reply.send(crate::confirm::Decision::AllowOnce);
        }));

        let value = host.request_handler("dev.demo")(
            "host",
            &serde_json::json!({
                "capability": "app.uninstall",
                "args": { "bundle": bundle.to_string_lossy() }
            }),
        )
        .expect("an approved uninstall succeeds");

        assert_eq!(value["uninstalled"], serde_json::json!(1));
        assert!(!bundle.exists(), "the bundle must leave its place");
        assert!(
            value["warnings"]
                .as_array()
                .is_some_and(|list| !list.is_empty()),
            "it must say what was left behind: {value}"
        );

        let undo = value["undo"].as_str().unwrap().to_string();
        assert_eq!(host.executor().undo(&undo).unwrap().restored, 1);
        assert!(bundle.exists(), "and it can be put back");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_refuses_something_that_is_not_a_bundle() {
        let dir = temp("notabundle");
        let plain = dir.join("notes.txt");
        std::fs::write(&plain, b"x").unwrap();

        let d = dispatcher(&[Capability::AppUninstall], None);
        let error = d
            .dispatch(
                "dev.demo",
                "app.uninstall",
                &serde_json::json!({ "bundle": plain.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(error.contains("not an application bundle"), "got {error}");
        assert!(plain.exists(), "nothing may move");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn process_list_returns_something_and_the_launcher_is_in_it() {
        let d = dispatcher(&[Capability::ProcessList], None);
        let value = d
            .dispatch("dev.demo", "process.list", &Value::Null)
            .unwrap();
        let processes = value["processes"].as_array().expect("a list");
        assert!(!processes.is_empty(), "a running machine has processes");

        let own = std::process::id();
        assert!(
            processes
                .iter()
                .any(|process| process["pid"].as_u64() == Some(u64::from(own))),
            "the test process must appear in its own listing"
        );
    }

    #[test]
    fn killing_init_or_this_process_is_refused() {
        let d = dispatcher(&[Capability::ProcessKill], None);
        for pid in [0u64, 1, u64::from(std::process::id())] {
            let error = d
                .dispatch(
                    "dev.demo",
                    "process.kill",
                    &serde_json::json!({ "pid": pid }),
                )
                .unwrap_err();
            assert!(
                error.contains("refusing"),
                "pid {pid} must be refused, got {error}"
            );
        }
    }

    #[test]
    fn process_kill_needs_a_pid() {
        let d = dispatcher(&[Capability::ProcessKill], None);
        assert!(
            d.dispatch("dev.demo", "process.kill", &Value::Null)
                .is_err()
        );
    }

    #[test]
    fn the_prompt_describes_the_objects_not_the_payload() {
        let (headline, details) = describe(
            Capability::FsTrash,
            &serde_json::json!({ "paths": ["/a/one.txt", "/a/two.txt"] }),
        );
        assert_eq!(headline, "把这 2 个文件移入隔离区");
        assert_eq!(details, vec!["/a/one.txt", "/a/two.txt"]);
    }

    #[test]
    fn one_file_reads_in_the_singular() {
        let (headline, _) = describe(
            Capability::FsTrash,
            &serde_json::json!({ "paths": ["/a/one.txt"] }),
        );
        assert_eq!(headline, "把这个文件移入隔离区");
    }

    #[test]
    fn uninstall_names_the_app_and_says_what_it_leaves() {
        let (headline, details) = describe(
            Capability::AppUninstall,
            &serde_json::json!({ "bundle": "/Applications/Foo.app" }),
        );
        assert_eq!(headline, "卸载 Foo");
        assert!(details.iter().any(|line| line.contains("~/Library")));
    }

    fn shell_dispatcher() -> Dispatcher {
        let mut d = dispatcher(&[Capability::ShellExec], None);
        d.confirmer = Some(Arc::new(|request: crate::confirm::ConfirmationRequest| {
            let _ = request.reply.send(crate::confirm::Decision::AllowOnce);
        }));
        d
    }

    /// A program that exists as a real executable on both platforms.
    ///
    /// `echo` is a shell builtin on Windows, so a test using it fails there for
    /// a reason that has nothing to do with the code under test.
    fn a_real_program() -> &'static str {
        if cfg!(windows) { "whoami" } else { "echo" }
    }

    /// Arguments for it: `echo` with no arguments prints only a newline.
    fn a_real_args() -> Vec<&'static str> {
        if cfg!(windows) {
            Vec::new()
        } else {
            vec!["hello"]
        }
    }

    #[test]
    fn shell_exec_runs_a_program_and_captures_its_output() {
        let d = shell_dispatcher();
        let value = d
            .dispatch(
                "dev.demo",
                "shell.exec",
                &serde_json::json!({ "program": a_real_program(), "args": a_real_args() }),
            )
            .expect("the program exists");

        assert_eq!(value["code"], serde_json::json!(0));
        assert!(
            !value["stdout"].as_str().unwrap_or("").trim().is_empty(),
            "got {value}"
        );
        assert_eq!(value["timed_out"], serde_json::json!(false));
    }

    #[test]
    #[cfg(unix)]
    fn shell_exec_does_not_go_through_a_shell() {
        // If a shell were involved, the semicolon would run a second command.
        // Passing argv directly means it is just an argument.
        let d = shell_dispatcher();
        let value = d
            .dispatch(
                "dev.demo",
                "shell.exec",
                &serde_json::json!({ "program": "echo", "args": ["a; echo INJECTED"] }),
            )
            .expect("echo runs");

        let stdout = value["stdout"].as_str().unwrap_or("").trim();
        assert_eq!(stdout, "a; echo INJECTED");
    }

    #[test]
    fn a_missing_program_is_refused_before_the_prompt() {
        // The prompt must never appear for a program that cannot run: the user
        // would be asked to approve something that is already broken.
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = asked.clone();
        let mut d = dispatcher(&[Capability::ShellExec], None);
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = request.reply.send(crate::confirm::Decision::AllowOnce);
            },
        ));

        let error = d
            .dispatch(
                "dev.demo",
                "shell.exec",
                &serde_json::json!({ "program": "definitely-not-a-real-program" }),
            )
            .unwrap_err();
        assert!(error.contains("not found"), "got {error}");
        assert!(
            !asked.load(std::sync::atomic::Ordering::Relaxed),
            "the user must not be prompted for a program that cannot run"
        );
    }

    #[test]
    fn the_prompt_names_the_resolved_program() {
        let (headline, details) = describe(
            Capability::ShellExec,
            &serde_json::json!({ "program": a_real_program(), "args": ["x"] }),
        );
        assert_eq!(headline, format!("运行 {}", a_real_program()));
        assert!(
            details[0].contains('/') || details[0].contains(':'),
            "the first line should be the resolved path: {:?}",
            details
        );
        assert!(details[1].contains("x"));
    }

    #[test]
    fn always_allow_stops_the_second_prompt() {
        // The first call asks; the answer is "always"; the second call must not
        // ask again - that is the whole point of the option.
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = asked.clone();
        let mut d = dispatcher(&[Capability::FsTrash], None);
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = request.reply.send(crate::confirm::Decision::AllowAlways);
            },
        ));

        let args = serde_json::json!({ "paths": ["/tmp/flint-always"] });
        let _ = d.dispatch("dev.demo", "fs.trash", &args);
        let _ = d.dispatch("dev.demo", "fs.trash", &args);

        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "a permanent allowance must not ask twice"
        );
        assert!(
            d.gate
                .lock()
                .unwrap()
                .is_always("dev.demo", Capability::FsTrash)
        );
    }

    #[test]
    fn allow_once_asks_again_next_time() {
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = asked.clone();
        let mut d = dispatcher(&[Capability::FsTrash], None);
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let _ = request.reply.send(crate::confirm::Decision::AllowOnce);
            },
        ));

        let args = serde_json::json!({ "paths": ["/tmp/flint-once"] });
        let _ = d.dispatch("dev.demo", "fs.trash", &args);
        let _ = d.dispatch("dev.demo", "fs.trash", &args);

        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            2,
            "allow once must ask every time"
        );
        assert!(
            !d.gate
                .lock()
                .unwrap()
                .is_always("dev.demo", Capability::FsTrash)
        );
    }

    #[test]
    fn a_permanent_allowance_does_not_leak_to_other_plugins() {
        // Both plugins hold the capability, so the only thing that could stop
        // the second one being asked is the permanent allowance leaking.
        let mut d = dispatcher(&[Capability::FsTrash], None);
        {
            let mut gate = d.gate.lock().unwrap();
            gate.grant("dev.other", Capability::FsTrash);
            gate.grant_always("dev.demo", Capability::FsTrash);
        }

        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = asked.clone();
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = request.reply.send(crate::confirm::Decision::Deny);
            },
        ));

        let args = serde_json::json!({ "paths": ["/tmp/flint-other"] });
        let _ = d.dispatch("dev.other", "fs.trash", &args);

        assert!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            "another plugin must still be asked"
        );
    }

    #[test]
    fn arguments_are_truncated_in_the_log() {
        let long = serde_json::json!({ "text": "x".repeat(1000) });
        let summary = summarise(Capability::ClipboardWrite, &long);
        assert!(
            summary.chars().count() <= 121,
            "got {} chars",
            summary.chars().count()
        );
        assert!(summary.ends_with('…'));
    }

    #[test]
    fn fs_list_returns_entries_and_says_when_it_stopped() {
        let dir = temp("list");
        std::fs::write(dir.join("b.txt"), b"12").unwrap();
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        std::fs::create_dir(dir.join("folder")).unwrap();
        let d = dispatcher(&[Capability::FsList], None);

        let value = d
            .dispatch(
                "dev.demo",
                "fs.list",
                &serde_json::json!({ "path": dir.to_string_lossy() }),
            )
            .unwrap();
        let entries = value["entries"].as_array().expect("entries");
        let names: Vec<&str> = entries
            .iter()
            .filter_map(|entry| entry["name"].as_str())
            .collect();
        assert_eq!(names, vec!["a.txt", "b.txt", "folder"]);
        assert_eq!(value["truncated"], serde_json::json!(false));
        assert_eq!(entries[0]["kind"], serde_json::json!("file"));
        assert_eq!(entries[2]["kind"], serde_json::json!("dir"));

        let capped = d
            .dispatch(
                "dev.demo",
                "fs.list",
                &serde_json::json!({ "path": dir.to_string_lossy(), "limit": 1 }),
            )
            .unwrap();
        assert_eq!(capped["entries"].as_array().unwrap().len(), 1);
        assert_eq!(capped["truncated"], serde_json::json!(true));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_list_refuses_a_file_and_a_guard_protected_path() {
        let dir = temp("list-file");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        let d = dispatcher(&[Capability::FsList], None);

        let error = d
            .dispatch(
                "dev.demo",
                "fs.list",
                &serde_json::json!({ "path": file.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(error.contains("not a directory"), "got {error}");

        let here = std::env::current_dir().expect("a working directory");
        let root = here.ancestors().last().expect("a filesystem root");
        let error = d
            .dispatch(
                "dev.demo",
                "fs.list",
                &serde_json::json!({ "path": root.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(
            error.contains("root") || error.contains("protected"),
            "the guard must refuse a filesystem root, got {error}"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_hash_matches_the_standard_vector() {
        let dir = temp("hash");
        let file = dir.join("abc.txt");
        std::fs::write(&file, b"abc").unwrap();
        let d = dispatcher(&[Capability::FsHash], None);

        let value = d
            .dispatch(
                "dev.demo",
                "fs.hash",
                &serde_json::json!({ "path": file.to_string_lossy() }),
            )
            .unwrap();
        assert_eq!(value["algorithm"], serde_json::json!("sha256"));
        assert_eq!(value["size"], serde_json::json!(3));
        assert_eq!(
            value["sha256"],
            serde_json::json!("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        );

        let error = d
            .dispatch(
                "dev.demo",
                "fs.hash",
                &serde_json::json!({ "path": dir.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(error.contains("not a file"), "got {error}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_hash_only_supports_sha256() {
        let d = dispatcher(&[Capability::FsHash], None);
        let error = d
            .dispatch(
                "dev.demo",
                "fs.hash",
                &serde_json::json!({ "path": "/tmp/x", "algorithm": "md5" }),
            )
            .unwrap_err();
        assert!(error.contains("sha256"), "got {error}");
    }

    #[test]
    fn notify_goes_through_the_injected_notifier() {
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let captured = seen.clone();
        let mut d = dispatcher(&[Capability::Notify], None);
        d.notifier = Some(Arc::new(move |title: &str, body: &str| {
            captured
                .lock()
                .unwrap()
                .push((title.to_string(), body.to_string()));
            Ok(())
        }));

        let value = d
            .dispatch(
                "dev.demo",
                "notify",
                &serde_json::json!({ "title": "构建完成", "body": "用时 3 秒" }),
            )
            .unwrap();
        assert_eq!(value["shown"], serde_json::json!(true));
        assert_eq!(
            *seen.lock().unwrap(),
            vec![("构建完成".to_string(), "用时 3 秒".to_string())]
        );
    }

    #[test]
    fn notify_needs_a_title_and_never_reaches_the_notifier_without_one() {
        let called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = called.clone();
        let mut d = dispatcher(&[Capability::Notify], None);
        d.notifier = Some(Arc::new(move |_: &str, _: &str| {
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(())
        }));

        for args in [
            serde_json::json!({ "body": "no title" }),
            serde_json::json!({ "title": "   " }),
            serde_json::json!({ "title": "x".repeat(201) }),
        ] {
            let error = d.dispatch("dev.demo", "notify", &args).unwrap_err();
            assert!(
                error.contains("title"),
                "a malformed notification must be refused, got {error}"
            );
        }
        assert!(!called.load(std::sync::atomic::Ordering::Relaxed));
    }

    fn http_dispatcher() -> Dispatcher {
        let mut d = dispatcher(&[Capability::NetHttp], None);
        d.confirmer = Some(Arc::new(|request: crate::confirm::ConfirmationRequest| {
            let _ = request.reply.send(crate::confirm::Decision::AllowOnce);
        }));
        d.http = Some(Arc::new(|request: &flint_platform::net::Request| {
            Ok(flint_platform::net::Response {
                status: 200,
                url: request.url.clone(),
                headers: vec![("content-type".to_string(), "text/plain".to_string())],
                content_type: Some("text/plain".to_string()),
                body: b"ok".to_vec(),
                truncated: false,
            })
        }));
        d
    }

    #[test]
    fn net_http_asks_before_sending_and_returns_the_response() {
        let d = http_dispatcher();
        let value = d
            .dispatch(
                "dev.demo",
                "net.http",
                &serde_json::json!({ "url": "https://example.com/status" }),
            )
            .unwrap();
        assert_eq!(value["status"], serde_json::json!(200));
        assert_eq!(value["body"], serde_json::json!("ok"));
        assert_eq!(value["truncated"], serde_json::json!(false));
        assert_eq!(value["content_type"], serde_json::json!("text/plain"));
    }

    #[test]
    fn net_http_refuses_bad_urls_methods_and_headers_before_prompting() {
        let asked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = asked.clone();
        let mut d = dispatcher(&[Capability::NetHttp], None);
        d.confirmer = Some(Arc::new(
            move |request: crate::confirm::ConfirmationRequest| {
                flag.store(true, std::sync::atomic::Ordering::Relaxed);
                let _ = request.reply.send(crate::confirm::Decision::Deny);
            },
        ));

        let cases = [
            serde_json::json!({ "url": "file:///etc/passwd" }),
            serde_json::json!({ "url": "https://example.com", "method": "TRACE" }),
            serde_json::json!({
                "url": "https://example.com",
                "headers": { "X-Test": "a\r\nX-Injected: yes" }
            }),
            serde_json::json!({ "url": "https://example.com", "max_bytes": 0 }),
            serde_json::json!({ "url": "https://example.com", "timeout_ms": 999999 }),
        ];
        for args in cases {
            let error = d.dispatch("dev.demo", "net.http", &args).unwrap_err();
            assert!(
                !error.contains("not available"),
                "the request must be refused, got {error}"
            );
        }
        assert!(
            !asked.load(std::sync::atomic::Ordering::Relaxed),
            "a request that cannot work must not waste a prompt"
        );
    }

    #[test]
    fn the_net_http_audit_redacts_credentials_and_never_stores_the_body() {
        let d = http_dispatcher();
        d.dispatch(
            "dev.demo",
            "net.http",
            &serde_json::json!({
                "url": "https://user:pass@example.com/path?token=SECRET&ok=1",
                "method": "post",
                "headers": {
                    "Authorization": "Bearer TOPSECRET",
                    "X-Api-Key": "KEYVALUE",
                    "Content-Type": "application/json"
                },
                "body": "{\"password\":\"BODYSECRET\"}"
            }),
        )
        .unwrap();

        let records = d.audit.lock().unwrap();
        let record = records
            .records()
            .iter()
            .find(|record| record.capability == Capability::NetHttp && record.allowed)
            .expect("the call is audited");
        let detail = &record.detail;
        for secret in ["TOPSECRET", "KEYVALUE", "BODYSECRET", "pass", "SECRET"] {
            assert!(
                !detail.contains(secret),
                "{secret} leaked into the audit log: {detail}"
            );
        }
        assert!(detail.contains("POST"), "{detail}");
        assert!(detail.contains("example.com"), "{detail}");
        assert!(
            detail.contains("Authorization"),
            "names are useful: {detail}"
        );
        assert!(
            detail.contains("body_bytes=25"),
            "the size is recorded: {detail}"
        );
    }

    #[test]
    fn a_url_fragment_is_redacted_too() {
        let redacted = redact_url("https://example.com/page#access_token=FRAGSECRET");
        assert!(!redacted.contains("FRAGSECRET"), "got {redacted}");
        assert!(redacted.ends_with("#[REDACTED]"), "got {redacted}");
    }

    #[test]
    fn the_net_http_prompt_shows_the_method_url_and_header_names() {
        let (headline, details) = describe(
            Capability::NetHttp,
            &serde_json::json!({
                "url": "https://user:pass@example.com/a?api_key=SECRET&q=rust",
                "method": "put",
                "headers": { "Authorization": "Bearer SECRET", "Accept": "text/plain" },
                "body": "hello"
            }),
        );
        assert_eq!(headline, "发送 PUT 请求");
        let joined = details.join("\n");
        assert!(joined.contains("https://[REDACTED]@example.com/a?api_key=[REDACTED]&q=rust"));
        assert!(joined.contains("Authorization"));
        assert!(joined.contains("Accept"));
        assert!(joined.contains("请求体：5 字节"));
        for secret in ["pass", "Bearer SECRET", "SECRET"] {
            assert!(!joined.contains(secret), "{secret} leaked: {joined}");
        }
    }

    #[test]
    fn safe_mode_stops_everything_medium_and_above() {
        let d = dispatcher(&[Capability::ClipboardWrite], None);
        d.gate.lock().unwrap().set_safe_mode(true);
        let error = d
            .dispatch(
                "dev.demo",
                "clipboard.write",
                &serde_json::json!({ "text": "x" }),
            )
            .unwrap_err();
        assert!(error.contains("safe mode"));
    }

    #[test]
    fn fs_scan_aggregates_size_and_types() {
        let dir = temp("scan");
        std::fs::write(dir.join("a.txt"), b"1234").unwrap();
        let sub = dir.join("sub");
        std::fs::create_dir(&sub).unwrap();
        std::fs::write(sub.join("b.txt"), b"12").unwrap();
        let d = dispatcher(&[Capability::FsScan], None);

        let value = d
            .dispatch(
                "dev.demo",
                "fs.scan",
                &serde_json::json!({ "path": dir.to_string_lossy(), "depth": 4 }),
            )
            .unwrap();
        assert_eq!(value["files"], serde_json::json!(2));
        assert_eq!(value["total_bytes"], serde_json::json!(6));
        assert!(value["dirs"].as_u64().unwrap() >= 1);
        assert_eq!(value["truncated"], serde_json::json!(false));
        let by_ext = value["by_extension"].as_array().unwrap();
        let txt = by_ext
            .iter()
            .find(|entry| entry["ext"] == serde_json::json!("txt"))
            .expect("txt bucket");
        assert_eq!(txt["count"], serde_json::json!(2));
        assert_eq!(txt["bytes"], serde_json::json!(6));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_scan_refuses_the_filesystem_root() {
        let d = dispatcher(&[Capability::FsScan], None);
        let here = std::env::current_dir().expect("a working directory");
        let root = here.ancestors().last().expect("a filesystem root");
        let error = d
            .dispatch(
                "dev.demo",
                "fs.scan",
                &serde_json::json!({ "path": root.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(
            error.contains("root") || error.contains("protected"),
            "the guard must refuse a filesystem root, got {error}"
        );
    }

    #[test]
    fn app_list_returns_an_array() {
        let d = dispatcher(&[Capability::AppList], None);
        let value = d
            .dispatch("dev.demo", "app.list", &serde_json::json!({}))
            .unwrap();
        assert!(value["apps"].is_array(), "app.list must return an array");
    }

    #[test]
    fn app_launch_needs_a_target_and_an_application() {
        let d = dispatcher(&[Capability::AppLaunch], None);
        let error = d
            .dispatch("dev.demo", "app.launch", &serde_json::json!({}))
            .unwrap_err();
        assert!(
            error.contains("path") || error.contains("id"),
            "got {error}"
        );

        let dir = temp("launch");
        let file = dir.join("note.txt");
        std::fs::write(&file, b"x").unwrap();
        let error = d
            .dispatch(
                "dev.demo",
                "app.launch",
                &serde_json::json!({ "path": file.to_string_lossy() }),
            )
            .unwrap_err();
        assert!(error.contains("not an application"), "got {error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn set_priority_rejects_bad_pid_and_level() {
        let d = dispatcher(&[Capability::ProcessSetPriority], None);
        let error = d
            .dispatch(
                "dev.demo",
                "process.set_priority",
                &serde_json::json!({ "pid": 1, "level": "idle" }),
            )
            .unwrap_err();
        assert!(error.contains("pid"), "got {error}");

        let error = d
            .dispatch(
                "dev.demo",
                "process.set_priority",
                &serde_json::json!({ "pid": 4242, "level": "ludicrous" }),
            )
            .unwrap_err();
        assert!(error.contains("priority level"), "got {error}");
    }
}
