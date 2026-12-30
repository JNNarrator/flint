//! Built-in content search: text, code, Markdown, PDF and modern Office.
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
//! Text-like files under the usual document folders, at most 1 MB each; PDFs
//! up to 32 MB, of which at most 256 KB of extracted text is kept; DOCX / XLSX
//! / PPTX are read as the zip-of-XML they are. Larger files, binaries, dotfiles
//! and cloud placeholders are skipped rather than downloaded or half-indexed.
//!
//! The index is cached on disk with each file's `(size, mtime)`, so a restart
//! only re-reads what changed. A refresh runs at startup, whenever one of the
//! folders changes, and every ten minutes as a backstop for a watcher that
//! misses something.
//!
//! # Privacy
//!
//! Only the file's own folder is read, nothing leaves the machine, and the
//! cache holds the extracted text: it is written 0600 in the data directory.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flint_core::query_syntax::{Filters, glob_matches};
use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Detail, Icon, LauncherItem, Query};

mod store;
mod watch;

pub const PLUGIN_ID: &str = "dev.flint.content";

/// One text file bigger than this is not what a launcher's content search is
/// for. Office and PDF files have their own (larger) limit on the file, with a
/// smaller limit on the text extracted from it.
const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_PDF_BYTES: u64 = 32 * 1024 * 1024;
/// How much text one PDF / Office document may contribute.
const MAX_EXTRACTED_BYTES: usize = 256 * 1024;
/// Total text a full pass will fill.
///
/// The documents in three folders came to ~2,300 files and ~30 MB of text on
/// the machine this was written on, so this is "everything, plus room" rather
/// than a real ceiling: an index that covers most of the folder is worse than
/// no index at all, because the gap is invisible. Past this the *oldest*
/// documents are dropped, not the last ones the walk happened to reach.
const MAX_TOTAL_BYTES: usize = 64 * 1024 * 1024;
/// Ceiling for text after edits.
///
/// A full pass fills the base cap exactly, which leaves no room at all: without
/// slack, editing a document to be one byte longer would be ignored and that
/// file would stay stale until the next restart. Replacements only ever touch
/// documents that are already counted (each bounded by `MAX_EXTRACTED_BYTES`),
/// so twice the base is still a small, explicit number.
const MAX_TEXT_BYTES: usize = MAX_TOTAL_BYTES * 2;
const MAX_DOCS: usize = 20_000;
/// Files the walk may collect before the budget is applied. Only a bound on
/// memory for a pathological tree; the real folders have a few thousand.
const MAX_CANDIDATES: usize = 100_000;
const MAX_DEPTH: usize = 8;
const REINDEX_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// How often the cache may be rewritten. Refreshes happen per save now, and
/// the cache is 16 MB: writing it on every one would be pure disk churn. The
/// in-memory index is always current - only a restart reads this file.
const SAVE_INTERVAL: Duration = Duration::from_secs(60);

/// Extensions read as plain text.
const TEXT_EXTENSIONS: &[&str] = &[
    "txt", "text", "md", "markdown", "rst", "org", "tex", "log", "csv", "tsv", "json", "jsonl",
    "toml", "yaml", "yml", "ini", "cfg", "conf", "xml", "html", "htm", "css", "scss", "less", "rs",
    "ts", "tsx", "js", "jsx", "mjs", "cjs", "py", "go", "java", "kt", "swift", "c", "h", "cc",
    "cpp", "hpp", "cs", "rb", "php", "lua", "sh", "bash", "zsh", "fish", "sql", "pl", "r",
];

/// Extensions that need an extractor rather than a plain read.
const DOCUMENT_EXTENSIONS: &[&str] = &["pdf", "docx", "xlsx", "pptx"];

/// OCR scanned PDFs only when the user turned it on (`config.toml`
/// `ocr_scanned_pdf`). A process-wide switch because extraction is a free
/// function downstream of the plugin, which owns the config.
static OCR_ENABLED: AtomicBool = AtomicBool::new(false);
/// Upper bound on pages OCR'd per document: a scanned book can be hundreds of
/// pages, and the first pages are what a search usually wants.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_OCR_PAGES: usize = 20;

/// Turn OCR on/off for this process.
pub fn set_ocr_enabled(enabled: bool) {
    OCR_ENABLED.store(enabled, Ordering::Relaxed);
}

