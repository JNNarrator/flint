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
fn plugin_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("flint-e2e-plugin-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(
        env!("CARGO_BIN_EXE_flint-plugin-example"),
        dir.join("flint-plugin-example"),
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
    assert_eq!(items[0].title, "Example plugin result 1");
    assert_eq!(items[0].source.as_deref(), Some("dev.flint.example"));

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
fn a_killed_plugin_degrades_instead_of_hanging() {
    let dir = plugin_dir("killed");
    let manifest = Manifest::load(&dir.join("plugin.toml")).unwrap();
    let sidecar = Sidecar::spawn_with_timeout(&manifest, &dir, Duration::from_millis(500)).unwrap();
    let provider = SidecarProvider::new(manifest, sidecar.clone());

    // Kill the child out from under the provider.
    sidecar.kill_for_test();
    std::thread::sleep(Duration::from_millis(100));

    let started = std::time::Instant::now();
    let items = provider.query(&Query::new("hello"), 10);
    assert!(items.is_empty(), "a dead plugin contributes nothing");
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "a dead plugin must not make the launcher wait for the timeout"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
