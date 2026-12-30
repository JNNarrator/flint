//! Compact, full-disk index.
//!
//! The per-entry design in `index.rs` (a `String`, a `PathBuf`, a `String`) is
//! comfortable at ~100k entries and unaffordable at full-disk scale: a
//! `PathBuf` alone is 24 bytes plus a heap allocation, so 2.6M entries cost
//! hundreds of megabytes. This module keeps the same information in two flat
//! byte buffers plus a fixed-size record table:
//!
//! - `names`: every file name, concatenated, no per-entry allocation
//! - `dirs`:  every containing directory, concatenated, deduplicated
//! - `nodes`: one 20-byte record per entry (kind, parent, name offset/len)
//!
//! The result is ~50 bytes per entry including the names, which is what makes
//! "index the whole disk" a defensible default rather than a memory hazard.
//!
//! Every entry stores its containing directory id rather than its parent entry,
//! which is what lets a directory be stored once no matter how many files it
//! holds. Incremental updates are not implemented yet: today an index is built
//! by a full scan, and a watcher would have to update `dir_spans` and rebuild.
//! That is the next milestone, and it is why the format is versioned.

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// Bumped to 6 when location ranking changed (mounted volumes are demoted and
/// standard application directories are preferred). Earlier versions were 5
/// for Windows paths and 4 for pinyin aliases. An older index fails to load,
/// which makes the app rebuild rather than silently keeping stale scores.
const MAGIC: &[u8; 8] = b"FLNTSLB6";
/// One record per entry, written field by field, little-endian.
const NODE_BYTES: usize = 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    App,
}

impl Kind {
    fn to_u8(self) -> u8 {
        match self {
            Kind::File => 0,
            Kind::Dir => 1,
            Kind::App => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => Kind::Dir,
            2 => Kind::App,
            _ => Kind::File,
        }
    }
}

#[derive(Debug, Default)]
pub struct SlabStats {
    pub nodes: usize,
    pub dirs: usize,
    pub name_bytes: usize,
    pub build_us: u64,
    pub truncated: bool,
}

/// Returned by `search` so callers can render without touching internals.
#[derive(Debug, Clone)]
pub struct Hit {
    pub node: u32,
    pub score: f32,
}

/// Keep the highest-scoring hit per node, then rank the survivors.
///
/// Both query paths can report a node more than once: chunk boundaries overlap,
/// and one app may match through several aliases (initials and full pinyin) at
/// different scores. Deduplicating by score alone would leave a lower-scoring
/// copy behind when another node sits between the two, so group by node first.
fn rank(hits: &mut Vec<Hit>) {
    hits.sort_unstable_by(|a, b| {
        a.node
            .cmp(&b.node)
            .then_with(|| b.score.total_cmp(&a.score))
    });
    hits.dedup_by(|a, b| a.node == b.node);
    hits.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.node.cmp(&b.node))
    });
}

/// Case-insensitive equality for one candidate against the query. ASCII
/// names (the common case) fold without allocating.
fn same_text(a: &str, b: &str) -> bool {
    if a.is_ascii() && b.is_ascii() {
        a.eq_ignore_ascii_case(b)
    } else {
        a.to_lowercase() == b.to_lowercase()
    }
}

/// Whether `name` ends in `.ext` (either case), as a file name and not a
/// dot-prefixed one.
fn has_extension(name: &str, ext: &str) -> bool {
    name.len() > ext.len() + 1
        && name.as_bytes()[name.len() - ext.len() - 1] == b'.'
        && name[name.len() - ext.len()..].eq_ignore_ascii_case(ext)
}

/// `hay` holds `needle` ignoring ASCII case. `needle` arrives lower-case from
/// the parser; `hay` is a directory path as the index stored it.
fn contains_folded(hay: &str, needle: &str) -> bool {
    let hay = hay.as_bytes();
    let needle = needle.as_bytes();
    if needle.is_empty() || needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len())
        .any(|window| window.eq_ignore_ascii_case(needle))
}

/// Score a word of the query where it was actually found in a name.
///
/// `fuzzy_score_ci` is built for loose subsequences and refuses a match far
/// from the start of a long name; a substring found by the scan is not that,
/// so a far one is scored from its own position, without the prefix credit.
fn word_score(name: &str, term: &str, at: usize) -> i32 {
    if let Some(score) = crate::ranking::fuzzy_score_ci(name, term) {
        return score;
    }
    let Some(rest) = name.get(at..) else {
        return 0;
    };
    crate::ranking::fuzzy_score_ci(rest, term).unwrap_or(0) - 60
}

/// The words of a multi-word search joined and folded, for the ASCII fast
/// path of the phrase check; `None` when a word is not ASCII.
fn ascii_phrase_needle(terms: &[&str]) -> Option<Vec<u8>> {
    let mut needle = Vec::new();
    for term in terms {
        if !term.is_ascii() {
            return None;
        }
        needle.extend(
            term.bytes()
                .filter(|b| b.is_ascii_alphanumeric())
                .map(|b| b.to_ascii_lowercase()),
        );
    }
    (!needle.is_empty()).then_some(needle)
}

/// Do the words of a multi-word search run together in `name`, in typed order?
/// ASCII fast path - no allocation, one pass per starting byte.
fn ascii_phrase_in_name(name: &str, needle: &[u8]) -> bool {
    let bytes = name.as_bytes();
    for start in 0..bytes.len() {
        let mut matched = 0usize;
        for &b in &bytes[start..] {
            if !b.is_ascii_alphanumeric() {
                continue;
            }
            if b.to_ascii_lowercase() != needle[matched] {
                break;
            }
            matched += 1;
            if matched == needle.len() {
                return true;
            }
        }
    }
    false
}

/// The phrase check, with the fast path for ASCII names and words.
fn phrase_matches(name: &str, terms: &[&str], ascii_needle: Option<&[u8]>) -> bool {
    match ascii_needle {
        Some(needle) if name.is_ascii() => ascii_phrase_in_name(name, needle),
        _ => phrase_in_name(name, terms),
    }
}

/// Do `terms` appear in `name` one after the other, in the order typed, with
/// nothing but separators (or nothing) between them? `Bits and Bobs`,
/// `bits_and_bobs` and `BitsAndBobs` all count for `bits and bobs`.
fn phrase_in_name(name: &str, terms: &[&str]) -> bool {
    fn words(text: &str) -> Vec<char> {
        text.chars()
            .filter(|c| c.is_alphanumeric())
            .flat_map(|c| c.to_lowercase())
            .collect()
    }
    let name = words(name);
    let needle: Vec<char> = terms.iter().flat_map(|term| words(term)).collect();
    if needle.is_empty() || needle.len() > name.len() {
        return false;
    }
    name.windows(needle.len())
        .any(|window| window == needle.as_slice())
}

/// How much to distrust a match purely because of where it lives.
///
/// Indexing the whole disk is the right default - people keep things in
/// unexpected places - but it means `~/.cache/puppeteer/chrome` competes with
/// `Google Chrome.app` on the same query. Rather than dropping those
/// directories (which loses real results), every candidate is scored down by
/// where it sits. The penalty is applied per directory at intern time so the
/// search loop itself stays a single array read.
fn path_penalty(dir: &str) -> i16 {
    const HARD: i16 = 90;
    const SOFT: i16 = 40;

    for needle in [
        "/.cache/",
        "/Library/Caches/",
        "/Library/Application Support/",
        "/node_modules/",
        "/.git/",
        "/target/",
        "/__pycache__/",
    ] {
        if dir.contains(needle) {
            return HARD;
        }
    }
    for needle in [
        "/Library/",
        "/.local/",
        "/.config/",
        "/.npm/",
        "/.gradle/",
        "/.m2/",
        "/.rustup/",
        "/.cargo/",
    ] {
        if dir.contains(needle) {
            return SOFT;
        }
    }
    if dir.starts_with("/System/") {
        return HARD;
    }
    // Mounted disk images (usually the installer DMG an app was downloaded
    // in) and external volumes are real paths and stay searchable, but the
    // copy installed on the local disk should outrank them.
    if dir == "/Volumes" || dir.starts_with("/Volumes/") {
        return SOFT;
    }
    // Windows has the same trees under drive roots. Only the top of the drive
    // counts: `\Windows\` anywhere would also hit the Start Menu, which lives
    // under `Microsoft\Windows` and is exactly what someone is searching.
    let bytes = dir.as_bytes();
    if bytes.len() >= 3 && bytes[1] == b':' && bytes[2] == b'\\' {
        let top = dir[3..].split('\\').next().unwrap_or("");
        if top.eq_ignore_ascii_case("Windows") || top.eq_ignore_ascii_case("$Recycle.Bin") {
            return HARD;
        }
        if top.eq_ignore_ascii_case("ProgramData") {
            return SOFT;
        }
    }
    0
}

