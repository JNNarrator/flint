//! Sidecar plugins: a child process speaking JSON-RPC over stdio.
//!
//! Why a process instead of a dynamic library: crash isolation. A plugin that
//! segfaults, deadlocks or leaks takes its own process down, and the launcher
//! keeps working. That property is worth the IPC cost for exactly the kind of
//! plugins this product wants (uninstallers, cleaners, process managers).
//!
//! # Framing
//!
//! `4-byte big-endian length + UTF-8 JSON`. Length-prefixed rather than
//! newline-delimited because a JSON payload can legitimately contain newlines
//! and pretty-printing it must not corrupt the stream.
//!
//! # Requests
//!
//! `{"id": 1, "method": "query", "params": {"text": "chr", "limit": 32}}`
//! `{"id": 1, "result": {"items": [...]}}` or `{"id": 1, "error": "..."}`
//!
//! Every call has a timeout. A hung plugin degrades to "no results from that
//! plugin", never to a frozen launcher.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flint_protocol::{Detail, LauncherItem, Query, WindowEvent, WindowRequest, WindowResponse};
use serde_json::Value;

use crate::manifest::Manifest;
use crate::provider::Provider;

/// How long a single plugin call may take before it is abandoned.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_millis(400);

#[derive(Debug, thiserror::Error)]
pub enum SidecarError {
    #[error("spawning {entry}: {source}")]
    Spawn {
        entry: String,
        source: std::io::Error,
    },
    #[error("plugin closed its stdio")]
    Closed,
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("plugin returned an error: {0}")]
    Plugin(String),
    #[error("plugin did not answer within {0:?}")]
    Timeout(Duration),
}

/// A host request the plugin made: method plus params, answered or refused.
///
/// Injected after construction because the handler needs the host, and the
/// host owns the manager that creates sidecars - a cycle otherwise.
pub type RequestHandler = Arc<dyn Fn(&str, &Value) -> Result<Value, String> + Send + Sync>;

/// How many plugin requests may be in flight at once.
///
/// A plugin that floods the host must be throttled, not obeyed: without this
/// it could spawn unbounded threads just by asking.
const MAX_INFLIGHT_REQUESTS: usize = 8;

/// What arrived on the pipe.
///
/// Both directions share one stream, so a message is identified by its shape:
/// one carrying `method` is a request, one carrying `result`/`error` is an
/// answer. Keeping this as a pure function means the routing rules can be
/// tested without spawning a process.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// The plugin answering something we asked.
    Response { id: u64, result: CallResult },
    /// The plugin asking us to do something.
    Request {
        id: u64,
        method: String,
        params: Value,
    },
    /// Notifications and anything malformed.
    Ignored,
}

/// Decide what a decoded frame is.
pub fn classify(value: &Value) -> Incoming {
    let Some(id) = value.get("id").and_then(Value::as_u64) else {
        return Incoming::Ignored;
    };

    // `method` wins: a response never carries one, and a request never carries
    // a result. Checking method first means a plugin that echoes a request back
    // is still recognised as a request rather than being matched on its id.
    if let Some(method) = value.get("method").and_then(Value::as_str) {
        return Incoming::Request {
            id,
            method: method.to_string(),
            params: value.get("params").cloned().unwrap_or(Value::Null),
        };
    }

    match value.get("error") {
        Some(error) => Incoming::Response {
            id,
            result: Err(error.as_str().unwrap_or("plugin error").to_string()),
        },
        None => Incoming::Response {
            id,
            result: Ok(value.get("result").cloned().unwrap_or(Value::Null)),
        },
    }
}

/// What a caller is waiting for: the plugin's result, or its error message.
type CallResult = Result<Value, String>;
type Reply = Sender<CallResult>;
type Pending = Arc<Mutex<HashMap<u64, Reply>>>;

