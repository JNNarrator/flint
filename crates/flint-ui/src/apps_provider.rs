//! Store (UWP) apps as a provider.
//!
//! The file index cannot see these: a packaged app has no launchable file on
//! disk - `C:\Program Files\WindowsApps\...` is ACL-locked and the executable
//! inside it is not what a user opens. Windows lists them in `shell:AppsFolder`
//! under the name it shows in the Start Menu, and opens one by its
//! *AppUserModelId*. So the item's `path` is `shell:AppsFolder\<aumid>`, which
//! the platform layer launches as such, and nothing else in the host has to
//! know that this one row is not a file.
//!
//! The list is filled on a thread of its own: the shell takes tens of
//! milliseconds to answer, and that must not happen on the first keystroke.

use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use flint_host::{FrecencyStore, Provider};
use flint_platform::StoreApp;
use flint_protocol::{Action, ActionKind, Detail, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.store-apps";

/// The prefix that marks a path as an app id rather than a file.
pub const APPS_FOLDER: &str = r"shell:AppsFolder\";

/// An app row ranks above a file with the same name: it is a thing to launch,
/// not a document to open, and there is exactly one of it.
const APP_BONUS: f32 = 30.0;
/// A hit on a transliteration is a weaker signal than a hit on the name.
const ALIAS_PENALTY: f32 = 40.0;

/// One app, with what a keystroke needs already computed.
struct Entry {
    app: StoreApp,
    /// Lowercased once: matching runs on every keystroke, for every app.
    lower: String,
    /// Pinyin spellings, so `jisuanqi` finds `计算器`.
    aliases: Vec<String>,
}

impl Entry {
    fn new(app: StoreApp) -> Self {
        let lower = app.name.to_lowercase();
        let aliases = flint_platform::pinyin_aliases(&app.name);
        Self {
            app,
            lower,
            aliases,
        }
    }

    /// What the shell opens this app with.
    fn path(&self) -> String {
        format!("{APPS_FOLDER}{}", self.app.aumid)
    }

    /// Best score for one keystroke, or `None` when nothing matches.
    fn score(&self, needle: &str) -> Option<f32> {
        if let Some(score) = flint_core::ranking::fuzzy_score_ci(&self.lower, needle) {
            return Some(score as f32 + APP_BONUS);
        }
        self.aliases
            .iter()
            .filter_map(|alias| flint_core::ranking::fuzzy_score_ci(alias, needle))
            .max()
            .map(|score| score as f32 + APP_BONUS - ALIAS_PENALTY)
    }
}

pub struct AppsProvider {
    entries: Arc<RwLock<Vec<Entry>>>,
    /// Opening an app raises it the way opening a file does; the same store,
    /// so "the thing I use most" means the same in both lists.
    frecency: Option<Arc<Mutex<FrecencyStore>>>,
}

impl AppsProvider {
    /// Start empty and fill in the background.
    pub fn new(frecency: Arc<Mutex<FrecencyStore>>) -> Self {
        let entries: Arc<RwLock<Vec<Entry>>> = Arc::new(RwLock::new(Vec::new()));
        let fill = Arc::clone(&entries);
        let spawned = std::thread::Builder::new()
            .name("flint-store-apps".into())
            .spawn(move || {
                let apps = flint_platform::store_apps();
                tracing::info!(target: "flint", apps = apps.len(), "store apps loaded");
                let ready: Vec<Entry> = apps.into_iter().map(Entry::new).collect();
                *fill
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()) = ready;
            });
        if let Err(error) = spawned {
            tracing::warn!(target: "flint", %error, "could not start the store app loader");
        }
        Self {
            entries,
            frecency: Some(frecency),
        }
    }

    /// A provider over a fixed list, for tests and for a caller that already
    /// has the answer.
    pub fn with_apps(apps: Vec<StoreApp>) -> Self {
        Self {
            entries: Arc::new(RwLock::new(apps.into_iter().map(Entry::new).collect())),
            frecency: None,
        }
    }
}

impl Provider for AppsProvider {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn display_name(&self) -> &str {
        "Windows 应用"
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let entries = self
            .entries
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = unix_now();
        let history = self.frecency.as_ref().map(|store| {
            store
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        });
        let mut hits: Vec<(f32, usize)> = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let mut score = entry.score(&needle)?;
                if let Some(history) = &history {
                    score += history.bonus(Path::new(&entry.path()), now);
                }
                Some((score, index))
            })
            .collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0));
        hits.truncate(limit);
        hits.into_iter()
            .map(|(score, index)| {
                let entry = &entries[index];
                let mut item = LauncherItem::new(index as u64, entry.app.name.clone())
                    .subtitle("商店应用")
                    .path(entry.path())
                    .icon(Icon::Symbol { name: "app".into() })
                    .source(PLUGIN_ID);
                item.score = score;
                // Nothing to reveal and nothing to copy: the row is an id the
                // shell knows, not a place on disk.
                item.actions
                    .push(Action::primary("open", "打开", ActionKind::Open));
                item
            })
            .collect()
    }

    fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        let path = item.path.clone()?;
        let aumid = path.strip_prefix(APPS_FOLDER)?.to_string();
        Some(
            Detail::new(item.title.clone())
                .subtitle("商店应用 · 由 Windows 启动")
                // The pane resolves the icon from this path, the same one the
                // row already asked for - so it is usually a cache hit.
                .path(path)
                .field("应用标识", aumid)
                .action(Action::primary("open", "打开", ActionKind::Open)),
        )
    }
}

