//! End-to-end: the formatter really parses, really answers with a tree, and
//! really loads a file through the host's guarded read.

use std::time::Duration;

use flint_host::manifest::Manifest;
use flint_host::provider::Provider;
use flint_host::sidecar::{Sidecar, SidecarProvider};
use flint_protocol::{Query, View, WindowEvent, WindowEventKind};

fn plugin_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("flint-jsonfmt-{}", tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("plugin.toml")
            .as_path(),
        dir.join("plugin.toml"),
    )
    .unwrap();
    // Cargo injects the exact path of the binary it built for this crate's
    // own integration tests - debug or release, .exe or not - so the copy
    // always matches what this run actually built. The copy carries the .exe
    // suffix on Windows: the host appends it when spawning (a bare name does
    // not match a file), so the staged file must have it too.
    #[cfg(target_os = "windows")]
    let plugin_binary = "flint-plugin-jsonfmt.exe";
    #[cfg(not(target_os = "windows"))]
    let plugin_binary = "flint-plugin-jsonfmt";
    std::fs::copy(
        std::path::Path::new(env!("CARGO_BIN_EXE_flint-plugin-jsonfmt")),
        dir.join(plugin_binary),
    )
    .unwrap();
    dir
}

fn provider(tag: &str) -> (SidecarProvider, std::path::PathBuf) {
    let dir = plugin_dir(tag);
    let manifest = Manifest::load(&dir.join("plugin.toml")).expect("manifest must parse");
    let sidecar = Sidecar::spawn_with_timeout(&manifest, &dir, Duration::from_secs(5))
        .expect("plugin must start");
    (SidecarProvider::new(manifest, sidecar), dir)
}

#[test]
fn a_search_opens_the_formatter_window() {
    let (sidecar, dir) = provider("search");
    let items = sidecar.query(&Query::new("json"), 10);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].title, "JSON 格式化器");
    assert_eq!(
        items[0].actions[0].kind,
        flint_protocol::ActionKind::OpenWindow
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unrelated_query_returns_nothing() {
    // The formatter used to answer every query with its row, so searching
    // for an app surfaced the formatter too. It only answers what it is.
    let (sidecar, dir) = provider("unrelated");
    assert_eq!(sidecar.query(&Query::new("微信"), 10).len(), 0);
    assert_eq!(sidecar.query(&Query::new("wechat"), 10).len(), 0);
    assert_eq!(sidecar.query(&Query::new("格式化"), 10).len(), 1);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn valid_json_becomes_a_tree() {
    let (sidecar, dir) = provider("tree");
    let response = sidecar
        .window_event(
            1,
            &WindowEvent {
                window: 1,
                kind: WindowEventKind::Input,
                text: r#"{"name":"Flint","nested":{"deep":1}}"#.into(),
            },
        )
        .expect("window_event must answer");

    match response.view {
        View::Tree { root } => {
            assert_eq!(root.key, "");
            // name is a leaf, nested is a container, deep is a leaf.
            assert_eq!(root.children.len(), 2);
            assert_eq!(root.children[0].key, "name");
            assert_eq!(root.children[0].value, "\"Flint\"");
            assert_eq!(root.children[1].key, "nested");
            assert_eq!(root.children[1].children.len(), 1);
            assert_eq!(root.children[1].children[0].key, "deep");
            assert_eq!(root.children[1].children[0].value, "1");
        }
        other => panic!("expected a tree, got {other:?}"),
    }
    assert!(response.input.is_none(), "typing must not change the input");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn invalid_json_is_an_error_not_an_empty_tree() {
    let (sidecar, dir) = provider("error");
    let response = sidecar
        .window_event(
            1,
            &WindowEvent {
                window: 1,
                kind: WindowEventKind::Input,
                text: "{oops".into(),
            },
        )
        .expect("window_event must answer");

    match response.view {
        View::Notice { level, message } => {
            assert_eq!(level, flint_protocol::NoticeLevel::Error);
            assert!(message.contains("无效的 JSON"), "the user must learn why");
        }
        other => panic!("expected an error notice, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_a_file_loads_it_into_the_tree() {
    let (provider, dir) = provider("openfile");
    // The host side of fs.read: serve a real temp file through the handler
    // the plugin asks, exactly as the host would with its guarded read.
    let document = r#"{"ok":true,"count":2}"#;
    let file = std::env::temp_dir().join("flint-jsonfmt-doc.json");
    std::fs::write(&file, document).unwrap();
    provider.set_handler(std::sync::Arc::new(
        move |_method: &str, params: &serde_json::Value| {
            let path = params
                .get("args")
                .and_then(|args| args.get("path"))
                .and_then(serde_json::Value::as_str)
                .unwrap();
            // The real host checks the path guard; the test serves the file.
            let content = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
            Ok(serde_json::json!(content))
        },
    ));

    let response = provider
        .window_event(
            1,
            &WindowEvent {
                window: 1,
                kind: WindowEventKind::Input,
                text: format!("open {}", file.display()),
            },
        )
        .expect("the plugin answers");

    // The input is set to the document: the box shows what was read.
    assert_eq!(
        response.input.as_deref(),
        Some(document),
        "the editor shows the loaded file, not the command"
    );
    match response.view {
        View::Tree { root } => {
            // serde_json orders object keys, so find the nodes rather than
            // assuming the document's order survived.
            let mut ok = None;
            let mut count = None;
            for child in &root.children {
                match child.key.as_str() {
                    "ok" => ok = Some(child.value.clone()),
                    "count" => count = Some(child.value.clone()),
                    _ => {}
                }
            }
            assert_eq!(ok, Some("true".to_string()));
            assert_eq!(count, Some("2".to_string()));
        }
        other => panic!("expected a tree, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(&file);
}
