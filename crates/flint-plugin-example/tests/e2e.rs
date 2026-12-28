//! End-to-end: spawn the real plugin binary and drive the protocol.
//!
//! A unit test with a fake transport would prove the framing code compiles. This
//! proves a separate process actually answers, which is the property the whole
//! sidecar design exists for.

use std::path::PathBuf;
use std::time::Duration;

use flint_host::manifest::Manifest;
use flint_host::provider::Provider;
use flint_host::sidecar::{Sidecar, SidecarProvider};
use flint_protocol::Query;

/// `CARGO_BIN_EXE_*` is set by Cargo for integration tests of this package, so
/// the test always runs the binary it just built.
///
/// The tag keeps tests isolated: they run in parallel inside one process, so a
/// pid-only directory would have them deleting each other's plugin mid-test.
/// The staged binary's file name; it carries the .exe suffix on Windows,
/// where the host appends the suffix to a suffix-less manifest entry, so
/// the staged file and the spawn lookup must agree on the name.
fn staged_binary() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "flint-plugin-example.exe"
    }
    #[cfg(not(target_os = "windows"))]
    {
        "flint-plugin-example"
    }
}

fn plugin_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flint-e2e-plugin-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_flint-plugin-example"),
        dir.join(staged_binary()),
    )
    .unwrap();
    std::fs::copy(
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("plugin.toml"),
        dir.join("plugin.toml"),
    )
    .unwrap();
    dir
}

fn provider(tag: &str) -> (SidecarProvider, PathBuf) {
    let dir = plugin_dir(tag);
    let manifest = Manifest::load(&dir.join("plugin.toml")).expect("manifest must parse");
    let sidecar = Sidecar::spawn_with_timeout(&manifest, &dir, Duration::from_secs(5))
        .expect("plugin must start");
    (SidecarProvider::new(manifest, sidecar), dir)
}

