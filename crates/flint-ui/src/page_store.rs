//! Persisting open pages across restarts.
//!
//! The file holds the pages a user was working in, so that quitting - or
//! crashing - does not throw away something they typed. Only pages whose
//! retention is `Persistent` are written; everything else is session-scoped by
//! default.
//!
//! # What is deliberately not stored
//!
//! The active page. A launcher that reopens on whatever screen happened to be
//! showing at quit is surprising every time. The stack comes back with home
//! active and the restored pages waiting in the strip.

use std::path::{Path, PathBuf};

use crate::page::{PageStack, SavedPage};

/// Bumped when the on-disk shape changes incompatibly. An unknown version is
/// ignored rather than migrated: losing a tab is cheap, a bad migration is not.
pub const VERSION: u32 = 1;

#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub version: u32,
    #[serde(default)]
    pub pages: Vec<SavedPage>,
}

impl Default for Snapshot {
    fn default() -> Self {
        Self {
            version: VERSION,
            pages: Vec::new(),
        }
    }
}

/// Read the snapshot. A missing, corrupt or future-versioned file yields an
/// empty snapshot: the launcher must never fail to start because of a tab.
pub fn load(path: &Path) -> Snapshot {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Snapshot::default();
    };
    match serde_json::from_str::<Snapshot>(&text) {
        Ok(snapshot) if snapshot.version == VERSION => snapshot,
        Ok(snapshot) => {
            tracing::warn!(
                target: "flint",
                found = snapshot.version,
                expected = VERSION,
                "pages.json has an unknown version; ignoring it"
            );
            Snapshot::default()
        }
        Err(error) => {
            tracing::warn!(target: "flint", %error, "pages.json is unreadable; starting empty");
            Snapshot::default()
        }
    }
}

/// Write the pages that are meant to survive.
pub fn save(path: &Path, stack: &PageStack) {
    let snapshot = Snapshot {
        version: VERSION,
        pages: stack.saved_pages(),
    };
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match serde_json::to_vec_pretty(&snapshot) {
        Ok(json) => {
            if let Err(error) = std::fs::write(path, json) {
                tracing::warn!(target: "flint", %error, "could not write pages.json");
            }
        }
        Err(error) => tracing::warn!(target: "flint", %error, "could not serialise pages"),
    }
}

/// Convenience for the common case.
pub fn path_in(data_dir: &Path) -> PathBuf {
    data_dir.join("pages.json")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::{MAX_SAVED_INPUT, Page, PageBody};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-pages-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("pages.json")
    }

    #[test]
    fn a_persistent_page_round_trips() {
        let path = temp("roundtrip");
        let mut stack = PageStack::default();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        stack.active_mut().state.input = "hello".into();
        stack.active_mut().state.selection = 2;
        save(&path, &stack);

        let mut restored = PageStack::default();
        restored.restore(load(&path).pages);

        assert_eq!(restored.len(), 2);
        assert_eq!(restored.pages()[1].body, PageBody::Settings);
        assert_eq!(restored.pages()[1].state.input, "hello");
        assert_eq!(restored.pages()[1].state.selection, 2);
    }

    #[test]
    fn home_is_never_restored_and_never_active() {
        let path = temp("home");
        let stack = PageStack::default();
        save(&path, &stack);

        let mut restored = PageStack::default();
        restored.restore(load(&path).pages);
        assert_eq!(restored.len(), 1);
        assert!(
            restored.is_home(),
            "the launcher must open on its search box"
        );
    }

    #[test]
    fn a_corrupt_file_yields_an_empty_snapshot() {
        let path = temp("corrupt");
        std::fs::write(&path, "{{{").unwrap();
        assert!(load(&path).pages.is_empty());
    }

    #[test]
    fn an_unknown_version_is_ignored() {
        let path = temp("version");
        std::fs::write(&path, r#"{"version":99,"pages":[{"body":"Settings"}]}"#).unwrap();
        assert!(load(&path).pages.is_empty());
    }

    #[test]
    fn oversized_input_is_truncated_on_a_char_boundary() {
        let mut stack = PageStack::default();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        // Multi-byte characters, so a naive byte cut would produce invalid UTF-8.
        stack.active_mut().state.input = "设".repeat(MAX_SAVED_INPUT);

        let saved = stack.saved_pages();
        assert_eq!(saved.len(), 1);
        assert!(saved[0].input.len() <= MAX_SAVED_INPUT);
        assert!(saved[0].input.chars().all(|c| c == '设'));
    }

    #[test]
    fn duplicates_are_not_restored_twice() {
        let path = temp("dup");
        let mut stack = PageStack::default();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        save(&path, &stack);

        let mut restored = PageStack::default();
        let pages = load(&path).pages;
        restored.restore(pages.clone());
        restored.restore(pages);
        assert_eq!(restored.len(), 2);
    }
}
