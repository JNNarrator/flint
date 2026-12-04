//! A minimal sidecar plugin.
//!
//! This is the reference for the protocol: read a length-prefixed JSON request
//! on stdin, write a length-prefixed JSON response on stdout, repeat until
//! stdin closes.
//!
//! What it deliberately does *not* do is call the host. A plugin cannot touch
//! the filesystem, spawn processes or read the clipboard on its own; it asks
//! the host, and the host decides. This example only returns data, which needs
//! no capability at all.

use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
struct Request {
    id: u64,
    method: String,
    #[serde(default)]
    params: Value,
}

fn main() -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();

    loop {
        let mut header = [0u8; 4];
        if reader.read_exact(&mut header).is_err() {
            // Host closed the pipe: shut down cleanly.
            return Ok(());
        }
        let len = u32::from_be_bytes(header) as usize;
        if len == 0 || len > 16 * 1024 * 1024 {
            return Ok(());
        }
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload)?;

        let Ok(request) = serde_json::from_slice::<Request>(&payload) else {
            continue;
        };

        let response = match request.method.as_str() {
            "query" => json!({
                "id": request.id,
                "result": { "items": handle_query(&request.params) }
            }),
            "detail" => json!({
                "id": request.id,
                "result": { "detail": handle_detail(&request.params) }
            }),
            "ping" => json!({ "id": request.id, "result": "pong" }),
            other => json!({
                "id": request.id,
                "error": format!("unknown method {other}")
            }),
        };

        let bytes = serde_json::to_vec(&response)?;
        writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
        writer.write_all(&bytes)?;
        writer.flush()?;
    }
}

#[derive(Debug, Serialize)]
struct Item {
    id: u64,
    title: String,
    subtitle: String,
    icon: Value,
    actions: Vec<Value>,
    score: f32,
    source: String,
}

fn handle_query(params: &Value) -> Vec<Item> {
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");
    let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize;

    // The plugin decides what it matches; the host never inspects the logic.
    let matches = "hello".contains(text) || text.contains("hello");
    if !matches || text.is_empty() {
        return Vec::new();
    }

    (1..=3)
        .take(limit)
        .map(|n| Item {
            id: n,
            title: format!("Example plugin result {n}"),
            subtitle: format!("from a sidecar process · query {text:?}"),
            icon: json!({ "kind": "none" }),
            actions: vec![json!({
                "id": "open",
                "title": "Open",
                "kind": "open",
                "primary": true
            })],
            score: 50.0 - n as f32,
            source: "dev.flint.example".to_string(),
        })
        .collect()
}

fn handle_detail(params: &Value) -> Value {
    let title = params
        .get("item")
        .and_then(|item| item.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Example");

    json!({
        "title": title,
        "subtitle": "来自 flint-plugin-example",
        "fields": [
            { "label": "来源", "value": "sidecar 子进程" },
            { "label": "说明", "value": "详情由插件提供，宿主只负责渲染" }
        ],
        "actions": []
    })
}
