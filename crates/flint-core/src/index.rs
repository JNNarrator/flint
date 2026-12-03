use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use memchr::memmem;
use rustc_hash::FxHashMap;

const MAGIC: &[u8; 8] = b"FLNTIDX1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    File,
    Dir,
    /// A macOS `.app` bundle or Windows executable.
    App,
}

impl EntryKind {
    fn to_u8(self) -> u8 {
        match self {
            EntryKind::File => 0,
            EntryKind::Dir => 1,
            EntryKind::App => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => EntryKind::Dir,
            2 => EntryKind::App,
            _ => EntryKind::File,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    /// Lowercased name, cached so the hot path never allocates.
    pub name_lower: String,
    pub path: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
}

#[derive(Debug, Clone, Default)]
pub struct IndexStats {
    pub entries: usize,
    pub apps: usize,
    pub build_us: u64,
    pub roots: usize,
}

#[derive(Debug, Default)]
pub struct FileIndex {
    entries: Vec<FileEntry>,
    /// name -> (hit count, last used, unix seconds)
    frecency: FxHashMap<String, (u32, i64)>,
    stats: IndexStats,
}

impl FileIndex {
    pub fn new(entries: Vec<FileEntry>, build_us: u64, roots: usize) -> Self {
        let apps = entries.iter().filter(|e| e.kind == EntryKind::App).count();
        let stats = IndexStats {
            entries: entries.len(),
            apps,
            build_us,
            roots,
        };
        Self {
            entries,
            frecency: FxHashMap::default(),
            stats,
        }
    }

    pub fn stats(&self) -> &IndexStats {
        &self.stats
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn touch(&mut self, name: &str, now: i64) {
        let entry = self.frecency.entry(name.to_lowercase()).or_insert((0, now));
        entry.0 = entry.0.saturating_add(1);
        entry.1 = now;
    }

    fn frecency_bonus(&self, name_lower: &str, now: i64) -> f32 {
        match self.frecency.get(name_lower) {
            None => 0.0,
            Some(&(count, last)) => {
                let age_days = ((now - last) as f32 / 86_400.0).max(0.0);
                let recency = 1.0 / (1.0 + age_days / 14.0);
                (count as f32).sqrt() * 12.0 * recency
            }
        }
    }

    /// Scan the index. `limit` bounds the returned matches, not the work done:
    /// at 200k entries a linear pass is a few milliseconds and beats any
    /// structure we would have to keep coherent under live writes.
    /// Returns `(entry index, score)` pairs, best first. The score is what the
    /// caller puts on the `LauncherItem` so the host can merge providers.
    pub fn search(&self, needle: &str, limit: usize, now: i64) -> Vec<(usize, f32)> {
        if needle.is_empty() || self.entries.is_empty() {
            return Vec::new();
        }
        let needle_bytes = needle.as_bytes();
        let mut scored: Vec<(usize, f32)> = Vec::with_capacity(64);

        for (i, entry) in self.entries.iter().enumerate() {
            // Cheap reject before the fuzzy pass: most entries share no byte
            // with the query at all.
            if !haystack_may_match(&entry.name_lower, needle_bytes) {
                continue;
            }
            let Some(base) = crate::ranking::fuzzy_score(&entry.name_lower, needle) else {
                continue;
            };
            let mut score = base as f32;
            score += self.frecency_bonus(&entry.name_lower, now);
            // Small nudge only: an app must still be a better *text* match
            // than the file next to it, or short queries drown in noise.
            match entry.kind {
                EntryKind::App => score += 12.0,
                EntryKind::Dir => score += 4.0,
                EntryKind::File => {}
            }
            scored.push((i, score));
        }

        scored.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
        scored.truncate(limit);
        scored
    }

    pub fn entry(&self, index: usize) -> Option<&FileEntry> {
        self.entries.get(index)
    }

    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    // ---- persistence -------------------------------------------------
    //
    // A hand-rolled binary format. The alternative is an index format that is
    // 3-5x larger and needs a serialization crate to reach the same speed; this
    // is ~60 lines and versioned by the magic header.

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        {
            let file = File::create(&tmp)?;
            let mut w = BufWriter::new(file);
            w.write_all(MAGIC)?;
            w.write_all(&(self.entries.len() as u64).to_le_bytes())?;
            w.write_all(&self.stats.build_us.to_le_bytes())?;
            w.write_all(&(self.stats.roots as u64).to_le_bytes())?;
            for entry in &self.entries {
                w.write_all(&[entry.kind.to_u8()])?;
                w.write_all(&entry.size.to_le_bytes())?;
                write_str(&mut w, &entry.name)?;
                write_str(&mut w, &entry.path.to_string_lossy())?;
            }
            w.flush()?;
        }
        fs::rename(&tmp, path)
    }

    pub fn load(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let mut r = BufReader::new(file);
        let mut magic = [0u8; 8];
        r.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "bad index magic",
            ));
        }
        let count = read_u64(&mut r)? as usize;
        let build_us = read_u64(&mut r)?;
        let roots = read_u64(&mut r)? as usize;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            let mut kind = [0u8; 1];
            r.read_exact(&mut kind)?;
            let size = read_u64(&mut r)?;
            let name = read_str(&mut r)?;
            let path = read_str(&mut r)?;
            entries.push(FileEntry {
                name_lower: name.to_lowercase(),
                name,
                path: PathBuf::from(path),
                kind: EntryKind::from_u8(kind[0]),
                size,
            });
        }
        Ok(Self::new(entries, build_us, roots))
    }
}

fn write_str<W: Write>(w: &mut W, s: &str) -> io::Result<()> {
    let bytes = s.as_bytes();
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(bytes)
}

fn read_u64<R: Read>(r: &mut R) -> io::Result<u64> {
    let mut buf = [0u8; 8];
    r.read_exact(&mut buf)?;
    Ok(u64::from_le_bytes(buf))
}

fn read_str<R: Read>(r: &mut R) -> io::Result<String> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// Reject candidates with a substring probe when the query is short. Long
/// queries fall through to the subsequence matcher directly.
fn haystack_may_match(hay: &str, needle: &[u8]) -> bool {
    if needle.len() <= 2 {
        memmem::find(hay.as_bytes(), needle).is_some()
    } else {
        memmem::find(hay.as_bytes(), &needle[..2]).is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, kind: EntryKind) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            name_lower: name.to_lowercase(),
            path: PathBuf::from(format!("/tmp/{name}")),
            kind,
            size: 1,
        }
    }

    #[test]
    fn search_orders_apps_first() {
        let idx = FileIndex::new(
            vec![
                entry("report.md", EntryKind::File),
                entry("Report.app", EntryKind::App),
            ],
            0,
            1,
        );
        let hits = idx.search("rep", 10, 0);
        assert_eq!(hits.len(), 2);
        assert_eq!(idx.entry(hits[0].0).unwrap().kind, EntryKind::App);
    }

    #[test]
    fn save_load_roundtrip() {
        let idx = FileIndex::new(vec![entry("a.txt", EntryKind::File)], 7, 2);
        let dir = std::env::temp_dir().join("flint-index-test");
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("index.bin");
        idx.save(&path).unwrap();
        let loaded = FileIndex::load(&path).unwrap();
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded.stats().roots, 2);
        assert_eq!(loaded.entry(0).unwrap().name, "a.txt");
    }
}
