//! Built-in content search: text, code and Markdown.
//!
//! Names answer "where is it"; content answers "which file said this". The two
//! are different jobs, so this is a separate provider with its own index and
//! its own keyword (`c invoice`). It deliberately does **not** join global
//! queries: scanning a library costs milliseconds per keystroke, and the
//! global list is for names. That also guarantees content can never push a
//! name result out of the top rows.
//!
//! # Scope
//!
//! Text-like files under the usual document folders, at most 1 MB each, at
//! most 16 MB in total. Larger files, binaries, dotfiles and cloud
//! placeholders are skipped rather than downloaded or half-indexed. The index
//! lives in memory and is rebuilt at startup and every ten minutes; a real
//! on-disk index (and PDF / Office extraction) is a later step.
//!
//! # Privacy
//!
//! Only the file's own folder is read, nothing leaves the machine, and the
//! index is dropped with the process.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Detail, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.content";

/// One file bigger than this is not what a launcher's content search is for.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
/// Total text held in memory. Beyond this the index stops, keeping startup and
/// RSS bounded; the newest files are not specially favoured, so raise it
/// deliberately rather than by accident.
const MAX_TOTAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_DOCS: usize = 20_000;
const MAX_DEPTH: usize = 8;
const REINDEX_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// Extensions whose contents are worth reading. A whitelist, not a blacklist:
/// the cost of guessing wrong on a binary is a wasted read and a garbled
/// snippet, and the list is short enough to keep honest.
const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "text", "md", "markdown", "rst", "org", "tex", "log", "csv", "tsv", "json", "jsonl",
    "toml", "yaml", "yml", "ini", "cfg", "conf", "xml", "html", "htm", "css", "scss", "less", "rs",
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "swift", "c", "h", "cc",
    "cpp", "hpp", "cs", "rb", "php", "lua", "sh", "bash", "zsh", "fish", "sql", "pl", "r",
];

/// Directory names that never contain a document worth reading, and are big
/// enough to swamp the budget.
const NOISE_DIRS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    ".cache",
    ".venv",
    "venv",
    "__pycache__",
    "node_modules",
    "target",
    "build",
    "dist",
    "Library",
];

/// macOS `SF_DATALESS`: the file is a cloud placeholder, not local data.
#[cfg(target_os = "macos")]
const SF_DATALESS: u32 = 0x4000_0000;
/// Windows `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS`.
#[cfg(target_os = "windows")]
const RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

struct Doc {
    path: PathBuf,
    name: String,
    lower_name: String,
    /// Original text, for snippets and the detail pane.
    text: String,
    /// Same length as `text`: folding only touches ASCII, so a byte offset in
    /// one is a byte offset in the other.
    lower: String,
    size: u64,
    modified: i64,
}

/// What one content query found.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub score: f32,
    pub snippet: String,
    index: usize,
}

#[derive(Default)]
pub struct ContentIndex {
    docs: Vec<Doc>,
}

