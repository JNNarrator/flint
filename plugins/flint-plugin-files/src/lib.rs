//! Built-in file search plugin (L4).
//!
//! Reference implementation of `Provider`: it owns the index, answers queries
//! fast, describes items for the detail pane, and hands the host structured
//! data. Everything it touches is `fs.read`-risk - it cannot delete, move or
//! execute anything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use flint_core::{Dictionary, Hit, Kind, SlabIndex};
use flint_host::{FrecencyStore, Provider};
use flint_protocol::{Action, ActionKind, Detail, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.files";

pub struct FilesPlugin {
    /// Shared with the index watcher, which applies filesystem changes in
    /// place. A read lock is held for the duration of one query (~0.3 ms), so a
    /// background write cannot stall typing.
    index: Arc<RwLock<SlabIndex>>,
    /// What the user has opened before. Shared with the launcher window, which
    /// records an open at the moment it happens.
    frecency: Arc<Mutex<FrecencyStore>>,
    /// The word vocabulary of the index, for typo correction. Built off the
    /// query thread - only a search that finds nothing looks at it - and keyed
    /// by the index revision, so a watcher mutation rebuilds it.
    vocabulary: Arc<Mutex<Vocabulary>>,
}

/// The typo-correction vocabulary, in one of three states. `Building` is the
/// background pass: a query that arrives while it runs answers without
/// correction rather than waiting, and the next keystroke uses the result.
enum Vocabulary {
    None,
    Building(u64),
    Ready(u64, Arc<Dictionary>),
}

impl FilesPlugin {
    pub fn new(index: Arc<RwLock<SlabIndex>>, frecency: Arc<Mutex<FrecencyStore>>) -> Self {
        let plugin = Self {
            index,
            frecency,
            vocabulary: Arc::new(Mutex::new(Vocabulary::None)),
        };
        // Warm the vocabulary in the background right away. A scan of every
        // name is not a keystroke, so it must not sit on one; starting it at
        // construction means it is usually ready by the time the user types
        // something that finds nothing.
        plugin.spawn_vocabulary_build();
        plugin
    }

    pub fn index(&self) -> &Arc<RwLock<SlabIndex>> {
        &self.index
    }

    /// The word vocabulary of the index, for typo correction.
    ///
    /// Ready answers are returned; anything else starts a background build
    /// and answers `None`, so the query that arrives first is never blocked
    /// behind a scan of every name - the next keystroke uses the result. The
    /// build reads the index under its read lock, which the query thread also
    /// holds: concurrent reads, so neither waits for the other.
    fn vocabulary(&self, index: &SlabIndex) -> Option<Arc<Dictionary>> {
        let revision = index.revision();
        let cache = self.vocabulary.lock().unwrap_or_else(|e| e.into_inner());
        if let Vocabulary::Ready(cached, dictionary) = &*cache
            && *cached == revision
        {
            return Some(Arc::clone(dictionary));
        }
        drop(cache);
        // Stale (the watcher changed the index) or not built yet: rebuild in
        // the background and answer without correction this time.
        self.spawn_vocabulary_build();
        None
    }

    /// Build the vocabulary in the background, unless it is already built or
    /// already building for this revision.
    fn spawn_vocabulary_build(&self) {
        let mut cache = self.vocabulary.lock().unwrap_or_else(|e| e.into_inner());
        let revision = self.index.read().map(|index| index.revision()).unwrap_or(0);
        if let Vocabulary::Ready(cached, _) = &*cache
            && *cached == revision
        {
            return;
        }
        if let Vocabulary::Building(cached) = &*cache
            && *cached == revision
        {
            return;
        }
        *cache = Vocabulary::Building(revision);
        let index = Arc::clone(&self.index);
        let cache = Arc::clone(&self.vocabulary);
        std::thread::Builder::new()
            .name("flint-typo-vocabulary".into())
            .spawn(move || {
                let guard = index.read().unwrap_or_else(|e| e.into_inner());
                let built_at = guard.revision();
                let dictionary = Arc::new(Dictionary::new(
                    guard.all_names().iter().map(String::as_str),
                ));
                *cache.lock().unwrap_or_else(|e| e.into_inner()) =
                    Vocabulary::Ready(built_at, dictionary);
            })
            .map_err(|error| {
                tracing::warn!(
                    target: "flint",
                    %error,
                    "typo vocabulary thread failed to start"
                );
            })
            .ok();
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
        let raw = query.normalized();
        if raw.is_empty() {
            return Vec::new();
        }
        let mut filters = flint_core::query_syntax::parse(&raw);
        // A filter on its own ("kind:app") would mean walking the whole index,
        // since there is no term to search for. The list is name-driven, so a
        // term is required; the syntax narrows, it does not enumerate. A
        // `regex:` is the exception: it is a name pattern, so it can stand on
        // its own.
        // A `content:` term asks for text matching, which is the content
        // provider's job; this provider only has names, so it answers
        // nothing rather than pretending the content term was a word.
        if !filters.content.is_empty() {
            return Vec::new();
        }
        if filters.groups.is_empty() && filters.regexes.is_empty() && filters.globs.is_empty() {
            return Vec::new();
        }
        if !filters.path_prefixes.is_empty()
            && let Some(home) = home_dir()
        {
            filters.expand_home(&home);
        }

        let index = self.index.read().unwrap_or_else(|e| e.into_inner());
        // One clock read per query, and one lock: the table is tiny and only
        // read, so a poisoned lock just means "no history".
        let now = unix_now();
        // The UTC offset is only needed when a `modified:` window is present;
        // asking for it is a cheap syscall but no reason to pay it every
        // keystroke.
        let utc_offset = if filters.modified.is_some() {
            flint_platform::local_utc_offset_secs()
        } else {
            0
        };
        let frecency = self.frecency.lock().unwrap_or_else(|e| e.into_inner());
        // Compile the `regex:` filters once per query. An invalid pattern
        // matches nothing rather than everything: a typo in a pattern should
        // not turn a narrow query into the whole disk.
        let mut regexes: Vec<regex::Regex> = Vec::with_capacity(filters.regexes.len());
        for pattern in &filters.regexes {
            match regex::RegexBuilder::new(pattern)
                .case_insensitive(true)
                .size_limit(8 << 20)
                .build()
            {
                Ok(regex) => regexes.push(regex),
                Err(error) => {
                    tracing::warn!(
                        target: "flint",
                        %error,
                        %pattern,
                        "invalid regex in query"
                    );
                    return Vec::new();
                }
            }
        }

        // The words of the search, grouped into alternatives: every group
        // must match (outer AND), any word in a group may (inner OR). A query
        // without `|` is one group per word, which is the plain conjunction.
        let groups: Vec<Vec<&str>> = filters
            .groups
            .iter()
            .map(|group| group.iter().map(String::as_str).collect())
            .collect();
        let group_refs: Vec<&[&str]> = groups.iter().map(Vec::as_slice).collect();
        let flat_terms: Vec<&str> = groups.iter().flatten().copied().collect();
        let wants_metadata = filters.modified.is_some() || !filters.sizes.is_empty();
        // Name-side filters narrow the scan itself, before ranking and before
        // the limit cuts the list: asking the index for a fixed multiple of
        // `limit` and filtering afterwards lets the rejected matches push the
        // wanted ones off the end (`report ext:pdf` behind a thousand .txt).
        let accept = |node: u32| -> bool {
            let kind = index.kind(node);
            // A directory's size is 0 in `metadata_for`, so any `size:>` window
            // excludes it without a stat.
            if kind == Kind::Dir
                && filters
                    .sizes
                    .iter()
                    .any(|f| f.op == flint_core::query_syntax::CmpOp::Greater)
            {
                return false;
            }
            let name = index.name(node);
            if !regexes.is_empty() && !regexes.iter().all(|pattern| pattern.is_match(name)) {
                return false;
            }
            if !filters.globs.is_empty()
                && !filters
                    .globs
                    .iter()
                    .all(|glob| flint_core::query_syntax::glob_matches(glob, name))
            {
                return false;
            }
            if !filters.negated_globs.is_empty()
                && filters
                    .negated_globs
                    .iter()
                    .any(|glob| flint_core::query_syntax::glob_matches(glob, name))
            {
                return false;
            }
            filters.matches(kind, name, index.dir(node))
        };

        // The search, parameterized by the words: the metadata path stats the
        // ranked list instead of every candidate, so it is a loop, not a call.
        // Typo correction asks it a second time with replaced words.
        let search = |groups: &[&[&str]]| -> Vec<Hit> {
            if wants_metadata {
                let mut pool = limit.max(4096);
                let mut verdicts: HashMap<u32, bool> = HashMap::new();
                loop {
                    let ranked = index.search_groups(groups, pool, &accept);
                    let mut kept: Vec<Hit> = Vec::new();
                    for hit in &ranked {
                        let keep = match verdicts.get(&hit.node) {
                            Some(&verdict) => verdict,
                            None => {
                                let path = index.path(hit.node);
                                let (size, mtime) = metadata_for(&path);
                                let verdict =
                                    filters.matches_metadata(size, mtime, now as u64, utc_offset);
                                verdicts.insert(hit.node, verdict);
                                verdict
                            }
                        };
                        if keep {
                            kept.push(hit.clone());
                            if kept.len() >= limit {
                                break;
                            }
                        }
                    }
                    if kept.len() >= limit || ranked.len() < pool {
                        break kept;
                    }
                    pool = pool.saturating_mul(4);
                }
            } else {
                index.search_groups(groups, limit, &accept)
            }
        };

        // A `regex:` with no words needs its own path: there is no needle to
        // scan for, so the scan is every live name and the accept closure
        // (which checks the patterns) decides what survives.
        let mut hits = if group_refs.is_empty() {
            index.scan_all(limit, &accept)
        } else {
            search(&group_refs)
        };

        // Typo tolerance: only a search that finds nothing is examined. The
        // words that matched nothing are replaced by the words that exist and
        // are nearest to them, and the search runs again with those - a search
        // that already has results costs nothing for this (see
        // `docs/Anything借鉴清单.md` P0-3). Quoted phrases are left alone: the
        // user asked for those words verbatim, so silently changing them
        // would answer a question nobody asked.
        let mut correction_hint: Option<String> = None;
        // A search with more than eight words is not examined: the vocabulary
        // has too many candidates to correct reliably, and the query is
        // almost certainly not a single misspelling anyway.
        if hits.is_empty()
            && !flat_terms.is_empty()
            && flat_terms.len() <= 8
            && filters.phrases.is_empty()
        {
            let Some(vocabulary) = self.vocabulary(&index) else {
                // The vocabulary is still being built: answer without a
                // correction now, and the next keystroke can use it.
                return Vec::new();
            };
            let typed_words: Vec<String> = flat_terms.iter().map(|term| term.to_string()).collect();
            let corrections = flint_core::typo::correct_query(&typed_words, &vocabulary);
            if !corrections.is_empty() {
                // Replace inside the group structure so `a | b c` keeps its
                // shape: each group's words are corrected in place.
                let mut corrected: Vec<Vec<String>> = groups
                    .iter()
                    .map(|group| group.iter().map(|term| term.to_string()).collect())
                    .collect();
                for correction in &corrections {
                    if let Some(word) = correction.used.first() {
                        for group in corrected.iter_mut() {
                            for slot in group.iter_mut() {
                                if *slot == correction.typed {
                                    *slot = word.clone();
                                }
                            }
                        }
                    }
                }
                let corrected_groups: Vec<Vec<&str>> = corrected
                    .iter()
                    .map(|group| group.iter().map(String::as_str).collect())
                    .collect();
                let corrected_refs: Vec<&[&str]> =
                    corrected_groups.iter().map(Vec::as_slice).collect();
                let corrected_hits = search(&corrected_refs);
                if !corrected_hits.is_empty() {
                    let suggestion = corrections
                        .iter()
                        .filter_map(|correction| correction.used.first().cloned())
                        .collect::<Vec<String>>()
                        .join(" ");
                    correction_hint = Some(format!("你是不是想搜 {suggestion}"));
                    hits = corrected_hits;
                }
            }
        }

        let mut items: Vec<LauncherItem> = hits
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
                // A small nudge, never enough to outrank a better name match.
                item.score = hit.score + frecency.bonus(&path, now) + recency_bonus(&path, now);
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
                // The caption column carries the correction: the row exists
                // because a word was replaced, and the user should see that.
                if let Some(hint) = &correction_hint {
                    item.caption = Some(hint.clone());
                }
                item
            })
            .collect();
        // The history bonus is added after the index ranked, so re-sort: a
        // provider's own answer should already be in the order it wants shown.
        items.sort_by(|a, b| b.score.total_cmp(&a.score));
        items.truncate(limit);
        items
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

/// The home directory, for expanding `path:~/...` in a query.
fn home_dir() -> Option<String> {
    std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok()
        .filter(|home| !home.is_empty())
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Recently changed files rank a little higher among names that match about
/// equally well: about half a step of the name score for today's, fading out
/// after a year. A path that cannot be read (`metadata_for` gives it mtime 0)
/// gets nothing.
fn recency_bonus(path: &std::path::Path, now: i64) -> f32 {
    let (_, mtime) = metadata_for(path);
    if mtime == 0 {
        return 0.0;
    }
    let age = (now - mtime as i64).max(0);
    if age < 86_400 {
        24.0
    } else if age < 7 * 86_400 {
        18.0
    } else if age < 30 * 86_400 {
        12.0
    } else if age < 365 * 86_400 {
        6.0
    } else {
        0.0
    }
}

/// `(size, mtime)` from one `stat`. A path whose metadata cannot be read reads
/// as `(0, 0)`; a `modified:` window then does not match it, which is the honest
/// answer when we cannot confirm when it changed.
fn metadata_for(path: &std::path::Path) -> (u64, u64) {
    match std::fs::metadata(path) {
        Ok(md) => {
            let size = if md.is_dir() { 0 } else { md.len() };
            let mtime = md
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs())
                .unwrap_or(0);
            (size, mtime)
        }
        Err(_) => (0, 0),
    }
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
        plugin_with(Arc::new(RwLock::new(SlabIndex::new())))
    }

    fn plugin_with(index: Arc<RwLock<SlabIndex>>) -> FilesPlugin {
        let store = FrecencyStore::load(
            std::env::temp_dir().join(format!("flint-files-plugin-{}.json", std::process::id())),
        );
        FilesPlugin::new(index, Arc::new(Mutex::new(store)))
    }

    fn small_index() -> Arc<RwLock<SlabIndex>> {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            let apps = index.intern_dir(std::path::Path::new("/Applications"));
            index.push(docs, Kind::File, "notes.txt");
            index.push(docs, Kind::File, "report.pdf");
            index.push(docs, Kind::Dir, "notes-archive");
            index.push(apps, Kind::App, "Notes.app");
            index.finalize();
        }
        index
    }

    #[test]
    fn kind_narrows_a_query_to_applications() {
        let plugin = plugin_with(small_index());
        let items = plugin.query(&Query::new("notes kind:app"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Notes.app");
    }

    #[test]
    fn extension_and_path_narrow_together() {
        let plugin = plugin_with(small_index());
        let items = plugin.query(&Query::new("report .pdf path:/users/me/docs"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "report.pdf");

        let elsewhere = plugin.query(&Query::new("report .pdf path:/users/other"), 10);
        assert!(elsewhere.is_empty());
    }

    #[test]
    fn a_filter_without_a_term_lists_nothing() {
        // Enumerating "all apps" would need a full index walk; the syntax
        // narrows a search, it does not replace one.
        let plugin = plugin_with(small_index());
        assert!(plugin.query(&Query::new("kind:app"), 10).is_empty());
    }

    #[test]
    fn a_glob_matches_names_by_pattern() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "report-2024.pdf");
            index.push(docs, Kind::File, "report-2023.txt");
            index.finalize();
        }
        let plugin = plugin_with(index);

        let items = plugin.query(&Query::new("*.pdf"), 10);
        assert_eq!(items.len(), 1, "only the .pdf name matches");
        assert_eq!(items[0].title, "report-2024.pdf");

        // A plain word still ANDs with the glob.
        let items = plugin.query(&Query::new("2023 *.pdf"), 10);
        assert!(items.is_empty(), "2023 and *.pdf never co-occur");

        // A negated glob excludes.
        let items = plugin.query(&Query::new("*.pdf -*2024*"), 10);
        assert!(items.is_empty());
    }

    #[test]
    fn content_terms_are_not_answerable_by_names() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "invoice.md");
            index.finalize();
        }
        let plugin = plugin_with(index);
        assert!(plugin.query(&Query::new("content:invoice"), 10).is_empty());
    }

    #[test]
    fn a_bar_searches_either_word_and_the_rest_still_and() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "report-2024.txt");
            index.push(docs, Kind::File, "invoice-2024.txt");
            index.push(docs, Kind::File, "report-2023.txt");
            index.finalize();
        }
        let plugin = plugin_with(index);

        // `report | invoice 2024` is (report or invoice) and 2024.
        let items = plugin.query(&Query::new("report | invoice 2024"), 10);
        let titles: Vec<&str> = items.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(titles.len(), 2);
        assert!(titles.contains(&"report-2024.txt"));
        assert!(titles.contains(&"invoice-2024.txt"));
        assert!(!titles.contains(&"report-2023.txt"));
    }

    #[test]
    fn a_regex_pattern_narrows_by_name_and_can_stand_alone() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "IMG_0042.jpg");
            index.push(docs, Kind::File, "IMG_note.jpg");
            index.push(docs, Kind::File, "readme.md");
            index.finalize();
        }
        let plugin = plugin_with(index);

        // On its own: no word to scan for, every live name is walked.
        let items = plugin.query(&Query::new("regex:^IMG_\\d+"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "IMG_0042.jpg");

        // With a word: the pattern narrows what the word found.
        let both = plugin.query(&Query::new("img regex:^IMG_\\d+"), 10);
        assert_eq!(both.len(), 1);

        // An invalid pattern matches nothing rather than everything.
        assert!(plugin.query(&Query::new("regex:("), 10).is_empty());
    }

    #[test]
    fn one_word_may_match_the_folder_and_another_the_name() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let taxes = index.intern_dir(std::path::Path::new("/Users/me/Taxes"));
            let docs = index.intern_dir(std::path::Path::new("/Users/me/Docs"));
            index.push(taxes, Kind::File, "return-2023.pdf");
            index.push(taxes, Kind::File, "budget.xlsx");
            index.push(docs, Kind::File, "2023 plan.md");
            index.finalize();
        }
        let plugin = plugin_with(index);
        let items = plugin.query(&Query::new("taxes 2023"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "return-2023.pdf");
    }

    #[test]
    fn a_misspelling_is_corrected_and_marked() {
        // Nothing matches "recieve"; the vocabulary holds "receive", so the
        // answer is the corrected search, and the row says why.
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "receive.md");
            index.finalize();
        }
        let plugin = plugin_with(index);
        // The vocabulary is built on a background thread, so poll until it is
        // ready; for this small index the build is microseconds.
        let mut items = plugin.query(&Query::new("recieve"), 10);
        for _ in 0..200 {
            if !items.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            items = plugin.query(&Query::new("recieve"), 10);
        }
        assert_eq!(items.len(), 1, "the corrected word should find receive.md");
        assert_eq!(items[0].title, "receive.md");
        assert!(
            items[0].caption.as_deref().is_some_and(|c| !c.is_empty()),
            "a corrected row says what was corrected"
        );
    }

    #[test]
    fn a_query_with_results_is_never_corrected() {
        // `recieve` exists as a real name, so the search is not empty and the
        // word stays exactly as typed - correction is only for searches that
        // find nothing.
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let docs = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(docs, Kind::File, "recieve.txt");
            index.finalize();
        }
        let plugin = plugin_with(index);
        let items = plugin.query(&Query::new("recieve"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "recieve.txt");
        assert!(items[0].caption.is_none(), "a matched word is left alone");
    }

    #[test]
    fn a_recently_changed_file_gets_a_small_bonus() {
        let dir = std::env::temp_dir().join(format!(
            "flint-recency-{}-{}",
            std::process::id(),
            unix_now()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fresh.txt");
        std::fs::write(&path, b"hello").unwrap();

        let now = unix_now();
        assert_eq!(recency_bonus(&path, now), 24.0);
        assert_eq!(recency_bonus(&path, now + 3 * 86_400), 18.0);
        assert_eq!(recency_bonus(&path, now + 20 * 86_400), 12.0);
        assert_eq!(recency_bonus(&path, now + 100 * 86_400), 6.0);
        assert_eq!(recency_bonus(&path, now + 400 * 86_400), 0.0);
        // A path that does not exist gets nothing rather than a guess.
        assert_eq!(recency_bonus(&dir.join("gone.txt"), now), 0.0);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_selective_filter_is_not_starved_by_earlier_hits() {
        // A thousand matches the filter rejects, five it keeps, and a limit
        // far below the thousand: filtering after ranking would show none.
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let dir = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            for i in 0..1_000 {
                index.push(dir, Kind::File, &format!("report-{i:04}.txt"));
            }
            for i in 0..5 {
                index.push(dir, Kind::File, &format!("report-{i:04}.pdf"));
            }
            index.finalize();
        }
        let plugin = plugin_with(index);
        let items = plugin.query(&Query::new("report ext:pdf"), 10);
        assert_eq!(items.len(), 5, "every pdf survives the 1000 txt hits");
        assert!(items.iter().all(|item| item.title.ends_with(".pdf")));

        // And the limit still cuts the filtered list, not before it.
        let two = plugin.query(&Query::new("report ext:pdf"), 2);
        assert_eq!(two.len(), 2);
    }

    #[test]
    fn a_size_filter_is_applied_before_the_limit() {
        let dir = std::env::temp_dir().join(format!(
            "flint-size-filter-{}-{}",
            std::process::id(),
            unix_now()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let dir_id = index.intern_dir(&dir);
            for i in 0..20 {
                let name = format!("note-{i:02}.txt");
                std::fs::write(dir.join(&name), b"small").unwrap();
                index.push(dir_id, Kind::File, &name);
            }
            let big = "note-big.txt";
            std::fs::write(dir.join(big), vec![b'x'; 4096]).unwrap();
            index.push(dir_id, Kind::File, big);
            index.finalize();
        }
        let plugin = plugin_with(index);
        let items = plugin.query(&Query::new("note size:>1kb"), 5);
        assert_eq!(items.len(), 1, "only the big file is over 1kb");
        assert_eq!(items[0].title, "note-big.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_opened_before_wins_a_tie() {
        let index = Arc::new(RwLock::new(SlabIndex::new()));
        {
            let mut index = index.write().unwrap();
            let dir = index.intern_dir(std::path::Path::new("/Users/me/docs"));
            index.push(dir, Kind::File, "alpha-1.txt");
            index.push(dir, Kind::File, "alpha-2.txt");
            index.finalize();
        }
        let plugin = plugin_with(index);
        // Build the key the way the index does (`dir.join(name)`), so the
        // separator is whatever this platform uses: a hard-coded
        // "/Users/me/docs/alpha-2.txt" never equals the joined path on
        // Windows, and the tie then looks unbroken.
        let target = std::path::Path::new("/Users/me/docs").join("alpha-2.txt");
        plugin.frecency.lock().unwrap().touch(&target, unix_now());
        let expected = target.display().to_string();

        let items = plugin.query(&Query::new("alpha"), 10);
        assert_eq!(items.len(), 2);
        assert_eq!(
            items[0].path.as_deref(),
            Some(expected.as_str()),
            "the opened file breaks the tie"
        );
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
