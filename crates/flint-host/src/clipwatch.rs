//! Host-side clipboard monitoring (`clipboard.watch`).
//!
//! The clipwatch polls the platform change counter off the UI thread. When it
//! moves, it reads the new content (text or image), takes the frontmost
//! application as the source, and pushes one `clipboard_event` call per
//! subscribed plugin. Only the subscription capability call is audited; events
//! are not repeated host calls by the plugin.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use serde_json::{Value, json};

use crate::engine::Engine;

const POLL_INTERVAL: Duration = Duration::from_millis(350);
/// Images larger than this are not shipped over the JSON-RPC frame.
pub const MAX_IMAGE_BYTES: usize = 8 * 1024 * 1024;

/// Build the JSON payload shared by `clipboard.read` and `clipboard_event`.
///
/// Returns an error for an oversized image so the watcher can skip it and the
/// read capability can say why.
pub fn clipboard_payload(
    count: i64,
    content: &flint_platform::ClipboardContent,
    source: Option<&flint_platform::FrontmostApp>,
    at_ms: Option<u64>,
) -> Result<Value, String> {
    let source_json = source.map(|app| {
        json!({
            "app": app.name,
            "bundle": app.bundle,
        })
    });
    let mut value = json!({
        "change_count": count,
        "source": source_json,
    });
    if let Some(image) = &content.image {
        if image.png.len() > MAX_IMAGE_BYTES {
            return Err(format!(
                "clipboard image is {} bytes; the limit is {MAX_IMAGE_BYTES}",
                image.png.len()
            ));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&image.png);
        value["kind"] = json!("image");
        value["image"] = json!({
            "format": "png",
            "base64": encoded,
            "bytes": image.png.len(),
            "width": image.width,
            "height": image.height,
        });
    } else if let Some(text) = &content.text {
        value["kind"] = json!("text");
        value["text"] = json!(text);
    } else {
        value["kind"] = json!("empty");
    }
    if let Some(ms) = at_ms {
        value["at_ms"] = json!(ms);
    }
    Ok(value)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

/// Delivers clipboard change events to subscribed plugins.
pub struct Monitor {
    engine: Arc<Engine>,
    subscribers: Mutex<HashSet<String>>,
    started: AtomicBool,
}

impl Monitor {
    pub fn new(engine: Arc<Engine>) -> Arc<Self> {
        Arc::new(Self {
            engine,
            subscribers: Mutex::new(HashSet::new()),
            started: AtomicBool::new(false),
        })
    }

    /// Subscribe a plugin and make sure the watcher thread is running.
    pub fn start(self: &Arc<Self>, plugin: &str) {
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(plugin.to_string());
        if !self.started.swap(true, Ordering::AcqRel) {
            let monitor = self.clone();
            std::thread::Builder::new()
                .name("flint-clipwatch".to_string())
                .spawn(move || monitor.run())
                .expect("watcher thread");
        }
    }

    pub fn stop(&self, plugin: &str) {
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(plugin);
    }

    pub fn subscribers(&self) -> Vec<String> {
        self.subscribers
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    fn run(self: Arc<Self>) {
        // Start from the current count so the clipboard that existed before
        // anyone subscribed is not replayed as a fresh copy.
        let mut last = flint_platform::clipboard_change_count().ok();
        loop {
            std::thread::sleep(POLL_INTERVAL);
            let subscribers = self.subscribers();
            if subscribers.is_empty() {
                // Reset the baseline while nobody is listening, so a change in
                // the gap is not delivered as if it happened after subscribing.
                last = flint_platform::clipboard_change_count().ok();
                continue;
            }
            let Ok(count) = flint_platform::clipboard_change_count() else {
                continue;
            };
            if last == Some(count) {
                continue;
            }
            last = Some(count);
            let content = match flint_platform::clipboard_read() {
                Ok(content) => content,
                Err(error) => {
                    tracing::debug!(target: "flint", %error, "clipboard changed but could not be read");
                    continue;
                }
            };
            let source = flint_platform::frontmost_app();
            let payload = match clipboard_payload(count, &content, source.as_ref(), Some(now_ms()))
            {
                Ok(payload) => payload,
                Err(error) => {
                    tracing::debug!(target: "flint", %error, "clipboard content skipped");
                    continue;
                }
            };
            for id in subscribers {
                if let Some(provider) = self.engine.registry().get(&id) {
                    provider.clipboard_event(&payload);
                }
            }
        }
    }
}
