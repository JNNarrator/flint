//! Built-in file search plugin (L4).
//!
//! Reference implementation of `Provider`: it owns the index, answers queries
//! fast, describes items for the detail pane, and hands the host structured
//! data. Everything it touches is `fs.read`-risk - it cannot delete, move or
//! execute anything.

use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use flint_core::{Kind, SlabIndex};
use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Detail, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.files";

pub struct FilesPlugin {
    /// Shared with the index watcher, which applies filesystem changes in
    /// place. A read lock is held for the duration of one query (~0.3 ms), so a
    /// background write cannot stall typing.
    index: Arc<RwLock<SlabIndex>>,
}

impl FilesPlugin {
    pub fn new(index: Arc<RwLock<SlabIndex>>) -> Self {
        Self { index }
    }

    pub fn index(&self) -> &Arc<RwLock<SlabIndex>> {
        &self.index
    }

    /// Everything the detail pane shows for one item.
    ///
    /// All of it comes from a single `metadata` call, so this is cheap enough
    /// to run when the user opens the pane rather than ahead of time.
    fn describe(&self, item: &LauncherItem) -> Option<Detail> {
        let path = item.path.as_deref()?;
        let path = std::path::Path::new(path);
        let metadata = std::fs::metadata(path).ok();

        let mut detail = Detail::new(item.title.clone()).path(path.display().to_string());
        if let Some(parent) = path.parent() {
            detail = detail.subtitle(parent.display().to_string());
        }
        if let Some(metadata) = metadata.as_ref() {
            // A .app is a directory, but calling it one and reporting the
            // directory entry's size (a few hundred bytes) is worse than
            // saying nothing useful. Bundles are applications, and their real
            // size would mean walking the whole tree.
            let is_bundle = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"));
            detail = detail.field(
                "类型",
                match (is_bundle, metadata.is_dir()) {
                    (true, _) => "应用程序",
                    (false, true) => "文件夹",
                    (false, false) => "文件",
                },
            );
            if !metadata.is_dir() && metadata.len() > 0 {
                detail = detail.field("大小", human_size(metadata.len()));
            }
            if let Ok(modified) = metadata.modified() {
                let seconds = modified
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                detail = detail.field("修改时间", format_relative(seconds, unix_now()));
            }
            if metadata.permissions().readonly() {
                detail = detail.field("权限", "只读");
            }
        }
        detail = detail.field("路径", path.display().to_string());
        Some(
            detail
                .action(Action::primary("open", "打开", ActionKind::Open))
                .action(Action::secondary(
                    "reveal",
                    "在访达中显示",
                    ActionKind::Reveal,
                )),
        )
    }
}

impl Provider for FilesPlugin {
    fn id(&self) -> &'static str {
        PLUGIN_ID
    }

    fn display_name(&self) -> &'static str {
        "文件与应用"
    }

    fn keyword(&self) -> Option<&'static str> {
        Some("f")
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() {
            return Vec::new();
        }
        let index = self.index.read().unwrap_or_else(|e| e.into_inner());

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

    fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        self.describe(item)
    }
}

/// "3 天前" reads better than a timestamp in a launcher, and it answers what
/// people actually want to know: is this current or forgotten?
fn format_relative(then: i64, now: i64) -> String {
    let seconds = (now - then).max(0);
    match seconds {
        0..=59 => "刚刚".to_string(),
        60..=3599 => format!("{} 分钟前", seconds / 60),
        3600..=86_399 => format!("{} 小时前", seconds / 3600),
        86_400..=2_591_999 => format!("{} 天前", seconds / 86_400),
        2_592_000..=31_535_999 => format!("{} 个月前", seconds / 2_592_000),
        _ => format!("{} 年前", seconds / 31_536_000),
    }
}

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

/// Deterministic id from the path, so selection and frecency stay stable across
/// reindexing without a side table.
fn stable_id(path: &std::path::Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin() -> FilesPlugin {
        FilesPlugin::new(Arc::new(RwLock::new(SlabIndex::new())))
    }

    #[test]
    fn relative_time_is_human() {
        let now = 1_700_000_000;
        assert_eq!(format_relative(now, now), "刚刚");
        assert_eq!(format_relative(now - 120, now), "2 分钟前");
        assert_eq!(format_relative(now - 7200, now), "2 小时前");
        assert_eq!(format_relative(now - 86_400 * 3, now), "3 天前");
    }

    #[test]
    fn human_size_switches_units() {
        assert_eq!(human_size(0), "—");
        assert_eq!(human_size(999), "999 B");
        assert_eq!(human_size(2048), "2.0 KB");
    }

    #[test]
    fn detail_describes_a_real_file() {
        let dir = std::env::temp_dir().join("flint-detail-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.md");
        std::fs::write(&path, b"hello").unwrap();

        let mut item = LauncherItem::new(1, "notes.md");
        item.path = Some(path.display().to_string());
        let detail = plugin().describe(&item).expect("a real file must describe");
        assert_eq!(detail.title, "notes.md");
        assert!(detail.fields.iter().any(|f| f.label == "大小"));
        assert!(detail.fields.iter().any(|f| f.label == "修改时间"));
        assert!(!detail.actions.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn item_without_path_has_no_detail() {
        let item = LauncherItem::new(1, "nothing");
        assert!(plugin().describe(&item).is_none());
    }
}