impl ContentIndex {
    /// Read every text-like file under `roots`, within the budget.
    pub fn build(roots: &[PathBuf]) -> Self {
        let mut docs: Vec<Doc> = Vec::new();
        let mut budget = MAX_TOTAL_BYTES;

        for root in roots {
            if !root.is_dir() {
                continue;
            }
            let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
            while let Some((dir, depth)) = stack.pop() {
                if docs.len() >= MAX_DOCS || budget == 0 {
                    break;
                }
                let Ok(read) = std::fs::read_dir(&dir) else {
                    continue;
                };
                for entry in read.flatten() {
                    if docs.len() >= MAX_DOCS || budget == 0 {
                        break;
                    }
                    let Ok(file_type) = entry.file_type() else {
                        continue;
                    };
                    if file_type.is_symlink() {
                        continue;
                    }
                    let path = entry.path();
                    let Some(name) = path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    // Dotfiles are configuration and secrets far more often
                    // than they are documents.
                    if name.starts_with('.') {
                        continue;
                    }

                    if file_type.is_dir() {
                        if depth < MAX_DEPTH && !NOISE_DIRS.contains(&name.as_str()) {
                            stack.push((path, depth + 1));
                        }
                        continue;
                    }
                    if !has_text_extension(&name) {
                        continue;
                    }

                    let Ok(metadata) = entry.metadata() else {
                        continue;
                    };
                    let size = metadata.len();
                    if size == 0 || size > MAX_FILE_BYTES || size as usize > budget {
                        continue;
                    }
                    if is_placeholder(&metadata) {
                        // Reading it would make the cloud provider download
                        // the file. Content search is never a reason to do
                        // that.
                        continue;
                    }
                    let Ok(bytes) = std::fs::read(&path) else {
                        continue;
                    };
                    if bytes.iter().take(4096).any(|byte| *byte == 0) {
                        continue;
                    }
                    let Ok(text) = String::from_utf8(bytes) else {
                        continue;
                    };

                    budget = budget.saturating_sub(text.len());
                    let lower = text.to_ascii_lowercase();
                    docs.push(Doc {
                        path,
                        lower_name: name.to_ascii_lowercase(),
                        name,
                        modified: modified_seconds(&metadata),
                        size,
                        text,
                        lower,
                    });
                }
            }
        }

        Self { docs }
    }

    pub fn len(&self) -> usize {
        self.docs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.is_empty()
    }

    /// Rank documents by how well they answer `needle`.
    ///
    /// A name hit is worth three content hits: the file someone named "invoice
    /// rules" is a better answer than one that mentions invoices once.
    pub fn search(&self, needle: &str, limit: usize) -> Vec<SearchHit> {
        let needle = needle.trim().to_ascii_lowercase();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }

        let mut hits: Vec<SearchHit> = Vec::new();
        for (index, doc) in self.docs.iter().enumerate() {
            let name_hit = doc.lower_name.contains(&needle);
            // Count a few occurrences to break ties; finding all of them in a
            // megabyte-sized file buys nothing.
            let matches = memchr::memmem::find_iter(doc.lower.as_bytes(), needle.as_bytes())
                .take(4)
                .count();
            if matches == 0 && !name_hit {
                continue;
            }
            let base = if name_hit { 60.0 } else { 20.0 };
            hits.push(SearchHit {
                score: base + matches as f32 * 4.0,
                snippet: snippet(&doc.text, &doc.lower, &needle),
                index,
            });
        }

        hits.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.index.cmp(&b.index))
        });
        hits.truncate(limit);
        hits
    }

    fn doc(&self, path: &Path) -> Option<&Doc> {
        self.docs.iter().find(|doc| doc.path == path)
    }
}

pub struct ContentPlugin {
    index: Arc<RwLock<ContentIndex>>,
}

impl ContentPlugin {
    /// Start indexing in the background, then re-index periodically.
    pub fn new(roots: Vec<PathBuf>) -> Self {
        let index = Arc::new(RwLock::new(ContentIndex::default()));
        spawn_indexer(index.clone(), roots);
        Self { index }
    }

    /// A plugin over an index the caller built. Used by tests, and by any
    /// future caller that wants to control when indexing happens.
    pub fn from_index(index: Arc<RwLock<ContentIndex>>) -> Self {
        Self { index }
    }

    /// The folders a content search reads by default.
    pub fn default_roots() -> Vec<PathBuf> {
        let Some(home) = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
        else {
            return Vec::new();
        };
        ["Documents", "Desktop", "Downloads"]
            .iter()
            .map(|name| home.join(name))
            .filter(|path| path.is_dir())
            .collect()
    }

