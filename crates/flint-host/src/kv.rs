//! Per-plugin key-value storage.
//!
//! The first capability a plugin can actually *do* something with. It is also
//! the safest one to build first: the worst case is a plugin corrupting its own
//! storage, which is entirely its own problem.
//!
//! # Limits are the feature
//!
//! Without a size cap a plugin can fill the user's disk one key at a time. The
//! caps below are deliberately small - this is for remembering "what did I do
//! last time", not for storing a database.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

/// Longest key allowed. Long enough for any sane identifier, short enough that
/// the key itself cannot become the payload.
pub const MAX_KEY_LEN: usize = 128;
/// Most keys one plugin may hold.
pub const MAX_KEYS: usize = 512;
/// Most bytes the whole store may occupy on disk.
pub const MAX_BYTES: usize = 256 * 1024;

#[derive(Debug)]
pub struct KvStore {
    path: PathBuf,
    entries: BTreeMap<String, Value>,
}

impl KvStore {
    /// Open (or create) a plugin's store.
    ///
    /// The plugin id is sanitised before it becomes a path component: a manifest
    /// is user-supplied data, and `../` in an id must not become a way out of
    /// the data directory.
    pub fn open(data_dir: &Path, plugin: &str) -> std::io::Result<Self> {
        let path = data_dir
            .join("plugin-data")
            .join(sanitise(plugin))
            .join("kv.json");

        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<BTreeMap<String, Value>>(&text).ok())
            .unwrap_or_default();

        Ok(Self { path, entries })
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.entries.get(key)
    }

    pub fn set(&mut self, key: &str, value: Value) -> Result<(), String> {
        check_key(key)?;
        if !self.entries.contains_key(key) && self.entries.len() >= MAX_KEYS {
            return Err(format!("store is full ({MAX_KEYS} keys)"));
        }
        self.entries.insert(key.to_string(), value);
        self.save()
    }

    pub fn delete(&mut self, key: &str) -> Result<bool, String> {
        check_key(key)?;
        let removed = self.entries.remove(key).is_some();
        if removed {
            self.save()?;
        }
        Ok(removed)
    }

    pub fn keys(&self) -> Vec<String> {
        self.entries.keys().cloned().collect()
    }

    fn save(&self) -> Result<(), String> {
        let json = serde_json::to_vec(&self.entries)
            .map_err(|error| format!("could not serialise: {error}"))?;
        if json.len() > MAX_BYTES {
            return Err(format!(
                "store would exceed {MAX_BYTES} bytes; delete something first"
            ));
        }
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
        }
        // Write beside the target and rename: a crash mid-write leaves the old
        // file intact instead of a half-written one.
        let temporary = self.path.with_extension("json.tmp");
        std::fs::write(&temporary, &json).map_err(|error| format!("could not write: {error}"))?;
        std::fs::rename(&temporary, &self.path)
            .map_err(|error| format!("could not commit: {error}"))
    }
}

fn check_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("key must not be empty".to_string());
    }
    if key.chars().count() > MAX_KEY_LEN {
        return Err(format!("key is longer than {MAX_KEY_LEN} characters"));
    }
    if key.chars().any(|c| c.is_control()) {
        return Err("key must not contain control characters".to_string());
    }
    Ok(())
}

/// Keep a plugin id from escaping the data directory.
fn sanitise(plugin: &str) -> String {
    let cleaned: String = plugin
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if cleaned.is_empty() {
        "_".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-kv-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_value_survives_a_reopen() {
        let dir = temp("roundtrip");
        {
            let mut store = KvStore::open(&dir, "dev.demo").unwrap();
            store.set("last", serde_json::json!("chrome")).unwrap();
        }
        let store = KvStore::open(&dir, "dev.demo").unwrap();
        assert_eq!(store.get("last"), Some(&serde_json::json!("chrome")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn plugins_are_isolated() {
        let dir = temp("isolated");
        KvStore::open(&dir, "dev.a")
            .unwrap()
            .set("k", serde_json::json!(1))
            .unwrap();
        let other = KvStore::open(&dir, "dev.b").unwrap();
        assert_eq!(
            other.get("k"),
            None,
            "one plugin must not read another's store"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_id_with_path_separators_cannot_escape() {
        let dir = temp("escape");
        // A hostile manifest id must not write outside the data directory.
        let mut store = KvStore::open(&dir, "../../etc").unwrap();
        store.set("k", serde_json::json!(1)).unwrap();
        assert!(store.path.starts_with(dir.join("plugin-data")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn empty_and_oversized_keys_are_refused() {
        let dir = temp("keys");
        let mut store = KvStore::open(&dir, "dev.demo").unwrap();
        assert!(store.set("", serde_json::json!(1)).is_err());
        assert!(
            store
                .set(&"k".repeat(MAX_KEY_LEN + 1), serde_json::json!(1))
                .is_err()
        );
        assert!(store.set("bad\nkey", serde_json::json!(1)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_store_refuses_to_grow_past_its_cap() {
        let dir = temp("cap");
        let mut store = KvStore::open(&dir, "dev.demo").unwrap();
        // One value larger than the whole budget must be rejected outright.
        let huge = "x".repeat(MAX_BYTES + 1);
        assert!(store.set("big", serde_json::json!(huge)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn too_many_keys_are_refused() {
        let dir = temp("many");
        let mut store = KvStore::open(&dir, "dev.demo").unwrap();
        for index in 0..MAX_KEYS {
            store
                .set(&format!("k{index}"), serde_json::json!(index))
                .unwrap();
        }
        assert!(store.set("one-too-many", serde_json::json!(1)).is_err());
        // Overwriting an existing key still works when full.
        assert!(store.set("k0", serde_json::json!("updated")).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_removes_and_reports() {
        let dir = temp("delete");
        let mut store = KvStore::open(&dir, "dev.demo").unwrap();
        store.set("k", serde_json::json!(1)).unwrap();
        assert!(store.delete("k").unwrap());
        assert!(!store.delete("k").unwrap());
        assert_eq!(store.get("k"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
