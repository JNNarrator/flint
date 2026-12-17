//! Per-plugin blob storage (`storage.blob`).
//!
//! `storage.kv` is for settings (256 KB total); a clipboard history with images
//! needs a bigger private scratch area. Blobs live in
//! `plugin-data/<plugin>/blobs/` and are isolated per plugin like the key-value
//! store. Limits are part of the contract: they bound what a misbehaving plugin
//! can impose on the disk.

use std::path::{Path, PathBuf};

/// Longest key allowed. Keys are single path components.
pub const MAX_KEY_LEN: usize = 128;
/// Largest single blob (8 MiB: a generous screenshot, not a download target).
pub const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
/// Most bytes one plugin's blobs may occupy together.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// The directory holding one plugin's blobs.
pub fn dir_for(data_dir: &Path, plugin: &str) -> PathBuf {
    data_dir
        .join("plugin-data")
        .join(sanitise(plugin))
        .join("blobs")
}

/// A key is a single safe path component: no separators, no `..`, no control
/// characters. This is what keeps a blob key from becoming a path escape.
pub fn check_key(key: &str) -> Result<(), String> {
    if key.is_empty() {
        return Err("key must not be empty".to_string());
    }
    if key.chars().count() > MAX_KEY_LEN {
        return Err(format!("key is longer than {MAX_KEY_LEN} characters"));
    }
    if key == "." || key == ".." || key.starts_with('.') {
        return Err("key must not start with a dot or name a directory".to_string());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_')
    {
        return Err("key may contain only letters, digits, '.', '-' and '_'".to_string());
    }
    Ok(())
}

fn path_for(data_dir: &Path, plugin: &str, key: &str) -> Result<PathBuf, String> {
    check_key(key)?;
    Ok(dir_for(data_dir, plugin).join(key))
}

fn total_bytes(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| entry.metadata().ok())
        .filter(|meta| meta.is_file())
        .map(|meta| meta.len())
        .sum()
}

pub fn put(data_dir: &Path, plugin: &str, key: &str, data: &[u8]) -> Result<(), String> {
    if data.len() > MAX_FILE_BYTES {
        return Err(format!(
            "blob is {} bytes; the per-file limit is {MAX_FILE_BYTES}",
            data.len()
        ));
    }
    let path = path_for(data_dir, plugin, key)?;
    let dir = path.parent().expect("blob path has a parent");
    if dir.exists() {
        let existing = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let used = total_bytes(dir).saturating_sub(existing);
        if used + data.len() as u64 > MAX_TOTAL_BYTES {
            return Err(format!(
                "blobs would exceed the {MAX_TOTAL_BYTES} byte budget; delete something first"
            ));
        }
    }
    std::fs::create_dir_all(dir).map_err(|error| format!("could not create blob dir: {error}"))?;
    // Beside-then-rename: a crash mid-write leaves the previous blob intact.
    let temporary = dir.join(format!(".{key}.tmp"));
    std::fs::write(&temporary, data).map_err(|error| format!("could not write blob: {error}"))?;
    std::fs::rename(&temporary, &path).map_err(|error| format!("could not commit blob: {error}"))
}

pub fn get(data_dir: &Path, plugin: &str, key: &str) -> Result<Option<Vec<u8>>, String> {
    let path = path_for(data_dir, plugin, key)?;
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read blob: {error}")),
    }
}

pub fn delete(data_dir: &Path, plugin: &str, key: &str) -> Result<bool, String> {
    let path = path_for(data_dir, plugin, key)?;
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(format!("could not delete blob: {error}")),
    }
}

/// Every blob as `(key, bytes)`, sorted by key. Temporary files are hidden.
pub fn list(data_dir: &Path, plugin: &str) -> Result<Vec<(String, u64)>, String> {
    let dir = dir_for(data_dir, plugin);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("could not list blobs: {error}")),
    };
    let mut files = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || check_key(&name).is_err() {
            continue;
        }
        let size = entry.metadata().map(|meta| meta.len()).unwrap_or(0);
        files.push((name, size));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(files)
}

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
        let dir = std::env::temp_dir().join(format!("flint-blob-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn put_get_delete_round_trips_and_isolates_plugins() {
        let dir = temp("roundtrip");
        put(&dir, "dev.a", "history.json", b"{}").unwrap();
        assert_eq!(get(&dir, "dev.a", "history.json").unwrap().unwrap(), b"{}");
        assert!(get(&dir, "dev.b", "history.json").unwrap().is_none());
        assert!(delete(&dir, "dev.a", "history.json").unwrap());
        assert!(!delete(&dir, "dev.a", "history.json").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn traversal_and_bad_keys_are_refused() {
        let dir = temp("keys");
        for bad in ["../x", "a/b", "", ".hidden", "..", "a b"] {
            assert!(put(&dir, "dev.a", bad, b"x").is_err(), "{bad:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn per_file_and_total_limits_are_enforced() {
        let dir = temp("limits");
        let huge = vec![0u8; MAX_FILE_BYTES + 1];
        let error = put(&dir, "dev.a", "huge", &huge).unwrap_err();
        assert!(error.contains("per-file limit"), "{error}");

        // Eleven 6 MiB blobs would be 66 MiB > 64 MiB; the last is refused.
        let chunk = vec![0u8; 6 * 1024 * 1024];
        for i in 0..10 {
            put(&dir, "dev.a", &format!("f{i}"), &chunk).unwrap();
        }
        let error = put(&dir, "dev.a", "f10", &chunk).unwrap_err();
        assert!(error.contains("budget"), "{error}");
        assert!(!dir.join("plugin-data/dev.a/blobs/f10").exists());
        // Overwriting an existing blob still fits.
        put(&dir, "dev.a", "f0", &chunk).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn list_reports_files_sorted() {
        let dir = temp("list");
        put(&dir, "dev.a", "b.txt", b"bb").unwrap();
        put(&dir, "dev.a", "a.txt", b"a").unwrap();
        assert_eq!(
            list(&dir, "dev.a").unwrap(),
            vec![("a.txt".to_string(), 1), ("b.txt".to_string(), 2)]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
