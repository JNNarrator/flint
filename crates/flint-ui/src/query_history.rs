//! Recently searched queries.
//!
//! Recents (`recents.rs`) remember pages - what you opened. This remembers the
//! text that led you there, so an empty box can offer "chro" again for the
//! browser you open five times a day. A query is only kept once it led to an
//! activation (opening a result), which is what separates a real search from
//! half-typed noise.
//!
//! Newest first, deduped by text, capped small - it is a shortcut list, not a
//! log.

use std::path::{Path, PathBuf};

/// Enough to fill an idle section, few enough that the file stays trivial.
pub const MAX_ENTRIES: usize = 30;
/// Queries longer than this are almost certainly a paste, not a search worth
/// resurfacing.
pub const MAX_CHARS: usize = 200;
/// The file's name inside the data directory.
pub const FILE: &str = "query-history.json";

pub fn path_in(dir: &Path) -> PathBuf {
    dir.join(FILE)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct HistoryEntry {
    pub text: String,
    /// Milliseconds since the Unix epoch, last time this query was acted on.
    pub at_ms: i64,
}

#[derive(Debug, Default)]
pub struct QueryHistory {
    entries: Vec<HistoryEntry>,
    path: Option<PathBuf>,
}

impl QueryHistory {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Load from disk. A missing or corrupt file yields an empty list rather
    /// than an error: history is a convenience, never a reason to fail startup.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<HistoryEntry>>(&text).ok())
            .unwrap_or_default();
        let mut history = Self {
            entries,
            path: Some(path),
        };
        history.sort();
        history.entries.truncate(MAX_ENTRIES);
        history
    }

    /// Remember a query that led to an activation. Empty and oversize inputs
    /// are ignored; an existing entry moves to the front with a fresh time.
    pub fn record(&mut self, text: &str, now_ms: i64) {
        let text = text.trim();
        if text.is_empty() || text.chars().count() > MAX_CHARS {
            return;
        }
        self.entries.retain(|entry| entry.text != text);
        self.entries.insert(
            0,
            HistoryEntry {
                text: text.to_string(),
                at_ms: now_ms,
            },
        );
        self.entries.truncate(MAX_ENTRIES);
        self.save();
    }

    /// Newest first.
    pub fn list(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn sort(&mut self) {
        self.entries
            .sort_by_key(|entry| std::cmp::Reverse(entry.at_ms));
    }

    fn save(&self) {
        let Some(path) = &self.path else {
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_vec_pretty(&self.entries) {
            let _ = std::fs::write(path, json);
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newest_first_and_deduped() {
        let mut history = QueryHistory::in_memory();
        history.record("chrome", 100);
        history.record("notes", 200);
        history.record("chrome", 300);
        let texts: Vec<&str> = history.list().iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["chrome", "notes"]);
        assert_eq!(history.list()[0].at_ms, 300);
    }

    #[test]
    fn ignores_empty_and_oversize() {
        let mut history = QueryHistory::in_memory();
        history.record("   ", 1);
        let huge = "x".repeat(MAX_CHARS + 1);
        history.record(&huge, 2);
        assert!(history.is_empty());
    }

    #[test]
    fn trims_and_caps() {
        let mut history = QueryHistory::in_memory();
        history.record("  spaced  ", 1);
        assert_eq!(history.list()[0].text, "spaced");
        for index in 0..(MAX_ENTRIES + 5) {
            history.record(&format!("q{index}"), index as i64);
        }
        assert_eq!(history.len(), MAX_ENTRIES);
        // The most recent survives; the oldest are dropped.
        assert_eq!(history.list()[0].text, format!("q{}", MAX_ENTRIES + 4));
    }

    #[test]
    fn round_trips_through_disk() {
        let path = std::env::temp_dir().join(format!(
            "flint-query-history-test-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        let mut history = QueryHistory::load(&path);
        history.record("终端", 42);
        let reloaded = QueryHistory::load(&path);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.list()[0].text, "终端");
        let _ = std::fs::remove_file(&path);
    }
}
