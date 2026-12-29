//! The quarantine: where deleted files go before they are really deleted.
//!
//! Every destructive filesystem operation lands here first, with enough
//! information to put it back. That single design choice is what makes "undo"
//! possible at all - once a file is unlinked, no amount of bookkeeping brings
//! it back.
//!
//! A quarantined file keeps its original path in a sidecar record, so restore
//! does not have to guess. Entries expire (default 14 days) rather than living
//! forever; a launcher is not a backup tool and should not grow without bound.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

/// How long a quarantined file is kept before it can be purged.
pub const DEFAULT_RETENTION: Duration = Duration::from_secs(14 * 24 * 60 * 60);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Quarantined {
    /// Unique per entry, also the directory name inside the quarantine.
    pub id: String,
    /// Where the file was before it was moved.
    pub original: PathBuf,
    /// Where it lives now.
    pub stored: PathBuf,
    pub bytes: u64,
    pub quarantined_at: u64,
}

#[derive(Debug, Clone)]
pub struct Quarantine {
    root: PathBuf,
    retention: Duration,
}

impl Quarantine {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            retention: DEFAULT_RETENTION,
        }
    }

    pub fn with_retention(mut self, retention: Duration) -> Self {
        self.retention = retention;
        self
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Move a file or directory into the quarantine.
    ///
    /// Rename first, falling back to copy-then-remove when the quarantine is on
    /// a different filesystem - `rename` fails across devices, and a user whose
    /// home is on a separate volume should not lose the feature.
    pub fn move_in(&self, path: &Path) -> io::Result<Quarantined> {
        let id = new_id();
        let slot = self.root.join(&id);
        fs::create_dir_all(&slot)?;

        let name = path
            .file_name()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
        let stored = slot.join(name);
        let bytes = size_of(path);

        match fs::rename(path, &stored) {
            Ok(()) => {}
            Err(_) => {
                copy_recursive(path, &stored)?;
                remove_recursive(path)?;
            }
        }

        let entry = Quarantined {
            id,
            original: path.to_path_buf(),
            stored,
            bytes,
            quarantined_at: now_secs(),
        };
        self.write_record(&entry)?;
        Ok(entry)
    }

    /// Put a quarantined file back where it came from.
    pub fn restore(&self, entry: &Quarantined) -> io::Result<()> {
        if !entry.stored.exists() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "quarantined file is gone",
            ));
        }
        if entry.original.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} already exists", entry.original.display()),
            ));
        }
        if let Some(parent) = entry.original.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::rename(&entry.stored, &entry.original) {
            Ok(()) => {}
            Err(_) => {
                copy_recursive(&entry.stored, &entry.original)?;
                remove_recursive(&entry.stored)?;
            }
        }
        let _ = fs::remove_file(self.root.join(&entry.id).join("record.json"));
        let _ = fs::remove_dir(self.root.join(&entry.id));
        Ok(())
    }

    /// Delete quarantine entries older than the retention period.
    ///
    /// Returns how many entries were purged. Anything unreadable is left alone
    /// rather than force-deleted: when in doubt, keep the file.
    pub fn purge_expired(&self) -> io::Result<usize> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Ok(0);
        };
        let cutoff = now_secs().saturating_sub(self.retention.as_secs());
        let mut purged = 0;

        for entry in entries.flatten() {
            let slot = entry.path();
            let Ok(text) = fs::read_to_string(slot.join("record.json")) else {
                continue;
            };
            let Ok(record) = serde_json::from_str::<Quarantined>(&text) else {
                continue;
            };
            if record.quarantined_at > cutoff {
                continue;
            }
            if remove_recursive(&slot).is_ok() {
                purged += 1;
            }
        }
        Ok(purged)
    }

    pub fn load_record(&self, id: &str) -> io::Result<Quarantined> {
        let text = fs::read_to_string(self.root.join(id).join("record.json"))?;
        serde_json::from_str(&text).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    /// Every entry currently held, newest first. A slot whose record cannot be
    /// read (a half-written entry, a stray file) is skipped rather than
    /// failing the whole listing - one bad slot must not hide the rest.
    pub fn list(&self) -> Vec<Quarantined> {
        let Ok(entries) = fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut held: Vec<Quarantined> = entries
            .flatten()
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| {
                let id = entry.file_name();
                self.load_record(&id.to_string_lossy()).ok()
            })
            .collect();
        held.sort_by_key(|entry| std::cmp::Reverse(entry.quarantined_at));
        held
    }

    /// Delete one entry for good. The record goes last, so a partial failure
    /// leaves the entry visible (and restorable) rather than orphaning bytes
    /// under a slot nobody can find again.
    pub fn purge(&self, id: &str) -> io::Result<()> {
        let slot = self.root.join(id);
        if !slot.exists() {
            return Ok(());
        }
        let record = slot.join("record.json");
        for entry in fs::read_dir(&slot)?.flatten() {
            let path = entry.path();
            if path == record {
                continue;
            }
            if path.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
        }
        fs::remove_file(&record)?;
        let _ = fs::remove_dir(&slot);
        Ok(())
    }

    fn write_record(&self, entry: &Quarantined) -> io::Result<()> {
        let json = serde_json::to_vec_pretty(entry)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(self.root.join(&entry.id).join("record.json"), json)
    }
}