/// Seconds since the epoch, the unit the history is kept in.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, aumid: &str) -> StoreApp {
        StoreApp {
            name: name.into(),
            aumid: aumid.into(),
        }
    }

    fn provider() -> AppsProvider {
        AppsProvider::with_apps(vec![
            app("计算器", "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"),
            app("照片", "Microsoft.Windows.Photos_8wekyb3d8bbwe!App"),
            app(
                "Windows 安全中心",
                "Microsoft.SecHealthUI_8wekyb3d8bbwe!SecHealthUI",
            ),
        ])
    }

    fn titles(text: &str) -> Vec<String> {
        provider()
            .query(&Query::new(text), 10)
            .into_iter()
            .map(|item| item.title)
            .collect()
    }

    #[test]
    fn a_name_is_found_by_its_first_characters() {
        assert_eq!(titles("计算"), vec!["计算器"]);
        assert_eq!(titles("照片"), vec!["照片"]);
    }

    #[test]
    fn an_empty_query_lists_nothing() {
        // The empty query belongs to the recent items, not to every app on
        // the machine.
        assert!(titles("").is_empty());
        assert!(titles("   ").is_empty());
    }

    #[test]
    fn a_chinese_name_is_reachable_from_an_ascii_keyboard() {
        // `jisuanqi` is how 计算器 is typed without an IME.
        assert_eq!(titles("jisuanqi"), vec!["计算器"]);
    }

    #[test]
    fn the_row_carries_the_id_the_shell_opens() {
        let item = provider().query(&Query::new("计算器"), 1).pop().unwrap();
        assert_eq!(
            item.path.as_deref(),
            Some(r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App")
        );
        // An app has one action: open it. There is nothing to reveal.
        assert_eq!(item.actions.len(), 1);
        assert_eq!(item.actions[0].kind, ActionKind::Open);
    }

    #[test]
    fn a_prefix_beats_a_match_in_the_middle() {
        let provider =
            AppsProvider::with_apps(vec![app("我的照片", "A_1!App"), app("照片", "B_2!App")]);
        let titles: Vec<String> = provider
            .query(&Query::new("照片"), 10)
            .into_iter()
            .map(|item| item.title)
            .collect();
        assert_eq!(titles, vec!["照片", "我的照片"]);
    }

    #[test]
    fn an_app_opened_before_wins_a_tie() {
        // Two names that score the same; the one that was opened moves up.
        let apps = vec![app("相册", "A_1!App"), app("相机", "B_2!App")];
        let history_path =
            std::env::temp_dir().join(format!("flint-apps-frecency-{}.json", std::process::id()));
        let _ = std::fs::remove_file(&history_path);
        let frecency = Arc::new(Mutex::new(FrecencyStore::load(history_path)));
        let provider = AppsProvider {
            entries: Arc::new(RwLock::new(apps.into_iter().map(Entry::new).collect())),
            frecency: Some(Arc::clone(&frecency)),
        };
        let before: Vec<String> = provider
            .query(&Query::new("相"), 10)
            .into_iter()
            .map(|item| item.title)
            .collect();
        assert_eq!(before.len(), 2);

        // Open the loser.
        let opened = before.last().unwrap().clone();
        let path = provider
            .query(&Query::new("相"), 10)
            .into_iter()
            .find(|item| item.title == opened)
            .and_then(|item| item.path)
            .unwrap();
        frecency.lock().unwrap().touch(Path::new(&path), unix_now());

        let after = provider
            .query(&Query::new("相"), 10)
            .into_iter()
            .next()
            .unwrap();
        assert_eq!(after.title, opened, "the opened app breaks the tie");
    }

    #[test]
    fn the_detail_shows_the_app_id() {
        let item = provider().query(&Query::new("照片"), 1).pop().unwrap();
        let detail = provider().detail(&item).unwrap();
        assert_eq!(detail.title, "照片");
        assert!(detail.fields.iter().any(|field| field.value.contains('!')));
    }

    #[test]
    fn a_file_path_is_not_a_store_app_row() {
        // Only a path this provider produced has a detail; a file's path must
        // not be read as an app id.
        let mut item = LauncherItem::new(1, "notes.md");
        item.path = Some(r"C:\notes.md".into());
        assert!(provider().detail(&item).is_none());
    }
}
