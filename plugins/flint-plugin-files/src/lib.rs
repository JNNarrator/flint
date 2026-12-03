//! Built-in file search plugin (L4).
//!
//! Reference implementation of `Provider`: it owns the index, answers queries
//! fast, and hands the host structured items. Everything it touches is
//! `fs.read`-risk - it cannot delete, move or execute anything.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use flint_core::{Kind, SlabIndex};
use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.files";

pub struct FilesPlugin {
    index: Arc<SlabIndex>,
}

impl FilesPlugin {
    pub fn new(index: Arc<SlabIndex>) -> Self {
        Self { index }
    }

    pub fn index(&self) -> &Arc<SlabIndex> {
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
        let _now = unix_now();
        let index = &self.index;

        index
            .search(&needle, limit)
            .into_iter()
            .map(|hit| {
                let path = index.path(hit.node);
                let name = index.name(hit.node);
                let kind = index.kind(hit.node);
                let path_text = path.display().to_string();

                let subtitle = match kind {
                    Kind::App => path_text.clone(),
                    Kind::Dir => format!("文件夹 · {path_text}"),
                    Kind::File => path_text.clone(),
                };
                let icon = match kind {
                    Kind::App => Icon::App {
                        path: path_text.clone(),
                    },
                    _ => Icon::File {
                        path: path_text.clone(),
                    },
                };

                let mut item = LauncherItem::new(stable_id(&path), name)
                    .subtitle(subtitle)
                    .icon(icon)
                    .path(path_text)
                    .source(PLUGIN_ID);
                item.score = hit.score;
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

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Deterministic id from the path, so selection and frecency stay stable
/// across reindexing without a side table.
fn stable_id(path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_core::SlabIndex;
    use std::path::Path;

    fn plugin() -> FilesPlugin {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "notes.md");
        index.push(dir, Kind::App, "Notes.app");
        index.push(dir, Kind::Dir, "notes-archive");
        FilesPlugin::new(Arc::new(index))
    }

    #[test]
    fn returns_items_with_actions_and_paths() {
        let items = plugin().query(&Query::new("note"), 10);
        assert_eq!(items.len(), 3);
        assert!(items.iter().all(|i| i.path.is_some()));
        assert!(items.iter().all(|i| i.primary_action().is_some()));
        assert!(items.iter().all(|i| i.score > 0.0));
    }

    #[test]
    fn apps_rank_above_files_on_equal_text() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "same");
        index.push(dir, Kind::App, "same.app");
        let items = FilesPlugin::new(Arc::new(index)).query(&Query::new("same"), 10);
        assert_eq!(items[0].title, "same.app");
    }

    #[test]
    fn empty_query_returns_nothing() {
        assert!(plugin().query(&Query::new("   "), 10).is_empty());
    }

    #[test]
    fn respects_limit() {
        assert_eq!(plugin().query(&Query::new("notes"), 1).len(), 1);
    }
}
