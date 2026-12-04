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
            "open_window" => json!({
                "id": request.id,
                "result": handle_open_window()
            }),
            "window_event" => json!({
                "id": request.id,
                "result": handle_window_event(&request.params)
            }),
            "close_window" => {
                open_windows().lock().unwrap().remove(
                    &request
                        .params
                        .get("window")
                        .and_then(Value::as_u64)
                        .unwrap_or(0),
                );
                json!({ "id": request.id, "result": Value::Null })
            }
            // Deliberate crash, for the isolation test: the host must survive a
            // plugin that dies mid-call.
            "crash" => panic!("deliberate crash for the isolation test"),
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
                "title": "打开窗口",
                // Not "open": this plugin has no file to open. It asks the host
                // for a window of its own instead.
                "kind": "open_window",
                "primary": true
            })],
            // Above file matches (~400): an exact keyword hit is a stronger
            // signal than a fuzzy filename match. A plugin that ranks below the
            // filesystem is a plugin nobody can reach.
            score: 900.0 - n as f32,
            source: "dev.flint.example".to_string(),
        })
        .collect()
}

/// Windows this plugin currently has open.
///
/// The host owns the window; this is only the per-window state the plugin needs
/// to answer events. Keyed by the id the host assigns.
fn open_windows() -> &'static std::sync::Mutex<std::collections::HashMap<u64, u64>> {
    static WINDOWS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<u64, u64>>> =
        std::sync::OnceLock::new();
    WINDOWS.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn handle_open_window() -> Value {
    json!({
        "title": "示例窗口",
        // The window has its own input area; the launcher's search box is not
        // involved at all.
        "input_label": "随便输点什么",
        "input": "",
        "icon": { "kind": "none" },
        "view": {
            "Notice": { "level": "Info", "message": "在下面输入，这里会实时显示" }
        },
        "retention": "Session"
    })
}

fn handle_window_event(params: &Value) -> Value {
    let window = params.get("window").and_then(Value::as_u64).unwrap_or(0);
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");

    // Count events per window so the demo proves events actually arrive, rather
    // than merely that the window renders.
    let mut windows = open_windows().lock().unwrap();
    let count = windows.entry(window).or_insert(0);
    *count += 1;
    let count = *count;

    // Three view kinds, chosen by what the user typed. The demo exists to prove
    // all three render, not to be useful.
    let view = if text.trim().is_empty() {
        json!({
            "Notice": { "level": "Info", "message": format!("第 {count} 次事件 · 还没有输入") }
        })
    } else if text.trim() == "list" {
        json!({
            "List": {
                "items": [
                    { "id": 1, "title": "列表项一", "subtitle": "由插件返回的 View::List" },
                    { "id": 2, "title": "列表项二", "subtitle": "宿主用同一套行渲染器画" },
                    { "id": 3, "title": "列表项三", "subtitle": "插件不碰像素" }
                ]
            }
        })
    } else {
        json!({
            "Text": {
                "content": format!("你输入了：{text}\n\n字符数 {} · 第 {count} 次事件", text.chars().count()),
                "mono": true
            }
        })
    };
    json!({ "view": view })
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
