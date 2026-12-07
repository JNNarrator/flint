//! Platform edges: where the index comes from, where state lives.
//!
//! Everything OS-specific that the launcher core needs is funnelled through
//! this crate. The rule from the architecture doc: the core never touches an OS
//! API directly, and this crate never knows about UI.

pub mod autostart;
pub mod index_watch;
pub mod instance;
pub mod usn;

use std::path::{Path, PathBuf};
use std::time::Instant;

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

/// Directories never descended into, by absolute path. These are either
/// machine-generated (caches, package trees) or hold enough entries to swamp
/// the index on their own. They are pruned by path, not by name, so a user's
/// own `19
/// target` is still indexed.
const PRUNED_PATHS: &[&str] = &[
    "/System",
    "/dev",
    "/private/var/vm",
    "/private/var/db",
    "/private/var/folders",
    "/Library/Caches",
    "/Library/Logs",
    "/usr/share",
    "/usr/lib",
    "/opt/homebrew/Cellar",
    "/opt/homebrew/var",
    // Simulator runtimes ship thousands of identical app bundles per OS version;
    // they dominate short queries and are never what someone is looking for.
    "/Library/Developer",
    "/Applications/Xcode.app",
    "/opt/homebrew/lib",
    "/usr/local/lib",
];

/// Directory *names* skipped anywhere in the tree. A launcher result is a name
/// a person recognises; nobody searches for a file inside `node_modules`, and
/// those trees are where most of the entry count lives.
const PRUNED_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    ".svn",
    ".hg",
    "target",
    ".cargo",
    ".rustup",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    ".gradle",
    ".m2",
    ".Trash",
    "Caches",
    "DerivedData",
    "AppData",
    "$RECYCLE.BIN",
    "System Volume Information",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct ScanStats {
    pub entries: usize,
    pub dirs: usize,
    pub elapsed_us: u64,
    pub truncated: bool,
    pub roots: usize,
}

fn is_pruned_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    PRUNED_PATHS
        .iter()
        .any(|p| text == *p || text.starts_with(&format!("{p}/")))
}

fn is_pruned_name(name: &str) -> bool {
    PRUNED_NAMES.iter().any(|p| name.eq_ignore_ascii_case(p))
}

fn classify(_path: &Path, name: &str, is_dir: bool) -> flint_core::Kind {
    #[cfg(target_os = "macos")]
    {
        if is_dir && name.ends_with(".app") {
            return flint_core::Kind::App;
        }
    }
    #[cfg(target_os = "windows")]
    {
        if !is_dir {
            let lower = name.to_lowercase();
            if lower.ends_with(".lnk") || lower.ends_with(".exe") || lower.ends_with(".appref-ms") {
                return flint_core::Kind::App;
            }
        }
    }
    if is_dir {
        flint_core::Kind::Dir
    } else {
        flint_core::Kind::File
    }
}

/// Walk `roots` and fill `index`.
///
/// Single-threaded on purpose: the walk is bound by directory reads, and a
/// parallel version needs a merge step that costs more than it saves until the
/// entry count is far past what a laptop holds. Revisit if the scan time ever
/// exceeds a couple of seconds on a cold start.
pub fn scan_into(
    index: &mut flint_core::SlabIndex,
    roots: &[Root],
    max_entries: usize,
) -> ScanStats {
    let started = Instant::now();
    let mut stats = ScanStats::default();

    for root in roots {
        if !root.path.exists() {
            continue;
        }
        stats.roots += 1;
        let mut stack: Vec<(PathBuf, usize)> = vec![(root.path.clone(), 0)];

        while let Some((dir, depth)) = stack.pop() {
            if stats.entries >= max_entries {
                stats.truncated = true;
                break;
            }
            let Ok(read) = std::fs::read_dir(&dir) else {
                continue;
            };
            let dir_id = index.intern_dir(&dir);

            for child in read.flatten() {
                if stats.entries >= max_entries {
                    stats.truncated = true;
                    break;
                }
                let Ok(file_type) = child.file_type() else {
                    continue;
                };
                if file_type.is_symlink() {
                    continue;
                }
                let path = child.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };

                let is_dir = file_type.is_dir();
                let kind = classify(&path, name, is_dir);
                index.push(dir_id, kind, name);
                stats.entries += 1;

                // App bundles are opaque: index the .app, never its contents.
                if is_dir
                    && kind != flint_core::Kind::App
                    && depth < root.max_depth
                    && !is_pruned_name(name)
                    && !is_pruned_path(&path)
                {
                    stack.push((path, depth + 1));
                }
            }
        }
    }

    stats.dirs = index.stats().dirs;
    stats.elapsed_us = started.elapsed().as_micros() as u64;
    stats
}

/// One root, everything below it: the whole disk.
pub fn full_disk_roots() -> Vec<Root> {
    vec![Root::new("/", 96)]
}

/// Open a path with the OS default handler.
///
/// This is deliberately the *only* place Flint shells out for a normal user
/// action, and it opens rather than executes: no arguments are passed through,
/// so a file called `; rm -rf ~` is just a file name.
#[cfg(target_os = "macos")]
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg(path)
        .status()
        .map(|_| ())
}

