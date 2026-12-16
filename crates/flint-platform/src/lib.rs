//! Platform edges: where the index comes from, where state lives.
//!
//! Everything OS-specific that the launcher core needs is funnelled through
//! this crate. The rule from the architecture doc: the core never touches an OS
//! API directly, and this crate never knows about UI.

pub mod autostart;
pub mod fetch;
pub mod fsevents;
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

/// The localized names a macOS application shows, for indexing as search
/// aliases. The base `Info.plist` carries the development language name; the
/// per-language `InfoPlist.strings` carry the others - 微信 lives in
/// `zh-Hans.lproj`, not in `Info.plist`, which is why reading only the plist
/// finds English for an app the user knows by its Chinese name.
///
/// Every language's display name is collected (cheap: a few small files per
/// app), so a query in any of them finds the app. Returns `None` for a bundle
/// that is not localized at all - the base name stays the only indexed name.
#[cfg(target_os = "macos")]
fn app_display_names(path: &Path) -> Option<Vec<String>> {
    let mut names = Vec::new();

    // Base name from Info.plist.
    let plist = path.join("Contents").join("Info.plist");
    if let Ok(text) = std::fs::read_to_string(&plist) {
        for key in ["CFBundleDisplayName", "CFBundleName"] {
            if let Some(value) = plist_value(&text, key) {
                names.push(value);
            }
        }
    }

    // Localized names from every .lproj. These are the ones that matter for
    // a user who knows the app by its Chinese name.
    let resources = path.join("Contents").join("Resources");
    if let Ok(entries) = std::fs::read_dir(&resources) {
        for entry in entries.flatten() {
            let is_lproj = entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.ends_with(".lproj"));
            if !is_lproj {
                continue;
            }
            let strings = entry.path().join("InfoPlist.strings");
            if let Some(text) = read_strings(&strings) {
                for key in ["CFBundleDisplayName", "CFBundleName"] {
                    if let Some(value) = strings_value(&text, key)
                        && !names.iter().any(|n| n == &value)
                    {
                        names.push(value);
                    }
                }
            }
        }
    }

    if names.is_empty() { None } else { Some(names) }
}

/// ASCII aliases for a Chinese name: the full pinyin (`weixin`) and the
/// initials (`wx`). Only Han characters are transliterated; ASCII letters and
/// digits are kept, so `QQ邮箱` also matches `qqyouxiang`. Punctuation and
/// spaces are dropped.
///
/// Returns an empty vector for a name with no Han character: an English name is
/// already indexed, and transliterating it would only add a lowercase
/// duplicate.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn pinyin_aliases(name: &str) -> Vec<String> {
    use pinyin::ToPinyin;

    let mut full = String::new();
    let mut initials = String::new();
    let mut converted = false;
    for ch in name.chars() {
        if let Some(pinyin) = ch.to_pinyin() {
            full.push_str(pinyin.plain());
            initials.push_str(pinyin.first_letter());
            converted = true;
        } else if ch.is_ascii_alphanumeric() {
            let lower = ch.to_ascii_lowercase();
            full.push(lower);
            initials.push(lower);
        }
    }

    if !converted || full.is_empty() {
        return Vec::new();
    }
    let mut aliases = vec![full];
    if initials != aliases[0] {
        aliases.push(initials);
    }
    aliases
}

/// The string that follows `<key>name</key>` in an Info.plist.
#[cfg(target_os = "macos")]
fn plist_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let after = text.split(&needle).nth(1)?;
    let start = after.find("<string>")? + "<string>".len();
    let rest = &after[start..];
    let end = rest.find("</string>")?;
    let value = rest[..end].trim().to_string();
    if value.is_empty() { None } else { Some(value) }
}

