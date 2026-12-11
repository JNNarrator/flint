//! The first real plugin: a JSON formatter.
//!
//! The window's input box holds JSON; the host debounces typing and hands the
//! whole text over as a `window_event`. The plugin parses it and answers with
//! a tree - the host renders the tree with expand/collapse, copy and search.
//! `open <path>` loads a document from disk through `fs.read` (the host's
//! guarded read), which is why the plugin declares that capability.

use std::io::{Read, Write};

use serde::Deserialize;
use serde_json::{Value, json};

/// One frame of the length-prefixed protocol, copied from the reference
/// plugin: the host writes a 4-byte big-endian length then the JSON body.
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
            "query" => {
                let text = request
                    .params
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                json!({
                    "id": request.id,
                    "result": { "items": handle_query(text) }
                })
            }
            "open_window" => json!({
                "id": request.id,
                "result": handle_open_window()
            }),
            "window_event" => json!({
                "id": request.id,
                "result": handle_window_event(&request.params, &mut reader, &mut writer)?
            }),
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
        return Ok(None);
    }
    let len = u32::from_be_bytes(header) as usize;
    if len == 0 || len > 16 * 1024 * 1024 {
        return Ok(None);
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload)?;
    let request: Request = serde_json::from_slice(&payload)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok(Some(request))
}

fn write_frame(writer: &mut impl Write, value: &serde_json::Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(value)?;
    writer.write_all(&(body.len() as u32).to_be_bytes())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

/// The search result that opens the formatter. One row, one action: the whole
/// tool is a window, so there is nothing else to list.
///
/// The row only shows up when the query actually asks for it: the aliases
/// match by containment both ways ("jso" is inside "json"; "json 工具"
/// contains "json"), like the settings provider. Returning the row for every
/// query made the formatter answer searches it has nothing to do with.
fn handle_query(text: &str) -> Vec<Value> {
    const ALIASES: &[&str] = &[
        "json",
        "jsonfmt",
        "json 格式化器",
        "格式化",
        "格式化器",
        "format",
        "formatter",
    ];
    let needle = text.trim().to_lowercase();
    if needle.is_empty()
        || !ALIASES
            .iter()
            .any(|alias| alias.contains(&needle) || needle.contains(alias))
    {
        return Vec::new();
    }

    // An exact hit on an alias is a stronger signal than a fuzzy hit on a
    // file name: "json" should rank the formatter above a json-simple folder.
    let exact = ALIASES.iter().any(|alias| *alias == needle);
    let score = if exact { 1000.0 } else { 700.0 };

    vec![json!({
        "id": 1,
        "title": "JSON 格式化器",
        "subtitle": "输入 JSON 实时格式化成树 · open 路径 可载入文件",
        "icon": { "kind": "symbol", "name": "braces" },
        "actions": vec![json!({
            "id": "open",
            "title": "打开",
            "kind": "open_window",
            "primary": true
        })],
        "score": score,
        "source": "dev.flint.jsonfmt"
    })]
}

/// The window: an input box, and a notice that tells the user both ways to
/// drive it. The first debounce formats whatever is typed.
fn handle_open_window() -> Value {
    json!({
        "title": "JSON 格式化器",
        "input_label": "JSON",
        "input": "",
        "icon": { "kind": "symbol", "name": "braces" },
        "view": {
            "Notice": { "level": "Info", "message": "输入 JSON 自动格式化；或 open /路径/file.json 从文件载入" }
        },
        "retention": "Session",
        // A split editor and tree needs room; the host's default would cramp it.
        "size_hint": [1100, 640]
    })
}

/// One keystroke-burst of the input box. Formats JSON, or loads a file.
fn handle_window_event(
    params: &Value,
    reader: &mut impl Read,
    writer: &mut impl Write,
) -> std::io::Result<Value> {
    let text = params.get("text").and_then(Value::as_str).unwrap_or("");

    // "open <path>" loads a document through the host's guarded read. The
    // plugin cannot read the filesystem itself - it asks, and the host decides
    // whether this particular path is readable.
    if let Some(rest) = text.trim().strip_prefix("open ") {
        let path = rest.trim();
        return Ok(load_file(path, reader, writer));
    }

    // Any other text is JSON: bad JSON is an error notice, not an empty tree -
    // the user needs to know why nothing appeared.
    match serde_json::from_str::<Value>(text) {
        Ok(value) => Ok(json!({
            "view": { "Tree": { "root": value_to_tree(&value) } }
            // No input override: the text the user typed stays in the box.
        })),
        Err(error) => Ok(json!({
            "view": { "Notice": { "level": "Error", "message": format!("无效的 JSON：{error}") } }
        })),
    }
}

/// Read a file through `fs.read`, then show it as a tree - the input is set
/// to the content so the box shows what was loaded, not the command.
fn load_file(path: &str, reader: &mut impl Read, writer: &mut impl Write) -> Value {
    let reply = match ask_host(
        &json!({
            "capability": "fs.read",
            "args": { "path": path }
        }),
        reader,
        writer,
    ) {
        Ok(reply) => reply,
        Err(error) => return error_view(&error),
    };

    if let Some(error) = reply.get("error") {
        return error_view(error.as_str().unwrap_or("读取失败"));
    }

    let content = reply.get("value").and_then(Value::as_str).unwrap_or("");
    match serde_json::from_str::<Value>(content) {
        Ok(value) => json!({
            // The input now holds the document: the box shows what was read,
            // and the tree shows what it parses to.
            "input": content,
            "view": { "Tree": { "root": value_to_tree(&value) } }
        }),
        Err(error) => json!({
            "input": content,
            "view": { "Notice": { "level": "Error", "message": format!("文件不是有效的 JSON：{error}") } }
        }),
    }
}

fn error_view(error: &str) -> Value {
    json!({ "view": { "Notice": { "level": "Error", "message": error.to_string() } } })
}

/// Turn a parsed JSON value into the tree the host renders.
///
/// Objects and arrays are containers (children, no value); every scalar is a
/// leaf carrying its JSON text as the value. An empty object or array is a
/// leaf too - a container with nothing inside renders as a dead end, and
/// "{}" is information the user wants to see.
fn value_to_tree(value: &Value) -> Value {
    node("", "", value_to_children(value))
}

/// The children of one value: a field list for an object, an item list for
/// an array, none for a scalar.
fn value_to_children(value: &Value) -> Vec<Value> {
    match value {
        Value::Object(map) if map.is_empty() => vec![],
        Value::Object(map) => map
            .iter()
            .map(|(key, child)| child_node(child, key))
            .collect(),
        Value::Array(items) if items.is_empty() => vec![],
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(index, child)| child_node(child, &index.to_string()))
            .collect(),
        _ => vec![],
    }
}