/// A running plugin process.
/// How long to wait before the first restart, and how far the wait grows.
const RESTART_BASE: Duration = Duration::from_millis(1000);
const RESTART_MAX: Duration = Duration::from_secs(30);
/// After this many consecutive failures the plugin is left alone.
///
/// A plugin that crashes on every start would otherwise be respawned forever,
/// burning CPU and filling the log with the same stack trace.
const MAX_CONSECUTIVE_FAILURES: u32 = 5;

/// How long to wait before attempt number `consecutive`.
///
/// Doubling from one second, capped: a plugin that fails once is back almost
/// immediately, and one that fails forever stops hammering the CPU.
fn backoff_for(consecutive: u32) -> Duration {
    RESTART_BASE
        .saturating_mul(1 << consecutive.min(5))
        .min(RESTART_MAX)
}

/// Everything that has to be replaced when the process dies.
struct Process {
    child: Child,
    stdin: ChildStdin,
}

#[derive(Default)]
struct RestartState {
    /// Consecutive failed starts since the last healthy call.
    consecutive: u32,
    /// Restarts are not attempted before this instant.
    not_before: Option<std::time::Instant>,
    /// The plugin failed too many times; stop trying until it is reloaded.
    given_up: bool,
}

pub struct Sidecar {
    /// Kept so the process can be spawned again after it dies.
    manifest: Manifest,
    dir: std::path::PathBuf,
    process: Arc<Mutex<Option<Process>>>,
    pending: Pending,
    next_id: AtomicU64,
    timeout: Duration,
    /// Set by the reader thread when the plugin's stdout closes.
    dead: Arc<std::sync::atomic::AtomicBool>,
    restart: Mutex<RestartState>,
    /// Filled in by the host after the plugin loads. `None` refuses everything.
    handler: Arc<Mutex<Option<RequestHandler>>>,
}

/// The entry is spawned through [`crate::package::entry_binary`]: on Windows
/// the manifest's unsuffixed name names `entry.exe`, which `Command::new`
/// would not find on its own.
fn plugin_command(entry: &std::path::Path) -> Command {
    Command::new(crate::package::entry_binary(entry))
}

impl Sidecar {
    pub fn spawn(manifest: &Manifest, dir: &std::path::Path) -> Result<Arc<Self>, SidecarError> {
        Self::spawn_with_timeout(manifest, dir, DEFAULT_TIMEOUT)
    }

    /// Same as [`spawn`](Self::spawn) with an explicit per-call timeout.
    ///
    /// The timeout is fixed at construction because `Child` and `ChildStdin` are
    /// not cloneable; a "change it later" setter would need to rebuild the
    /// process, which is never what the caller wants.
    pub fn spawn_with_timeout(
        manifest: &Manifest,
        dir: &std::path::Path,
        timeout: Duration,
    ) -> Result<Arc<Self>, SidecarError> {
        let entry = dir.join(&manifest.entry);
        let mut command = plugin_command(&entry);
        command
            .args(&manifest.args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Plugin stderr goes to the host's stderr: a plugin that fails to
            // start should be diagnosable, not silent.
            .stderr(Stdio::inherit());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }

        let mut child = command.spawn().map_err(|source| SidecarError::Spawn {
            entry: entry.display().to_string(),
            source,
        })?;
        let stdin = child.stdin.take().ok_or(SidecarError::Closed)?;
        let stdout = child.stdout.take().ok_or(SidecarError::Closed)?;

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let process = Arc::new(Mutex::new(Some(Process { child, stdin })));
        let handler: Arc<Mutex<Option<RequestHandler>>> = Arc::new(Mutex::new(None));
        spawn_reader(
            stdout,
            pending.clone(),
            dead.clone(),
            process.clone(),
            handler.clone(),
        );

        Ok(Arc::new(Self {
            manifest: manifest.clone(),
            dir: dir.to_path_buf(),
            process,
            pending,
            next_id: AtomicU64::new(1),
            timeout,
            dead,
            restart: Mutex::new(RestartState::default()),
            handler,
        }))
    }