/// Bonus for applications that live where applications are actually installed.
///
/// The same bundle can exist in several places at once: `/Applications`, the
/// DMG under `/Volumes`, a copy in Downloads, or a build output. Their name
/// scores are identical, so without a location signal the tie falls to
/// whichever path the scan saw first (often the mounted DMG). This lifts the
/// installed copy above the rest. It is deliberately small: it should break
/// ties and favour real installs without letting a weak match in
/// `/Applications` beat a much better name match elsewhere.
fn app_location_bonus(dir: &str) -> i16 {
    const BONUS: i16 = 30;

    if dir == "/Applications" || dir.starts_with("/Applications/") {
        return BONUS;
    }
    // Per-user installs live in ~/Applications (and its subfolders).
    if let Some(rest) = dir.strip_prefix("/Users/")
        && let Some((_user, remainder)) = rest.split_once('/')
        && (remainder == "Applications" || remainder.starts_with("Applications/"))
    {
        return BONUS;
    }
    // Windows installs show up as Start Menu shortcuts or binaries under
    // Program Files, whatever drive letter they sit on.
    let lower = dir.to_ascii_lowercase();
    if lower.contains(r"\start menu\programs")
        || lower.contains(r"\program files\")
        || lower.ends_with(r"\program files")
        || lower.contains(r"\program files (x86)\")
        || lower.ends_with(r"\program files (x86)")
    {
        return BONUS;
    }
    0
}

#[derive(Debug, Default)]
pub struct SlabIndex {
    nodes: Vec<u8>,
    names: Vec<u8>,
    dirs: Vec<u8>,
    /// dir id -> (offset, len) into `dirs`
    dir_spans: Vec<(u32, u32)>,
    /// dir id -> ranking penalty. Computed once when the directory is interned
    /// so the hot loop pays a single array read instead of re-parsing a path.
    dir_penalty: Vec<i16>,
    /// dir id -> app-only bonus for standard install locations. Derived from
    /// the directory string, so it is recomputed on load, not persisted.
    dir_app_bonus: Vec<i16>,
    dir_ids: rustc_hash::FxHashMap<Box<str>, u32>,
    stats: SlabStats,
    kind_at: Vec<Kind>,
    /// The same names, lowercased, byte-for-byte parallel to `names`.
    ///
    /// This is what makes full-disk search fast: the names of 1.5M files sit in
    /// one contiguous buffer, so a query becomes a single SIMD substring scan
    /// (via `memchr::memmem`) over ~20 MB instead of 1.5M independent fuzzy
    /// evaluations. The extra copy costs ~20 MB and saves an order of magnitude
    /// in latency.
    names_lower: Vec<u8>,
    /// Name offsets in ascending order, for mapping a byte offset found in
    /// `names_lower` back to its node.
    name_offsets: Vec<u32>,
    /// Node ids ordered by lowercased name, so a short query can binary-search
    /// its prefix range instead of scanning the whole buffer. Empty until
    /// `finalize` is called.
    sorted_nodes: Vec<u32>,
    /// Bumped on every mutation, so a caller that caches anything derived from
    /// the names (a typo-correction vocabulary) can tell when it went stale.
    revision: u64,
    /// Ceiling on how many candidates a substring query will score. A two-letter
    /// query matches a large fraction of the disk; scoring all of it is what
    /// made p95 exceed a frame. The cap trades an exact ranking of the tail for
    /// a bounded latency, and the tail is not what anyone picks from.
    candidate_cap: usize,
    /// Hash of the full path -> node, so a watcher event can find the entry it
    /// refers to without scanning 600k rows. Built by `finalize`, maintained by
    /// `push`.
    ///
    /// A 64-bit hash can collide. Lookups therefore verify the reconstructed
    /// path before trusting the hit - a wrong tombstone would silently hide a
    /// file from search, and silent wrongness is the one thing an index must
    /// not do.
    by_path: rustc_hash::FxHashMap<u64, u32>,
    /// Localized display names (an app's Chinese name, say) that should also
    /// match a query, parallel to `alias_node`. Only applications carry one:
    /// files are named by whoever made them, not localized.
    alias_lower: Vec<Vec<u8>>,
    /// The node each alias belongs to, parallel to `alias_lower`.
    alias_node: Vec<u32>,
}

const NODE_LEN: usize = NODE_BYTES;

/// Byte offset of the tombstone flag inside a node record. Bytes 12..20 were
/// reserved for exactly this kind of addition, so the record size did not have
/// to change.
const NODE_DELETED: usize = 12;

/// Canonical form used for every path the index stores or looks up.
///
/// Windows `canonicalize` returns verbatim paths (`\\?\C:\...`) while
/// filesystem events report the plain form. Without this the two never match and
/// a watched file looks like a different file. On other platforms this is the
/// identity function.
pub fn normalize(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let text = path.to_string_lossy();
        if let Some(rest) = text.strip_prefix("\\\\?\\UNC\\") {
            return PathBuf::from(format!("\\\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix("\\\\?\\") {
            return PathBuf::from(rest.to_string());
        }
    }
    path.to_path_buf()
}

fn hash_path(path: &Path) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    normalize(path).hash(&mut hasher);
    hasher.finish()
}

/// Above this many candidates, short queries switch from scoring every match
/// to scoring the ones that match at a word boundary first.
const DEFAULT_CANDIDATE_CAP: usize = 40_000;

/// What all the words of a multi-word search running together in a name adds
/// (`bits and bobs` on `Bits and Bobs`). About half a step of the single-word
/// score - a prefix is worth 60 - so it decides between names that match
/// about equally well and never overrules a better single-word match.
const PHRASE_BONUS: f32 = 30.0;

/// What each further word found in the name adds on top of the best word's
/// score. Four words still add less than one step of `fuzzy_score`.
const EXTRA_TERM_BONUS: f32 = 10.0;

impl SlabIndex {
    pub fn new() -> Self {
        Self {
            candidate_cap: DEFAULT_CANDIDATE_CAP,
            ..Default::default()
        }
    }

    /// Build the lookup structures that depend on the full node set. Must be
    /// called after scanning and before querying or saving.
    pub fn finalize(&mut self) {
        self.revision += 1;
        let mut order: Vec<u32> = (0..self.kind_at.len() as u32).collect();
        order.sort_unstable_by(|&a, &b| self.name_lower_bytes(a).cmp(self.name_lower_bytes(b)));
        self.sorted_nodes = order;

        self.by_path.clear();
        for node in 0..self.kind_at.len() as u32 {
            self.by_path.insert(hash_path(&self.path(node)), node);
        }
    }

    /// Find the live node for a path.
    ///
    /// The hash bucket is verified by comparing the reconstructed path, so a
    /// collision costs a miss rather than a wrong answer.
    pub fn find_path(&self, path: &Path) -> Option<u32> {
        let node = *self.by_path.get(&hash_path(path))?;
        if normalize(&self.path(node)) == normalize(path) && !self.is_deleted(node) {
            Some(node)
        } else {
            None
        }
    }

    /// Is this entry a tombstone?
    #[inline]
    pub fn is_deleted(&self, node: u32) -> bool {
        self.nodes[node as usize * NODE_LEN + NODE_DELETED] != 0
    }

    #[inline]
    /// Which mutation the index is at. A caller that caches anything derived
    /// from the names (a typo-correction vocabulary) compares this with the
    /// value it cached, and rebuilds when they differ - the vocabulary is a
    /// scan of every name, so it is not rebuilt per query.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    fn set_deleted(&mut self, node: u32, deleted: bool) {
        self.revision += 1;
        self.nodes[node as usize * NODE_LEN + NODE_DELETED] = deleted as u8;
    }

    /// Tombstone a path. The record stays in the arena: removing from a packed
    /// arena would mean renumbering every node, and a launcher's index is
    /// rebuilt wholesale long before tombstones become a memory problem.
    pub fn remove_path(&mut self, path: &Path) -> bool {
        let Some(node) = self.find_path(path) else {
            return false;
        };
        self.set_deleted(node, true);
        true
    }

    /// Add one path, or refresh the kind of an existing one.
    ///
    /// Returns true when a row was added. Used by the watcher: a file that
    /// appears gets a new row; a file that is already known only has its kind
    /// refreshed, because the path - and therefore the name and directory -
    /// cannot have changed.
    pub fn upsert_path(&mut self, path: &Path, kind: Kind) -> bool {
        if let Some(node) = self.find_path(path) {
            self.kind_at[node as usize] = kind;
            self.revision += 1;
            return false;
        }
        let Some(parent) = path.parent() else {
            return false;
        };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        let dir = self.intern_dir(parent);
        self.push(dir, kind, name);
        true
    }

    fn name_lower_bytes(&self, node: u32) -> &[u8] {
        let (off, len) = self.name_span(node);
        &self.names_lower[off..off + len]
    }

    /// Node range whose names start with `needle`, via binary search.
    ///
    /// The upper bound is the needle's lexicographic successor ("car" -> "cas"),
    /// which keeps both `partition_point` predicates monotone. Searching for the
    /// last byte that still starts with the prefix is not monotone and silently
    /// returns an empty range.
    fn prefix_range(&self, needle: &[u8]) -> std::ops::Range<usize> {
        let Some(upper) = successor(needle) else {
            // All-0xFF needle: every name at or after it matches.
            let start = self
                .sorted_nodes
                .partition_point(|&n| self.name_lower_bytes(n) < needle);
            return start..self.sorted_nodes.len();
        };
        let start = self
            .sorted_nodes
            .partition_point(|&n| self.name_lower_bytes(n) < needle);
        let end = self
            .sorted_nodes
            .partition_point(|&n| self.name_lower_bytes(n) < upper.as_slice());
        start..end.max(start)
    }

    pub fn stats(&self) -> &SlabStats {
        &self.stats
    }

    pub fn len(&self) -> usize {
        self.kind_at.len()
    }

    pub fn is_empty(&self) -> bool {
        self.kind_at.is_empty()
    }

    /// Every file name in the index, in node order.
    ///
    /// Only the typo correction path uses this: it builds a word
    /// vocabulary from the whole corpus, which is why it runs only when a
    /// search finds nothing - not on the hot, every-keystroke path.
    pub fn all_names(&self) -> Vec<String> {
        let mut out = Vec::with_capacity(self.kind_at.len());
        for node in 0..self.kind_at.len() as u32 {
            if self.is_deleted(node) {
                continue;
            }
            out.push(self.name(node).to_string());
        }
        out
    }

    /// Intern a directory path, returning its id. Parents are memory-cheap
    /// because the same directory is stored once no matter how many files it
    /// holds.
    pub fn intern_dir(&mut self, path: &Path) -> u32 {
        let key = path.to_string_lossy();
        if let Some(&id) = self.dir_ids.get(key.as_ref()) {
            return id;
        }
        let id = self.dir_spans.len() as u32;
        let offset = self.dirs.len() as u32;
        self.dirs.extend_from_slice(key.as_bytes());
        self.dir_spans.push((offset, key.len() as u32));
        self.dir_penalty.push(path_penalty(&key));
        self.dir_app_bonus.push(app_location_bonus(&key));
        self.dir_ids.insert(key.into_owned().into_boxed_str(), id);
        id
    }

    pub fn push(&mut self, dir: u32, kind: Kind, name: &str) {
        self.revision += 1;
        let name_offset = self.names.len() as u32;
        self.names.extend_from_slice(name.as_bytes());
        let rec = [
            kind.to_u8(),
            (dir & 0xFF) as u8,
            ((dir >> 8) & 0xFF) as u8,
            ((dir >> 16) & 0xFF) as u8,
        ];
        self.nodes.extend_from_slice(&rec);
        self.nodes.extend_from_slice(&name_offset.to_le_bytes());
        self.nodes
            .extend_from_slice(&(name.len() as u32).to_le_bytes());
        // remaining bytes reserved for future fields
        self.nodes.extend(std::iter::repeat_n(0u8, NODE_LEN - 12));
        self.kind_at.push(kind);
        self.name_offsets.push(name_offset);
        self.names_lower
            .extend(name.bytes().map(|b| b.to_ascii_lowercase()));

        // Keep the lookup current, but only once it exists: `push` runs during
        // the initial scan, before `finalize` builds the map, and rebuilding it
        // per file would make the scan quadratic.
        if !self.by_path.is_empty() {
            let node = (self.kind_at.len() - 1) as u32;
            let mut full = PathBuf::from(self.dir_str(dir));
            full.push(name);
            self.by_path.insert(hash_path(&full), node);
        }
    }

    /// Record an alternate name for a node - an application's localized
    /// display name - so a query in that language finds it even though the
    /// bundle name is in another. Apps only: a file's name is whatever its
    /// author chose, and translating every file would be noise.
    pub fn set_alias(&mut self, node: u32, alias: &str) {
        if alias.is_empty() {
            return;
        }
        self.alias_lower
            .push(alias.bytes().map(|b| b.to_ascii_lowercase()).collect());
        self.alias_node.push(node);
    }

    /// Score the alias names against the query and append any hits. Apps are a
    /// few hundred, so this is a linear pass rather than a scan; it is what
    /// makes typing 「微信」 find WeChat.
    fn alias_hits<F: Fn(u32) -> bool>(&self, needle: &str, hits: &mut Vec<Hit>, accept: &F) {
        for (alias, &node) in self.alias_lower.iter().zip(self.alias_node.iter()) {
            if self.is_deleted(node) || !accept(node) {
                continue;
            }
            let name = match std::str::from_utf8(alias) {
                Ok(name) => name,
                Err(_) => continue,
            };
            let Some(base) = crate::ranking::fuzzy_score_ci(name, needle) else {
                continue;
            };
            let mut score = base as f32;
            if self.kind(node) == Kind::App {
                score += 120.0;
                score += self.dir_app_bonus[self.parent(node) as usize] as f32;
            }
            score -= self.dir_penalty[self.parent(node) as usize] as f32;
            hits.push(Hit { node, score });
        }
    }

    #[inline]
    pub fn kind(&self, node: u32) -> Kind {
        self.kind_at[node as usize]
    }

    #[inline]
    fn parent(&self, node: u32) -> u32 {
        let base = node as usize * NODE_LEN;
        let b = &self.nodes[base + 1..base + 4];
        b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16
    }

    #[inline]
    fn name_span(&self, node: u32) -> (usize, usize) {
        let base = node as usize * NODE_LEN;
        let off = u32::from_le_bytes(self.nodes[base + 4..base + 8].try_into().unwrap()) as usize;
        let len = u32::from_le_bytes(self.nodes[base + 8..base + 12].try_into().unwrap()) as usize;
        (off, len)
    }

    pub fn name(&self, node: u32) -> &str {
        let (off, len) = self.name_span(node);
        std::str::from_utf8(&self.names[off..off + len]).unwrap_or("")
    }

    fn dir_str(&self, dir: u32) -> &str {
        let (off, len) = self.dir_spans[dir as usize];
        std::str::from_utf8(&self.dirs[off as usize..(off + len) as usize]).unwrap_or("")
    }

    /// Materialise a full path. Every node stores its containing directory, so
    /// this is one lookup and one join - never called during matching, only for
    /// the handful of rows actually rendered.
    pub fn path(&self, node: u32) -> PathBuf {
        Path::new(self.dir_str(self.parent(node))).join(self.name(node))
    }

    /// The directory an entry lives in, as stored. The same text
    /// `path(node).parent()` would give, without building the path - filters
    /// ask for it on every candidate of a scan.
    pub fn dir(&self, node: u32) -> &str {
        self.dir_str(self.parent(node))
    }

    pub fn size(&self, _node: u32) -> u64 {
        0
    }

    /// Raw single-threaded pass, exposed so the CLI can report what the scan
    /// itself costs separately from thread spawn and merge.
    pub fn scan_only(&self, needle: &str, limit: usize) -> Vec<Hit> {
        let mut hits = Vec::with_capacity(limit * 2);
        self.collect(needle, 0, &mut hits, limit, &|_| true);
        hits
    }

    /// Absorb every occurrence of `needle` found at or after `from_bytes`.
    ///
    /// Two phases, and the split is what makes full-disk search affordable:
    /// `memmem` does a SIMD substring scan over one flat buffer (gigabytes per
    /// second), and only the entries that actually contain the query reach the
    /// fuzzy scorer. Scoring every entry individually was 29 ms; this is a
    /// fraction of it because most names never contain the letters at all.
    ///
    /// `accept` is the caller's filter. It runs on every node the text scan
    /// reaches, *before* the hit is scored or kept, so a filter cannot be
    /// starved of results by earlier matches that merely fill the candidate
    /// list and the limit.
    fn collect<F: Fn(u32) -> bool>(
        &self,
        needle: &str,
        from_bytes: usize,
        hits: &mut Vec<Hit>,
        limit: usize,
        accept: &F,
    ) {
        let haystack = &self.names_lower;
        if from_bytes >= haystack.len() {
            return;
        }
        // `names_lower` is folded, so the needle must be folded too or a mixed
        // case query silently matches nothing.
        let needle_folded: Vec<u8> = needle.bytes().map(|b| b.to_ascii_lowercase()).collect();
        let mut cursor = from_bytes;
        while let Some(found) = memchr::memmem::find(&haystack[cursor..], &needle_folded) {
            let pos = cursor + found;
            cursor = pos + 1;

            let Some(node) = self.node_at(pos) else {
                continue;
            };
            if self.is_deleted(node) || !accept(node) {
                continue;
            }
            let (off, len) = self.name_span(node);
            let Ok(name) = std::str::from_utf8(&self.names[off..off + len]) else {
                continue;
            };
            let Some(base) = crate::ranking::fuzzy_score_ci(name, needle) else {
                continue;
            };
            let score = self.score_match(node, name, needle, base);
            hits.push(Hit { node, score });

            // Stop scoring once the candidate cap is reached. The substring
            // scan itself is cheap; it is the per-candidate fuzzy scoring that
            // costs, and a query matching half the disk does not need every
            // match ranked.
            if hits.len() >= self.candidate_cap {
                break;
            }
        }

        if hits.len() > limit * 4 {
            hits.sort_unstable_by(|a, b| b.score.total_cmp(&a.score));
            hits.truncate(limit);
        }
    }

    /// Map a byte offset in `names_lower` to the node whose name covers it.
    fn node_at(&self, offset: usize) -> Option<u32> {
        let idx = self
            .name_offsets
            .partition_point(|&o| (o as usize) <= offset);
        idx.checked_sub(1).map(|i| i as u32)
    }

    /// Score one node as a candidate, with the type bonus and location penalty.
    fn score_node(&self, node: u32, needle: &str) -> Option<f32> {
        // A tombstoned entry is gone as far as the user is concerned.
        if self.is_deleted(node) {
            return None;
        }
        let (off, len) = self.name_span(node);
        let name = std::str::from_utf8(&self.names[off..off + len]).ok()?;
        let base = crate::ranking::fuzzy_score_ci(name, needle)?;
        Some(self.score_match(node, name, needle, base))
    }

    /// Turn a name's letter score into the score the list is ordered by:
    /// type bonus, name rules, location penalty.
    ///
    /// Shared by the prefix view and the substring scan, so a query ranks
    /// the same whichever of the two paths it takes.
    fn score_match(&self, node: u32, name: &str, needle: &str, base: i32) -> f32 {
        let mut score = base as f32;
        // Applications are what a launcher is for. A directory that happens
        // to be called "chrome" is a better *string* match than
        // "Google Chrome.app", so the type bonus has to be decisive.
        let kind = self.kind(node);
        match kind {
            Kind::App => {
                score += 120.0;
                // Prefer the installed copy over the same app on a mounted
                // disk image or in a download/build directory.
                score += self.dir_app_bonus[self.parent(node) as usize] as f32;
            }
            Kind::Dir => score += 4.0,
            Kind::File => {}
        }
        // A name that is nothing but the query ("a", "chrome") is almost never
        // what was meant: it is a build artefact or a vendored folder.
        if name.len() == needle.len() {
            score -= 30.0;
        }
        // Of two entries that both contain the query, the one the query
        // spells outright is what was meant: "zcode" names `Zcode.exe`, it
        // only occurs in `zcode-python.exe`. Their letter scores are equal
        // (the first five characters are the same), so without this the
        // order fell to index position. Only a name with an extension
        // counts: a bare `zcode` folder is the artefact the rule above
        // distrusts.
        let stem = Path::new(name)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(name);
        if stem.len() != name.len() && same_text(stem, needle) {
            score += 60.0;
        }
        // And between a program and a shortcut of the same name, the program.
        if kind == Kind::App && has_extension(name, "exe") {
            score += 10.0;
        }
        // Where the file lives matters as much as what it is called.
        score -= self.dir_penalty[self.parent(node) as usize] as f32;
        score
    }

    /// Prefix search: binary-search the sorted view for the range of names that
    /// start with `needle`. For one- and two-letter queries this visits tens of
    /// entries instead of 1.5M, and it is also the better *product* answer -
    /// typing "ch" should surface Chrome, not "hardware-config".
    fn search_prefix<F: Fn(u32) -> bool>(
        &self,
        needle: &str,
        limit: usize,
        accept: &F,
    ) -> Vec<Hit> {
        if self.sorted_nodes.is_empty() {
            return Vec::new();
        }
        let range = self.prefix_range(needle.as_bytes());
        let mut hits: Vec<Hit> = Vec::with_capacity(limit * 2);
        let mut scored = 0usize;
        for &node in &self.sorted_nodes[range] {
            // The cap counts the entries actually scored, so a selective
            // filter does not spend it on entries it would have discarded.
            if scored >= self.candidate_cap {
                break;
            }
            if !accept(node) {
                continue;
            }
            scored += 1;
            if let Some(score) = self.score_node(node, needle) {
                hits.push(Hit { node, score });
            }
        }
        self.alias_hits(needle, &mut hits, accept);
        rank(&mut hits);
        hits.truncate(limit);
        hits
    }

    /// Query the index.
    ///
    /// Short queries go through the sorted prefix view; longer ones use the
    /// SIMD substring scan. Threads split the flat name buffer, not the node
    /// table: splitting by node range would break the contiguous scan that
    /// makes this fast.
    pub fn search(&self, needle: &str, limit: usize) -> Vec<Hit> {
        self.search_where(needle, limit, &|_| true)
    }

    /// Query the index, keeping only entries `accept` approves of.
    ///
    /// The filter runs while the scan is under way - on every candidate before
    /// it is scored, ranked or truncated - so a narrow filter over a common
    /// word still returns its results: asking the index for a fixed multiple
    /// of `limit` and filtering afterwards drops them behind the matches the
    /// filter was going to reject.
    ///
    /// `accept` is called from every worker thread and for every node the
    /// scan reaches, so it must be cheap (a metadata lookup that touches the
    /// file system is not: stat a candidate only after the name and kind
    /// checks have passed).
    pub fn search_where<F: Fn(u32) -> bool + Sync>(
        &self,
        needle: &str,
        limit: usize,
        accept: &F,
    ) -> Vec<Hit> {
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        // The prefix view is ordered by bytes, which is only the same as
        // ordering by characters for ASCII. A two-character CJK query is 6
        // bytes and would land in the wrong range, so multi-byte queries use
        // the substring path.
        if needle.is_ascii() && needle.len() <= 2 && !self.sorted_nodes.is_empty() {
            return self.search_prefix(needle, limit, accept);
        }
        let first_char = needle.as_bytes()[0];
        let mut hits: Vec<Hit> = self.threaded_chunks(first_char, |from| {
            let mut v = Vec::with_capacity(limit * 2);
            self.collect(needle, from, &mut v, limit, accept);
            v
        });

        // Localized names match on their own, so a query in Chinese finds the
        // app whose bundle name is English. Merged before ranking so one app
        // cannot appear twice for matching both its names.
        self.alias_hits(needle, &mut hits, accept);

        // Chunked scanning deliberately overlaps its windows so a name that
        // straddles a boundary is still found, which means two workers can
        // report the same node. Aliases make this worse: one app can match
        // through its initials and its full spelling, at different scores.
        // Keep the best hit per node, then rank and cut: truncating before
        // deduplicating returns fewer rows than asked for.
        rank(&mut hits);
        hits.truncate(limit);
        hits
    }

    /// How many workers an arena scan uses. A small index finishes in one
    /// worker before a second one could be started.
    fn scan_threads(&self) -> usize {
        if self.kind_at.len() < 200_000 {
            return 1;
        }
        std::env::var("FLINT_THREADS")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or_else(|| {
                std::thread::available_parallelism()
                    .map(|n| n.get())
                    .unwrap_or(4)
                    .min(8)
            })
            .clamp(1, 32)
    }

    /// Run `scan` over the name arena, split across workers.
    ///
    /// `scan` receives the byte offset to start at and returns what it found.
    /// Each worker is aligned back to the start of the name that straddles its
    /// window, so a match on a boundary is seen by both neighbours - callers
    /// deduplicate the merged answer.
    fn threaded_chunks<T: Send>(
        &self,
        first_char: u8,
        scan: impl Fn(usize) -> Vec<T> + Sync,
    ) -> Vec<T> {
        let total_bytes = self.names_lower.len();
        let chunks = self.scan_threads();
        if chunks <= 1 {
            return scan(0);
        }
        let span = total_bytes.div_ceil(chunks);
        let first = first_char.to_ascii_lowercase();
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(chunks);
            for i in 0..chunks {
                let start = i * span;
                if start >= total_bytes {
                    break;
                }
                let aligned = self
                    .names_lower
                    .get(..start)
                    .and_then(|prefix| memchr::memrchr(first, prefix))
                    .unwrap_or(start);
                let scan = &scan;
                handles.push(scope.spawn(move || scan(aligned)));
            }
            handles
                .into_iter()
                .flat_map(|h| h.join().unwrap_or_default())
                .collect()
        })
    }

    /// Query the index with the words of a search.
    ///
    /// One word is [`search_where`](Self::search_where). Two or more are a
    /// conjunction: every word must match the entry - its name, or the folder
    /// it lives in, so `taxes 2023` finds `…/Taxes/return-2023.pdf` - and at
    /// least one word must match the name itself, so a search never degrades
    /// into "everything below a folder whose name happens to fit".
    ///
    /// A score is built from the best word found in the name: further words
    /// there add a little, and all of them running together in the order
    /// typed (`bits and bobs` on `Bits and Bobs`) adds a little more. Words
    /// found only in the folder decide membership, not rank.
    pub fn search_terms<F: Fn(u32) -> bool + Sync>(
        &self,
        terms: &[&str],
        limit: usize,
        accept: &F,
    ) -> Vec<Hit> {
        let groups: Vec<&[&str]> = terms
            .iter()
            .filter(|term| !term.is_empty())
            .map(std::slice::from_ref)
            .collect();
        self.search_groups(&groups, limit, accept)
    }

    /// Keep every live entry that `accept` approves of, ranked.
    ///
    /// For queries with no needle at all - a `regex:` on its own - there is
    /// nothing to substring-scan for, so this is a walk of the node table and
    /// the accept closure is the only judge. The score is a flat base plus
    /// the kind and location bonuses, so one regex hit is separated from
    /// another the way any other row is.
    ///
    /// A broad pattern walks the whole index once; the cap bounds what the
    /// walk is allowed to keep, and a narrow one stops early only because the
    /// accept closure said no. Either way this is not a keystroke path.
    pub fn scan_all<F: Fn(u32) -> bool + Sync>(&self, limit: usize, accept: &F) -> Vec<Hit> {
        let mut hits: Vec<Hit> = Vec::new();
        for node in 0..self.kind_at.len() as u32 {
            if self.is_deleted(node) || !accept(node) {
                continue;
            }
            hits.push(Hit {
                node,
                score: self.score_scan(node),
            });
            if hits.len() >= self.candidate_cap {
                break;
            }
        }
        rank(&mut hits);
        hits.truncate(limit);
        hits
    }

    /// Score one `scan_all` hit. No needle to measure against: kind and
    /// location are what is left.
    fn score_scan(&self, node: u32) -> f32 {
        let mut score = 40.0;
        match self.kind(node) {
            Kind::App => {
                score += 120.0;
                score += self.dir_app_bonus[self.parent(node) as usize] as f32;
            }
            Kind::Dir => score += 4.0,
            Kind::File => {}
        }
        score -= self.dir_penalty[self.parent(node) as usize] as f32;
        score
    }

    /// Query the index with the words of a search grouped into alternatives.
    ///
    /// The outer slice is a conjunction (every group must match); a group is
    /// a disjunction (any alternative in it may match). One word is one group
    /// of one alternative, which is [`search_terms`](Self::search_terms).
    /// `a | b c` is two groups - `[a, b]` and `[c]` - so (a or b) and c.
    ///
    /// A group matches an entry when one of its alternatives is in the name
    /// or in the folder the entry lives in. At least one group must match the
    /// name itself, so a search never degrades into "everything below a
    /// folder whose name happens to fit".
    pub fn search_groups<F: Fn(u32) -> bool + Sync>(
        &self,
        groups: &[&[&str]],
        limit: usize,
        accept: &F,
    ) -> Vec<Hit> {
        let groups: Vec<Vec<&str>> = groups
            .iter()
            .map(|group| {
                group
                    .iter()
                    .copied()
                    .filter(|term| !term.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|group| !group.is_empty())
            .collect();
        match groups.len() {
            0 => Vec::new(),
            1 if groups[0].len() == 1 => self.search_where(groups[0][0], limit, accept),
            _ => {
                let groups: Vec<&[&str]> = groups.iter().map(Vec::as_slice).collect();
                self.search_multi(&groups, limit, accept)
            }
        }
    }

    fn search_multi<F: Fn(u32) -> bool + Sync>(
        &self,
        groups: &[&[&str]],
        limit: usize,
        accept: &F,
    ) -> Vec<Hit> {
        // Every entry whose name holds at least one word is a candidate; the
        // remaining words are checked per entry. A word that matches half the
        // disk stops at the cap, as a single-word scan does.
        let mut candidates: Vec<u32> = Vec::new();
        let mut terms: Vec<&str> = Vec::new();
        for group in groups {
            for term in group.iter() {
                terms.push(term);
                let needle: Vec<u8> = term.bytes().map(|b| b.to_ascii_lowercase()).collect();
                let mut found = self.threaded_chunks(needle[0], |from| {
                    let mut v = Vec::new();
                    self.collect_nodes(&needle, from, &mut v, accept);
                    v
                });
                candidates.append(&mut found);
            }
        }
        candidates.sort_unstable();
        candidates.dedup();
        // Several broad words union past what one word is allowed to
        // examine; the cap keeps a two-letter query a keystroke, not a wait.
        candidates.truncate(self.candidate_cap);

        // Whether a directory's path holds a word is asked once per directory
        // per word: 0 = not asked yet, 1 = no, 2 = yes.
        let mut in_dir: Vec<Vec<u8>> = terms
            .iter()
            .map(|_| vec![0u8; self.dir_spans.len()])
            .collect();

        // The phrase bonus belongs to a query with no alternatives: only then
        // do the words have one order to be found in.
        let single: Vec<&str> = if groups.iter().all(|group| group.len() == 1) {
            groups.iter().map(|group| group[0]).collect()
        } else {
            Vec::new()
        };
        let phrase = ascii_phrase_needle(&single);

        let mut hits: Vec<Hit> = Vec::new();
        for node in candidates {
            let name = self.name(node);
            if let Some(score) = self.score_groups(
                node,
                name,
                self.name_lower_bytes(node),
                groups,
                &single,
                phrase.as_deref(),
                &mut in_dir,
            ) {
                hits.push(Hit { node, score });
            }
        }
        // Localized app names are judged like names, word by word.
        for (alias, &node) in self.alias_lower.iter().zip(self.alias_node.iter()) {
            if self.is_deleted(node) || !accept(node) {
                continue;
            }
            let Ok(alias_name) = std::str::from_utf8(alias) else {
                continue;
            };
            if let Some(score) = self.score_groups(
                node,
                alias_name,
                alias,
                groups,
                &single,
                phrase.as_deref(),
                &mut in_dir,
            ) {
                hits.push(Hit { node, score });
            }
        }
        rank(&mut hits);
        hits.truncate(limit);
        hits
    }

    /// Decide one entry for a grouped search and score it, or `None` when
    /// some group is matched by nothing.
    #[allow(clippy::too_many_arguments)]
    fn score_groups(
        &self,
        node: u32,
        name: &str,
        name_folded: &[u8],
        groups: &[&[&str]],
        single: &[&str],
        phrase: Option<&[u8]>,
        in_dir: &mut [Vec<u8>],
    ) -> Option<f32> {
        let dir = self.parent(node) as usize;
        let mut name_hits = 0usize;
        let mut best: Option<(&str, i32)> = None;
        let mut term_index = 0usize;
        for group in groups {
            let mut by_entry = false;
            let mut by_folder = false;
            for term in group.iter() {
                if let Some(pos) = memchr::memmem::find(name_folded, term.as_bytes()) {
                    let score = word_score(name, term, pos);
                    name_hits += 1;
                    by_entry = true;
                    if best.is_none_or(|(_, top)| score > top) {
                        best = Some((term, score));
                    }
                } else {
                    let flag = &mut in_dir[term_index][dir];
                    if *flag == 0 {
                        *flag = if contains_folded(self.dir_str(dir as u32), term) {
                            2
                        } else {
                            1
                        };
                    }
                    if *flag == 2 {
                        by_folder = true;
                    }
                }
                term_index += 1;
            }
            if !by_entry && !by_folder {
                return None;
            }
        }
        // Only the folder matched: the search asks what the entry is called.
        let (term, base) = best?;
        let mut score = self.score_match(node, name, term, base);
        score += EXTRA_TERM_BONUS * (name_hits - 1) as f32;
        if !single.is_empty() && name_hits == single.len() && phrase_matches(name, single, phrase) {
            score += PHRASE_BONUS;
        }
        Some(score)
    }

    /// Append the node of every name holding `needle` found at or after
    /// `from_bytes`. Not deduplicated: overlapping chunks report a name that
    /// straddles their boundary twice.
    fn collect_nodes<F: Fn(u32) -> bool>(
        &self,
        needle: &[u8],
        from_bytes: usize,
        out: &mut Vec<u32>,
        accept: &F,
    ) {
        let haystack = &self.names_lower;
        if from_bytes >= haystack.len() {
            return;
        }
        let mut cursor = from_bytes;
        while let Some(found) = memchr::memmem::find(&haystack[cursor..], needle) {
            let pos = cursor + found;
            cursor = pos + 1;
            let Some(node) = self.node_at(pos) else {
                continue;
            };
            if self.is_deleted(node) || !accept(node) {
                continue;
            }
            out.push(node);
            if out.len() >= self.candidate_cap {
                break;
            }
        }
    }

    // ---- persistence -------------------------------------------------

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        {
            let mut w = BufWriter::new(File::create(&tmp)?);
            w.write_all(MAGIC)?;
            w.write_all(&(self.kind_at.len() as u64).to_le_bytes())?;
            w.write_all(&(self.dir_spans.len() as u64).to_le_bytes())?;
            w.write_all(&(self.names.len() as u64).to_le_bytes())?;
            w.write_all(&(self.dirs.len() as u64).to_le_bytes())?;
            w.write_all(&self.stats.build_us.to_le_bytes())?;
            w.write_all(&self.nodes)?;
            w.write_all(&self.names)?;
            w.write_all(&self.dirs)?;
            for (&(offset, len), &penalty) in self.dir_spans.iter().zip(self.dir_penalty.iter()) {
                w.write_all(&offset.to_le_bytes())?;
                w.write_all(&len.to_le_bytes())?;
                w.write_all(&penalty.to_le_bytes())?;
            }
            // Localized names, so a query in Chinese finds the app whose bundle
            // name is English. Written after every entry: the reader has the
            // node table by then and can attach each alias to its node.
            w.write_all(&(self.alias_lower.len() as u64).to_le_bytes())?;
            for (alias, &node) in self.alias_lower.iter().zip(self.alias_node.iter()) {
                w.write_all(&node.to_le_bytes())?;
                w.write_all(&(alias.len() as u32).to_le_bytes())?;
                w.write_all(alias)?;
            }
            w.flush()?;
        }
        fs::rename(&tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let mut r = BufReader::new(File::open(path)?);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "bad slab magic"));
        }
        let count = read_u64(&mut r)? as usize;
        let dir_count = read_u64(&mut r)? as usize;
        let name_bytes = read_u64(&mut r)? as usize;
        let dir_bytes = read_u64(&mut r)? as usize;
        let build_us = read_u64(&mut r)?;

        let mut nodes = vec![0u8; count * NODE_LEN];
        r.read_exact(&mut nodes)?;
        let mut names = vec![0u8; name_bytes];
        r.read_exact(&mut names)?;
        let mut dirs = vec![0u8; dir_bytes];
        r.read_exact(&mut dirs)?;

        let mut dir_spans = Vec::with_capacity(dir_count);
        let mut dir_penalty = Vec::with_capacity(dir_count);
        let mut dir_app_bonus = Vec::with_capacity(dir_count);
        let mut dir_ids = rustc_hash::FxHashMap::default();
        for id in 0..dir_count {
            let offset = read_u32(&mut r)?;
            let len = read_u32(&mut r)?;
            let mut buf = [0u8; 2];
            r.read_exact(&mut buf)?;
            let mut bonus = 0;
            if let Ok(text) = std::str::from_utf8(&dirs[offset as usize..(offset + len) as usize]) {
                dir_ids.insert(text.to_string().into_boxed_str(), id as u32);
                bonus = app_location_bonus(text);
            }
            dir_spans.push((offset, len));
            dir_penalty.push(i16::from_le_bytes(buf));
            dir_app_bonus.push(bonus);
        }

        let mut kind_at = Vec::with_capacity(count);
        let mut name_offsets = Vec::with_capacity(count);
        let mut names_lower = Vec::with_capacity(name_bytes);
        for node in 0..count {
            kind_at.push(Kind::from_u8(nodes[node * NODE_LEN]));
            let base = node * NODE_LEN;
            let off = u32::from_le_bytes(nodes[base + 4..base + 8].try_into().unwrap()) as usize;
            let len = u32::from_le_bytes(nodes[base + 8..base + 12].try_into().unwrap()) as usize;
            name_offsets.push(off as u32);
            names_lower.extend(names[off..off + len].iter().map(|b| b.to_ascii_lowercase()));
        }

        // Localized names. A v2 index ends at the directory penalties, so an
        // old file simply has no aliases rather than a wrong count.
        let alias_count = read_u64(&mut r)? as usize;
        let mut alias_lower = Vec::with_capacity(alias_count);
        let mut alias_node = Vec::with_capacity(alias_count);
        for _ in 0..alias_count {
            let node = read_u32(&mut r)?;
            let len = read_u32(&mut r)? as usize;
            let mut alias = vec![0u8; len];
            r.read_exact(&mut alias)?;
            alias_lower.push(alias);
            alias_node.push(node);
        }

        Ok(Self {
            nodes,
            names,
            dirs,
            dir_spans,
            dir_penalty,
            dir_app_bonus,
            dir_ids,
            stats: SlabStats {
                nodes: count,
                dirs: dir_count,
                name_bytes,
                build_us,
                truncated: false,
            },
            kind_at,
            names_lower,
            name_offsets,
            sorted_nodes: Vec::new(),
            candidate_cap: DEFAULT_CANDIDATE_CAP,
            by_path: rustc_hash::FxHashMap::default(),
            alias_lower,
            alias_node,
            revision: 0,
        })
    }

    /// Approximate resident size, for `stats` and for deciding when the linear
    /// scan stops being the right answer.
    pub fn memory_bytes(&self) -> usize {
        self.nodes.len()
            + self.names.len()
            + self.dirs.len()
            + self.dir_spans.len() * 10
            + self.dir_app_bonus.len() * 2
            + self.kind_at.len()
            + self.names_lower.len()
            + self.name_offsets.len() * 4
            + self.dir_ids.len() * 32
            + self.alias_lower.iter().map(|a| a.len() + 4).sum::<usize>()
            + self.alias_node.len() * 4
    }
}

