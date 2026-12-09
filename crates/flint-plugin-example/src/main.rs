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

    while let Some(request) = read_frame(&mut reader)? {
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
            "window_event" => {
                let result = handle_window_event(&mut reader, &mut writer, &request.params)?;
                json!({ "id": request.id, "result": result })
            }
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
            // Ask the host to do something. This is the whole point of the
            // reverse channel: the plugin describes what it wants, the host
            // decides whether it happens.
            "ask_host" => {
                let reply = ask_host(&mut reader, &mut writer, &request.params)?;
                json!({ "id": request.id, "result": reply })
            }
            // Deliberate crash, for the isolation test.
            "crash" => panic!("deliberate crash for the isolation test"),
            "ping" => json!({ "id": request.id, "result": "pong" }),
            other => json!({
                "id": request.id,
                "error": format!("unknown method {other}")
            }),
        };

        write_frame(&mut writer, &response)?;
    }
    Ok(())
}

fn read_frame(reader: &mut impl Read) -> std::io::Result<Option<Request>> {
    let mut header = [0u8; 4];
    if reader.read_exact(&mut header).is_err() {
        // Host closed the pipe: shut down cleanly.
        return Ok(None);
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > 16 * 1024 * 1024 {
        return Ok(None);
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(serde_json::from_slice::<Request>(&payload).ok())
}

fn write_frame(writer: &mut impl Write, value: &Value) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    writer.write_all(&(bytes.len() as u32).to_be_bytes())?;
    writer.write_all(&bytes)?;
    writer.flush()
}

/// Send a request to the host and wait for its answer.
///
/// The id space is the plugin's own: directions are told apart by the
/// presence of `method`, so host ids and plugin ids never collide.
fn ask_host(
    reader: &mut impl Read,
    writer: &mut impl Write,
    params: &Value,
) -> std::io::Result<Value> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let request = json!({
        "id": id,
        "method": "host",
        "params": params,
    });
    write_frame(writer, &request)?;

    // Read until our answer arrives. A host request in between would need
    // serving, but the host never asks while the plugin is mid-call.
    loop {
        let Some(value) = read_raw(reader)? else {
            return Ok(json!({ "error": "host closed the pipe" }));
        };
        if value.get("id").and_then(Value::as_u64) == Some(id) && value.get("method").is_none() {
            return Ok(match value.get("error") {
                Some(error) => json!({ "error": error }),
                None => json!({ "value": value.get("result").cloned().unwrap_or(Value::Null) }),
            });
        }
    }
}

/// Read one frame without assuming it is a request (an answer has no method).
fn read_raw(reader: &mut impl Read) -> std::io::Result<Option<Value>> {
    let mut header = [0u8; 4];
    if reader.read_exact(&mut header).is_err() {
        return Ok(None);
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > 16 * 1024 * 1024 {
        return Ok(None);
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    Ok(serde_json::from_slice::<Value>(&payload).ok())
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
    // It matches both its keyword ("hello") and its display name ("示例"):
    // a user who knows the plugin by the name in plugin.toml must be able to
    // find it, exactly as they find an app by its Chinese name.
    let matches = "hello".contains(text)
        || text.contains("hello")
        || text.contains("示例");
    if !matches || text.is_empty() {
        return Vec::new();
    }

    (1..=3)
        .take(limit)
        .map(|n| Item {
            id: n,
            title: format!("示例插件结果 {n}"),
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

fn handle_window_event(
    reader: &mut impl Read,
    writer: &mut impl Write,
    params: &Value,
) -> std::io::Result<Value> {
    let window = params.get("window").and_then(Value::as_u64).unwrap_or(0);
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");

    // Count events per window so the demo proves events actually arrive, rather
    // than merely that the window renders.
    let count = {
        let mut windows = open_windows().lock().unwrap();
        let count = windows.entry(window).or_insert(0);
        *count += 1;
        *count
    };

    // "save <text>" and "load" exercise the reverse channel: the plugin cannot
    // touch storage itself, it has to ask the host.
    if let Some(rest) = text.trim().strip_prefix("save ") {
        let reply = ask_host(
            reader,
            writer,
            &json!({
                "capability": "storage.kv",
                "args": { "op": "set", "key": "last", "value": rest }
            }),
        )?;
        let view = match reply.get("error") {
            Some(error) => json!({ "Notice": { "level": "Error", "message": error } }),
            None => {
                json!({ "Notice": { "level": "Success", "message": format!("已记住：{rest}") } })
            }
        };
        return Ok(json!({ "view": view }));
    }

    // "trash <path>" asks for a high-risk capability: the host must show the
    // user a prompt before anything moves.
    if let Some(rest) = text.trim().strip_prefix("trash ") {
        // One argument may name several paths, separated by spaces.
        let paths: Vec<&str> = rest.split_whitespace().collect();
        let reply = ask_host(
            reader,
            writer,
            &json!({
                "capability": "fs.trash",
                "args": { "paths": paths }
            }),
        )?;
        let view = match reply.get("error") {
            Some(error) => json!({ "Notice": { "level": "Error", "message": error } }),
            None => {
                let count = reply
                    .get("value")
                    .and_then(|value| value.get("trashed"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                json!({ "Notice": { "level": "Success", "message": format!("已移入隔离区 {count} 项") } })
            }
        };
        return Ok(json!({ "view": view }));
    }

    // "run <program> [args]" exercises the last high-risk capability.
    if let Some(rest) = text.trim().strip_prefix("run ") {
        let mut parts = rest.split_whitespace();
        let program = parts.next().unwrap_or("");
        let argv: Vec<&str> = parts.collect();
        let reply = ask_host(
            reader,
            writer,
            &json!({
                "capability": "shell.exec",
                "args": { "program": program, "args": argv }
            }),
        )?;
        let view = match reply.get("error") {
            Some(error) => json!({ "Notice": { "level": "Error", "message": error } }),
            None => {
                let value = reply.get("value").cloned().unwrap_or(Value::Null);
                let stdout = value.get("stdout").and_then(Value::as_str).unwrap_or("");
                json!({ "Text": { "content": format!("输出：\n{stdout}"), "mono": true } })
            }
        };
        return Ok(json!({ "view": view }));
    }

    if text.trim() == "load" {
        let reply = ask_host(
            reader,
            writer,
            &json!({
                "capability": "storage.kv",
                "args": { "op": "get", "key": "last" }
            }),
        )?;
        let stored = reply
            .get("value")
            .and_then(|value| value.get("value"))
            .cloned()
            .unwrap_or(Value::Null);
        // A stored string should read as the string, not as its JSON encoding.
        let display = stored
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| stored.to_string());
        let view = if stored.is_null() {
            json!({ "Notice": { "level": "Warning", "message": "还没有存过东西" } })
        } else {
            json!({ "Text": { "content": format!("记住的是：{display}"), "mono": true } })
        };
        return Ok(json!({ "view": view }));
    }

    // Three view kinds, chosen by what the user typed.
    let view = if text.trim().is_empty() {
        json!({
            "Notice": { "level": "Info", "message": format!("第 {count} 次事件 · 试试 save 你好 / load") }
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
    Ok(json!({ "view": view }))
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