    /// Send one request and wait for its answer.
    /// Start the process again if it died.
    ///
    /// Returns `true` when a fresh process is running. Backoff is per sidecar
    /// and resets on a successful call, so a plugin that crashes once is
    /// restarted immediately while one that crashes on every start backs off
    /// and eventually stops being retried.
    fn revive_if_dead(&self) -> bool {
        if !self.dead.load(Ordering::Relaxed) {
            return false;
        }
        if !self.is_alive() {
            // Fall through: the process is gone, so a restart is warranted.
        }

        let mut restart = self.restart.lock().unwrap_or_else(|e| e.into_inner());
        if restart.given_up {
            return false;
        }
        let now = std::time::Instant::now();
        if let Some(not_before) = restart.not_before
            && now < not_before
        {
            return false;
        }

        match self.spawn_process() {
            Ok(()) => {
                restart.consecutive = 0;
                restart.not_before = None;
                self.dead.store(false, Ordering::Relaxed);
                tracing::info!(
                    target: "flint",
                    plugin = %self.manifest.id,
                    "plugin restarted"
                );
                true
            }
            Err(error) => {
                restart.consecutive += 1;
                let backoff = backoff_for(restart.consecutive);
                restart.not_before = Some(now + backoff);
                if restart.consecutive >= MAX_CONSECUTIVE_FAILURES {
                    restart.given_up = true;
                    tracing::error!(
                        target: "flint",
                        plugin = %self.manifest.id,
                        %error,
                        attempts = restart.consecutive,
                        "plugin will not be restarted again"
                    );
                } else {
                    tracing::warn!(
                        target: "flint",
                        plugin = %self.manifest.id,
                        %error,
                        retry_in_ms = backoff.as_millis() as u64,
                        "plugin restart failed"
                    );
                }
                false
            }
        }
    }

    /// Replace the dead process with a fresh one.
    fn spawn_process(&self) -> Result<(), SidecarError> {
        let entry = self.dir.join(&self.manifest.entry);
        let mut command = plugin_command(&entry);
        command
            .args(&self.manifest.args)
            .current_dir(&self.dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit());
        #[cfg(target_os = "windows")]
        {
            use std::os::windows::process::CommandExt;
            command.creation_flags(0x08000000); // CREATE_NO_WINDOW
        }

        let mut child = command.spawn().map_err(|source| SidecarError::Spawn {
            entry: entry.display().to_string(),
            source,
        })?;
        let stdin = child.stdin.take().ok_or(SidecarError::Closed)?;
        let stdout = child.stdout.take().ok_or(SidecarError::Closed)?;

        // The same pending map is reused: any caller already waiting gets
        // "plugin exited" from the old reader and retries on its own.
        spawn_reader(
            stdout,
            self.pending.clone(),
            self.dead.clone(),
            self.process.clone(),
            self.handler.clone(),
        );

        let mut slot = self.process.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = slot.replace(Process { child, stdin }) {
            let mut old = old;
            let _ = old.child.kill();
            let _ = old.child.wait();
        }
        Ok(())
    }

    /// A call that may legitimately block on the user.
    ///
    /// A plugin handling a window event can request a high-risk capability,
    /// which shows a prompt and waits. That is tens of seconds, not hundreds of
    /// milliseconds - the default timeout would discard the plugin's answer
    /// while it was still waiting for a human.
    pub const PATIENT_TIMEOUT: Duration = Duration::from_secs(40);

    /// Opening a window is one user action, not a hot path.
    ///
    /// The 400ms default exists so a stuck plugin cannot stall a *query*. A
    /// window request happens once, on a click, and a cold process may need a
    /// moment - failing it at 400ms just means the plugin "did nothing".
    pub const WINDOW_TIMEOUT: Duration = Duration::from_secs(3);

    pub fn call_patient(&self, method: &str, params: Value) -> Result<Value, SidecarError> {
        self.call_with_timeout(method, params, Self::PATIENT_TIMEOUT)
    }

    pub fn call(&self, method: &str, params: Value) -> Result<Value, SidecarError> {
        self.call_with_timeout(method, params, self.timeout)
    }

