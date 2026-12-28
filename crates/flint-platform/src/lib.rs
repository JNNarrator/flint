//! Platform edges: where the index comes from, where state lives.
//!
//! Everything OS-specific that the launcher core needs is funnelled through
//! this crate. The rule from the architecture doc: the core never touches an OS
//! API directly, and this crate never knows about UI.

pub mod autostart;
#[cfg(windows)]
mod clipboard_win;
pub mod fetch;
#[cfg(windows)]
mod icon_win;
#[cfg(windows)]
pub use icon_win::{file_icon_png, init_icon_thread};
#[cfg(windows)]
mod store_apps_win;
#[cfg(windows)]
pub use store_apps_win::{StoreApp, store_apps};

/// A packaged app. Empty on every platform that does not have them.
#[cfg(not(windows))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreApp {
    pub name: String,
    pub aumid: String,
}

/// The packaged apps Windows lists. Nothing elsewhere.
#[cfg(not(windows))]
pub fn store_apps() -> Vec<StoreApp> {
    Vec::new()
}
pub mod fsevents;
pub mod index_watch;
pub mod instance;
pub mod net;
pub mod notify;
pub mod system;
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
///
/// The Windows ones are the system's own churn: a full scan of `C:` otherwise
/// spends most of its time and memory on component manifests, driver packages
/// and prefetch records that are only ever noise in a result list.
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
    "WinSxS",
    "Prefetch",
    "SoftwareDistribution",
    "FileRepository",
    "DriverStore",
    "Catroot",
    "Catroot2",
];

#[derive(Debug, Default, Clone, Copy)]
pub struct ScanStats {
    pub entries: usize,
    pub dirs: usize,
    pub elapsed_us: u64,
    pub truncated: bool,
    pub roots: usize,
}

pub(crate) fn is_pruned_path(path: &Path) -> bool {
    let text = path.to_string_lossy();
    PRUNED_PATHS
        .iter()
        .any(|p| text == *p || text.starts_with(&format!("{p}/")))
}

/// Whether a directory *name* is skipped anywhere in the tree. The scanner
/// stops descending there and the watcher drops what happens below.
pub(crate) fn is_pruned_name(name: &str) -> bool {
    PRUNED_NAMES.iter().any(|p| name.eq_ignore_ascii_case(p))
}

