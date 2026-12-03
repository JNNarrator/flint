//! Built-in file search plugin (L4).
//!
//! This is the reference implementation of `Provider`: a plugin that owns an
//! index, answers queries fast, and hands the host structured items it can
//! render. Everything it does is `fs.read`-level risk — it cannot delete,
//! move, or execute anything.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flint_core::{EntryKind, FileIndex};
use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.files";

pub struct FilesPlugin {
    index: Arc<FileIndex>,
}

impl FilesPlugin {
    pub fn new(index: Arc<FileIndex>) -> Self {
        Self { index }
    }

    pub fn index(&self) -> &Arc<FileIndex> {
        &self.index
    }
}

impl Provider for FilesPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() {
            return Vec::new();
        }
        let now = unix_now();
        self.index
            .search(&needle, limit, now)
            .into_iter()
            .filter_map(|(i, score)| self.index.entry(i).map(|entry| (entry, score)))
            .map(|(entry, score)| {
                let subtitle = match entry.kind {
                    EntryKind::App => entry.path.display().to_string(),
                    EntryKind::Dir => format!("文件夹 · {}", entry.path.display()),
                    EntryKind::File => {
                        format!("{} · {}", human_size(entry.size), entry.path.display())
                    }
                };

                let icon = match entry.kind {
                    EntryKind::App => Icon::App {
                        path: entry.path.display().to_string(),
                    },
                    _ => Icon::File {
                        path: entry.path.display().to_string(),
                    },
                };

                let mut item = LauncherItem::new(stable_id(&entry.path), entry.name.clone())
                    .subtitle(subtitle)
                    .icon(icon)
                    .path(entry.path.display().to_string())
                    .source(PLUGIN_ID);

                item.score = score;
                item.actions
                    .push(Action::primary("open", "打开", ActionKind::Open));
                item.actions.push(Action::secondary(
                    "reveal",
                    "在访达中显示",
                    ActionKind::Reveal,
                ));
                item.actions.push(Action::secondary(
                    "copy-path",
                    "复制路径",
                    ActionKind::CopyPath,
                ));
                item
            })
            .collect()
    }
}

/// Size formatting lives in the plugin layer so a plugin can choose its own
/// presentation without pulling the platform crate into the protocol crate.
fn human_size(bytes: u64) -> String {
    if bytes == 0 {
        return "—".to_string();
    }
    let mut value = bytes as f64;
    let units = ["B", "KB", "MB", "GB", "TB"];
    let mut unit = 0;
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", units[unit])
    }
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Deterministic id derived from the path, so the UI can keep selection and
/// frecency stable across reindexing without a side table.
fn stable_id(path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_core::FileEntry;
    use std::path::PathBuf;

    fn entry(name: &str, kind: EntryKind) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            name_lower: name.to_lowercase(),
            path: PathBuf::from(format!("/tmp/{name}")),
            kind,
            size: 2048,
        }
    }

    fn plugin() -> FilesPlugin {
        FilesPlugin::new(Arc::new(FileIndex::new(
            vec![
                entry("notes.md", EntryKind::File),
                entry("Notes.app", EntryKind::App),
            ],
            0,
            1,
        )))
    }

    #[test]
    fn returns_ranked_items_with_actions() {
        let items = plugin().query(&Query::new("note"), 10);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Notes.app", "apps should outrank files");
        assert!(items[0].primary_action().is_some());
    }

    #[test]
    fn empty_query_returns_nothing() {
        assert!(plugin().query(&Query::new("   "), 10).is_empty());
    }

    #[test]
    fn respects_limit() {
        assert_eq!(plugin().query(&Query::new("n"), 1).len(), 1);
    }

    #[test]
    fn subtitle_reports_size_for_files() {
        let items = plugin().query(&Query::new("notes.md"), 10);
        assert_eq!(items.len(), 1);
        assert!(items[0].subtitle.as_ref().unwrap().contains("2.0 KB"));
    }
}