    fn call_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, SidecarError> {
        // A dead plugin gets one chance to come back before the call is
        // reported as failed.
        if self.dead.load(Ordering::Relaxed) {
            self.revive_if_dead();
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request = serde_json::json!({ "id": id, "method": method, "params": params });

        let (tx, rx): (Reply, Receiver<CallResult>) = channel();
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, tx);

        if let Err(error) = self.write_frame(&request) {
            self.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
            return Err(error);
        }

        match rx.recv_timeout(timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(SidecarError::Plugin(message)),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(SidecarError::Timeout(timeout))
            }
        }
    }

    fn write_frame(&self, value: &Value) -> Result<(), SidecarError> {
        write_frame_to(&self.process, value)
    }

    /// Install the handler for requests coming from the plugin.
    ///
    /// Until this is called every request is refused. That default is the point:
    /// a host that forgot to wire the handler must not behave like one that
    /// decided to allow everything.
    pub fn set_handler(&self, handler: RequestHandler) {
        *self.handler.lock().unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    /// Kill the child process. Test-only: production code stops a plugin by
    /// dropping the `Arc<Sidecar>`, which runs the `Drop` impl.
    #[doc(hidden)]
    pub fn kill_for_test(&self) {
        if let Ok(mut slot) = self.process.lock()
            && let Some(process) = slot.as_mut()
        {
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }

    pub fn is_alive(&self) -> bool {
        let mut slot = self.process.lock().unwrap_or_else(|e| e.into_inner());
        match slot.as_mut() {
            Some(process) => matches!(process.child.try_wait(), Ok(None)),
            None => false,
        }
    }

    /// How many times the process has been started since this handle was made.
    pub fn starts(&self) -> u32 {
        self.next_id.load(Ordering::Relaxed) as u32
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.process.lock()
            && let Some(process) = slot.as_mut()
        {
            let _ = process.child.kill();
            let _ = process.child.wait();
        }
    }
}

fn spawn_reader(
    mut stdout: std::process::ChildStdout,
    pending: Pending,
    dead: Arc<std::sync::atomic::AtomicBool>,
    process: Arc<Mutex<Option<Process>>>,
    handler: Arc<Mutex<Option<RequestHandler>>>,
) {
    let inflight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("flint-sidecar".to_string())
        .spawn(move || {
            loop {
                let mut header = [0u8; 4];
                if stdout.read_exact(&mut header).is_err() {
                    break;
                }
                let len = u32::from_be_bytes(header) as usize;
                // A corrupt or hostile length must not allocate unbounded memory.
                if len == 0 || len > 16 * 1024 * 1024 {
                    break;
                }
                let mut payload = vec![0u8; len];
                if stdout.read_exact(&mut payload).is_err() {
                    break;
                }
                let Ok(value) = serde_json::from_slice::<Value>(&payload) else {
                    continue;
                };

                match classify(&value) {
                    Incoming::Response { id, result } => {
                        if let Some(tx) = pending
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .remove(&id)
                        {
                            let _ = tx.send(result);
                        }
                    }
                    Incoming::Request { id, method, params } => {
                        let current = handler.lock().unwrap_or_else(|e| e.into_inner()).clone();
                        let Some(handler) = current else {
                            // An unwired host must never look permissive.
                            let _ = write_frame_to(
                                &process,
                                &serde_json::json!({
                                    "id": id,
                                    "error": format!("host is not accepting {method} requests")
                                }),
                            );
                            continue;
                        };

                        // Handled off the reader thread: a slow handler must
                        // not stall the responses for calls already in flight.
                        let in_flight = inflight.fetch_add(1, Ordering::Relaxed);
                        if in_flight >= MAX_INFLIGHT_REQUESTS {
                            inflight.fetch_sub(1, Ordering::Relaxed);
                            let _ = write_frame_to(
                                &process,
                                &serde_json::json!({
                                    "id": id,
                                    "error": "too many requests in flight"
                                }),
                            );
                            continue;
                        }

                        let process = process.clone();
                        let inflight = inflight.clone();
                        std::thread::Builder::new()
                            .name("flint-sidecar-request".to_string())
                            .spawn(move || {
                                let reply = match handler(&method, &params) {
                                    Ok(value) => serde_json::json!({ "id": id, "result": value }),
                                    Err(error) => serde_json::json!({ "id": id, "error": error }),
                                };
                                let _ = write_frame_to(&process, &reply);
                                inflight.fetch_sub(1, Ordering::Relaxed);
                            })
                            .ok();
                    }
                    Incoming::Ignored => {}
                }
            }
            // Tells the next caller to respawn instead of writing into a pipe
            // nobody is reading.
            dead.store(true, Ordering::Relaxed);
            // The process is gone; fail every outstanding call rather than
            // letting callers sit until their timeout.
            let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err("plugin exited".to_string()));
            }
        })
        .ok();
}