/// Read an InfoPlist.strings file, which is either UTF-16 (old style, with a
/// BOM) or UTF-8 (new style). Returns `None` for a file that cannot be read
/// as text rather than failing the whole app.
#[cfg(target_os = "macos")]
fn read_strings(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.starts_with(&[0xFF, 0xFE]) {
        String::from_utf16(
            &bytes[2..]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect::<Vec<_>>(),
        )
        .ok()
    } else {
        String::from_utf8(bytes).ok()
    }
}

/// The string after `"key" = "` in an InfoPlist.strings file.
#[cfg(target_os = "macos")]
fn strings_value(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\" = \"");
    let after = text.split(&needle).nth(1)?;
    let end = after.find('"')?;
    let value = after[..end].trim().to_string();
    if value.is_empty() { None } else { Some(value) }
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

                // An application is found by its localized display name as well
                // as its bundle name: typing 微信 must find WeChat, which is
                // named WeChat.app on disk. Files have no equivalent - their
                // name is whatever their author chose.
                #[cfg(target_os = "macos")]
                if kind == flint_core::Kind::App
                    && let Some(aliases) = app_display_names(&path)
                {
                    let node = (index.len() - 1) as u32;
                    for alias in aliases {
                        if alias != name {
                            index.set_alias(node, &alias);
                        }
                        // A Chinese app name is unreachable from an ASCII
                        // keyboard (`微信` is typed `weixin`). Both the full
                        // spelling and the initials are indexed; duplicate
                        // values are harmless but skipped.
                        for pinyin in pinyin_aliases(&alias) {
                            if pinyin != name {
                                index.set_alias(node, &pinyin);
                            }
                        }
                    }
                }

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
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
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
    use std::os::windows::process::CommandExt;
    // `clip` ships with Windows; passing stdin avoids quoting the text into a
    // command line, where a quote or newline would corrupt it.
    let mut child = std::process::Command::new("clip")
        .stdin(std::process::Stdio::piped())
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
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
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", "Get-Clipboard -Raw"])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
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
///
/// `FLINT_DATA_DIR` overrides it. That exists so an automated test or a demo
/// run cannot touch the real index, permissions and plugins: point it at a
/// temporary directory and `rm -rf` is safe.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("FLINT_DATA_DIR") {
        return PathBuf::from(dir);
    }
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

/// Where a downloaded installer should be saved.
///
/// Falls back to the home directory: a user with an unusual setup should still
/// get the file somewhere they can find it, rather than an error.
pub fn downloads_dir() -> PathBuf {
    if let Some(dir) = dirs::download_dir()
        && dir.is_dir()
    {
        return dir;
    }
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

/// Where sidecar plugins live: one directory per plugin, each with a
/// `plugin.toml`. Dropping a directory in here installs a plugin.
pub fn plugins_dir() -> PathBuf {
    data_dir().join("plugins")
}

/// This build's platform, as a registry entry names it.
///
/// `{os}-{arch}`, matching the `[platform]` keys plugins use: a plugin is a
/// native binary, so one entry carries one asset per platform rather than a
/// single file that half the users cannot run.
pub fn platform_key() -> &'static str {
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    {
        "macos-aarch64"
    }
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    {
        "macos-x86_64"
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        "windows-x86_64"
    }
    #[cfg(all(windows, target_arch = "aarch64"))]
    {
        "windows-aarch64"
    }
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    {
        "linux-x86_64"
    }
    #[cfg(not(any(
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(windows, target_arch = "x86_64"),
        all(windows, target_arch = "aarch64"),
        all(target_os = "linux", target_arch = "x86_64")
    )))]
    {
        "unknown"
    }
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
    use std::os::windows::process::CommandExt;
    let output = std::process::Command::new("tasklist")
        .args(["/fo", "csv", "/nh"])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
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
    use std::os::windows::process::CommandExt;
    let status = std::process::Command::new("taskkill")
        .args(["/PID", &pid.to_string()])
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "taskkill exited with {status}"
        )))
    }
}

#[cfg(not(any(unix, windows)))]
pub fn kill_process(_pid: u32) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process control not wired yet",
    ))
}