fn ocr_enabled() -> bool {
    OCR_ENABLED.load(Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
mod ocr;

/// Last-ditch text for a PDF with no text layer: OCR it, if enabled and on a
/// platform that has an OCR implementation.
fn ocr_fallback(path: &Path, size: u64) -> Option<String> {
    if !ocr_enabled() || size == 0 || size > MAX_PDF_BYTES {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        let text = crate::ocr::ocr_pdf(path, MAX_OCR_PAGES)?;
        let text = cap(clean(&text));
        (!text.trim().is_empty()).then_some(text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = path;
        None
    }
}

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

#[derive(Clone)]
pub(crate) struct Doc {
    pub(crate) path: PathBuf,
    name: String,
    lower_name: String,
    /// Original text, for snippets, the detail pane, and matching.
    ///
    /// One copy, not two: matching folds case on the fly (`find_ci`), which
    /// costs a byte compare per candidate and saves half the memory.
    pub(crate) text: String,
    pub(crate) size: u64,
    pub(crate) modified: i64,
}

impl Doc {
    pub(crate) fn new(path: PathBuf, size: u64, modified: i64, text: String) -> Self {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_string();
        let lower_name = name.to_ascii_lowercase();
        Self {
            path,
            name,
            lower_name,
            text,
            size,
            modified,
        }
    }
}

/// What one content query found.
#[derive(Debug, Clone)]
pub struct SearchHit {
    pub score: f32,
    pub snippet: String,
    index: usize,
}

#[derive(Clone, Default)]
pub struct ContentIndex {
    docs: Vec<Doc>,
    /// Where each document sits in `docs`, so a watcher event is a lookup
    /// rather than a scan.
    positions: HashMap<PathBuf, usize>,
    /// Text held, the number the budget is spent from.
    total: usize,
    /// The folders a full pass walks.
    ///
    /// An event names its file directly, so it never passes the walk's
    /// filters; without these roots a build writing into `target/` would push
    /// thousands of files into an index that deliberately excludes them.
    roots: Vec<PathBuf>,
}

impl ContentIndex {
    /// Read every document under `roots`, within the budget.
    pub fn build(roots: &[PathBuf]) -> Self {
        Self::refresh(roots, Vec::new()).0
    }

    /// Bring an existing index up to date.
    ///
    /// `previous` is the last index (from disk or memory). A file whose
    /// `(size, mtime)` has not moved keeps its extracted text, so a restart
    /// costs a `stat` per file rather than a re-read of every PDF. Returns
    /// whether anything was added, removed or re-extracted.
    pub(crate) fn refresh(roots: &[PathBuf], previous: Vec<Doc>) -> (Self, bool) {
        Self::refresh_within(roots, previous, MAX_TOTAL_BYTES)
    }

    /// The pass, with the budget as an argument so a test can prove which
    /// documents win when there is not room for all of them.
    fn refresh_within(roots: &[PathBuf], previous: Vec<Doc>, budget: usize) -> (Self, bool) {
        let started = std::time::Instant::now();
        let mut candidates = collect(roots);
        // Newest first, so the budget drops the files nobody has opened since
        // 2019 rather than whichever ones the walk reached last. It also puts
        // recent documents first among equal scores, which is what a launcher
        // should answer with.
        candidates.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.path.cmp(&b.path))
        });
        let found = candidates.len();

        let mut cached: HashMap<PathBuf, Doc> = previous
            .into_iter()
            .map(|doc| (doc.path.clone(), doc))
            .collect();
        let mut docs: Vec<Doc> = Vec::with_capacity(found.min(MAX_DOCS));
        let mut remaining = budget;
        let mut changed = false;
        let mut reused = 0usize;
        let mut extracted = 0usize;
        let mut skipped = 0usize;
        let mut too_big = 0usize;

        for candidate in candidates {
            if docs.len() >= MAX_DOCS {
                break;
            }
            if let Some(old) = cached.remove(&candidate.path)
                && old.size == candidate.size
                && old.modified == candidate.modified
            {
                // Already counted against the budget before; keeping it cannot
                // make the index bigger than it was.
                remaining = remaining.saturating_sub(old.text.len());
                docs.push(old);
                reused += 1;
                continue;
            }

            let text = extract(&candidate.path, &candidate.extension, candidate.size);
            // A refused file is remembered as "no text". A PDF this parser
            // cannot read (a Chinese font encoding it does not know) would
            // otherwise be parsed again on every refresh - seconds of CPU, for
            // nothing, on each save in the folder.
            let text = text.unwrap_or_default();
            if text.len() > remaining {
                too_big += 1;
                continue;
            }
            remaining -= text.len();
            if text.is_empty() {
                skipped += 1;
            } else {
                extracted += 1;
            }
            changed = true;
            docs.push(Doc::new(
                candidate.path,
                candidate.size,
                candidate.modified,
                text,
            ));
        }

        // Anything left in the cache was deleted (or stopped being indexable).
        let removed = cached.len();
        changed |= removed > 0;
        tracing::debug!(
            target: "flint::content",
            found,
            reused,
            extracted,
            skipped,
            too_big,
            removed,
            text_bytes = budget - remaining,
            took_ms = started.elapsed().as_millis() as u64,
            "content refresh"
        );
        let mut index = Self {
            docs,
            roots: roots.to_vec(),
            ..Default::default()
        };
        index.reindex();
        (index, changed)
    }

    /// Rebuild the path lookup and the byte count after a full pass.
    fn reindex(&mut self) {
        self.positions.clear();
        self.positions.extend(
            self.docs
                .iter()
                .enumerate()
                .map(|(index, doc)| (doc.path.clone(), index)),
        );
        self.total = self.docs.iter().map(|doc| doc.text.len()).sum();
    }

    /// Update only the files a watcher named.
    ///
    /// A full pass costs seconds on a real Documents folder - tens of thousands
    /// of `readdir` calls - which is fine once at startup and far too much on
    /// every save. A save names its file, so only that file is read; anything
    /// that no longer exists stops being an answer.
    ///
    /// Returns whether the index changed.
    pub(crate) fn apply(&mut self, paths: &[PathBuf]) -> bool {
        let mut changed = false;
        let mut seen: std::collections::HashSet<&Path> = std::collections::HashSet::new();
        for path in paths {
            if !seen.insert(path.as_path()) {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let indexable = !name.starts_with('.')
                && extension_of(name).is_some_and(|extension| is_indexable(&extension))
                && self.keeps(path);
            let existing = self.positions.get(path).copied();
            // Anything that is not a file the index keeps stops answering.
            let usable = indexable
                && path
                    .metadata()
                    .is_ok_and(|metadata| metadata.is_file() && !is_placeholder(&metadata));
            if !usable {
                tracing::debug!(target: "flint::content", path = %path.display(), "apply: not usable");
                if let Some(index) = existing {
                    self.remove_at(index);
                    changed = true;
                }
                continue;
            }
            let Ok(metadata) = path.metadata() else {
                continue;
            };
            let size = metadata.len();
            let modified = modified_seconds(&metadata);
            if let Some(index) = existing
                && self.docs[index].size == size
                && self.docs[index].modified == modified
            {
                tracing::debug!(target: "flint::content", path = %path.display(), "apply: unchanged");
                continue;
            }
            let extension = extension_of(name).unwrap_or_default();
            // A refused file is remembered with no text: retrying a PDF the
            // parser cannot read on every save would cost seconds each time.
            let text = extract(path, &extension, size).unwrap_or_default();
            let held = existing.map_or(0, |index| self.docs[index].text.len());
            if text.len() > MAX_TEXT_BYTES.saturating_sub(self.total.saturating_sub(held)) {
                tracing::debug!(target: "flint::content", path = %path.display(), total = self.total, held, new = text.len(), "apply: over budget");
                continue;
            }
            let doc = Doc::new(path.clone(), size, modified, text);
            match existing {
                Some(index) => {
                    self.total = self.total - held + doc.text.len();
                    self.docs[index] = doc;
                }
                None if self.docs.len() < MAX_DOCS => {
                    self.total += doc.text.len();
                    self.docs.push(doc);
                    self.positions.insert(path.clone(), self.docs.len() - 1);
                }
                None => continue,
            }
            changed = true;
        }
        changed
    }

    /// Whether a full pass would have kept this file: inside one of the roots,
    /// no dot or noise folder on the way, not deeper than the walk goes.
    fn keeps(&self, path: &Path) -> bool {
        let Some(relative) = self
            .roots
            .iter()
            .filter_map(|root| path.strip_prefix(root).ok())
            .min_by_key(|relative| relative.components().count())
        else {
            return false;
        };
        let parts = relative.components().count();
        // The last component is the file; the walk's depth counts the folders
        // above it.
        if parts == 0 || parts - 1 > MAX_DEPTH {
            return false;
        }
        relative.components().take(parts - 1).all(|component| {
            let name = component.as_os_str().to_string_lossy();
            !name.starts_with('.') && !NOISE_DIRS.contains(&name.as_ref())
        })
    }

    /// Drop one document, keeping the path lookup correct for the one that
    /// `swap_remove` moved into its place.
    fn remove_at(&mut self, index: usize) {
        let doc = self.docs.swap_remove(index);
        self.total -= doc.text.len();
        self.positions.remove(&doc.path);
        if let Some(moved) = self.docs.get(index) {
            self.positions.insert(moved.path.clone(), index);
        }
    }

    /// Documents that carry text, which is what a query can match.
    ///
    /// The cache also remembers files that were looked at and refused (binary,
    /// oversized, a PDF this parser cannot read) so they are not re-read on
    /// every refresh; those are not part of the answer to anything.
    pub fn len(&self) -> usize {
        self.docs.iter().filter(|doc| !doc.text.is_empty()).count()
    }

    pub fn is_empty(&self) -> bool {
        self.docs.iter().all(|doc| doc.text.is_empty())
    }

    /// Entries the cache holds, including the ones that were refused.
    pub fn known(&self) -> usize {
        self.docs.len()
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
            let matches = count_ci(doc.text.as_bytes(), needle.as_bytes(), 4);
            if matches == 0 && !name_hit {
                continue;
            }
            let base = if name_hit { 60.0 } else { 20.0 };
            hits.push(SearchHit {
                score: base + matches as f32 * 4.0,
                snippet: snippet(&doc.text, &needle),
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

    /// Rank documents for a parsed query.
    ///
    /// This is the content side of the shared query syntax: `content:` terms
    /// must appear in the text (never the name), plain words may match the
    /// name or the text, and a `-`/`!`/`NOT` word must match neither. The
    /// name-side filters (`glob`s, `regex:`es) narrow the same way they do in
    /// the files provider - a `*.pdf` is a name pattern there too.
    pub fn search_scoped(&self, needle: &str, filters: &Filters, limit: usize) -> Vec<SearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        let mut hits: Vec<SearchHit> = Vec::new();
        for (index, doc) in self.docs.iter().enumerate() {
            // Globs narrow the name first, the same rule the files provider
            // uses: the whole name, the name without its extension, or one
            // whole word of it.
            if !filters.globs.is_empty()
                && !filters
                    .globs
                    .iter()
                    .all(|glob| glob_matches(glob, &doc.name))
            {
                continue;
            }
            if !filters.negated_globs.is_empty()
                && filters
                    .negated_globs
                    .iter()
                    .any(|glob| glob_matches(glob, &doc.name))
            {
                continue;
            }

            let mut score = 0.0f32;
            let mut ok = true;

            // `content:` terms only look at the text.
            for term in &filters.content {
                let matches = count_ci(doc.text.as_bytes(), term.as_bytes(), 4);
                if matches == 0 {
                    ok = false;
                    break;
                }
                score += 20.0 + matches as f32 * 4.0;
            }
            if !ok {
                continue;
            }

            // Plain words: the name or the text, as a conjunction of OR
            // groups (the same shape the files provider uses).
            for group in &filters.groups {
                let mut group_score = 0.0f32;
                let mut group_hit = false;
                for term in group {
                    let name_hit = doc.lower_name.contains(term.as_str());
                    let matches = count_ci(doc.text.as_bytes(), term.as_bytes(), 4);
                    if matches == 0 && !name_hit {
                        continue;
                    }
                    group_hit = true;
                    let base = if name_hit { 60.0 } else { 20.0 };
                    group_score = group_score.max(base + matches as f32 * 4.0);
                }
                if !group_hit {
                    ok = false;
                    break;
                }
                score += group_score;
            }
            if !ok {
                continue;
            }

            // `-`/`!`/`NOT` words must match neither the name nor the text.
            for word in &filters.negated {
                if doc.lower_name.contains(word.as_str())
                    || count_ci(doc.text.as_bytes(), word.as_bytes(), 1) > 0
                {
                    ok = false;
                    break;
                }
            }
            if !ok {
                continue;
            }

            if filters.content.is_empty() && filters.groups.is_empty() {
                continue;
            }

            let snippet_needle = filters
                .content
                .first()
                .map(String::as_str)
                .or_else(|| needle.split_whitespace().next())
                .unwrap_or_default();
            hits.push(SearchHit {
                score,
                snippet: snippet(&doc.text, snippet_needle),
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
    /// False until the first pass has been published.
    ///
    /// A launch spends a few seconds reading the folders; a query in that
    /// window answers nothing, and an empty list would say "this phrase is not
    /// in any document" when the truth is "the index is not built yet".
    ready: Arc<AtomicBool>,
}

impl ContentPlugin {
    /// Start with the cached index, then refresh it in the background.
    ///
    /// `ocr` enables OCR of scanned (text-less) PDFs; see [`set_ocr_enabled`].
    pub fn new(roots: Vec<PathBuf>, cache: PathBuf, ocr: bool) -> Self {
        set_ocr_enabled(ocr);
        let index = Arc::new(RwLock::new(ContentIndex::default()));
        // Nothing to walk means nothing to wait for.
        let ready = Arc::new(AtomicBool::new(roots.is_empty()));
        spawn_indexer(index.clone(), roots, cache, ready.clone());
        Self { index, ready }
    }

    /// A plugin over an index the caller built. Used by tests, and by any
    /// future caller that wants to control when indexing happens.
    pub fn from_index(index: Arc<RwLock<ContentIndex>>) -> Self {
        Self {
            index,
            ready: Arc::new(AtomicBool::new(true)),
        }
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

    fn status(&self) -> Option<String> {
        status_line(self.ready.load(Ordering::Relaxed))
    }

    fn unscoped(&self) -> bool {
        // See the module comment: a keystroke must not pay for a library scan.
        false
    }

    fn wants(&self, query: &Query) -> bool {
        // `content:` names the content side explicitly, so a query carrying it
        // is asking for this provider even when no keyword scopes the search.
        self.unscoped() || query.text.contains("content:")
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        let index = self.index.read().unwrap_or_else(|error| error.into_inner());
        let filters = flint_core::query_syntax::parse(&needle);
        let hits = if filters.content.is_empty()
            && filters.globs.is_empty()
            && filters.negated_globs.is_empty()
            && filters.negated.is_empty()
        {
            index.search(&needle, limit)
        } else {
            index.search_scoped(&needle, &filters, limit)
        };
        hits.into_iter()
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

fn spawn_indexer(
    index: Arc<RwLock<ContentIndex>>,
    roots: Vec<PathBuf>,
    cache: PathBuf,
    ready: Arc<AtomicBool>,
) {
    tracing::info!(target: "flint::content", roots = roots.len(), "content indexer starting");
    if roots.is_empty() {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("flint-content-index".into())
        .spawn(move || {
            // Start from the cache: unchanged files are not read again, so the
            // first refresh after a restart is a walk plus a `stat` each.
            let mut state =
                ContentIndex::refresh(&roots, store::load(&cache).unwrap_or_default()).0;
            // The folders say when to look; without a watcher the loop still
            // polls, just ten minutes at a time.
            let watch = watch::ChangeWatch::new(&roots);
            let mut saved_at: Option<std::time::Instant> = None;
            // `Some(changed)` means "the index moved and has to be published";
            // the first pass always does.
            let mut pending = Some(true);
            loop {
                if let Some(changed) = pending.take()
                    && changed
                {
                    let save =
                        saved_at.is_none_or(|at: std::time::Instant| at.elapsed() >= SAVE_INTERVAL);
                    if save {
                        store::save_quietly(&cache, &state.docs);
                        saved_at = Some(std::time::Instant::now());
                    }
                    tracing::info!(
                        target: "flint::content",
                        docs = state.len(),
                        known = state.known(),
                        save,
                        "content index ready"
                    );
                    *index.write().unwrap_or_else(|error| error.into_inner()) = state.clone();
                    ready.store(true, Ordering::Relaxed);
                }
                let changed = match &watch {
                    // A save names its file, so only that file is read.
                    Some(watch) => match watch.wait(REINDEX_INTERVAL) {
                        Some(paths) => {
                            tracing::debug!(
                                target: "flint::content",
                                paths = paths.len(),
                                "content change"
                            );
                            state.apply(&paths)
                        }
                        // The timer: a full pass, in case the watcher missed
                        // something (a network volume, an event the kernel
                        // dropped).
                        None => {
                            let (fresh, changed) =
                                ContentIndex::refresh(&roots, std::mem::take(&mut state.docs));
                            state = fresh;
                            changed
                        }
                    },
                    None => {
                        std::thread::sleep(REINDEX_INTERVAL);
                        let (fresh, changed) =
                            ContentIndex::refresh(&roots, std::mem::take(&mut state.docs));
                        state = fresh;
                        changed
                    }
                };
                pending = Some(changed);
            }
        });
    if let Err(error) = spawned {
        tracing::warn!(target: "flint::content", %error, "content indexer did not start");
    }
}

/// What to say about the index while it is being built.
///
/// Split out so both branches are testable without waiting on a thread.
fn status_line(ready: bool) -> Option<String> {
    (!ready).then(|| "正在建立内容索引…（首次启动约 10 秒，之后随文件变化更新）".to_string())
}

/// A file the walk found, before any of it is read.
struct Candidate {
    path: PathBuf,
    size: u64,
    modified: i64,
    extension: String,
}

/// Every indexable file under `roots`.
///
/// Separate from the reading: the whole list has to exist before the budget
/// can be spent on the newest documents rather than the first ones found.
fn collect(roots: &[PathBuf]) -> Vec<Candidate> {
    let mut found: Vec<Candidate> = Vec::new();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.clone(), 0)];
        while let Some((dir, depth)) = stack.pop() {
            if found.len() >= MAX_CANDIDATES {
                break;
            }
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in read.flatten() {
                if found.len() >= MAX_CANDIDATES {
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
                // Dotfiles are configuration and secrets far more often than
                // they are documents.
                if name.starts_with('.') {
                    continue;
                }

                if file_type.is_dir() {
                    if depth < MAX_DEPTH && !NOISE_DIRS.contains(&name.as_str()) {
                        stack.push((path, depth + 1));
                    }
                    continue;
                }

                let Some(extension) = extension_of(&name) else {
                    continue;
                };
                if !is_indexable(&extension) {
                    continue;
                }

                let Ok(metadata) = entry.metadata() else {
                    continue;
                };
                if is_placeholder(&metadata) {
                    // Reading it would make the cloud provider download the
                    // file. Content search is never a reason to do that.
                    continue;
                }
                found.push(Candidate {
                    path,
                    size: metadata.len(),
                    modified: modified_seconds(&metadata),
                    extension,
                });
            }
        }
    }
    if found.len() >= MAX_CANDIDATES {
        tracing::warn!(
            target: "flint::content",
            candidates = found.len(),
            "content walk hit its candidate cap"
        );
    }
    found
}

fn extension_of(name: &str) -> Option<String> {
    let (_, extension) = name.rsplit_once('.')?;
    (!extension.is_empty()).then(|| extension.to_ascii_lowercase())
}

fn is_indexable(extension: &str) -> bool {
    TEXT_EXTENSIONS.contains(&extension) || DOCUMENT_EXTENSIONS.contains(&extension)
}

/// Turn one file into searchable text, or `None` when it is not readable.
fn extract(path: &Path, extension: &str, size: u64) -> Option<String> {
    match extension {
        "pdf" => extract_pdf(path, size),
        "docx" => extract_docx(path),
        "xlsx" => extract_xlsx(path),
        "pptx" => extract_pptx(path),
        _ => extract_plain(path, size),
    }
}

fn extract_plain(path: &Path, size: u64) -> Option<String> {
    if size == 0 || size > MAX_FILE_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.iter().take(4096).any(|byte| *byte == 0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

fn extract_pdf(path: &Path, size: u64) -> Option<String> {
    if size == 0 || size > MAX_PDF_BYTES {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    // `pdf-extract` panics on fonts it does not know, and a panic would take
    // the whole indexer thread with it. One unreadable document is data, not a
    // crash - and some of them can still be read, see `unicode_cmap_text`.
    let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        pdf_extract::extract_text_from_mem(&bytes)
    }));
    let (text, reason) = match parsed {
        Ok(Ok(text)) => (text, None),
        Ok(Err(error)) => (String::new(), Some(error.to_string())),
        Err(payload) => (String::new(), Some(panic_message(payload.as_ref()))),
    };

    let text = if text.trim().is_empty() {
        match text_from_cmaps(&bytes) {
            Some(recovered) if !recovered.trim().is_empty() => {
                tracing::info!(
                    target: "flint::content",
                    file = %path.display(),
                    reason = reason.as_deref().unwrap_or("no text layer"),
                    chars = recovered.chars().count(),
                    "pdf text recovered from its font CMaps"
                );
                recovered
            }
            _ => {
                // No text layer at all: an image-only scan. OCR it if enabled.
                if let Some(ocr_text) = ocr_fallback(path, size) {
                    tracing::info!(
                        target: "flint::content",
                        file = %path.display(),
                        chars = ocr_text.chars().count(),
                        "scanned pdf text recovered by OCR"
                    );
                    return Some(ocr_text);
                }
                if let Some(reason) = &reason {
                    tracing::warn!(
                        target: "flint::content",
                        file = %path.display(),
                        %reason,
                        "pdf parser could not read this file; skipping"
                    );
                }
                return None;
            }
        }
    } else {
        text
    };
    let text = cap(clean(&text));
    (!text.is_empty()).then_some(text)
}

/// Why a panic happened, for the log.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|text| text.to_string()))
        .unwrap_or_else(|| "panicked".to_string())
}

/// Text from a PDF whose fonts `pdf-extract` refuses.
///
/// Two encodings cover the Chinese PDFs this kept losing: `UniGB-UCS2-H` and
/// `UniGB-UTF16-H`, where the string bytes *are* Unicode, and `Identity-H`,
/// where the bytes are glyph ids that the font's `ToUnicode` map turns back
/// into text. Both are read here without the font program. Everything else is
/// skipped rather than guessed: a wrong guess would put invented words in the
/// index, which is worse than a document that cannot be searched.
fn text_from_cmaps(bytes: &[u8]) -> Option<String> {
    let doc = lopdf::Document::load_mem(bytes).ok()?;
    let mut out = String::new();
    // One budget for the whole document: a page's own limit is not a limit if
    // there are fifty-five pages.
    let mut visited = Visited::default();
    for (_, page_id) in doc.get_pages() {
        let Ok(page) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Some(resources) = resources_of(&doc, page) else {
            continue;
        };
        let Ok(content) = doc.get_page_content(page_id) else {
            continue;
        };
        render(&doc, &content, resources, &mut out, 0, &mut visited);
        out.push('\n');
    }
    Some(out)
}

/// How deep a form XObject may nest before it is treated as a loop.
const MAX_FORM_DEPTH: usize = 4;
/// How much work the fallback may do for one document.
///
/// The text cap alone is not enough: a page that draws a form which draws a
/// form produces no text but unbounded work. A real 55-page Chinese PDF did
/// exactly that and took the test process to 1.6 GB before anyone noticed.
const MAX_CMAP_RENDERS: usize = 1_000;

fn resources_of<'a>(
    doc: &'a lopdf::Document,
    dict: &'a lopdf::Dictionary,
) -> Option<&'a lopdf::Dictionary> {
    let resources = dict.get(b"Resources").ok()?;
    doc.dereference(resources).ok()?.1.as_dict().ok()
}

/// Walk one content stream, appending the text it draws.
fn render(
    doc: &lopdf::Document,
    content: &[u8],
    resources: &lopdf::Dictionary,
    out: &mut String,
    depth: usize,
    visited: &mut Visited,
) {
    if depth > MAX_FORM_DEPTH
        || visited.renders >= MAX_CMAP_RENDERS
        || out.len() >= MAX_EXTRACTED_BYTES
    {
        return;
    }
    visited.renders += 1;
    let fonts = fonts_of(doc, resources, visited);
    let Ok(content) = lopdf::content::Content::decode(content) else {
        return;
    };
    let mut current: Option<&Font> = None;
    for operation in content.operations {
        match operation.operator.as_str() {
            "Tf" => {
                current = operation
                    .operands
                    .first()
                    .and_then(|name| name.as_name().ok())
                    .and_then(|name| fonts.get(String::from_utf8_lossy(name).as_ref()));
            }
            "Tj" | "'" | "\"" => {
                if let Some(font) = current
                    && let Some(text) = operation
                        .operands
                        .last()
                        .and_then(|value| value.as_str().ok())
                {
                    font.decode(text, out);
                }
            }
            "TJ" => {
                if let Some(font) = current
                    && let Some(items) = operation
                        .operands
                        .last()
                        .and_then(|value| value.as_array().ok())
                {
                    for item in items {
                        match item.as_str() {
                            Ok(text) => font.decode(text, out),
                            // The numbers in a TJ array are kerning, not text.
                            Err(_) => out.push(' '),
                        }
                    }
                }
            }
            "Td" | "TD" | "T*" | "ET" => out.push(' '),
            "Do" => {
                if let Some(name) = operation.operands.first().and_then(|value| value.as_name().ok())
                    && let Some((id, content, resources)) = form(doc, resources, name)
                    // The same form twice is one piece of text, and a form that
                    // draws itself is not a page at all.
                    && visited.forms.insert(id)
                {
                    render(doc, &content, resources, out, depth + 1, visited);
                }
            }
            _ => {}
        }
    }
}

/// What one document's fallback has already done.
#[derive(Default)]
struct Visited {
    forms: std::collections::HashSet<lopdf::ObjectId>,
    /// Parsed fonts, by object id. The same font is used by every page, and
    /// its `ToUnicode` map is the expensive part.
    fonts: std::collections::HashMap<lopdf::ObjectId, Font>,
    renders: usize,
}

/// A form XObject's id, content stream and resources.
fn form<'a>(
    doc: &'a lopdf::Document,
    resources: &'a lopdf::Dictionary,
    name: &[u8],
) -> Option<(lopdf::ObjectId, Vec<u8>, &'a lopdf::Dictionary)> {
    let xobjects = resources.get(b"XObject").ok()?;
    let (_, xobjects) = doc.dereference(xobjects).ok()?;
    let xobjects = xobjects.as_dict().ok()?;
    let (id, object) = doc.dereference(xobjects.get(name).ok()?).ok()?;
    let stream = object.as_stream().ok()?;
    if !stream
        .dict
        .get(b"Subtype")
        .ok()?
        .as_name()
        .ok()?
        .eq_ignore_ascii_case(b"Form")
    {
        return None;
    }
    let content = stream.decompressed_content().ok()?;
    Some((
        id?,
        content,
        resources_of(doc, &stream.dict).unwrap_or(resources),
    ))
}

/// How one font's strings turn into text.
#[derive(Clone, Default)]
struct Font {
    /// `Uni*UTF16*` / `Uni*UCS2*`: the bytes are already Unicode.
    unicode: bool,
    /// One code to its text: `beginbfchar`, and the array form of
    /// `beginbfrange`.
    chars: std::collections::HashMap<u16, Vec<u16>>,
    /// A run of codes counted up from one base. Kept as a rule, never as
    /// 65,536 entries: a CJK `ToUnicode` map is mostly these, and
    /// materialising them is what took a test process to 1.5 GB.
    ranges: Vec<(u16, u16, u32)>,
}

impl Font {
    fn decode(&self, bytes: &[u8], out: &mut String) {
        if out.len() >= MAX_EXTRACTED_BYTES {
            return;
        }
        if self.unicode {
            out.push_str(&utf16_string(bytes));
            return;
        }
        for pair in bytes.as_chunks::<2>().0 {
            let code = u16::from_be_bytes(*pair);
            if let Some(units) = self.chars.get(&code) {
                out.extend(
                    char::decode_utf16(units.iter().copied())
                        .map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER)),
                );
                continue;
            }
            // Later rules win, so the last range that covers the code answers.
            if let Some(&(first, _, base)) = self
                .ranges
                .iter()
                .rev()
                .find(|(first, last, _)| code >= *first && code <= *last)
            {
                let offset = (code - first) as u32;
                if let Some(character) = char::from_u32(base + offset) {
                    out.push(character);
                }
            }
        }
    }
}

fn fonts_of(
    doc: &lopdf::Document,
    resources: &lopdf::Dictionary,
    visited: &mut Visited,
) -> std::collections::HashMap<String, Font> {
    let mut fonts = std::collections::HashMap::new();
    let Some(dict) = resources
        .get(b"Font")
        .ok()
        .and_then(|fonts| doc.dereference(fonts).ok())
        .and_then(|(_, fonts)| fonts.as_dict().ok())
    else {
        return fonts;
    };
    for (name, value) in dict.iter() {
        let Some((id, font)) = doc
            .dereference(value)
            .ok()
            .and_then(|(id, font)| Some((id?, font.as_dict().ok()?)))
        else {
            continue;
        };
        let parsed = match visited.fonts.get(&id) {
            Some(font) => font.clone(),
            None => {
                let font = parse_font(doc, font);
                visited.fonts.insert(id, font.clone());
                font
            }
        };
        fonts.insert(String::from_utf8_lossy(name).to_string(), parsed);
    }
    fonts
}

fn parse_font(doc: &lopdf::Document, font: &lopdf::Dictionary) -> Font {
    let mut parsed = Font::default();
    let mut unicode = false;
    let encoding = font
        .get(b"Encoding")
        .ok()
        .and_then(|encoding| doc.dereference(encoding).ok())
        .map(|(_, encoding)| encoding);
    match encoding {
        Some(lopdf::Object::Name(name)) => {
            let name = String::from_utf8_lossy(name);
            unicode = name.contains("UTF16") || name.contains("UCS2");
        }
        // An embedded CMap is written in the same grammar as `ToUnicode`.
        Some(lopdf::Object::Stream(stream)) => {
            if let Ok(content) = stream.decompressed_content() {
                parsed = parse_cmap(&content);
            }
        }
        _ => {}
    }
    if !unicode
        && parsed.chars.is_empty()
        && parsed.ranges.is_empty()
        && let Some(lopdf::Object::Stream(stream)) = font
            .get(b"ToUnicode")
            .ok()
            .and_then(|map| doc.dereference(map).ok())
            .map(|(_, map)| map)
        && let Ok(content) = stream.decompressed_content()
    {
        parsed = parse_cmap(&content);
    }
    parsed.unicode = unicode;
    parsed
}

/// Read a `ToUnicode` CMap: `beginbfchar` pairs and `beginbfrange` runs.
///
/// Ranges stay ranges. A `UniGB-UCS2-H` document can carry `<0000> <FFFF>`
/// rules, and expanding them into one entry per code is how a 1.6 MB PDF cost
/// gigabytes.
fn parse_cmap(bytes: &[u8]) -> Font {
    /// Enough for any real map; a document that needs more is guessing.
    const MAX_RANGES: usize = 4_096;

    let mut map = Font::default();
    let text = String::from_utf8_lossy(bytes);
    let mut tokens = tokens(&text).into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            Token::Word("beginbfchar") => loop {
                match (tokens.next(), tokens.next()) {
                    (Some(Token::Hex(source)), Some(Token::Hex(destination))) => {
                        if let Some(code) = code_of(&source) {
                            map.chars.insert(code, utf16_units(&destination));
                        }
                    }
                    (Some(Token::Word("endbfchar")), _) | (None, _) => break,
                    (_, None) => break,
                    _ => {}
                }
            },
            Token::Word("beginbfrange") => {
                // `endbfrange` is a word, not a hex string, so it ends the
                // `while` on its own.
                while let Some(Token::Hex(first)) = tokens.next() {
                    let (Some(Token::Hex(last)), Some(target)) = (tokens.next(), tokens.next())
                    else {
                        break;
                    };
                    let (Some(first), Some(last)) = (code_of(&first), code_of(&last)) else {
                        continue;
                    };
                    match target {
                        Token::Hex(destination) => {
                            if map.ranges.len() >= MAX_RANGES {
                                continue;
                            }
                            let base =
                                utf16_units(&destination).first().copied().unwrap_or(0) as u32;
                            map.ranges.push((first, last, base));
                        }
                        Token::Open => {
                            // One destination per code, in order.
                            let mut code = first;
                            loop {
                                match tokens.next() {
                                    Some(Token::Hex(destination)) => {
                                        map.chars.insert(code, utf16_units(&destination));
                                        code = code.saturating_add(1);
                                    }
                                    Some(Token::Close) | None => break,
                                    Some(_) => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    map
}

enum Token<'a> {
    Hex(Vec<u8>),
    Word(&'a str),
    Open,
    Close,
}

/// Split a CMap into hex strings, brackets and words. Comments (`%`) run to
/// the end of the line, as they do in PostScript.
fn tokens(text: &str) -> Vec<Token<'_>> {
    let bytes = text.as_bytes();
    let mut found = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            byte if byte.is_ascii_whitespace() => index += 1,
            b'%' => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'<' => {
                let start = index + 1;
                let end = text[start..]
                    .find('>')
                    .map(|at| start + at)
                    .unwrap_or(bytes.len());
                found.push(Token::Hex(hex_bytes(&text[start..end])));
                index = (end + 1).min(bytes.len());
            }
            b'>' => {
                // The end of a dictionary (`>>`). Not a token this reader
                // uses, but it has to be consumed: a stray `>` that stayed put
                // was an infinite loop that filled memory with empty tokens.
                index += 1;
            }
            b'[' => {
                found.push(Token::Open);
                index += 1;
            }
            b']' => {
                found.push(Token::Close);
                index += 1;
            }
            _ => {
                let start = index;
                while index < bytes.len()
                    && !bytes[index].is_ascii_whitespace()
                    && !matches!(bytes[index], b'<' | b'>' | b'[' | b']' | b'%')
                {
                    index += 1;
                }
                if index == start {
                    // A delimiter with no word after it. Step over it rather
                    // than looping on it.
                    index += 1;
                }
                found.push(Token::Word(&text[start..index]));
            }
        }
    }
    found
}

fn hex_bytes(text: &str) -> Vec<u8> {
    let digits: Vec<u8> = text
        .bytes()
        .filter(|byte| byte.is_ascii_hexdigit())
        .collect();
    digits
        .chunks(2)
        .map(|pair| {
            let high = (pair[0] as char).to_digit(16).unwrap_or(0) as u8;
            let low = pair
                .get(1)
                .map(|byte| (*byte as char).to_digit(16).unwrap_or(0) as u8)
                .unwrap_or(0);
            high << 4 | low
        })
        .collect()
}

fn code_of(bytes: &[u8]) -> Option<u16> {
    Some(match bytes.len() {
        1 => bytes[0] as u16,
        2 => u16::from_be_bytes([bytes[0], bytes[1]]),
        _ => return None,
    })
}

fn utf16_units(bytes: &[u8]) -> Vec<u16> {
    bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u16::from_be_bytes(*pair))
        .collect()
}

fn utf16_string(bytes: &[u8]) -> String {
    String::from_utf16_lossy(&utf16_units(bytes))
}

fn extract_docx(path: &Path) -> Option<String> {
    let mut text = String::new();
    zip_text(
        path,
        |name| name == "word/document.xml",
        &["w:t"],
        &mut text,
    );
    finish_zip_text(text)
}

fn extract_xlsx(path: &Path) -> Option<String> {
    let mut text = String::new();
    // Shared strings are the cell values; inline strings appear inside the
    // sheets themselves.
    zip_text(
        path,
        |name| name.starts_with("xl/sharedStrings"),
        &["t"],
        &mut text,
    );
    zip_text(
        path,
        |name| name.starts_with("xl/worksheets/sheet"),
        &["t"],
        &mut text,
    );
    finish_zip_text(text)
}

fn extract_pptx(path: &Path) -> Option<String> {
    let mut text = String::new();
    zip_text(
        path,
        |name| name.starts_with("ppt/slides/slide") && name.ends_with(".xml"),
        &["a:t"],
        &mut text,
    );
    finish_zip_text(text)
}

fn finish_zip_text(text: String) -> Option<String> {
    let text = cap(clean(&text));
    (!text.is_empty()).then_some(text)
}

/// Append the text of every matching entry in a zip to `out`.
fn zip_text(path: &Path, keep: impl Fn(&str) -> bool, tags: &[&str], out: &mut String) {
    let Ok(bytes) = std::fs::read(path) else {
        return;
    };
    let cursor = std::io::Cursor::new(bytes);
    let Ok(mut archive) = zip::ZipArchive::new(cursor) else {
        return;
    };
    for index in 0..archive.len() {
        let Ok(mut file) = archive.by_index(index) else {
            continue;
        };
        let name = file.name().to_string();
        if !keep(&name) {
            continue;
        }
        // A single part bigger than this is not a document we want to hold.
        if file.size() > 8 * 1024 * 1024 {
            continue;
        }
        let mut xml = String::new();
        if file.read_to_string(&mut xml).is_err() {
            continue;
        }
        for tag in tags {
            collect_tag(&xml, tag, out);
        }
        if out.len() > MAX_EXTRACTED_BYTES {
            break;
        }
    }
}

/// Append the contents of every `<tag>…</tag>` in `xml`.
///
/// A deliberately small XML reader: Office documents put their text in leaf
/// elements, so there is no nesting to model. It still checks the character
/// after the tag name, because `<w:tbl>` must not be read as `<w:t>`.
fn collect_tag(xml: &str, tag: &str, out: &mut String) {
    let open = format!("<{tag}");
    let close = format!("</{tag}>");
    let mut rest = xml;
    while let Some(start) = rest.find(&open) {
        let after_name = &rest[start + open.len()..];
        if !after_name.starts_with(['>', ' ']) {
            rest = after_name;
            continue;
        }
        let Some(gt) = after_name.find('>') else {
            break;
        };
        let body = &after_name[gt + 1..];
        let Some(end) = body.find(&close) else {
            break;
        };
        push_unescaped(&body[..end], out);
        out.push(' ');
        rest = &body[end + close.len()..];
    }
}

fn push_unescaped(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        let Some(semicolon) = after.find(';') else {
            out.push_str(after);
            return;
        };
        let entity = &after[1..semicolon];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(character) => out.push(character),
            None => out.push_str(&after[..=semicolon]),
        }
        rest = &after[semicolon + 1..];
    }
    out.push_str(rest);
}

fn cap(text: String) -> String {
    if text.len() <= MAX_EXTRACTED_BYTES {
        return text;
    }
    let mut end = MAX_EXTRACTED_BYTES;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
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

/// The first `needle` in `haystack`, ignoring ASCII case.
///
/// The index keeps one copy of each document instead of a lowercased twin, so
/// the fold happens here: `memchr2` finds the first byte in either case (the
/// SIMD scan, which is where the time goes) and the rest is compared byte by
/// byte. Folding is ASCII-only, exactly as `to_ascii_lowercase` was.
fn find_ci(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    let (&first, rest) = needle.split_first()?;
    let lower = first.to_ascii_lowercase();
    let upper = first.to_ascii_uppercase();
    let mut start = from;
    while start + needle.len() <= haystack.len() {
        let offset = memchr::memchr2(lower, upper, &haystack[start..])?;
        let position = start + offset;
        if position + needle.len() > haystack.len() {
            return None;
        }
        if haystack[position + 1..position + needle.len()].eq_ignore_ascii_case(rest) {
            return Some(position);
        }
        start = position + 1;
    }
    None
}

/// How many times `needle` appears, up to `cap`.
fn count_ci(haystack: &[u8], needle: &[u8], cap: usize) -> usize {
    let step = needle.len().max(1);
    let mut count = 0;
    let mut from = 0;
    while count < cap {
        let Some(position) = find_ci(haystack, needle, from) else {
            break;
        };
        count += 1;
        from = position + step;
    }
    count
}

/// A short window around the first hit, on character boundaries.
fn snippet(text: &str, needle: &str) -> String {
    let Some(position) = find_ci(text.as_bytes(), needle.as_bytes(), 0) else {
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

    use std::io::Write;

    fn temp(name: &str) -> PathBuf {
        // The test harness may run a test more than once in one process (it
        // does for these), so the folder carries a counter as well as the pid:
        // two instances sharing a path would delete each other's files.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let serial = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "flint-content-{}-{serial}-{name}",
            std::process::id()
        ))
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
        let snippet = snippet(text, "微信");
        assert!(snippet.contains("微信"));
    }

    #[test]
    fn case_is_folded_while_matching() {
        assert_eq!(find_ci(b"aBcAbC", b"abc", 0), Some(0));
        assert_eq!(find_ci(b"aBcAbC", b"abc", 1), Some(3));
        assert_eq!(find_ci(b"aBc", b"abcd", 0), None);
        assert_eq!(find_ci(b"", b"a", 0), None);
        assert_eq!(find_ci(b"aaaa", b"aa", 0), Some(0));
        assert_eq!(count_ci(b"aaXaA", b"aa", 4), 2);
        assert_eq!(count_ci(b"aaXaA", b"aa", 1), 1);
    }

    #[test]
    fn content_only_terms_ignore_the_name() {
        // The word is in the name but not the text: `content:` must not match.
        let index = index_with("content-only", &[("invoice-notes.md", "the total due")]);
        let filters = flint_core::query_syntax::parse("content:invoice");
        assert!(
            index.search_scoped("", &filters, 10).is_empty(),
            "a name-only hit must not match `content:`"
        );
        // The word is in the text: it matches.
        let index = index_with("content-only", &[("notes.md", "invoice attached")]);
        let filters = flint_core::query_syntax::parse("content:invoice");
        assert_eq!(index.search_scoped("", &filters, 10).len(), 1);
    }

    #[test]
    fn plain_words_still_match_the_name_or_the_text() {
        let index = index_with("plain-words", &[("budget.md", "quarterly figures")]);
        let filters = flint_core::query_syntax::parse("budget");
        assert_eq!(index.search_scoped("", &filters, 10).len(), 1);
        let filters = flint_core::query_syntax::parse("quarterly");
        assert_eq!(index.search_scoped("", &filters, 10).len(), 1);
        let filters = flint_core::query_syntax::parse("absent");
        assert!(index.search_scoped("", &filters, 10).is_empty());
    }

    #[test]
    fn globs_narrow_the_content_name() {
        let index = index_with(
            "content-glob",
            &[("report.pdf", "the report"), ("notes.txt", "the notes")],
        );
        let filters = flint_core::query_syntax::parse("*.pdf report");
        let hits = index.search_scoped("", &filters, 10);
        assert_eq!(hits.len(), 1, "only the .pdf document matches");
        assert_eq!(index.docs[hits[0].index].name, "report.pdf");

        // A negated glob excludes.
        let filters = flint_core::query_syntax::parse("report -*.pdf");
        assert!(index.search_scoped("", &filters, 10).is_empty());
    }

    #[test]
    fn negated_words_match_neither_name_nor_text() {
        let index = index_with(
            "negated-words",
            &[("invoice.md", "the invoice"), ("draft.md", "the invoice")],
        );
        let filters = flint_core::query_syntax::parse("invoice -draft");
        let hits = index.search_scoped("", &filters, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(index.docs[hits[0].index].name, "invoice.md");
    }

    #[test]
    fn a_query_matches_regardless_of_case_and_keeps_the_original_text() {
        // One copy of the text, not two: the answer still shows the casing the
        // document was written in.
        let index = index_with("case", &[("notes.md", "The Zebra Crossing report")]);
        for needle in ["zebra", "ZEBRA", "ZeBrA"] {
            let hits = index.search(needle, 10);
            assert_eq!(hits.len(), 1, "{needle} should match");
            assert!(
                hits[0].snippet.contains("Zebra"),
                "snippet should keep the document's casing, got {:?}",
                hits[0].snippet
            );
        }
    }

    #[test]
    fn the_newest_documents_keep_the_budget() {
        let dir = temp("newest-first");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let write = |name: &str, word: &str, days_ago: u64| {
            let path = dir.join(name);
            // Fifty bytes each, so the budget below holds exactly two.
            std::fs::write(&path, format!("{word} {}", "x".repeat(43))).unwrap();
            let when =
                std::time::SystemTime::now() - std::time::Duration::from_secs(days_ago * 86_400);
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_times(std::fs::FileTimes::new().set_modified(when))
                .unwrap();
        };
        write("oldest.md", "oldest", 30);
        write("middle.md", "middle", 10);
        write("newest.md", "newest", 1);

        // Room for two documents: the two most recently touched survive.
        let (index, _) = ContentIndex::refresh_within(std::slice::from_ref(&dir), Vec::new(), 100);
        assert_eq!(index.known(), 2);
        assert_eq!(index.search("newest", 10).len(), 1);
        assert_eq!(index.search("middle", 10).len(), 1);
        assert_eq!(index.search("oldest", 10).len(), 0);

        // Newest first also decides a tie in the answer order.
        let order: Vec<String> = index
            .search("x", 10)
            .into_iter()
            .map(|hit| index.docs[hit.index].name.clone())
            .collect();
        assert_eq!(order, vec!["newest.md", "middle.md"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_status_line_explains_a_build() {
        let text = status_line(false).expect("a build has something to say");
        assert!(text.contains("索引"), "got {text:?}");
        assert!(status_line(true).is_none(), "a ready index stays quiet");
    }

    #[test]
    fn a_plugin_with_no_folders_is_ready_at_once() {
        // Nothing to walk means nothing to wait for; a permanent "building"
        // line on a machine without those folders would be a lie.
        let plugin = ContentPlugin::new(Vec::new(), temp("ready-none").join("cache.bin"), false);
        assert!(plugin.status().is_none());
    }

    #[test]
    fn a_plugin_becomes_ready_after_its_first_pass() {
        let dir = temp("ready");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("notes.md"), "status words").unwrap();
        let plugin = ContentPlugin::new(vec![dir.clone()], dir.join("cache.bin"), false);

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while plugin.status().is_some() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(plugin.status().is_none(), "the first pass should be done");
        assert_eq!(plugin.query(&Query::new("status"), 10).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_panic_payload_becomes_a_reason() {
        let payload =
            std::panic::catch_unwind(|| panic!("unsupported encoding {}", "UniGB-UTF16-H"))
                .unwrap_err();
        // `as_ref()` matters: passing the `Box` itself would downcast as a
        // `Box`, and every reason would read "panicked".
        assert_eq!(
            panic_message(payload.as_ref()),
            "unsupported encoding UniGB-UTF16-H"
        );
    }

    #[test]
    fn a_cmap_is_read_without_expanding_its_ranges() {
        // The `>>` used to be neither consumed nor skipped: the reader looped
        // forever, pushing an empty token each round until memory ran out.
        let tokenised = tokens("<< /Type /XObject >> beginbfchar <0001> <004E> endbfchar");
        assert!(tokenised.len() < 12, "got {} tokens", tokenised.len());

        let map = parse_cmap(b"beginbfchar <0001> <004E> endbfchar");
        assert_eq!(map.chars.get(&1).cloned(), Some(vec![0x004E]));

        // A counted-up range answers by arithmetic, not by 65,536 entries.
        let map = parse_cmap(b"beginbfrange <0010> <0012> <0041> endbfrange");
        assert!(map.chars.is_empty());
        assert_eq!(map.ranges, vec![(0x10, 0x12, 0x41)]);
        let mut text = String::new();
        map.decode(&[0x00, 0x11], &mut text);
        assert_eq!(text, "B");

        // The array form names each destination.
        let map = parse_cmap(b"beginbfrange <0002> <0003> [<4E2D> <6587>] endbfrange");
        let mut text = String::new();
        map.decode(&[0x00, 0x02, 0x00, 0x03], &mut text);
        assert_eq!(text, "中文");

        // The whole code space in one rule stays one rule.
        let map = parse_cmap(b"beginbfrange <0000> <FFFF> <4E00> endbfrange");
        assert_eq!(map.ranges.len(), 1);
        assert!(map.chars.is_empty());
    }

    #[test]
    fn a_unicode_cmap_font_is_read_as_utf16() {
        // `UniGB-UCS2-H` and friends: the bytes are the code points.
        let font = Font {
            unicode: true,
            ..Default::default()
        };
        let mut text = String::new();
        font.decode(&[0x4E, 0x2D, 0x65, 0x87], &mut text);
        assert_eq!(text, "中文");
    }

    /// Ask one PDF what the indexer makes of it, fallback included:
    /// `FLINT_PDF=/path cargo test -p flint-plugin-content probe_pdf -- --ignored --nocapture`
    #[test]
    #[ignore = "needs FLINT_PDF"]
    fn probe_pdf() {
        let Ok(path) = std::env::var("FLINT_PDF") else {
            return;
        };
        let path = PathBuf::from(path);
        let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        match extract_pdf(&path, size) {
            Some(text) => println!(
                "OK {} chars: {:?}",
                text.chars().count(),
                text.chars().take(160).collect::<String>()
            ),
            None => println!("NO TEXT"),
        }
    }

    /// The real folders, for numbers rather than assertions:
    /// `cargo test --release -p flint-plugin-content real_corpus -- --ignored --nocapture`
    #[test]
    #[ignore = "reads the real documents folder"]
    fn real_corpus() {
        let roots = ContentPlugin::default_roots();
        let started = std::time::Instant::now();
        let index = ContentIndex::build(&roots);
        println!(
            "build {:?} known={} docs={} text={:.1} MB",
            started.elapsed(),
            index.known(),
            index.len(),
            index.total as f64 / (1024.0 * 1024.0)
        );
        for needle in ["the", "e", "会议", "zzzznothing"] {
            let mut samples = Vec::new();
            for _ in 0..5 {
                let began = std::time::Instant::now();
                let hits = index.search(needle, 12);
                samples.push(began.elapsed().as_secs_f64() * 1000.0);
                std::hint::black_box(hits);
            }
            samples.sort_by(|a, b| a.total_cmp(b));
            println!(
                "{needle:?}: p50 {:.1} ms p95 {:.1} ms",
                samples[2], samples[4]
            );
        }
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

    // --- caching ----------------------------------------------------------

    #[test]
    fn a_save_is_applied_without_walking_the_folder() {
        let dir = temp("apply");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("first.md"), "old words").unwrap();
        let (mut index, _) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());

        // A new file, named by the watcher.
        let added = dir.join("second.md");
        std::fs::write(&added, "zebra appears here").unwrap();
        assert!(index.apply(std::slice::from_ref(&added)));
        assert_eq!(index.len(), 2);
        assert_eq!(index.search("zebra", 10).len(), 1);

        // The same file again: nothing moved, so nothing is read.
        assert!(!index.apply(std::slice::from_ref(&added)));

        // Content changes, size and mtime move with it.
        std::fs::write(&added, "the lion left and a giraffe arrived").unwrap();
        assert!(index.apply(std::slice::from_ref(&added)));
        assert_eq!(index.search("zebra", 10).len(), 0);
        assert_eq!(index.search("giraffe", 10).len(), 1);

        // Deleting it stops it answering.
        std::fs::remove_file(&added).unwrap();
        assert!(index.apply(std::slice::from_ref(&added)));
        assert_eq!(index.len(), 1);
        assert_eq!(index.search("giraffe", 10).len(), 0);
    }

    #[test]
    fn an_event_inside_a_skipped_folder_does_not_sneak_in() {
        let dir = temp("apply-noise-dir");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::write(dir.join("kept.md"), "words").unwrap();
        let (mut index, _) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());
        assert_eq!(index.known(), 1);

        // A build writes into a folder the walk skips. The watcher reports the
        // file by path, which never passes the walk's filters.
        let generated = dir.join("target/generated.rs");
        std::fs::write(&generated, "fn generated() {}").unwrap();
        assert!(
            !index.apply(std::slice::from_ref(&generated)),
            "target/ is not indexed, so an event inside it must not be either"
        );
        assert_eq!(index.known(), 1);

        // Outside the roots is the same answer.
        let elsewhere =
            std::env::temp_dir().join(format!("flint-content-{}-outside.md", std::process::id()));
        std::fs::write(&elsewhere, "outside").unwrap();
        assert!(!index.apply(std::slice::from_ref(&elsewhere)));
        let _ = std::fs::remove_file(&elsewhere);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_apply_ignores_paths_the_index_never_wanted() {
        let dir = temp("apply-noise");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("kept.md"), "words").unwrap();
        let (mut index, _) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());

        std::fs::write(dir.join("photo.png"), b"\x89PNG").unwrap();
        std::fs::write(dir.join(".env"), "SECRET=1").unwrap();
        let noise = [dir.join("photo.png"), dir.join(".env"), dir.join("gone")];
        assert!(!index.apply(&noise), "none of these is a document");
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn an_unreadable_document_is_not_parsed_again() {
        let dir = temp("unreadable");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Not a PDF at all: the parser refuses it.
        std::fs::write(dir.join("broken.pdf"), b"this is not a pdf").unwrap();

        let (first, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());
        assert!(changed);
        // The file is remembered with no text, so the decision is cached...
        assert_eq!(first.len(), 0, "nothing searchable came out of it");
        assert_eq!(first.known(), 1, "but the file is remembered");
        assert!(first.docs[0].text.is_empty());

        // ...and the next refresh reuses it instead of parsing it again.
        let (second, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), first.docs);
        assert!(!changed, "an unreadable file must not be retried");
        assert_eq!(second.known(), 1);
    }

    #[test]
    fn a_refresh_reuses_unchanged_files() {
        let dir = temp("refresh");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.md"), "first version").unwrap();

        let (first, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());
        assert!(changed);
        assert_eq!(first.len(), 1);

        let (second, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), first.docs);
        assert!(!changed, "nothing moved, so nothing is re-read");
        assert_eq!(second.len(), 1);

        std::fs::write(dir.join("a.md"), "second version, longer").unwrap();
        let (third, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), second.docs);
        assert!(changed);
        assert!(third.search("second", 10).len() == 1);
        assert!(third.search("first", 10).is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_refresh_drops_deleted_files() {
        let dir = temp("deleted");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.md"), "keep").unwrap();
        std::fs::write(dir.join("b.md"), "gone").unwrap();

        let (first, _) = ContentIndex::refresh(std::slice::from_ref(&dir), Vec::new());
        assert_eq!(first.len(), 2);
        std::fs::remove_file(dir.join("b.md")).unwrap();

        let (second, changed) = ContentIndex::refresh(std::slice::from_ref(&dir), first.docs);
        assert!(changed);
        assert_eq!(second.len(), 1);
        assert!(second.search("gone", 10).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // --- document formats -------------------------------------------------

    fn write_zip(name: &str, parts: &[(&str, &str)]) -> PathBuf {
        let dir = temp(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        for (part, body) in parts {
            zip.start_file(*part, options).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[test]
    fn docx_text_is_extracted() {
        let path = write_zip(
            "docx",
            &[(
                "word/document.xml",
                r#"<w:document><w:body><w:p><w:r><w:t>Quarterly</w:t></w:r><w:r><w:t xml:space="preserve"> report</w:t></w:r></w:p></w:body></w:document>"#,
            )],
        );
        let text = extract_docx(&path).expect("a docx with text");
        assert!(text.contains("Quarterly report"), "{text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn xlsx_shared_strings_are_extracted() {
        let path = write_zip(
            "xlsx",
            &[(
                "xl/sharedStrings.xml",
                r#"<sst><si><t>Revenue</t></si><si><t>Q1</t></si></sst>"#,
            )],
        );
        let text = extract_xlsx(&path).expect("shared strings");
        assert!(text.contains("Revenue") && text.contains("Q1"), "{text}");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn pptx_slide_text_is_extracted() {
        let path = write_zip(
            "pptx",
            &[(
                "ppt/slides/slide1.xml",
                r#"<p:sld><a:t>Roadmap</a:t><a:t>Next quarter</a:t></p:sld>"#,
            )],
        );
        let text = extract_pptx(&path).expect("slide text");
        assert!(text.contains("Roadmap") && text.contains("Next quarter"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn xml_entities_are_decoded_and_nested_tags_are_not_mistaken() {
        let mut out = String::new();
        collect_tag(
            "<w:tbl><w:t>A &amp; B</w:t></w:tbl><w:t>C</w:t>",
            "w:t",
            &mut out,
        );
        let text = clean(&out);
        assert_eq!(text, "A & B C", "w:tbl must not be read as w:t");
    }

    #[test]
    fn a_pdf_with_a_text_layer_is_extracted() {
        let dir = temp("pdf");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sample.pdf");
        std::fs::write(&path, minimal_pdf("Hello PDF")).unwrap();

        let text = extract_pdf(&path, std::fs::metadata(&path).unwrap().len());
        assert!(
            text.as_deref()
                .is_some_and(|text| text.contains("Hello PDF")),
            "text layer: {text:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The smallest PDF with a text layer that a real parser accepts.
    fn minimal_pdf(text: &str) -> Vec<u8> {
        let content = format!("BT /F1 12 Tf 10 100 Td ({text}) Tj ET");
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 300 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>".to_string(),
            format!(
                "<< /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (index, body) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", index + 1));
        }
        let xref = pdf.len();
        pdf.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
        pdf.push_str("0000000000 65535 f \n");
        for offset in &offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        ));
        pdf.into_bytes()
    }
}