/// What a filesystem entry is. The scanner and the watcher both ask here, so
/// a shortcut can never be an application to one and a file to the other.
pub(crate) fn classify(_path: &Path, name: &str, is_dir: bool) -> flint_core::Kind {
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
pub fn pinyin_aliases(name: &str) -> Vec<String> {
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

/// The machine's current UTC offset in seconds (east of UTC positive).
///
/// `modified:` filters compare a file's mtime against the user's *local*
/// calendar day, so the file provider asks for this once per query. Falls back
/// to 0 (UTC) if the offset cannot be determined; that only skews date windows
/// by a few hours near the boundary, never turning a clearly-inside file into an
/// outside one.
pub fn local_utc_offset_secs() -> i32 {
    time::UtcOffset::current_local_offset()
        .map(|offset| offset.whole_seconds())
        .unwrap_or(0)
}

/// Everything a launch-worthy file lives under: the whole disk.
///
/// macOS has one filesystem root. Windows has one per drive, and `/` there is
/// only the root of *the current drive* - whichever the working directory
/// happens to be on - so a launcher started from D: never saw anything on
/// C:, which is where installed applications live. Every fixed drive is a
/// root, plus the signed-in user's Start Menu: it sits under `AppData`,
/// which the drive scan prunes by name. (The all-users Start Menu is under
/// `ProgramData`, which the drive scan reaches.)
pub fn full_disk_roots() -> Vec<Root> {
    #[cfg(target_os = "macos")]
    {
        vec![Root::new("/", 96)]
    }
    #[cfg(target_os = "windows")]
    {
        let mut roots: Vec<Root> = fixed_drives()
            .into_iter()
            .map(|drive| Root::new(drive, 96))
            .collect();
        if roots.is_empty() {
            roots.push(Root::new("/", 96));
        }
        if let Some(start_menu) = user_start_menu() {
            roots.push(Root::new(start_menu, 8));
        }
        roots
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        vec![Root::new("/", 96)]
    }
}

/// The local hard drives, as `C:\` style roots.
///
/// Removable, network and optical drives are left out: their contents come
/// and go, and a launcher that lists a disconnected drive's files is lying.
#[cfg(target_os = "windows")]
fn fixed_drives() -> Vec<PathBuf> {
    use windows_sys::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};

    // `DRIVE_FIXED` in the SDK, spelled out because the constant lives behind
    // a windows-sys feature nothing else needs.
    const DRIVE_FIXED: u32 = 3;

    let mask = unsafe { GetLogicalDrives() };
    (0..26u32)
        .filter(|&index| mask & (1 << index) != 0)
        .map(|index| format!("{}:\\", (b'A' + index as u8) as char))
        .filter(|root| {
            let wide: Vec<u16> = root.encode_utf16().chain(Some(0)).collect();
            (unsafe { GetDriveTypeW(wide.as_ptr()) }) == DRIVE_FIXED
        })
        .map(PathBuf::from)
        .collect()
}

/// The signed-in user's Start Menu, where per-user installs put their
/// shortcuts, named the way people know the application.
#[cfg(target_os = "windows")]
fn user_start_menu() -> Option<PathBuf> {
    let menu = dirs::data_dir()?.join(r"Microsoft\Windows\Start Menu");
    menu.is_dir().then_some(menu)
}

/// A path in the form every other API, and the user, expects.
///
/// `std::fs::canonicalize` on Windows returns verbatim paths (`\\?\C:\...`).
/// They are what the watcher needs to compare against, but they read badly
/// in a result row and `cmd /C start` is not fond of them either. A drive
/// path loses the prefix and a UNC path gets its `\\` back; anything else
/// (a volume GUID, a device path) has no plain form and is returned as is.
pub fn plain_path(path: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        let text = path.as_os_str().to_string_lossy();
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = text.strip_prefix(r"\\?\")
            && rest.as_bytes().get(1) == Some(&b':')
        {
            return PathBuf::from(rest);
        }
    }
    path.to_path_buf()
}

/// Let go of the console this process was given, when it is ours alone.
///
/// `flint.exe` is a console program so that `flint search` and friends print
/// normally. Started from a shortcut or at login, Windows gives it a console
/// nobody asked for: a terminal window that sits open for as long as the
/// launcher runs. When this process is the console's only client, that
/// console exists only for it, so releasing it closes the window. A launcher
/// started from a terminal shares that terminal's console with the shell and
/// keeps it. Output redirected to a pipe or a file is unaffected either way.
#[cfg(target_os = "windows")]
pub fn release_own_console() {
    use windows_sys::Win32::System::Console::{FreeConsole, GetConsoleProcessList};

    let mut clients = [0u32; 4];
    // Zero means no console at all (pipes, a pty); more than one means the
    // console is someone else's too.
    let count = unsafe { GetConsoleProcessList(clients.as_mut_ptr(), clients.len() as u32) };
    if count == 1 && clients[0] == std::process::id() {
        unsafe { FreeConsole() };
    }
}

#[cfg(not(target_os = "windows"))]
pub fn release_own_console() {}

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
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // A packaged app is not a file: `shell:AppsFolder\<AppUserModelId>` is a
    // namespace path only Explorer resolves, and it activates the app. It
    // returns at once, which is what a launcher wants.
    if let Some(text) = path.to_str()
        && text.starts_with(r"shell:AppsFolder\")
    {
        return std::process::Command::new("explorer.exe")
            .arg(text)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|_| ());
    }
    std::process::Command::new("cmd")
        .args(["/C", "start", ""])
        .arg(path)
        .creation_flags(CREATE_NO_WINDOW)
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

/// Encode top-down RGBA rows as PNG. The one image form the UI accepts
/// from this crate; shared by the clipboard (a pasted DIB) and file icons.
#[cfg(windows)]
pub(crate) fn encode_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let image = image::RgbaImage::from_raw(width, height, rgba.to_vec())?;
    let mut out = Vec::new();
    image
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .ok()?;
    Some(out)
}

/// A clipboard image, normalised to PNG plus its dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// What is on the system clipboard right now.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ClipboardContent {
    pub text: Option<String>,
    pub image: Option<ClipboardImage>,
}

/// The application that was in front when a clipboard change was seen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontmostApp {
    pub name: String,
    pub bundle: Option<String>,
}

/// Write text to the system clipboard.
#[cfg(target_os = "macos")]
pub fn copy_to_clipboard(text: &str) -> std::io::Result<()> {
    use objc2_app_kit::NSPasteboardTypeString;
    use objc2_foundation::NSString;
    let pasteboard = objc2_app_kit::NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let string = NSString::from_str(text);
    if pasteboard.setString_forType(&string, unsafe { NSPasteboardTypeString }) {
        Ok(())
    } else {
        Err(std::io::Error::other("the pasteboard refused the text"))
    }
}

