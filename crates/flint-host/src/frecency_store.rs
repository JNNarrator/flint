//! Hashed storage for [`Frecency`].
//!
//! The ranking table only needs an opaque key, so the file on disk stores
//! `sha256(path)` rather than the path itself. A launcher's history is a list
//! of the documents someone works with; it should not be readable as one.
//!
//! The store also owns the migration from the pre-hash format, where the key
//! *was* the path: those entries are re-keyed once on load, merged where two
//! paths pointed at the same file, and written back immediately so the plain
//! text does not linger.

use std::path::{Path, PathBuf};

use flint_core::Frecency;

use crate::sha256;

/// The key for a path: lowercase hex SHA-256 of its display form.
pub fn key_for(path: &Path) -> String {
    sha256::hex_digest(path.to_string_lossy().as_bytes())
}

fn looks_hashed(key: &str) -> bool {
    key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Where a path's history lives, and how to read it.
pub struct FrecencyStore {
    path: PathBuf,
    inner: Frecency,
}

impl FrecencyStore {
    pub fn load(path: PathBuf) -> Self {
        let mut inner = Frecency::load(&path);
        // Keys that are not 64 hex characters predate hashing: they are paths.
        let migrated = inner
            .migrate_keys(|key| (!looks_hashed(key)).then(|| sha256::hex_digest(key.as_bytes())));
        if migrated && let Err(error) = inner.save(&path) {
            tracing::warn!(target: "flint", %error, "could not rewrite the frecency file");
        }
        Self { path, inner }
    }

    /// The ranking bonus for one path.
    pub fn bonus(&self, path: &Path, now: i64) -> f32 {
        self.inner.bonus(&key_for(path), now)
    }

    /// Record one open, then persist.
    ///
    /// The write is a few kilobytes and happens on a deliberate user action
    /// (opening a result), not on a keystroke, so it stays synchronous. A
    /// failure is logged, never fatal: history is a convenience.
    pub fn touch(&mut self, path: &Path, now: i64) {
        self.inner.touch(&key_for(path), now);
        if let Err(error) = self.inner.save(&self.path) {
            tracing::warn!(target: "flint", %error, "could not save frecency");
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        self.inner.save(&self.path)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "flint-frecency-store-{}-{name}",
            std::process::id()
        ))
    }

    #[test]
    fn a_path_is_remembered_through_its_hash() {
        let path = temp("touch").join("frecency.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let target = Path::new("/Users/me/notes.md");

        let mut store = FrecencyStore::load(path.clone());
        assert_eq!(store.bonus(target, now), 0.0);
        store.touch(target, now);
        assert!(store.bonus(target, now) > 0.0);

        // Reloaded from disk: same key, same answer.
        let reloaded = FrecencyStore::load(path.clone());
        assert!(reloaded.bonus(target, now) > 0.0);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("/Users/me/notes.md"),
            "the path itself must not be on disk: {text}"
        );
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_legacy_plaintext_file_is_migrated_once() {
        let dir = temp("legacy");
        let path = dir.join("frecency.json");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        std::fs::write(
            &path,
            format!(r#"{{"entries":{{"/Users/me/a.md":{{"count":3,"last_used":{now}}}}}}}"#),
        )
        .unwrap();

        let store = FrecencyStore::load(path.clone());
        assert_eq!(store.len(), 1);
        assert!(store.bonus(Path::new("/Users/me/a.md"), now) > 0.0);

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("/Users/me/a.md"),
            "migration must rewrite the file, not just the memory"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn different_paths_get_different_keys() {
        assert_ne!(
            key_for(Path::new("/Users/me/a.md")),
            key_for(Path::new("/Users/me/b.md"))
        );
        assert!(looks_hashed(&key_for(Path::new("/Users/me/a.md"))));
    }
}