/// Write one frame through the shared process handle.
///
/// Free function rather than a method because the reader thread needs it too,
/// and it has no `&Sidecar` to call one on.
fn write_frame_to(process: &Mutex<Option<Process>>, value: &Value) -> Result<(), SidecarError> {
    let bytes =
        serde_json::to_vec(value).map_err(|error| SidecarError::Protocol(error.to_string()))?;
    let len =
        u32::try_from(bytes.len()).map_err(|_| SidecarError::Protocol("frame too large".into()))?;

    let mut slot = process.lock().unwrap_or_else(|e| e.into_inner());
    let Some(process) = slot.as_mut() else {
        return Err(SidecarError::Closed);
    };
    process
        .stdin
        .write_all(&len.to_be_bytes())
        .and_then(|_| process.stdin.write_all(&bytes))
        .and_then(|_| process.stdin.flush())
        .map_err(|_| SidecarError::Closed)
}

/// Bridges a sidecar process to the `Provider` trait.
///
/// The engine talks to this exactly as it talks to a built-in provider: the
/// in-process/out-of-process distinction never leaks upward.
pub struct SidecarProvider {
    manifest: Manifest,
    sidecar: Arc<Sidecar>,
    /// Set when an out-of-band event (a clipboard change) was delivered: the
    /// plugin's state moved without a window event asking for it, so an open
    /// window should be told to ask for a fresh view.
    refresh_pending: AtomicBool,
}

impl SidecarProvider {
    pub fn new(manifest: Manifest, sidecar: Arc<Sidecar>) -> Self {
        Self {
            manifest,
            sidecar,
            refresh_pending: AtomicBool::new(false),
        }
    }

    /// Install the handler for requests from this plugin.
    pub fn set_handler(&self, handler: RequestHandler) {
        self.sidecar.set_handler(handler);
    }

    /// Raw call, for tests and for plugin methods that have no typed wrapper.
    #[doc(hidden)]
    pub fn call(&self, method: &str, params: Value) -> Result<Value, SidecarError> {
        self.sidecar.call(method, params)
    }

