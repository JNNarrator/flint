//! Platform edges: where the index comes from, where state lives.
//!
//! Everything OS-specific that the core needs is funnelled through this crate.
//! The rule from the architecture doc: `flint-core` never touches an OS API
//! directly, and this crate never knows about UI.

use std::path::{Path, PathBuf};
use std::time::Instant;

use flint_core::{EntryKind, FileEntry};

#[cfg(test)]
mod tests;

/// A directory the launcher indexes, with a depth cap.
#[derive(Debug, Clone)]
pub struct Root {
    pub path: PathBuf,
    pub max_depth: usize,
}

impl Root {
    pub fn new(path: impl Into<PathBuf>, max_depth: usize) -> Self {
        Self {
            path: path.into(),
            max_depth,
        }
    }
}

/// Directory names we never descend into. Launcher results are about *names a
/// user recognises*; dependency trees and caches are thousands of entries that
/// nobody searches for and that dominate scan time.
const SKIP_DIRS: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "target",
    ".cargo",
    ".rustup",
    "Library",
    ".Trash",
    "AppData",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".gradle",
    ".m2",
    "$RECYCLE.BIN",
    "System Volume Information",
];

/// Upper bound on indexed entries. Beyond this the marginal hit rate is near
/// zero and the memory cost is real (a `FileEntry` is a few hundred bytes).
const MAX_ENTRIES: usize = 400_000;

/// What a scan produced.
#[derive(Debug, Default)]
pub struct ScanOutput {
    pub entries: Vec<FileEntry>,
    pub roots_scanned: usize,
    pub elapsed_us: u64,
    pub truncated: bool,
}

pub fn default_roots() -> Vec<Root> {
    let mut roots = Vec::new();

    #[cfg(target_os = "macos")]
    {
        for (path, depth) in [
            ("/Applications", 1usize),
            ("/System/Applications", 2),
            ("~/Applications", 2),
            ("~/Desktop", 3),
            ("~/Downloads", 3),
            ("~/Documents", 4),
            ("~/Developer", 5),
            ("~/Code", 5),
            ("~/Projects", 5),
        ] {
            if let Some(path) = expand(path).filter(|p| p.exists()) {
                roots.push(Root::new(path, depth));
            }
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(appdata) = dirs::data_dir() {
            roots.push(Root::new(
                appdata.join("Microsoft\\Windows\\Start Menu\\Programs"),
                4,
            ));
        }
        if let Some(programdata) = std::env::var_os("ProgramData") {
            roots.push(Root::new(
                PathBuf::from(programdata).join("Microsoft\\Windows\\Start Menu\\Programs"),
                4,
            ));
        }
        for dir in [
            dirs::desktop_dir(),
            dirs::download_dir(),
            dirs::document_dir(),
        ] {
            if let Some(dir) = dir.filter(|d| d.exists()) {
                roots.push(Root::new(dir, 4));
            }
        }
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        for dir in [
            dirs::desktop_dir(),
            dirs::download_dir(),
            dirs::document_dir(),
        ] {
            if let Some(dir) = dir.filter(|d| d.exists()) {
                roots.push(Root::new(dir, 3));
            }
        }
    }

    roots
}

/// Expand a leading `~` against the home directory.
pub fn expand(path: &str) -> Option<PathBuf> {
    if let Some(rest) = path.strip_prefix("~/") {
        dirs::home_dir().map(|home| home.join(rest))
    } else {
        Some(PathBuf::from(path))
    }
}

/// Where Flint keeps its index, frecency data and quarantine.
pub fn data_dir() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        if let Some(base) = dirs::data_dir() {
            return base.join("Flint");
        }
    }
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Flint")
}

pub fn index_path() -> PathBuf {
    data_dir().join("index.bin")
}

pub fn frecency_path() -> PathBuf {
    data_dir().join("frecency.json")
}

/// Walk the given roots and produce index entries.
///
/// Deliberately iterative and single-threaded: on the default root set this is
/// tens of thousands of entries and a few tens of milliseconds, and a plain
/// stack keeps ordering deterministic (which makes tests and diffs stable).
/// Parallelism becomes interesting only above ~250k entries.
pub fn scan(roots: &[Root]) -> ScanOutput {
    let started = Instant::now();
    let mut out = ScanOutput::default();

    for root in roots {
        if !root.path.exists() {
            continue;
        }
        out.roots_scanned += 1;
        let mut stack = vec![(root.path.clone(), 0usize)];

        while let Some((dir, depth)) = stack.pop() {
            if out.entries.len() >= MAX_ENTRIES {
                out.truncated = true;
                break;
            }
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            for child in read.flatten() {
                let path = child.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with('.') && depth > 0 {
                    continue;
                }

                // `file_type` does not follow symlinks, which is what we want:
                // following them turns a depth cap into an infinite walk.
                let Ok(file_type) = child.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }

                let is_dir = file_type.is_dir();
                let kind = classify(&path, name, is_dir);
                let size = if file_type.is_file() {
                    child.metadata().map(|m| m.len()).unwrap_or(0)
                } else {
                    0
                };

                out.entries.push(FileEntry {
                    name: name.to_string(),
                    name_lower: name.to_lowercase(),
                    path: path.clone(),
                    kind,
                    size,
                });

                // App bundles are opaque: index the .app, never its contents.
                if is_dir && kind != EntryKind::App && depth < root.max_depth && !is_skipped(name) {
                    stack.push((path, depth + 1));
                }
            }
        }
    }

    out.elapsed_us = started.elapsed().as_micros() as u64;
    out
}

fn is_skipped(name: &str) -> bool {
    SKIP_DIRS.iter().any(|skip| name.eq_ignore_ascii_case(skip))
}

fn classify(path: &Path, name: &str, is_dir: bool) -> EntryKind {
    #[cfg(target_os = "macos")]
    {
        if is_dir && name.ends_with(".app") {
            return EntryKind::App;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if !is_dir {
            let lower = name.to_lowercase();
            if lower.ends_with(".lnk") || lower.ends_with(".exe") || lower.ends_with(".appref-ms") {
                return EntryKind::App;
            }
        }
    }
    let _ = path;
    if is_dir {
        EntryKind::Dir
    } else {
        EntryKind::File
    }
}

/// Best-effort human size, used for item subtitles.
pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}