/// The result of running a program once.
#[derive(Debug, Clone)]
pub struct CommandOutput {
    /// `None` when the process was killed for running too long.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

/// Most output kept from one command.
///
/// A program that prints gigabytes must not be able to take the launcher down
/// with it; the tail beyond this is dropped and the truncation is reported.
pub const MAX_COMMAND_OUTPUT: usize = 64 * 1024;

/// Run a program **without a shell**.
///
/// No `sh -c`: a shell turns `args` into a language, and a prompt cannot show a
/// user what a shell string will actually do. Spawning the program directly
/// means the argv the user is shown is exactly the argv that runs.
///
/// The program is resolved against `PATH` first, so the caller can show the
/// resolved path before anything executes - a plugin that asks for `git` should
/// not silently get a `git` from somewhere unexpected.
pub fn run_command(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    timeout: std::time::Duration,
) -> std::io::Result<CommandOutput> {
    use std::io::Read;
    use std::process::{Command, Stdio};

    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(dir) = cwd {
        command.current_dir(dir);
    }

    let mut child = command.spawn()?;

    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let read = |pipe: Option<std::process::ChildStdout>| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe
                    .take(MAX_COMMAND_OUTPUT as u64)
                    .read_to_end(&mut buffer);
            }
            buffer
        })
    };
    let err = |pipe: Option<std::process::ChildStderr>| {
        std::thread::spawn(move || {
            let mut buffer = Vec::new();
            if let Some(pipe) = pipe {
                let _ = pipe
                    .take(MAX_COMMAND_OUTPUT as u64)
                    .read_to_end(&mut buffer);
            }
            buffer
        })
    };
    let out_handle = read(stdout);
    let err_handle = err(stderr);

    // Poll rather than block: a command that ignores SIGTERM still has to be
    // given up on, and `wait` has no timeout.
    let deadline = std::time::Instant::now() + timeout;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait()? {
            Some(status) => break Some(status),
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                timed_out = true;
                break None;
            }
            None => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    };

    let stdout = out_handle.join().unwrap_or_default();
    let stderr = err_handle.join().unwrap_or_default();

    Ok(CommandOutput {
        code: status.and_then(|status| status.code()),
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        timed_out,
    })
}

/// Resolve a program name against `PATH`.
///
/// Returns the absolute path that would run, so a permission prompt can show it.
pub fn which(program: &str) -> Option<PathBuf> {
    let candidate = Path::new(program);
    if candidate.is_absolute() {
        return candidate.is_file().then(|| candidate.to_path_buf());
    }

    // On Windows a bare name means `name.exe` and friends, not `name`. Without
    // this, `which("git")` reports "not found" on a machine where `git.exe` is
    // sitting right there in PATH.
    let extensions: Vec<String> = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT;.COM".to_string())
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(str::to_string)
            .collect()
    } else {
        Vec::new()
    };

    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let bare = dir.join(program);
        if bare.is_file() {
            return Some(bare);
        }
        for extension in &extensions {
            let with_extension = dir.join(format!("{program}{extension}"));
            if with_extension.is_file() {
                return Some(with_extension);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::pinyin_aliases;

    #[test]
    fn pinyin_aliases_cover_full_spelling_and_initials() {
        assert_eq!(pinyin_aliases("微信"), vec!["weixin", "wx"]);
        assert_eq!(pinyin_aliases("支付宝"), vec!["zhifubao", "zfb"]);
    }

    #[test]
    fn pinyin_aliases_keep_ascii_parts() {
        // `QQ邮箱` must answer to `qqyouxiang` as well as its own name.
        assert_eq!(pinyin_aliases("QQ邮箱"), vec!["qqyouxiang", "qqyx"]);
    }

    #[test]
    fn english_names_need_no_pinyin_alias() {
        assert!(pinyin_aliases("WeChat").is_empty());
    }
}