/// Lexicographic successor of a byte string: the smallest string greater than
/// every string having `bytes` as a prefix. Returns `None` when every byte is
/// `0xFF`, where no such bound exists.
fn successor(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut out = bytes.to_vec();
    while let Some(last) = out.pop() {
        if last != 0xFF {
            out.push(last + 1);
            return Some(out);
        }
    }
    None
}

fn read_u64<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
}

fn read_u32<R: Read>(r: &mut R) -> io::Result<u32> {
    let mut buf = [0u8; 4];
    r.read_exact(&mut buf)?;
    Ok(u32::from_le_bytes(buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index_with(entries: &[(&str, Kind)]) -> SlabIndex {
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/tmp"));
        for (name, kind) in entries {
            index.push(root, *kind, name);
        }
        index
    }

    #[test]
    fn windows_system_folders_rank_below_the_rest() {
        // Only the top of a drive counts: the Start Menu lives under
        // `Microsoft\Windows` and must not be punished for it.
        let windows = path_penalty(r"C:\Windows\System32");
        let program_data = path_penalty(r"C:\ProgramData\Microsoft\Windows\Start Menu\Programs");
        assert!(windows > program_data, "{windows} vs {program_data}");
        assert!(program_data > 0);
        assert_eq!(path_penalty(r"C:\Program Files\OpenIDEA"), 0);
        assert_eq!(
            path_penalty(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu"),
            0
        );
        assert_eq!(path_penalty(r"D:\proj\Windows\out"), 0);
        assert_eq!(path_penalty(r"C:\$Recycle.BIN\S-1-5-21"), windows);
    }

    #[test]
    fn standard_app_locations_get_a_bonus() {
        let applications = app_location_bonus("/Applications");
        assert!(applications > 0);
        assert_eq!(app_location_bonus("/Applications/Utilities"), applications);
        assert_eq!(app_location_bonus("/Users/x/Applications"), applications);
        assert!(
            app_location_bonus(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs")
                > 0
        );
        assert!(app_location_bonus(r"C:\Program Files\ZCode") > 0);
        assert_eq!(app_location_bonus("/Users/x/Downloads"), 0);
        assert_eq!(app_location_bonus("/Volumes/ZCode 4.2.1-arm64"), 0);
    }

    #[test]
    fn search_finds_and_ranks() {
        let index = index_with(&[("report.md", Kind::File), ("Report.app", Kind::App)]);
        let hits = index.search("rep", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(index.kind(hits[0].node), Kind::App);
    }

    #[test]
    fn search_is_case_insensitive() {
        let index = index_with(&[("README.md", Kind::File)]);
        assert_eq!(index.search("readme", 5).len(), 1);
        assert_eq!(index.search("ReAdMe", 5).len(), 1);
    }

    #[test]
    fn a_multi_word_search_may_match_the_folder_for_one_word() {
        let mut index = SlabIndex::new();
        let taxes = index.intern_dir(Path::new("/Users/me/Taxes"));
        let docs = index.intern_dir(Path::new("/Users/me/Docs"));
        index.push(taxes, Kind::File, "return-2023.pdf");
        index.push(taxes, Kind::File, "budget.xlsx");
        index.push(docs, Kind::File, "taxes guide.md");
        index.push(docs, Kind::File, "2023 plan.md");
        index.finalize();

        // "2023" is in the name, "taxes" in the folder (case-insensitively).
        let hits = index.search_terms(&["taxes", "2023"], 10, &|_| true);
        let names: Vec<&str> = hits.iter().map(|hit| index.name(hit.node)).collect();
        assert_eq!(names, ["return-2023.pdf"]);

        // Both words must match: "taxes guide.md" is in Docs, without 2023.
        assert_eq!(
            index.search_terms(&["taxes", "guide"], 10, &|_| true).len(),
            1
        );
        assert!(
            index
                .search_terms(&["taxes", "nothing"], 10, &|_| true)
                .is_empty()
        );
    }

    #[test]
    fn a_folder_match_alone_lists_nothing() {
        // Both words are in the folder path, none in the name: the search
        // asks what the entry is called, not only where it is.
        let mut index = SlabIndex::new();
        let nested = index.intern_dir(Path::new("/Users/me/Taxes/2023"));
        index.push(nested, Kind::File, "notes.md");
        index.finalize();
        assert!(
            index
                .search_terms(&["taxes", "2023"], 10, &|_| true)
                .is_empty()
        );
    }

    #[test]
    fn words_running_together_rank_above_words_scattered() {
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/tmp"));
        index.push(root, Kind::File, "annual budget and report.xlsx");
        index.push(root, Kind::File, "annual_report_v2.docx");
        index.finalize();

        let hits = index.search_terms(&["annual", "report"], 10, &|_| true);
        let names: Vec<&str> = hits.iter().map(|hit| index.name(hit.node)).collect();
        assert_eq!(
            names,
            ["annual_report_v2.docx", "annual budget and report.xlsx"]
        );
    }

    #[test]
    fn a_multi_word_search_needs_every_word() {
        let index = index_with(&[("alpha-beta.txt", Kind::File)]);
        assert_eq!(
            index.search_terms(&["alpha", "beta"], 10, &|_| true).len(),
            1
        );
        assert!(
            index
                .search_terms(&["alpha", "gamma"], 10, &|_| true)
                .is_empty()
        );
    }

    #[test]
    fn a_group_is_a_disjunction_and_groups_are_conjoined() {
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/tmp"));
        index.push(root, Kind::File, "report-2024.txt");
        index.push(root, Kind::File, "invoice-2024.txt");
        index.push(root, Kind::File, "report-2023.txt");
        index.push(root, Kind::File, "invoice-2023.txt");
        index.finalize();

        // `report | invoice 2024` is (report or invoice) and 2024.
        let groups: Vec<&[&str]> = vec![&["report", "invoice"], &["2024"]];
        let hits = index.search_groups(&groups, 10, &|_| true);
        let names: Vec<&str> = hits.iter().map(|hit| index.name(hit.node)).collect();
        assert_eq!(names.len(), 2);
        assert!(names.contains(&"report-2024.txt"));
        assert!(names.contains(&"invoice-2024.txt"));
        assert!(!names.contains(&"report-2023.txt"));
    }

    #[test]
    fn a_group_needs_at_least_one_word_in_the_name() {
        // `2023` alone (the only group) has to be in the name: a folder that
        // merely holds it is not enough, or the query lists the folder.
        let mut index = SlabIndex::new();
        let nested = index.intern_dir(Path::new("/tmp/2023"));
        index.push(nested, Kind::File, "notes.md");
        index.finalize();
        let groups: Vec<&[&str]> = vec![&["2023"]];
        assert!(index.search_groups(&groups, 10, &|_| true).is_empty());
    }

    #[test]
    fn a_single_word_still_goes_through_the_plain_search() {
        let index = index_with(&[("report.md", Kind::File)]);
        let one = index.search_terms(&["rep"], 10, &|_| true);
        let direct = index.search("rep", 10);
        assert_eq!(one.len(), direct.len());
        assert_eq!(one[0].node, direct[0].node);
    }

    #[test]
    fn search_where_filters_before_the_limit() {
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/tmp"));
        for i in 0..200 {
            index.push(root, Kind::File, &format!("notes-{i:03}.txt"));
        }
        index.push(root, Kind::File, "notes-last.pdf");
        index.finalize();

        // Unfiltered, the .pdf is far past the cut.
        assert!(
            index
                .search("notes", 5)
                .iter()
                .all(|hit| index.name(hit.node) != "notes-last.pdf")
        );
        // With the filter in the scan, it is the result.
        let pdfs = index.search_where("notes", 5, &|node| index.name(node).ends_with(".pdf"));
        assert_eq!(pdfs.len(), 1);
        assert_eq!(index.name(pdfs[0].node), "notes-last.pdf");
    }

    #[test]
    fn the_name_the_query_spells_outright_wins() {
        // "zcode" is the whole name of one program and the start of another's.
        let index = index_with(&[("zcode-python.exe", Kind::App), ("Zcode.exe", Kind::App)]);
        let hits = index.search("zcode", 10);
        assert_eq!(index.name(hits[0].node), "Zcode.exe");

        // A program outranks a shortcut of the same name.
        let index = index_with(&[("Zcode.lnk", Kind::App), ("Zcode.exe", Kind::App)]);
        let hits = index.search("zcode", 10);
        assert_eq!(index.name(hits[0].node), "Zcode.exe");

        // An exactly named file still loses to a program that only contains
        // the query: the type bonus is the larger signal.
        let index = index_with(&[("zcode.md", Kind::File), ("zcode-python.exe", Kind::App)]);
        let hits = index.search("zcode", 10);
        assert_eq!(index.name(hits[0].node), "zcode-python.exe");
    }

    #[test]
    fn an_alias_finds_the_app_under_its_localized_name() {
        // 微信 must find WeChat.app, which is named WeChat.app on disk.
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/Applications"));
        index.push(root, Kind::App, "WeChat.app");
        let node = (index.len() - 1) as u32;
        index.set_alias(node, "微信");

        let hits = index.search("微信", 10);
        assert_eq!(hits.len(), 1, "the localized name finds the app");
        assert_eq!(index.kind(hits[0].node), Kind::App);
        assert_eq!(
            index.path(hits[0].node),
            PathBuf::from("/Applications/WeChat.app")
        );

        // The bundle name still finds it, once: matching both names must not
        // return the same app twice.
        let hits = index.search("wechat", 10);
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn a_pinyin_alias_finds_the_app_from_an_ascii_query() {
        // 微信 is typed `wei` / `weixin` on an ASCII keyboard; the index stores
        // those spellings as aliases at scan time.
        let mut index = SlabIndex::new();
        let root = index.intern_dir(Path::new("/Applications"));
        index.push(root, Kind::App, "WeChat.app");
        let node = (index.len() - 1) as u32;
        index.set_alias(node, "微信");
        index.set_alias(node, "weixin");
        index.set_alias(node, "wx");
        // Build the prefix view: `wx` is short enough to take that path, where
        // both the initials alias and `weixin` match as a subsequence. The app
        // must still be one row, not two.
        index.finalize();

        for query in ["wei", "weixin", "wx"] {
            let hits = index.search(query, 10);
            assert_eq!(hits.len(), 1, "query {query}");
            assert_eq!(index.kind(hits[0].node), Kind::App, "query {query}");
        }
    }

    #[test]
    fn paths_are_reconstructed_from_parent() {
        let index = index_with(&[("notes.md", Kind::File)]);
        assert_eq!(index.path(0), PathBuf::from("/tmp/notes.md"));
    }

    #[test]
    fn roundtrip_keeps_everything() {
        let index = index_with(&[("a.txt", Kind::File), ("d", Kind::Dir)]);
        let dir = std::env::temp_dir().join("flint-slab-test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("slab.bin");
        index.save(&path).unwrap();
        let loaded = SlabIndex::load(&path).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.name(0), "a.txt");
        assert_eq!(loaded.name(1), "d");
        assert_eq!(loaded.search("a.txt", 5).len(), 1);
    }

    fn sorted_index(entries: &[(&str, Kind)]) -> SlabIndex {
        let mut index = index_with(entries);
        index.finalize();
        index
    }

    #[test]
    fn single_char_prefix_finds_longer_names() {
        // Regression: the prefix upper bound used a non-monotone predicate and
        // silently returned an empty range.
        let index = sorted_index(&[
            ("chrome", Kind::File),
            ("chmod", Kind::File),
            ("apple", Kind::File),
        ]);
        let names: Vec<&str> = index
            .search("ch", 10)
            .iter()
            .map(|h| index.name(h.node))
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.contains(&"chrome"));
    }

    #[test]
    fn multi_byte_queries_are_not_prefix_routed() {
        // Regression: a two-character CJK needle is six bytes and landed in the
        // wrong range when routed through the byte-ordered prefix view.
        let index = sorted_index(&[("Flint-项目技术方案.md", Kind::File)]);
        assert_eq!(index.search("技术", 5).len(), 1);
        assert_eq!(index.search("方案", 5).len(), 1);
    }

    #[test]
    fn results_are_deduplicated() {
        // Regression: overlapping worker chunks could report one node twice.
        let index = sorted_index(&[("dupname", Kind::File), ("dupe", Kind::File)]);
        let hits = index.search("dup", 10);
        let mut nodes: Vec<u32> = hits.iter().map(|h| h.node).collect();
        let before = nodes.len();
        nodes.sort_unstable();
        nodes.dedup();
        assert_eq!(nodes.len(), before, "duplicate nodes in {hits:?}");
    }

    #[test]
    fn the_installed_app_outranks_a_mounted_volume_copy() {
        let mut index = SlabIndex::new();
        // The mounted DMG was scanned first; node order alone would pick it.
        let volume = index.intern_dir(Path::new("/Volumes/ZCode 4.2.1-arm64"));
        let applications = index.intern_dir(Path::new("/Applications"));
        index.push(volume, Kind::App, "ZCode.app");
        index.push(applications, Kind::App, "ZCode.app");
        index.finalize();

        let hits = index.search("zcode", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            index.path(hits[0].node),
            PathBuf::from("/Applications/ZCode.app")
        );
        assert_eq!(
            index.path(hits[1].node),
            PathBuf::from("/Volumes/ZCode 4.2.1-arm64/ZCode.app")
        );
    }

    #[test]
    fn applications_rank_above_downloaded_copies() {
        let mut index = SlabIndex::new();
        let downloads = index.intern_dir(Path::new("/Users/x/Downloads"));
        let applications = index.intern_dir(Path::new("/Applications"));
        index.push(downloads, Kind::App, "ZCode.app");
        index.push(applications, Kind::App, "ZCode.app");
        index.finalize();

        let hits = index.search("zcode", 10);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            index.path(hits[0].node),
            PathBuf::from("/Applications/ZCode.app")
        );
    }

    #[test]
    fn cache_directories_rank_below_applications() {
        let mut index = SlabIndex::new();
        let cache = index.intern_dir(Path::new("/Users/x/.cache/tool"));
        let apps = index.intern_dir(Path::new("/Applications"));
        index.push(cache, Kind::File, "chrome-helper");
        index.push(apps, Kind::App, "Google Chrome.app");
        index.finalize();
        let hits = index.search("chrome", 5);
        assert_eq!(
            index.kind(hits[0].node),
            Kind::App,
            "cache entry outranked an app"
        );
    }

    #[test]
    fn upsert_adds_a_searchable_entry() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "existing.txt");
        index.finalize();

        assert!(index.upsert_path(Path::new("/tmp/fresh-report.md"), Kind::File));
        assert!(index.find_path(Path::new("/tmp/fresh-report.md")).is_some());

        let hits = index.search("fresh", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(index.name(hits[0].node), "fresh-report.md");
    }

    #[test]
    fn upserting_a_known_path_does_not_duplicate_it() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "a.txt");
        index.finalize();

        let before = index.len();
        assert!(!index.upsert_path(Path::new("/tmp/a.txt"), Kind::File));
        assert_eq!(
            index.len(),
            before,
            "a known path must not add a second row"
        );
    }

    #[test]
    fn a_removed_path_disappears_from_search() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "keep.txt");
        index.push(dir, Kind::File, "drop.txt");
        index.finalize();

        assert_eq!(index.search("drop", 5).len(), 1);
        assert!(index.remove_path(Path::new("/tmp/drop.txt")));
        assert!(
            index.search("drop", 5).is_empty(),
            "a tombstoned entry must not match"
        );
        assert_eq!(
            index.search("keep", 5).len(),
            1,
            "its neighbour is unaffected"
        );
    }

    #[test]
    fn removing_an_unknown_path_is_a_no_op() {
        let mut index = SlabIndex::new();
        index.finalize();
        assert!(!index.remove_path(Path::new("/tmp/never-existed")));
    }

    #[test]
    fn tombstones_survive_a_save_and_load() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "gone.txt");
        index.push(dir, Kind::File, "stays.txt");
        index.finalize();
        index.remove_path(Path::new("/tmp/gone.txt"));

        let base = std::env::temp_dir().join("flint-slab-tombstone");
        let _ = fs::remove_dir_all(&base);
        let path = base.join("index.bin");
        index.save(&path).unwrap();

        let mut loaded = SlabIndex::load(&path).unwrap();
        loaded.finalize();
        assert!(
            loaded.search("gone", 5).is_empty(),
            "the tombstone must persist"
        );
        assert_eq!(loaded.search("stays", 5).len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn find_path_verifies_the_hash_bucket() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "a.txt");
        index.finalize();

        assert!(index.find_path(Path::new("/tmp/a.txt")).is_some());
        // A different path must not resolve through a neighbour's bucket.
        assert!(index.find_path(Path::new("/tmp/other.txt")).is_none());
    }

    #[test]
    fn memory_per_entry_is_sane() {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/Users/x/Library/Application Support/SomeApp"));
        for i in 0..10_000 {
            index.push(dir, Kind::File, &format!("file-{i}.rs"));
        }
        let per_entry = index.memory_bytes() / index.len();
        assert!(per_entry < 120, "per-entry cost was {per_entry} bytes");
    }
}