#[cfg(target_os = "windows")]
pub fn copy_to_clipboard(text: &str) -> std::io::Result<()> {
    clipboard_win::write_text(text)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn copy_to_clipboard(_text: &str) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
}

/// Write a PNG image to the clipboard.
#[cfg(target_os = "macos")]
pub fn clipboard_write_image(png: &[u8]) -> std::io::Result<()> {
    use objc2_app_kit::NSPasteboardTypePNG;
    use objc2_foundation::NSData;
    let pasteboard = objc2_app_kit::NSPasteboard::generalPasteboard();
    pasteboard.clearContents();
    let data = NSData::with_bytes(png);
    if pasteboard.setData_forType(Some(&data), unsafe { NSPasteboardTypePNG }) {
        Ok(())
    } else {
        Err(std::io::Error::other("the pasteboard refused the image"))
    }
}

#[cfg(target_os = "windows")]
pub fn clipboard_write_image(png: &[u8]) -> std::io::Result<()> {
    clipboard_win::write_image(png)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn clipboard_write_image(_png: &[u8]) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
}

/// The current clipboard as text and/or image.
#[cfg(target_os = "macos")]
pub fn clipboard_read() -> std::io::Result<ClipboardContent> {
    use objc2_app_kit::{NSPasteboardTypePNG, NSPasteboardTypeString, NSPasteboardTypeTIFF};
    let pasteboard = objc2_app_kit::NSPasteboard::generalPasteboard();
    let png_type = unsafe { NSPasteboardTypePNG };
    let tiff_type = unsafe { NSPasteboardTypeTIFF };
    // Image first: a browser copying an image often also leaves a URL or alt
    // text behind; the image is what the user copied.
    for kind in [png_type, tiff_type] {
        if let Some(data) = pasteboard.dataForType(kind)
            && let Some(image) = clipboard_image_from_data(&data)
        {
            return Ok(ClipboardContent {
                text: None,
                image: Some(image),
            });
        }
    }
    if let Some(text) = pasteboard.stringForType(unsafe { NSPasteboardTypeString }) {
        return Ok(ClipboardContent {
            text: Some(text.to_string()),
            image: None,
        });
    }
    Ok(ClipboardContent::default())
}

#[cfg(target_os = "macos")]
fn clipboard_image_from_data(data: &objc2_foundation::NSData) -> Option<ClipboardImage> {
    let bytes = data.to_vec();
    let decoded = image::load_from_memory(&bytes).ok()?;
    let width = decoded.width();
    let height = decoded.height();
    // Already PNG: keep the original bytes, no re-encode drift.
    let png = if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
        bytes
    } else {
        let mut out = Vec::new();
        decoded
            .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
            .ok()?;
        out
    };
    Some(ClipboardImage { png, width, height })
}

#[cfg(target_os = "windows")]
pub fn clipboard_read() -> std::io::Result<ClipboardContent> {
    clipboard_win::read()
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn clipboard_read() -> std::io::Result<ClipboardContent> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
}

/// A number that changes whenever the clipboard contents change.
#[cfg(target_os = "macos")]
pub fn clipboard_change_count() -> std::io::Result<i64> {
    Ok(objc2_app_kit::NSPasteboard::generalPasteboard().changeCount() as i64)
}

#[cfg(target_os = "windows")]
pub fn clipboard_change_count() -> std::io::Result<i64> {
    Ok(unsafe { windows_sys::Win32::System::DataExchange::GetClipboardSequenceNumber() } as i64)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn clipboard_change_count() -> std::io::Result<i64> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "clipboard not wired yet",
    ))
}

/// The application the user is looking at right now.
#[cfg(target_os = "macos")]
pub fn frontmost_app() -> Option<FrontmostApp> {
    use objc2_app_kit::NSWorkspace;
    let workspace = NSWorkspace::sharedWorkspace();
    let app = workspace.frontmostApplication()?;
    let name = app.localizedName()?.to_string();
    let bundle = app.bundleIdentifier().map(|id| id.to_string());
    Some(FrontmostApp { name, bundle })
}

#[cfg(target_os = "windows")]
pub fn frontmost_app() -> Option<FrontmostApp> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId,
    };
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let mut title = [0u16; 256];
        let title_len = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32);
        let window_title = if title_len > 0 {
            String::from_utf16_lossy(&title[..title_len as usize])
        } else {
            String::new()
        };
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        let mut name = String::new();
        if !handle.is_null() {
            let mut buffer = [0u16; 260];
            let mut size = buffer.len() as u32;
            if QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut size) != 0 {
                let full = String::from_utf16_lossy(&buffer[..size as usize]);
                name = std::path::Path::new(&full)
                    .file_stem()
                    .map(|stem| stem.to_string_lossy().into_owned())
                    .unwrap_or(full);
            }
            CloseHandle(handle);
        }
        if name.is_empty() && window_title.is_empty() {
            return None;
        }
        Some(FrontmostApp {
            name: if name.is_empty() { window_title } else { name },
            bundle: None,
        })
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub fn frontmost_app() -> Option<FrontmostApp> {
    None
}