    fn describe(&self, item: &LauncherItem) -> Option<Detail> {
        let path = item.path.as_deref()?;
        let index = self.index.read().unwrap_or_else(|error| error.into_inner());
        let doc = index.doc(Path::new(path))?;

        let mut detail = Detail::new(item.title.clone()).path(path);
        if let Some(parent) = Path::new(path).parent() {
            detail = detail.subtitle(parent.display().to_string());
        }
        detail = detail
            .field("类型", "文本")
            .field("大小", human_size(doc.size))
            .field("修改时间", format_relative(doc.modified, unix_now()));
        let preview = preview(&doc.text);
        if !preview.is_empty() {
            detail = detail.field("内容", preview);
        }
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

impl Provider for ContentPlugin {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn display_name(&self) -> &str {
        "文件内容"
    }

    fn keyword(&self) -> Option<&str> {
        Some("c")
    }

    fn unscoped(&self) -> bool {
        // See the module comment: a keystroke must not pay for a library scan.
        false
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        let index = self.index.read().unwrap_or_else(|error| error.into_inner());
        index
            .search(&needle, limit)
            .into_iter()
            .map(|hit| {
                let doc = &index.docs[hit.index];
                let path_text = doc.path.display().to_string();
                let mut item = LauncherItem::new(stable_id(&doc.path), &doc.name)
                    .subtitle(hit.snippet)
                    .caption("内容")
                    .icon(Icon::File {
                        path: path_text.clone(),
                    })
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
                item
            })
            .collect()
    }

    fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        self.describe(item)
    }
}

fn spawn_indexer(index: Arc<RwLock<ContentIndex>>, roots: Vec<PathBuf>) {
    if roots.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("flint-content-index".into())
        .spawn(move || {
            loop {
                let built = ContentIndex::build(&roots);
                tracing::info!(
                    target: "flint::content",
                    docs = built.len(),
                    "content index rebuilt"
                );
                *index.write().unwrap_or_else(|error| error.into_inner()) = built;
                std::thread::sleep(REINDEX_INTERVAL);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(target: "flint::content", %error, "content indexer did not start");
    }
}

fn has_text_extension(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        TEXT_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str())
    })
}

#[cfg(target_os = "macos")]
fn is_placeholder(metadata: &std::fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;
    placeholder_from_flags(metadata.st_flags())
}

