//! Recently opened pages.
//!
//! The launcher's idle state used to be a sentence - "type to search" - which
//! tells a returning user nothing. Listing what they opened last is the most
//! useful thing an empty search box can show.
//!
//! Recents are pages, not queries: "I was formatting JSON" is worth resuming,
//! "I typed chro" is not.

use std::path::{Path, PathBuf};

use crate::page::PageBody;

/// How many entries to keep. Enough to fill the idle list, few enough that the
/// file stays trivial.
pub const MAX_RECENTS: usize = 20;

/// The file's name inside the data directory.
pub const FILE: &str = "recents.json";
/// What a scripted edit renamed it to by accident (its first letters were
/// eaten along with a word being removed nearby), unnoticed because load
/// and save agreed. Anyone who ran that build has their history under it.
pub const LEGACY_FILE: &str = "·ents.json";

/// The recents file of a data directory, moving the misnamed one into place
/// the first time it is seen.
pub fn path_in(dir: &Path) -> PathBuf {
    let path = dir.join(FILE);
    let legacy = dir.join(LEGACY_FILE);
    if !path.exists() && legacy.is_file() {
        let _ = std::fs::rename(&legacy, &path);
    }
    path
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecentEntry {
    pub body: PageBody,
    /// Milliseconds since the Unix epoch, last time this page was opened.
    pub opened_ms: i64,
    /// How many times it has been opened, for ordering ties.
    pub count: u32,
}

#[derive(Debug, Default)]
pub struct Recents {
    entries: Vec<RecentEntry>,
    path: Option<PathBuf>,
}

impl Recents {
    pub fn in_memory() -> Self {
        Self::default()
    }

    /// Load from disk. A missing or corrupt file yields an empty list rather
    /// than an error: recents are a convenience, never a reason to fail startup.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let entries = std::fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<serde_json::Value>>(&text).ok())
            .map(|values| {
                values
                    .into_iter()
                    .filter_map(|value| serde_json::from_value::<RecentEntry>(value).ok())
                    .collect()
            })
            .unwrap_or_default();
        let mut recents = Self {
            entries,
            path: Some(path),
        };
        recents.sort();
        recents
    }

    pub fn record(&mut self, body: PageBody, now_ms: i64) {
        match self.entries.iter_mut().find(|entry| entry.body == body) {
            Some(entry) => {
                entry.opened_ms = now_ms;
                entry.count = entry.count.saturating_add(1);
            }
            None => {
                self.entries.push(RecentEntry {
                    body,
                    opened_ms: now_ms,
                    count: 1,
                });
            }
        }
        self.sort();
        self.entries.truncate(MAX_RECENTS);
        self.save();
    }

    /// Newest first.
    pub fn list(&self) -> &[RecentEntry] {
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
            .sort_by(|a, b| b.opened_ms.cmp(&a.opened_ms).then(b.count.cmp(&a.count)));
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

/// "3 分钟前" reads better than a timestamp in a launcher, and answers the
/// question people actually have: was this recent?
pub fn relative_time(then_ms: i64, now_ms: i64) -> String {
    let seconds = ((now_ms - then_ms).max(0)) / 1000;
    match seconds {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", seconds / 60),
        3600..=86_399 => format!("{} 小时前", seconds / 3600),
        86_400..=2_591_999 => format!("{} 天前", seconds / 86_400),
        _ => format!("{} 个月前", seconds / 2_592_000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_moves_an_entry_to_the_front() {
        let mut recents = Recents::in_memory();
        recents.record(PageBody::Settings, 1000);
        recents.record(PageBody::Home, 2000);
        recents.record(PageBody::Settings, 3000);

        assert_eq!(recents.len(), 2, "the same page must not be duplicated");
        assert_eq!(recents.list()[0].body, PageBody::Settings);
        assert_eq!(recents.list()[0].count, 2);
    }

    #[test]
    fn the_list_is_capped() {
        let mut recents = Recents::in_memory();
        for i in 0..MAX_RECENTS as i64 + 5 {
            recents.record(PageBody::Settings, i);
        }
        assert_eq!(recents.len(), 1, "only one page type exists today");
    }

    #[test]
    fn entries_survive_a_round_trip() {
        let dir = std::env::temp_dir().join(format!("flint-recents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("recents.json");

        {
            let mut recents = Recents::load(&path);
            recents.record(PageBody::Settings, 1_700_000_000_000);
        }

        let reloaded = Recents::load(&path);
        assert_eq!(reloaded.len(), 1);
        assert_eq!(reloaded.list()[0].body, PageBody::Settings);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_misnamed_file_is_carried_over() {
        let dir = std::env::temp_dir().join(format!("flint-recents-legacy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let legacy = dir.join(LEGACY_FILE);
        std::fs::write(&legacy, r#"[{"body":"Settings","opened_ms":5,"count":1}]"#).unwrap();

        let path = path_in(&dir);
        assert_eq!(path, dir.join(FILE));
        assert!(!legacy.exists(), "the misnamed file is moved, not copied");
        assert_eq!(Recents::load(&path).len(), 1);

        // A current file is never touched, whatever else lies around.
        std::fs::write(&legacy, "[]").unwrap();
        std::fs::write(&path, "[]").unwrap();
        let _ = path_in(&dir);
        assert!(legacy.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_plugin_entries_are_skipped() {
        let dir = std::env::temp_dir().join(format!(
            "flint-recents-legacy-plugin-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("recents.json");
        std::fs::write(
            &path,
            r#"[{"body":{"Plugin":{"id":"dev.flint.jsonfmt"}},"opened_ms":9,"count":1},
                {"body":"Settings","opened_ms":5,"count":1}]"#,
        )
        .unwrap();
        let recents = Recents::load(&path);
        assert_eq!(recents.len(), 1);
        assert_eq!(recents.list()[0].body, PageBody::Settings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_file_yields_an_empty_list() {
        let dir = std::env::temp_dir().join(format!("flint-recents-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("recents.json");
        std::fs::write(&path, "not json").unwrap();

        assert!(Recents::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn relative_time_is_human() {
        let now = 1_700_000_000_000;
        assert_eq!(relative_time(now, now), "刚刚");
        assert_eq!(relative_time(now - 120_000, now), "2 分钟前");
        assert_eq!(relative_time(now - 7_200_000, now), "2 小时前");
        assert_eq!(relative_time(now - 3 * 86_400_000, now), "3 天前");
    }

    #[test]
    fn page_keys_round_trip() {
        for body in PageBody::host_pages() {
            assert_eq!(PageBody::from_key(&body.key()), Some(body.clone()));
        }
        assert_eq!(PageBody::from_key("nope"), None);
    }
}