/// Read the system clipboard as text.
#[cfg(target_os = "macos")]
pub fn clipboard_text() -> std::io::Result<String> {
    Ok(clipboard_read()?.text.unwrap_or_default())
}

#[cfg(target_os = "windows")]
pub fn clipboard_text() -> std::io::Result<String> {
    Ok(clipboard_read()?.text.unwrap_or_default())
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

/// One installed application, for `app.list` / `app.launch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppInfo {
    /// Display name (localized where available on macOS).
    pub name: String,
    /// Launchable path: a `.app` bundle on macOS, a `.lnk`/namespace path on
    /// Windows.
    pub path: std::path::PathBuf,
    /// Bundle identifier / AppUserModelId when we know it, so a plugin can
    /// launch by id without knowing the path.
    pub id: Option<String>,
    /// Version string when the platform exposes one.
    pub version: Option<String>,
}

/// Installed applications, best effort. Never fails: a directory we cannot read
/// contributes nothing rather than aborting the list.
#[cfg(target_os = "macos")]
pub fn list_apps() -> Vec<AppInfo> {
    let mut roots = vec![
        PathBuf::from("/Applications"),
        PathBuf::from("/System/Applications"),
    ];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Applications"));
    }
    let mut out = Vec::new();
    for root in roots {
        collect_mac_apps(&root, 0, &mut out, 5_000);
    }
    out.sort_by_key(|app| app.name.to_lowercase());
    out.dedup_by(|a, b| a.path == b.path);
    out
}