#[cfg(target_os = "windows")]
fn is_placeholder(metadata: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    placeholder_from_flags(metadata.file_attributes())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn is_placeholder(_metadata: &std::fs::Metadata) -> bool {
    false
}

/// Split out so the rule is testable without a cloud provider.
#[cfg(target_os = "macos")]
fn placeholder_from_flags(flags: u32) -> bool {
    flags & SF_DATALESS != 0
}

#[cfg(target_os = "windows")]
fn placeholder_from_flags(flags: u32) -> bool {
    flags & RECALL_ON_DATA_ACCESS != 0
}

/// A short window around the first hit, on character boundaries.
fn snippet(text: &str, lower: &str, needle: &str) -> String {
    let Some(position) = memchr::memmem::find(lower.as_bytes(), needle.as_bytes()) else {
        return clean(&text.chars().take(120).collect::<String>());
    };
    let start = floor_boundary(text, position.saturating_sub(40));
    let end = ceil_boundary(text, (position + needle.len() + 80).min(text.len()));
    clean(&text[start..end])
}

fn floor_boundary(text: &str, mut index: usize) -> usize {
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_boundary(text: &str, mut index: usize) -> usize {
    while index < text.len() && !text.is_char_boundary(index) {
        index += 1;
    }
    index.min(text.len())
}

fn clean(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn preview(text: &str) -> String {
    let cleaned = clean(text);
    if cleaned.chars().count() <= 400 {
        return cleaned;
    }
    let mut shortened: String = cleaned.chars().take(400).collect();
    shortened.push('…');
    shortened
}

fn human_size(bytes: u64) -> String {
    let mut value = bytes as f64;
    let units = ["B", "KB", "MB", "GB"];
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

fn modified_seconds(metadata: &std::fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

/// Deterministic id from the path, so selection and frecency stay stable.
fn stable_id(path: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("flint-content-{}-{name}", std::process::id()))
    }

    fn index_with(name: &str, files: &[(&str, &str)]) -> ContentIndex {
        let dir = temp(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, text) in files {
            let path = dir.join(name);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            std::fs::write(&path, text).unwrap();
        }
        let index = ContentIndex::build(std::slice::from_ref(&dir));
        let _ = std::fs::remove_dir_all(&dir);
        index
    }

    #[test]
    fn a_phrase_in_the_body_is_found() {
        let index = index_with(
            "phrase",
            &[
                ("notes.md", "the quarterly report is late"),
                ("other.md", "nothing to see"),
            ],
        );
        let hits = index.search("quarterly", 10);
        assert_eq!(hits.len(), 1);
        assert!(hits[0].snippet.contains("quarterly report"));
    }

    #[test]
    fn a_name_match_outranks_a_body_match() {
        let index = index_with(
            "rank",
            &[
                ("budget.md", "numbers"),
                ("notes.md", "budget notes budget notes"),
            ],
        );
        let hits = index.search("budget", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(index.docs[hits[0].index].name, "budget.md");
    }

    #[test]
    fn binaries_and_dotfiles_are_skipped() {
        let dir = temp("skip");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ok.txt"), "hello").unwrap();
        std::fs::write(dir.join("blob.txt"), [0u8, 1, 2, 3]).unwrap();
        std::fs::write(dir.join(".secret.txt"), "hello").unwrap();
        std::fs::write(dir.join("node_modules").join("x.txt"), "hello").ok();

        let index = ContentIndex::build(std::slice::from_ref(&dir));
        assert_eq!(index.len(), 1, "only the real text file is indexed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_large_file_is_skipped() {
        let dir = temp("large");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let big = "x".repeat(MAX_FILE_BYTES as usize + 1);
        std::fs::write(dir.join("big.txt"), &big).unwrap();
        std::fs::write(dir.join("small.txt"), "small").unwrap();

        let index = ContentIndex::build(std::slice::from_ref(&dir));
        assert_eq!(index.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(any(target_os = "macos", target_os = "windows"))]
    #[test]
    fn a_cloud_placeholder_is_not_indexed() {
        #[cfg(target_os = "macos")]
        let flag = SF_DATALESS;
        #[cfg(target_os = "windows")]
        let flag = RECALL_ON_DATA_ACCESS;
        assert!(placeholder_from_flags(flag));
        assert!(!placeholder_from_flags(0));
    }

    #[test]
    fn snippets_stay_on_character_boundaries() {
        let text = "前文 微信 后文";
        let lower = text.to_ascii_lowercase();
        let snippet = snippet(text, &lower, "微信");
        assert!(snippet.contains("微信"));
    }

    #[test]
    fn an_empty_index_answers_nothing() {
        let index = ContentIndex::default();
        assert!(index.search("anything", 10).is_empty());
        assert!(index.is_empty());
    }

    #[test]
    fn the_query_returns_items_with_a_content_caption() {
        let dir = temp("items");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("invoice.md"), "total due").unwrap();
        let index = ContentIndex::build(std::slice::from_ref(&dir));
        let plugin = ContentPlugin::from_index(Arc::new(RwLock::new(index)));

        let items = plugin.query(&Query::new("total"), 10);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "invoice.md");
        assert_eq!(items[0].caption.as_deref(), Some("内容"));
        assert!(items[0].subtitle.as_deref().unwrap_or("").contains("total"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_detail_pane_shows_the_opening_lines() {
        let dir = temp("detail");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.md");
        std::fs::write(&path, "# Title\n\nFirst line of the note.").unwrap();
        let index = ContentIndex::build(std::slice::from_ref(&dir));
        let plugin = ContentPlugin::from_index(Arc::new(RwLock::new(index)));

        let mut item = LauncherItem::new(1, "notes.md");
        item.path = Some(path.display().to_string());
        let detail = plugin.detail(&item).expect("indexed files describe");
        assert!(
            detail
                .fields
                .iter()
                .any(|field| field.label == "内容" && field.value.contains("First line"))
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
