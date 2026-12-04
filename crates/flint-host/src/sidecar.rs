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
use std::sync::atomic::{AtomicU64, Ordering};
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

/// What a caller is waiting for: the plugin's result, or its error message.
type CallResult = Result<Value, String>;
type Reply = Sender<CallResult>;
type Pending = Arc<Mutex<HashMap<u64, Reply>>>;

/// A running plugin process.
pub struct Sidecar {
    child: Mutex<Child>,
    stdin: Mutex<ChildStdin>,
    pending: Pending,
    next_id: AtomicU64,
    timeout: Duration,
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
        let mut command = Command::new(&entry);
        command
            .args(&manifest.args)
            .current_dir(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Plugin stderr goes to the host's stderr: a plugin that fails to
            // start should be diagnosable, not silent.
            .stderr(Stdio::inherit());

        let mut child = command.spawn().map_err(|source| SidecarError::Spawn {
            entry: entry.display().to_string(),
            source,
        })?;

        let stdin = child.stdin.take().ok_or(SidecarError::Closed)?;
        let stdout = child.stdout.take().ok_or(SidecarError::Closed)?;

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        spawn_reader(stdout, pending.clone());

        Ok(Arc::new(Self {
            child: Mutex::new(child),
            stdin: Mutex::new(stdin),
            pending,
            next_id: AtomicU64::new(1),
            timeout,
        }))
    }

    /// Send one request and wait for its answer.
    pub fn call(&self, method: &str, params: Value) -> Result<Value, SidecarError> {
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

        match rx.recv_timeout(self.timeout) {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(message)) => Err(SidecarError::Plugin(message)),
            Err(_) => {
                self.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id);
                Err(SidecarError::Timeout(self.timeout))
            }
        }
    }

    fn write_frame(&self, value: &Value) -> Result<(), SidecarError> {
        let bytes =
            serde_json::to_vec(value).map_err(|error| SidecarError::Protocol(error.to_string()))?;
        let len = u32::try_from(bytes.len())
            .map_err(|_| SidecarError::Protocol("frame too large".into()))?;

        let mut stdin = self.stdin.lock().unwrap_or_else(|e| e.into_inner());
        stdin
            .write_all(&len.to_be_bytes())
            .and_then(|_| stdin.write_all(&bytes))
            .and_then(|_| stdin.flush())
            .map_err(|_| SidecarError::Closed)
    }

    /// Kill the child process. Test-only: production code stops a plugin by
    /// dropping the `Arc<Sidecar>`, which runs the `Drop` impl.
    #[doc(hidden)]
    pub fn kill_for_test(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn is_alive(&mut self) -> bool {
        let mut child = self.child.lock().unwrap_or_else(|e| e.into_inner());
        matches!(child.try_wait(), Ok(None))
    }
}

impl Drop for Sidecar {
    fn drop(&mut self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn spawn_reader(mut stdout: std::process::ChildStdout, pending: Pending) {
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
                let Some(id) = value.get("id").and_then(Value::as_u64) else {
                    // Notifications without an id are ignored for now.
                    continue;
                };
                let result = match value.get("error") {
                    Some(error) => Err(error.as_str().unwrap_or("plugin error").to_string()),
                    None => Ok(value.get("result").cloned().unwrap_or(Value::Null)),
                };
                if let Some(tx) = pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&id)
                {
                    let _ = tx.send(result);
                }
            }
            // The process is gone; fail every outstanding call rather than
            // letting callers sit until their timeout.
            let mut pending = pending.lock().unwrap_or_else(|e| e.into_inner());
            for (_, tx) in pending.drain() {
                let _ = tx.send(Err("plugin exited".to_string()));
            }
        })
        .ok();
}

/// Bridges a sidecar process to the `Provider` trait.
///
/// The engine talks to this exactly as it talks to a built-in provider: the
/// in-process/out-of-process distinction never leaks upward.
pub struct SidecarProvider {
    manifest: Manifest,
    sidecar: Arc<Sidecar>,
}

impl SidecarProvider {
    pub fn new(manifest: Manifest, sidecar: Arc<Sidecar>) -> Self {
        Self { manifest, sidecar }
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
}

impl Provider for SidecarProvider {
    fn id(&self) -> &str {
        &self.manifest.id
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
        // The whole item, not just its id: a plugin usually needs the path or
        // title to decide what the window should contain, and asking for it in
        // a second round trip would double the open latency.
        let params = serde_json::json!({ "item": item });
        match self.sidecar.call("open_window", params) {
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
        // Flattened, not nested: the wire shape is
        // `{"window":7,"kind":"Input","text":"..."}`, which is what a plugin
        // author reads in the docs. Wrapping it in an `event` object would be
        // an extra level nobody asked for.
        let mut params = serde_json::to_value(event).unwrap_or(Value::Null);
        if let Some(object) = params.as_object_mut() {
            object.insert("window".to_string(), serde_json::json!(window));
        }
        match self.sidecar.call("window_event", params) {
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
        // Fire and forget: the trait returns nothing because nothing the user
        // sees depends on the answer, and a closing window must not wait.
        let params = serde_json::json!({ "window": window });
        if let Err(error) = self.sidecar.call("close_window", params) {
            tracing::debug!(target: "flint", plugin = %self.manifest.id, %error, "close_window failed");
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