    /// Kill the underlying process. Test-only, like `Sidecar::kill_for_test`.
    #[doc(hidden)]
    pub fn kill_for_test(&self) {
        self.sidecar.kill_for_test();
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

impl Provider for SidecarProvider {
    fn id(&self) -> &str {
        &self.manifest.id
    }

    fn set_request_handler(&self, handler: crate::sidecar::RequestHandler) {
        self.sidecar.set_handler(handler);
    }

    fn display_name(&self) -> &str {
        &self.manifest.name
    }

    fn keyword(&self) -> Option<&str> {
        self.manifest.keyword.as_deref()
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let params = serde_json::json!({ "text": query.text, "limit": limit });
        match self.sidecar.call("query", params) {
            Ok(value) => serde_json::from_value::<Vec<LauncherItem>>(
                value.get("items").cloned().unwrap_or(Value::Array(Vec::new())),
            )
            .unwrap_or_else(|error| {
                tracing::warn!(target: "flint", plugin = %self.manifest.id, %error, "bad query response");
                Vec::new()
            }),
            Err(error) => {
                // A plugin that fails or times out contributes nothing. It must
                // never take the launcher down with it.
                tracing::warn!(target: "flint", plugin = %self.manifest.id, %error, "query failed");
                Vec::new()
            }
        }
    }

    fn open_window(&self, item: &LauncherItem) -> Option<WindowRequest> {
        // A fresh window starts from the view `open_window` returns; a refresh
        // left over from before it opened has nothing to show.
        self.refresh_pending.store(false, Ordering::Release);
        // The whole item, not just its id: a plugin usually needs the path or
        // title to decide what the window should contain, and asking for it in
        // a second round trip would double the open latency.
        let params = serde_json::json!({ "item": item });
        match self
            .sidecar
            .call_with_timeout("open_window", params, Sidecar::WINDOW_TIMEOUT)
        {
            Ok(value) => match serde_json::from_value::<WindowRequest>(value) {
                Ok(request) => Some(request),
                Err(error) => {
                    tracing::warn!(
                        target: "flint",
                        plugin = %self.manifest.id,
                        %error,
                        "bad open_window response"
                    );
                    None
                }
            },
            Err(error) => {
                // No window rather than an empty one: a window that never fills
                // in is worse than a log line saying the plugin did not answer.
                tracing::warn!(target: "flint", plugin = %self.manifest.id, %error, "open_window failed");
                None
            }
        }
    }

    fn window_event(&self, window: u64, event: &WindowEvent) -> Option<WindowResponse> {
        // Patient: this handler can block on a permission prompt.
        // Flattened, not nested: the wire shape is
        // `{"window":7,"kind":"Input","text":"..."}`, which is what a plugin
        // author reads in the docs. Wrapping it in an `event` object would be
        // an extra level nobody asked for.
        let mut params = serde_json::to_value(event).unwrap_or(Value::Null);
        if let Some(object) = params.as_object_mut() {
            object.insert("window".to_string(), serde_json::json!(window));
        }
        match self.sidecar.call_patient("window_event", params) {
            Ok(value) => serde_json::from_value::<WindowResponse>(value).ok().or_else(|| {
                // A timeout or a malformed reply keeps the previous view: a
                // window that blanks while you type is worse than stale output.
                tracing::warn!(target: "flint", plugin = %self.manifest.id, "bad window_event response");
                None
            }),
            Err(error) => {
                tracing::debug!(target: "flint", plugin = %self.manifest.id, %error, "window_event failed");
                None
            }
        }
    }

    fn close_window(&self, window: u64) {
        self.refresh_pending.store(false, Ordering::Release);
        // Fire and forget: the trait returns nothing because nothing the user
        // sees depends on the answer, and a closing window must not wait.
        let params = serde_json::json!({ "window": window });
        if let Err(error) = self.sidecar.call("close_window", params) {
            tracing::debug!(target: "flint", plugin = %self.manifest.id, %error, "close_window failed");
        }
    }

    fn clipboard_event(&self, event: &Value) {
        match self.sidecar.call_with_timeout(
            "clipboard_event",
            event.clone(),
            Duration::from_secs(3),
        ) {
            // The plugin recorded something new; a window it has open should
            // show it without waiting for the next keystroke.
            Ok(_) => self.refresh_pending.store(true, Ordering::Release),
            Err(error) => {
                tracing::debug!(target: "flint", plugin = %self.manifest.id, %error, "clipboard_event failed");
            }
        }
    }

    fn take_window_refresh(&self) -> bool {
        self.refresh_pending.swap(false, Ordering::AcqRel)
    }

    fn hotkey_event(&self, action: &str) -> crate::provider::HotkeyOutcome {
        let params = serde_json::json!({ "action": action });
        match self
            .sidecar
            .call_with_timeout("hotkey_event", params, Duration::from_secs(3))
        {
            Ok(value) => {
                if value.get("close").and_then(Value::as_bool) == Some(true) {
                    return crate::provider::HotkeyOutcome::Close;
                }
                if let Some(window) = value.get("window").filter(|window| !window.is_null())
                    && let Ok(request) = serde_json::from_value::<WindowRequest>(window.clone())
                {
                    return crate::provider::HotkeyOutcome::Open(request);
                }
                crate::provider::HotkeyOutcome::None
            }
            Err(error) => {
                tracing::debug!(target: "flint", plugin = %self.manifest.id, %error, "hotkey_event failed");
                crate::provider::HotkeyOutcome::None
            }
        }
    }

    fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        let params = serde_json::json!({ "item": item });
        match self.sidecar.call("detail", params) {
            Ok(value) => serde_json::from_value::<Detail>(value.get("detail").cloned()?).ok(),
            Err(error) => {
                tracing::warn!(target: "flint", plugin = %self.manifest.id, %error, "detail failed");
                None
            }
        }
    }
}

#[cfg(test)]
mod restart_tests {
    use super::*;