fn new_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}-{}", std::process::id())
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn size_of(path: &Path) -> u64 {
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_file() {
        return metadata.len();
    }
    let Ok(entries) = fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().map(|entry| size_of(&entry.path())).sum()
}

fn copy_recursive(from: &Path, to: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(from)?;
    if metadata.is_dir() {
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)?.flatten() {
            copy_recursive(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

fn remove_recursive(path: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flint-quarantine-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_file_can_be_quarantined_and_restored() {
        let base = temp("roundtrip");
        let file = base.join("notes.txt");
        fs::write(&file, b"hello").unwrap();

        let quarantine = Quarantine::new(base.join("q"));
        let entry = quarantine.move_in(&file).unwrap();

        assert!(!file.exists(), "the original must be gone");
        assert!(entry.stored.exists(), "the copy must be in quarantine");
        assert_eq!(entry.bytes, 5);
        assert_eq!(quarantine.load_record(&entry.id).unwrap(), entry);

        quarantine.restore(&entry).unwrap();
        assert!(file.exists(), "restore must put it back");
        assert_eq!(fs::read(&file).unwrap(), b"hello");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_directory_can_be_quarantined_and_restored() {
        let base = temp("dir");
        let dir = base.join("project");
        fs::create_dir_all(dir.join("src")).unwrap();
        fs::write(dir.join("src/main.rs"), b"fn main() {}").unwrap();

        let quarantine = Quarantine::new(base.join("q"));
        let entry = quarantine.move_in(&dir).unwrap();
        assert!(!dir.exists());
        assert!(entry.bytes > 0, "directory size must be summed");

        quarantine.restore(&entry).unwrap();
        assert!(dir.join("src/main.rs").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restoring_onto_an_existing_path_is_refused() {
        let base = temp("conflict");
        let file = base.join("notes.txt");
        fs::write(&file, b"v1").unwrap();

        let quarantine = Quarantine::new(base.join("q"));
        let entry = quarantine.move_in(&file).unwrap();
        // Something recreated the original path in the meantime.
        fs::write(&file, b"v2").unwrap();

        let error = quarantine.restore(&entry).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            fs::read(&file).unwrap(),
            b"v2",
            "the newer file must survive"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn expired_entries_are_purged_and_fresh_ones_kept() {
        let base = temp("purge");
        let quarantine = Quarantine::new(base.join("q")).with_retention(Duration::from_secs(0));

        let old = base.join("old.txt");
        fs::write(&old, b"old").unwrap();
        let old_entry = quarantine.move_in(&old).unwrap();

        // Retention of zero means everything is already expired.
        std::thread::sleep(Duration::from_millis(1100));
        let purged = quarantine.purge_expired().unwrap();
        assert_eq!(purged, 1);
        assert!(!old_entry.stored.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_fresh_entry_survives_purging() {
        let base = temp("keep");
        let quarantine = Quarantine::new(base.join("q"));
        let file = base.join("fresh.txt");
        fs::write(&file, b"fresh").unwrap();
        let entry = quarantine.move_in(&file).unwrap();

        assert_eq!(quarantine.purge_expired().unwrap(), 0);
        assert!(entry.stored.exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn list_returns_held_entries_newest_first() {
        let base = temp("list");
        let quarantine = Quarantine::new(base.join("q"));
        let first = base.join("a.txt");
        fs::write(&first, b"a").unwrap();
        let a = quarantine.move_in(&first).unwrap();
        // Distinct timestamps so the ordering assertion is meaningful.
        std::thread::sleep(Duration::from_millis(1100));
        let second = base.join("b.txt");
        fs::write(&second, b"b").unwrap();
        let b = quarantine.move_in(&second).unwrap();

        let held = quarantine.list();
        assert_eq!(held.len(), 2);
        assert_eq!(held[0].id, b.id, "newest entry first");
        assert_eq!(held[1].id, a.id);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn purge_deletes_one_entry_for_good() {
        let base = temp("purge-one");
        let quarantine = Quarantine::new(base.join("q"));
        let file = base.join("gone.txt");
        fs::write(&file, b"bye").unwrap();
        let entry = quarantine.move_in(&file).unwrap();

        quarantine.purge(&entry.id).unwrap();
        assert!(!entry.stored.exists());
        assert!(quarantine.load_record(&entry.id).is_err());
        assert!(quarantine.list().is_empty());

        // A missing id is a no-op, not an error.
        quarantine.purge("does-not-exist").unwrap();

        let _ = fs::remove_dir_all(&base);
    }
}