/// One child node: a container keeps its key and gains the child's children; a
/// scalar becomes a leaf whose value is its JSON text.
fn child_node(value: &Value, key: &str) -> Value {
    match value {
        Value::Object(map) if map.is_empty() => leaf(key, "{}"),
        Value::Array(items) if items.is_empty() => leaf(key, "[]"),
        Value::Object(_) | Value::Array(_) => node(key, "", value_to_children(value)),
        other => leaf(key, &serde_json::to_string(other).unwrap_or_default()),
    }
}

/// One tree node as wire JSON.
fn node(key: &str, value: &str, children: Vec<Value>) -> Value {
    json!({ "key": key, "value": value, "children": children })
}

/// A leaf: a value, no children.
fn leaf(key: &str, value: &str) -> Value {
    json!({ "key": key, "value": value, "children": json!([]) })
}

/// Ask the host for a capability. The host may refuse (no grant, or the path
/// is outside what this plugin may read); a refusal is shown, not fatal.
fn ask_host(
    params: &Value,
    reader: &mut impl Read,
    writer: &mut impl Write,
) -> Result<Value, String> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    let request = json!({
        "id": id,
        "method": "host",
        "params": params,
    });
    write_frame(writer, &request).map_err(|error| error.to_string())?;

    // Read until our answer arrives. The host never asks while the plugin is
    // mid-call, so no interleaving has to be served here.
    loop {
        let Some(value) = read_raw(reader).map_err(|error| error.to_string())? else {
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
    let value: Value = serde_json::from_slice(&payload)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    Ok(Some(value))
}