    #[test]
    fn backoff_doubles_then_caps() {
        assert_eq!(backoff_for(1), Duration::from_secs(2));
        assert_eq!(backoff_for(2), Duration::from_secs(4));
        assert_eq!(backoff_for(3), Duration::from_secs(8));
        assert_eq!(backoff_for(4), Duration::from_secs(16));
        assert_eq!(backoff_for(5), Duration::from_secs(30), "capped");
        assert_eq!(backoff_for(99), Duration::from_secs(30), "still capped");
    }

    #[test]
    fn giving_up_takes_several_failures() {
        // One crash should not be enough to abandon a plugin; the constant is
        // asserted here so a careless edit to it fails a test rather than
        // quietly making the launcher give up on the first hiccup.
        assert_eq!(MAX_CONSECUTIVE_FAILURES, 5);
    }
}

#[cfg(test)]
mod protocol_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_result_frame_is_a_response() {
        match classify(&json!({"id": 3, "result": {"ok": true}})) {
            Incoming::Response { id, result } => {
                assert_eq!(id, 3);
                assert_eq!(result.unwrap()["ok"], json!(true));
            }
            other => panic!("expected a response, got {other:?}"),
        }
    }

    #[test]
    fn an_error_frame_is_a_failed_response() {
        match classify(&json!({"id": 4, "error": "boom"})) {
            Incoming::Response { id, result } => {
                assert_eq!(id, 4);
                assert_eq!(result.unwrap_err(), "boom");
            }
            other => panic!("expected a response, got {other:?}"),
        }
    }

    #[test]
    fn a_method_frame_is_a_request() {
        match classify(&json!({"id": 7, "method": "host", "params": {"capability": "storage.kv"}}))
        {
            Incoming::Request { id, method, params } => {
                assert_eq!(id, 7);
                assert_eq!(method, "host");
                assert_eq!(params["capability"], json!("storage.kv"));
            }
            other => panic!("expected a request, got {other:?}"),
        }
    }

    #[test]
    fn method_wins_over_result() {
        // A confused or hostile plugin could send both. Treating it as a
        // response would let it answer a call it was not asked.
        let frame = json!({"id": 1, "method": "host", "result": "spoofed"});
        assert!(matches!(classify(&frame), Incoming::Request { .. }));
    }

    #[test]
    fn a_frame_without_an_id_is_ignored() {
        assert_eq!(classify(&json!({"method": "notify"})), Incoming::Ignored);
        assert_eq!(classify(&json!({"result": 1})), Incoming::Ignored);
        assert_eq!(classify(&json!("just a string")), Incoming::Ignored);
    }

    #[test]
    fn a_request_without_params_still_classifies() {
        match classify(&json!({"id": 9, "method": "host"})) {
            Incoming::Request { params, .. } => assert_eq!(params, Value::Null),
            other => panic!("expected a request, got {other:?}"),
        }
    }
}