#[cfg(target_os = "windows")]
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .status()
        .map(|_| ())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn open_path(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("xdg-open")
        .arg(path)
        .status()
        .map(|_| ())
}

/// Reveal a path in the file manager.
#[cfg(target_os = "macos")]
pub fn reveal_path(path: &std::path::Path) -> std::io::Result<()> {
    std::process::Command::new("/usr/bin/open")
        .arg("-R")
        .arg(path)
        .status()
        .map(|_| ())
}

#[cfg(not(target_os = "macos"))]
pub fn reveal_path(path: &std::path::Path) -> std::io::Result<()> {
    let parent = path.parent().unwrap_or(path);
    open_path(parent)
}

/// Write text to the system clipboard.
#[cfg(target_os = "macos")]
pub fn copy_to_clipboard(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    let mut child = std::process::Command::new("/usr/bin/pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin.write_all(text.as_bytes())?;
    }
    child.wait().map(|_| ())
}

#[cfg(target_os = "windows")]
pub fn copy_to_clipboard(text: &str) -> std::io::Result<()> {
    use std::io::Write;
    // `clip` ships with Windows; passing stdin avoids quoting the text into a
    // command line, where a quote or newline would corrupt it.
    let mut child = std::process::Command::new("clip")
        .stdin(std::process::Stdio::piped())
        .spawn()?;
    if let Some(stdin) = child.stdin.as_mut() {
        stdin.write_all(text.as_bytes())?;
    }
    child.wait().map(|_| ())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn copy_to_clipboard(_text: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
}

/// Read the system clipboard as text.
#[cfg(target_os = "macos")]
pub fn clipboard_text() -> std::io::Result<String> {
    let output = std::process::Command::new("/usr/bin/pbpaste").output()?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(target_os = "windows")]
pub fn clipboard_text() -> std::io::Result<String> {
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Clipboard -Raw"])
        .output()?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn clipboard_text() -> std::io::Result<String> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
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

pub fn config_path() -> PathBuf {
    data_dir().join("config.toml")
}

/// Where sidecar plugins live: one directory per plugin, each with a
/// `plugin.toml`. Dropping a directory in here installs a plugin.
pub fn plugins_dir() -> PathBuf {
    data_dir().join("plugins")
}

/// One running process, as much as a launcher needs to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub name: String,
}

/// List running processes.
///
/// Shells out rather than walking the OS APIs: `ps` and `tasklist` are stable,
/// already installed, and this runs on an explicit user request - not in a
/// query hot path.
#[cfg(target_os = "macos")]
pub fn list_processes() -> std::io::Result<Vec<ProcessInfo>> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-axo", "pid=,comm="])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_process_list(&text))
}

#[cfg(windows)]
pub fn list_processes() -> std::io::Result<Vec<ProcessInfo>> {
    let output = std::process::Command::new("tasklist")
        .args(["/fo", "csv", "/nh"])
        .output()?;
    let text = String::from_utf8_lossy(&output.stdout);
    Ok(parse_process_list(&text))
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn list_processes() -> std::io::Result<Vec<ProcessInfo>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process listing not wired yet",
    ))
}

/// Parse `ps -axo pid=,comm=` or `tasklist /fo csv /nh`.
///
/// Both formats start with a pid and end with a name; splitting on the first
/// separator and trimming quotes covers both. Kept separate from the command so
/// it can be tested on any platform.
pub fn parse_process_list(text: &str) -> Vec<ProcessInfo> {
    text.lines()
        .filter_map(|line| {
            let line = line.trim();
            if line.is_empty() {
                return None;
            }
            // CSV form: "name","1234","Console",...
            if line.starts_with('"') {
                let fields: Vec<&str> = line
                    .split('"')
                    .filter(|f| !f.is_empty() && *f != ",")
                    .collect();
                let name = fields.first()?.to_string();
                let pid = fields.get(1)?.trim_matches(',').trim().parse().ok()?;
                return Some(ProcessInfo { pid, name });
            }
            // ps form: "  1234 /usr/bin/thing"
            let mut parts = line.splitn(2, char::is_whitespace);
            let pid = parts.next()?.trim().parse().ok()?;
            let name = parts.next().unwrap_or("").trim().to_string();
            (!name.is_empty()).then_some(ProcessInfo { pid, name })
        })
        .collect()
}

/// Ask a process to stop.
///
/// SIGTERM rather than SIGKILL: the process gets a chance to save and clean up,
/// which is the difference between "closed" and "crashed".
#[cfg(unix)]
pub fn kill_process(pid: u32) -> std::io::Result<()> {
    let result = unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub fn kill_process(pid: u32) -> std::io::Result<()> {
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string()])
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::new(
            std::io::ErrorKind::Other,
            format!("taskkill exited with {status}"),
        ))
    }
}

#[cfg(not(any(unix, windows)))]
pub fn kill_process(_pid: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process control not wired yet",
    ))
}