#[cfg(target_os = "macos")]
fn collect_mac_apps(dir: &Path, depth: usize, out: &mut Vec<AppInfo>, cap: usize) {
    if depth > 2 || out.len() >= cap {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for child in read.flatten() {
        let Ok(file_type) = child.file_type() else {
            continue;
        };
        let path = child.path();
        let file_name = child.file_name().to_string_lossy().into_owned();
        if !file_type.is_dir() {
            continue;
        }
        if file_name.ends_with(".app") {
            let plist = path.join("Contents/Info.plist");
            let text = std::fs::read_to_string(&plist).unwrap_or_default();
            let id = plist_value(&text, "CFBundleIdentifier");
            let version = plist_value(&text, "CFBundleShortVersionString")
                .or_else(|| plist_value(&text, "CFBundleVersion"));
            let name = plist_value(&text, "CFBundleDisplayName")
                .unwrap_or_else(|| file_name.trim_end_matches(".app").to_string());
            out.push(AppInfo {
                name,
                path,
                id,
                version,
            });
        } else {
            // One level of grouping (`/Applications/Utilities`, vendor folders).
            collect_mac_apps(&path, depth + 1, out, cap);
        }
    }
}

#[cfg(windows)]
pub fn list_apps() -> Vec<AppInfo> {
    let mut roots = Vec::new();
    if let Ok(appdata) = std::env::var("APPDATA") {
        roots.push(PathBuf::from(appdata).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    if let Ok(program_data) = std::env::var("ProgramData") {
        roots.push(PathBuf::from(program_data).join(r"Microsoft\Windows\Start Menu\Programs"));
    }
    let mut out = Vec::new();
    for root in roots {
        collect_shortcuts(&root, 0, &mut out, 5_000);
    }
    out.sort_by_key(|app| app.name.to_lowercase());
    out.dedup_by(|a, b| a.path == b.path);
    out
}

#[cfg(windows)]
fn collect_shortcuts(dir: &Path, depth: usize, out: &mut Vec<AppInfo>, cap: usize) {
    if depth > 4 || out.len() >= cap {
        return;
    }
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    for child in read.flatten() {
        let Ok(file_type) = child.file_type() else {
            continue;
        };
        let path = child.path();
        let file_name = child.file_name().to_string_lossy().into_owned();
        if file_type.is_dir() {
            collect_shortcuts(&path, depth + 1, out, cap);
        } else if file_name.ends_with(".lnk") || file_name.ends_with(".url") {
            let name = file_name
                .rsplit_once('.')
                .map(|(stem, _)| stem.to_string())
                .unwrap_or(file_name);
            out.push(AppInfo {
                name,
                path,
                id: None,
                version: None,
            });
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
pub fn list_apps() -> Vec<AppInfo> {
    Vec::new()
}

/// A process priority level, from most throttled to most favoured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Idle,
    Below,
    Normal,
    Above,
    High,
}

impl Priority {
    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "idle" => Some(Priority::Idle),
            "below" | "below_normal" => Some(Priority::Below),
            "normal" => Some(Priority::Normal),
            "above" | "above_normal" => Some(Priority::Above),
            "high" => Some(Priority::High),
            _ => None,
        }
    }
}

/// Change a process's CPU priority.
///
/// Lowering priority (Idle / Below) needs no privilege for processes you own;
/// raising it (Above / High) needs privilege the launcher does not have, so the
/// OS refuses those calls and we surface that rather than pretending.
#[cfg(unix)]
pub fn set_process_priority(pid: u32, level: Priority) -> std::io::Result<()> {
    let nice = match level {
        Priority::Idle => 19,
        Priority::Below => 10,
        Priority::Normal => 0,
        Priority::Above => -5,
        Priority::High => -10,
    };
    let result = unsafe { libc::setpriority(libc::PRIO_PROCESS, pid as libc::id_t, nice) };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(windows)]
pub fn set_process_priority(pid: u32, level: Priority) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        ABOVE_NORMAL_PRIORITY_CLASS, BELOW_NORMAL_PRIORITY_CLASS, HIGH_PRIORITY_CLASS,
        IDLE_PRIORITY_CLASS, NORMAL_PRIORITY_CLASS, OpenProcess, PROCESS_SET_INFORMATION,
        SetPriorityClass,
    };
    let class = match level {
        Priority::Idle => IDLE_PRIORITY_CLASS,
        Priority::Below => BELOW_NORMAL_PRIORITY_CLASS,
        Priority::Normal => NORMAL_PRIORITY_CLASS,
        Priority::Above => ABOVE_NORMAL_PRIORITY_CLASS,
        Priority::High => HIGH_PRIORITY_CLASS,
    };
    let handle = unsafe { OpenProcess(PROCESS_SET_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let ok = unsafe { SetPriorityClass(handle, class) };
    unsafe { CloseHandle(handle) };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
pub fn set_process_priority(_pid: u32, _level: Priority) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "process priority not wired yet",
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

/// Read a pipe to EOF, keeping at most [`MAX_COMMAND_OUTPUT`] bytes.
///
/// The rest is drained and dropped rather than left in the pipe: closing it
/// early kills the writer with SIGPIPE. `ps -Ao ...` on a busy machine prints
/// more than the cap, and the old code reported that SIGPIPE as "exit code -1"
/// for a command that had answered fine.
fn drain_pipe(mut pipe: impl std::io::Read) -> Vec<u8> {
    let mut kept = Vec::new();
    let mut chunk = [0u8; 16 * 1024];
    loop {
        match pipe.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let room = MAX_COMMAND_OUTPUT.saturating_sub(kept.len());
                if room > 0 {
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    kept
}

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
    let out_handle = std::thread::spawn(move || stdout.map(drain_pipe).unwrap_or_default());
    let err_handle = std::thread::spawn(move || stderr.map(drain_pipe).unwrap_or_default());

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

    #[test]
    fn local_utc_offset_is_plausible() {
        // Guards against a panic or a nonsense offset leaking into `modified:`
        // windows. A machine that cannot resolve its zone falls back to 0 (UTC),
        // which is still within range - so this asserts shape, not a value.
        let offset = super::local_utc_offset_secs();
        println!("local_utc_offset_secs = {offset}");
        assert!(offset.abs() <= 14 * 3600, "offset {offset}");
    }

    #[cfg(unix)]
    #[test]
    fn a_long_output_is_truncated_without_killing_the_command() {
        // Closing the pipe at the cap used to kill the writer with SIGPIPE,
        // which surfaced as "exit code -1" for a command that had answered.
        let script = "i=0; while [ $i -lt 5000 ]; do echo 0123456789012345678901234567890123456789; i=$((i+1)); done";
        let output = super::run_command(
            "/bin/sh",
            &["-c".to_string(), script.to_string()],
            None,
            std::time::Duration::from_secs(20),
        )
        .expect("spawn /bin/sh");
        assert_eq!(output.code, Some(0), "the writer must not die of SIGPIPE");
        assert_eq!(output.stdout.len(), super::MAX_COMMAND_OUTPUT);
        assert!(output.stdout.starts_with("0123456789"));
    }
}