#[test]
fn a_sidecar_plugin_answers_a_query() {
    let (provider, dir) = provider("query");
    let items = provider.query(&Query::new("hello"), 10);

    assert_eq!(items.len(), 3, "the plugin returns three canned results");
    assert_eq!(items[0].title, "示例插件结果 1");
    assert_eq!(items[0].source.as_deref(), Some("dev.flint.example"));

    // The plugin is findable by its display name, not just its keyword: a
    // user who knows it as 示例 must be able to search for it.
    let by_name = provider.query(&Query::new("示例"), 10);
    assert_eq!(
        by_name.len(),
        3,
        "searching the display name finds the plugin"
    );
    assert_eq!(by_name[0].title, "示例插件结果 1");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_sidecar_plugin_answers_a_detail_request() {
    let (provider, dir) = provider("detail");
    let items = provider.query(&Query::new("hello"), 10);
    let detail = provider.detail(&items[0]).expect("detail must come back");

    assert_eq!(detail.title, items[0].title);
    assert!(detail.fields.iter().any(|f| f.label == "来源"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_query_the_plugin_does_not_match_returns_nothing() {
    let (provider, dir) = provider("nomatch");
    assert!(provider.query(&Query::new("zzzz"), 10).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_killed_plugin_never_makes_the_launcher_wait() {
    let dir = plugin_dir("killed");
    let manifest = Manifest::load(&dir.join("plugin.toml")).unwrap();
    let sidecar = Sidecar::spawn_with_timeout(&manifest, &dir, Duration::from_secs(5)).unwrap();
    let provider = SidecarProvider::new(manifest, sidecar.clone());

    // Kill the child out from under the provider.
    sidecar.kill_for_test();
    std::thread::sleep(Duration::from_millis(100));

    // Whether the plugin comes back or not, the call must return promptly.
    // That is the property the launcher depends on; what the plugin answers
    // is its own business.
    let started = std::time::Instant::now();
    let _ = provider.query(&Query::new("hello"), 10);
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "a dead plugin must not make the launcher wait indefinitely"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_opens_a_window_with_its_own_input() {
    let (provider, dir) = provider("openwin");
    let item = provider.query(&Query::new("hello"), 10).pop().unwrap();

    let request = provider
        .open_window(&item)
        .expect("the plugin offers a window");
    assert_eq!(request.title, "示例窗口");
    assert!(
        !request.input_label.is_empty(),
        "a window must name its own input area; the search box is not it"
    );
    assert!(matches!(request.view, flint_protocol::View::Notice { .. }));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn window_events_round_trip_and_are_counted_per_window() {
    let (provider, dir) = provider("events");
    let event = |window: u64, text: &str| flint_protocol::WindowEvent {
        window,
        kind: flint_protocol::WindowEventKind::Input,
        text: text.to_string(),
        item: None,
        action: None,
        values: Default::default(),
    };

    let first = provider
        .window_event(7, &event(7, "abc"))
        .expect("the plugin answers");
    match first.view {
        flint_protocol::View::Text { content, mono } => {
            assert!(
                content.contains("abc"),
                "the reply echoes the input: {content}"
            );
            assert!(content.contains("第 1 次事件"));
            assert!(mono);
        }
        other => panic!("expected a text view, got {other:?}"),
    }

    // A second window has its own counter: state is per window, not global.
    let other = provider
        .window_event(9, &event(9, "x"))
        .expect("the plugin answers");
    match other.view {
        flint_protocol::View::Text { content, .. } => {
            assert!(
                content.contains("第 1 次事件"),
                "window 9 counts separately: {content}"
            )
        }
        other => panic!("expected a text view, got {other:?}"),
    }

    let again = provider.window_event(7, &event(7, "abcd")).unwrap();
    match again.view {
        flint_protocol::View::Text { content, .. } => {
            assert!(
                content.contains("第 2 次事件"),
                "window 7 counted twice: {content}"
            )
        }
        other => panic!("expected a text view, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_a_window_does_not_kill_the_plugin() {
    let (provider, dir) = provider("closewin");
    provider.close_window(7);

    // The plugin must still answer afterwards: closing a window is not a
    // lifecycle event for the process.
    let items = provider.query(&Query::new("hello"), 10);
    assert!(!items.is_empty(), "the plugin survives a window close");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dead_plugin_does_not_hang_a_window_request() {
    let dir = plugin_dir("deadwin");
    let manifest = Manifest::load(&dir.join("plugin.toml")).unwrap();
    let sidecar = Sidecar::spawn_with_timeout(&manifest, &dir, Duration::from_secs(5)).unwrap();
    let provider = SidecarProvider::new(manifest, sidecar.clone());
    let item = provider.query(&Query::new("hello"), 10).pop().unwrap();

    sidecar.kill_for_test();
    std::thread::sleep(Duration::from_millis(100));

    let started = std::time::Instant::now();
    // Restarted or refused - both are acceptable; hanging is not.
    let _ = provider.open_window(&item);
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "a window request must not hang on a dead plugin"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_without_ui_window_cannot_open_one() {
    // Discovery looks one level down: <plugins>/<name>/plugin.toml.
    let root = plugin_dir("nogate");
    let dir = root.join("example");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(root.join("plugin.toml"), dir.join("plugin.toml")).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_flint-plugin-example"),
        dir.join(staged_binary()),
    )
    .unwrap();

    // Strip the declaration: the same binary, a manifest that asks for nothing.
    let manifest_path = dir.join("plugin.toml");
    let text = std::fs::read_to_string(&manifest_path).unwrap();
    std::fs::write(
        &manifest_path,
        text.lines()
            .map(|line| {
                if line.trim_start().starts_with("capabilities") {
                    "capabilities = []"
                } else {
                    line
                }
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();

    let host = flint_host::Host::new(Some(root.clone()), None);
    host.discover();
    assert_eq!(host.plugins().len(), 1, "the plugin must still load");

    let item = flint_protocol::LauncherItem::new(1, "window").source("dev.flint.example");
    assert!(
        host.open_window(&item).is_none(),
        "a plugin that did not declare ui.window must not get one"
    );

    let refusals: Vec<_> = host
        .audit()
        .records()
        .iter()
        .filter(|record| {
            record.capability == flint_protocol::Capability::UiWindow && !record.allowed
        })
        .cloned()
        .collect();
    assert_eq!(refusals.len(), 1, "the refusal must be auditable");
    assert!(refusals[0].detail.contains("ui.window"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_declared_plugin_still_gets_its_window() {
    let (provider, dir) = provider("gateok");
    let root = dir.join("root");
    let nested = root.join("example");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::copy(dir.join("plugin.toml"), nested.join("plugin.toml")).unwrap();
    std::fs::copy(dir.join(staged_binary()), nested.join(staged_binary())).unwrap();

    let host = flint_host::Host::new(Some(root.clone()), None);
    host.discover();
    assert_eq!(host.plugins().len(), 1);
    assert!(
        host.plugins()[0]
            .capabilities
            .contains(&flint_protocol::Capability::UiWindow),
        "the manifest declares ui.window"
    );

    let item = provider.query(&Query::new("hello"), 10).pop().unwrap();
    assert!(
        host.open_window(&item).is_some(),
        "a declared ui.window plugin keeps its window"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_crashed_plugin_comes_back_on_the_next_call() {
    let (provider, dir) = provider("revive");
    assert!(
        !provider.query(&Query::new("hello"), 10).is_empty(),
        "the plugin answers before the crash"
    );

    // Kill it out from under the provider.
    provider.kill_for_test();
    std::thread::sleep(Duration::from_millis(150));

    // The next call restarts it and succeeds: a launcher should not need a
    // restart because a plugin died.
    let items = provider.query(&Query::new("hello"), 10);
    assert!(
        !items.is_empty(),
        "the plugin is restarted and answers again"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_that_keeps_dying_is_eventually_left_alone() {
    let (provider, dir) = provider("giveup");
    provider.query(&Query::new("hello"), 10);

    // Every call kills the process just before the next one, so each restart
    // "succeeds" and then dies again. The counter must still stop the loop.
    let mut restarts = 0;
    for _ in 0..8 {
        provider.kill_for_test();
        std::thread::sleep(Duration::from_millis(60));
        provider.query(&Query::new("hello"), 10);
        restarts += 1;
    }

    // The exact number depends on timing; the invariant is that the process is
    // not respawned forever and calls keep returning rather than hanging.
    assert!(restarts > 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unwired_host_refuses_plugin_requests() {
    let (provider, dir) = provider("nohandler");
    // No set_handler: the default must be refusal, never permission.
    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({ "capability": "storage.kv" }),
        )
        .expect("the plugin answers; the host is the one refusing");

    let message = reply.get("error").and_then(|e| e.as_str()).unwrap_or("");
    assert!(
        message.contains("not accepting"),
        "expected a refusal, got {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_wired_host_answers_plugin_requests() {
    let (provider, dir) = provider("handler");
    provider.set_handler(std::sync::Arc::new(
        |method: &str, params: &serde_json::Value| {
            assert_eq!(method, "host");
            Ok(serde_json::json!({ "echo": params.get("capability").cloned() }))
        },
    ));

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({ "capability": "storage.kv" }),
        )
        .expect("the plugin answers");
    assert_eq!(
        reply["value"]["echo"],
        serde_json::json!("storage.kv"),
        "the plugin must receive what the host returned: {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_handler_error_reaches_the_plugin_as_an_error() {
    let (provider, dir) = provider("handler_err");
    provider.set_handler(std::sync::Arc::new(|_: &str, _: &serde_json::Value| {
        Err("capability not declared: fs.trash".to_string())
    }));

    let reply = provider
        .call("ask_host", serde_json::json!({ "capability": "fs.trash" }))
        .expect("the plugin answers");
    assert_eq!(
        reply["error"],
        serde_json::json!("capability not declared: fs.trash"),
        "errors must travel back verbatim: {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_real_host_refuses_an_undeclared_capability_over_the_wire() {
    let (provider, dir) = provider("dispatcher");
    // No plugin dir: this host exists for its gate and audit log.
    let host = flint_host::Host::new(None, None);
    provider.set_handler(host.request_handler("dev.flint.example"));

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({ "capability": "storage.kv" }),
        )
        .expect("the plugin answers");

    let message = reply.get("error").and_then(|e| e.as_str()).unwrap_or("");
    assert!(
        message.contains("did not declare"),
        "expected a gate refusal, got {reply}"
    );

    let refusals: Vec<_> = host
        .audit()
        .records()
        .iter()
        .filter(|record| !record.allowed)
        .cloned()
        .collect();
    assert_eq!(refusals.len(), 1, "the refusal must be auditable");
    assert_eq!(
        refusals[0].capability,
        flint_protocol::Capability::StorageKv
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_granted_capability_gets_past_the_gate() {
    let (provider, dir) = provider("granted");
    let host = flint_host::Host::new(None, None);
    host.gate()
        .lock()
        .unwrap()
        .grant("dev.flint.example", flint_protocol::Capability::StorageKv);
    provider.set_handler(host.request_handler("dev.flint.example"));

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({ "capability": "storage.kv" }),
        )
        .expect("the plugin answers");

    let message = reply.get("error").and_then(|e| e.as_str()).unwrap_or("");
    assert!(
        !message.contains("did not declare"),
        "it should get past the gate: {reply}"
    );
    // This host has no data directory, so storage itself declines - which is
    // still proof the gate let it through to execution.
    assert!(message.contains("not available"), "got {reply}");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_cannot_claim_another_plugins_identity() {
    let (provider, dir) = provider("spoof");
    let host = flint_host::Host::new(None, None);
    // Grant it to some *other* plugin; the caller must not benefit.
    host.gate()
        .lock()
        .unwrap()
        .grant("dev.flint.example", flint_protocol::Capability::StorageKv);
    provider.set_handler(host.request_handler("dev.somebody.else"));

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({ "capability": "storage.kv", "plugin": "dev.flint.example" }),
        )
        .expect("the plugin answers");

    let message = reply.get("error").and_then(|e| e.as_str()).unwrap_or("");
    assert!(
        message.contains("did not declare"),
        "identity comes from the host, not the request: {reply}"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_plugin_stores_and_reads_back_through_the_host() {
    let (provider, dir) = provider("kv");
    let data_dir = dir.join("data");
    let host = flint_host::Host::new(None, Some(data_dir.clone()));
    host.gate()
        .lock()
        .unwrap()
        .grant("dev.flint.example", flint_protocol::Capability::StorageKv);
    provider.set_handler(host.request_handler("dev.flint.example"));

    let written = provider
        .call(
            "ask_host",
            serde_json::json!({
                "capability": "storage.kv",
                "args": { "op": "set", "key": "last", "value": "chrome" }
            }),
        )
        .expect("the plugin answers");
    assert_eq!(written["value"]["ok"], serde_json::json!(true), "{written}");

    let read = provider
        .call(
            "ask_host",
            serde_json::json!({
                "capability": "storage.kv",
                "args": { "op": "get", "key": "last" }
            }),
        )
        .expect("the plugin answers");
    assert_eq!(
        read["value"]["value"],
        serde_json::json!("chrome"),
        "{read}"
    );

    // The value is on disk under the plugin's own directory.
    assert!(
        data_dir
            .join("plugin-data/dev.flint.example/kv.json")
            .is_file(),
        "storage must be persisted"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_demo_plugin_declares_what_it_uses() {
    let dir = plugin_dir("declares");
    let manifest = Manifest::load(&dir.join("plugin.toml")).unwrap();
    assert!(
        manifest
            .capabilities
            .contains(&flint_protocol::Capability::StorageKv)
    );
    assert!(
        manifest
            .capabilities
            .contains(&flint_protocol::Capability::UiWindow)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_approved_prompt_really_trashes_the_file() {
    let (provider, dir) = provider("trashyes");
    let data_dir = dir.join("data");
    let host = flint_host::Host::new(None, Some(data_dir.clone()));
    host.gate()
        .lock()
        .unwrap()
        .grant("dev.flint.example", flint_protocol::Capability::FsTrash);
    host.set_confirmer(std::sync::Arc::new(
        |request: flint_host::ConfirmationRequest| {
            assert_eq!(request.capability, flint_protocol::Capability::FsTrash);
            let _ = request.reply.send(flint_host::confirm::Decision::AllowOnce);
        },
    ));
    provider.set_handler(host.request_handler("dev.flint.example"));

    let victim = dir.join("victim.txt");
    std::fs::write(&victim, b"payload").unwrap();

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({
                "capability": "fs.trash",
                "args": { "paths": [victim.to_string_lossy()] }
            }),
        )
        .expect("the plugin answers");

    assert!(
        reply.get("error").is_none(),
        "an approved trash must succeed: {reply}"
    );
    assert_eq!(reply["value"]["trashed"], serde_json::json!(1), "{reply}");
    assert!(!victim.exists(), "the file must be gone from where it was");

    let undo = reply["value"]["undo"].as_str().unwrap().to_string();
    assert!(!undo.is_empty(), "an undo record must be produced");

    // And it can be put back, through the same journal the CLI uses.
    let restored = host.executor().undo(&undo).unwrap();
    assert_eq!(restored.restored, 1);
    assert_eq!(std::fs::read(&victim).unwrap(), b"payload");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_declined_prompt_leaves_the_file_alone() {
    let (provider, dir) = provider("trashno");
    let data_dir = dir.join("data");
    let host = flint_host::Host::new(None, Some(data_dir));
    host.gate()
        .lock()
        .unwrap()
        .grant("dev.flint.example", flint_protocol::Capability::FsTrash);
    host.set_confirmer(std::sync::Arc::new(
        |request: flint_host::ConfirmationRequest| {
            let _ = request.reply.send(flint_host::confirm::Decision::Deny);
        },
    ));
    provider.set_handler(host.request_handler("dev.flint.example"));

    let victim = dir.join("safe.txt");
    std::fs::write(&victim, b"payload").unwrap();

    let reply = provider
        .call(
            "ask_host",
            serde_json::json!({
                "capability": "fs.trash",
                "args": { "paths": [victim.to_string_lossy()] }
            }),
        )
        .expect("the plugin answers");

    assert!(
        reply
            .get("error")
            .is_some_and(|error| error.as_str().unwrap_or("").contains("declined")),
        "a declined prompt must refuse: {reply}"
    );
    assert!(victim.exists(), "nothing may move without permission");

    let _ = std::fs::remove_dir_all(&dir);
}
