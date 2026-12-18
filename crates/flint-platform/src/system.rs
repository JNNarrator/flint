//! The system's own places and tools.
//!
//! `控制面板`, `此电脑`, `网络`, `回收站` and the administrative snap-ins are
//! not files: the first four live only in the shell namespace, and the rest
//! sit under the Windows directory under names nobody types (`devmgmt.msc`).
//! The disk scan either never sees them or knows them by that file name.
//! This module lists them the way people name them and knows how to open
//! each one.

use std::io;

/// One entry of the system's own list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SystemEntry {
    pub title: String,
    /// Every other spelling worth typing: the name in the other language,
    /// pinyin for a Chinese name.
    pub aliases: Vec<String>,
    /// "系统位置" for a place, "Windows 工具" for a tool.
    pub subtitle: &'static str,
    /// A `shell:` folder, a URI, or a program. See [`open`].
    pub target: String,
    /// A Flint glyph name for the list row.
    pub icon: &'static str,
}

#[cfg(target_os = "windows")]
const PLACE: &str = "系统位置";
#[cfg(target_os = "windows")]
const TOOL: &str = "Windows 工具";

/// The list, in the order a person would look for it: places first.
///
/// A program or snap-in that this Windows does not ship (`gpedit.msc` on a
/// Home edition, say) is left out rather than offered and refused.
#[cfg(target_os = "windows")]
pub fn entries() -> Vec<SystemEntry> {
    let chinese = chinese_ui();
    let program_dirs = program_dirs();

    // (Chinese name, English name, extra spellings, target, glyph)
    const PLACES: &[(&str, &str, &[&str], &str, &str)] = &[
        (
            "此电脑",
            "This PC",
            &["我的电脑", "computer"],
            "shell:MyComputerFolder",
            "monitor",
        ),
        (
            "控制面板",
            "Control Panel",
            &[],
            "shell:ControlPanelFolder",
            "settings",
        ),
        (
            "回收站",
            "Recycle Bin",
            &["trash"],
            "shell:RecycleBinFolder",
            "trash",
        ),
        ("网络", "Network", &[], "shell:NetworkFolder", "network"),
        (
            "文件资源管理器",
            "File Explorer",
            &["资源管理器", "explorer"],
            "explorer.exe",
            "folder",
        ),
        (
            "Windows 设置",
            "Windows Settings",
            &["系统设置"],
            "ms-settings:",
            "settings",
        ),
    ];
    const TOOLS: &[(&str, &str, &[&str], &str, &str)] = &[
        ("任务管理器", "Task Manager", &[], "taskmgr.exe", "monitor"),
        ("设备管理器", "Device Manager", &[], "devmgmt.msc", "layers"),
        ("磁盘管理", "Disk Management", &[], "diskmgmt.msc", "disk"),
        ("服务", "Services", &[], "services.msc", "layers"),
        ("事件查看器", "Event Viewer", &[], "eventvwr.msc", "history"),
        ("注册表编辑器", "Registry Editor", &[], "regedit.exe", "db"),
        (
            "系统信息",
            "System Information",
            &[],
            "msinfo32.exe",
            "info",
        ),
        (
            "系统配置",
            "System Configuration",
            &[],
            "msconfig.exe",
            "config",
        ),
        (
            "任务计划程序",
            "Task Scheduler",
            &[],
            "taskschd.msc",
            "clock",
        ),
        (
            "计算机管理",
            "Computer Management",
            &[],
            "compmgmt.msc",
            "layers",
        ),
        (
            "性能监视器",
            "Performance Monitor",
            &[],
            "perfmon.msc",
            "info",
        ),
        (
            "本地安全策略",
            "Local Security Policy",
            &[],
            "secpol.msc",
            "shield",
        ),
        (
            "本地组策略编辑器",
            "Local Group Policy Editor",
            &["组策略"],
            "gpedit.msc",
            "config",
        ),
        ("证书管理", "Certificates", &[], "certmgr.msc", "shield"),
        (
            "命令提示符",
            "Command Prompt",
            &["cmd", "终端"],
            "cmd.exe",
            "terminal",
        ),
        (
            "PowerShell",
            "PowerShell",
            &[],
            "powershell.exe",
            "terminal",
        ),
        ("计算器", "Calculator", &[], "calc.exe", "calculator"),
        ("记事本", "Notepad", &[], "notepad.exe", "doc"),
        ("画图", "Paint", &[], "mspaint.exe", "image"),
        (
            "截图",
            "Snipping Tool",
            &["截图工具", "截屏"],
            "ms-screenclip:",
            "camera",
        ),
        ("放大镜", "Magnifier", &[], "magnify.exe", "search"),
        ("屏幕键盘", "On-Screen Keyboard", &[], "osk.exe", "keyboard"),
        (
            "远程桌面连接",
            "Remote Desktop",
            &["远程桌面"],
            "mstsc.exe",
            "window",
        ),
        ("字符映射表", "Character Map", &[], "charmap.exe", "font"),
        (
            "DirectX 诊断",
            "DirectX Diagnostic Tool",
            &["dxdiag"],
            "dxdiag.exe",
            "info",
        ),
        (
            "磁盘清理",
            "Disk Cleanup",
            &["清理磁盘"],
            "cleanmgr.exe",
            "trash",
        ),
        (
            "卸载程序",
            "Programs and Features",
            &["程序和功能", "添加删除程序", "uninstall"],
            "appwiz.cpl",
            "package",
        ),
        (
            "默认应用",
            "Default Apps",
            &[],
            "ms-settings:defaultapps",
            "app",
        ),
        (
            "网络连接",
            "Network Connections",
            &[],
            "ncpa.cpl",
            "network",
        ),
        (
            "Windows 更新",
            "Windows Update",
            &[],
            "ms-settings:windowsupdate",
            "refresh",
        ),
        (
            "显示设置",
            "Display Settings",
            &[],
            "ms-settings:display",
            "monitor",
        ),
        ("电源选项", "Power Options", &[], "powercfg.cpl", "power"),
        ("声音", "Sound", &["音量"], "mmsys.cpl", "audio"),
        ("日期和时间", "Date and Time", &[], "timedate.cpl", "clock"),
        ("区域", "Region", &[], "intl.cpl", "globe"),
        (
            "鼠标属性",
            "Mouse Properties",
            &["鼠标"],
            "main.cpl",
            "settings",
        ),
        (
            "Internet 选项",
            "Internet Options",
            &[],
            "inetcpl.cpl",
            "external",
        ),
        ("系统属性", "System Properties", &[], "sysdm.cpl", "info"),
        (
            "Windows Defender 防火墙",
            "Windows Defender Firewall",
            &["防火墙"],
            "firewall.cpl",
            "shield",
        ),
    ];

    let mut out = Vec::new();
    for (zh, en, extra, target, icon) in PLACES {
        out.push(entry(chinese, zh, en, extra, PLACE, target, icon));
    }
    for (zh, en, extra, target, icon) in TOOLS {
        // Only a bare program or snap-in depends on what this machine ships;
        // `ms-settings:` pages are part of every Windows 10 and 11.
        let is_program =
            target.ends_with(".exe") || target.ends_with(".msc") || target.ends_with(".cpl");
        if is_program && !program_exists(target, &program_dirs) {
            continue;
        }
        out.push(entry(chinese, zh, en, extra, TOOL, target, icon));
    }
    out
}

#[cfg(not(target_os = "windows"))]
pub fn entries() -> Vec<SystemEntry> {
    Vec::new()
}

/// Where `start` finds a bare program or snap-in: the Windows directory
/// and the two system directories on its `PATH`.
#[cfg(target_os = "windows")]
fn program_dirs() -> Vec<std::path::PathBuf> {
    let windows = std::env::var_os("SystemRoot")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
    vec![
        windows.join("System32"),
        windows.clone(),
        windows.join("SysWOW64"),
    ]
}

/// Whether a program or snap-in is on this machine.
///
/// Checked in every directory `start` looks in, not just `System32`:
/// `regedit.exe` ships in the Windows directory itself, and listing only
/// what `System32` holds hid the registry editor.
#[cfg(target_os = "windows")]
fn program_exists(target: &str, dirs: &[std::path::PathBuf]) -> bool {
    if target.contains(std::path::is_separator) {
        return std::path::Path::new(target).is_file();
    }
    dirs.iter().any(|dir| dir.join(target).is_file())
}

#[cfg(target_os = "windows")]
fn entry(
    chinese: bool,
    zh: &str,
    en: &str,
    extra: &[&str],
    subtitle: &'static str,
    target: &str,
    icon: &'static str,
) -> SystemEntry {
    let title = if chinese { zh } else { en };
    let mut aliases: Vec<String> = vec![if chinese { en } else { zh }.to_string()];
    aliases.extend(extra.iter().map(|alias| alias.to_string()));
    // A Chinese name is unreachable from an ASCII keyboard: 控制面板 is typed
    // `kongzhimianban` or `kzmb`.
    aliases.extend(crate::pinyin_aliases(zh));
    SystemEntry {
        title: title.to_string(),
        aliases,
        subtitle,
        target: target.to_string(),
        icon,
    }
}

/// Whether Windows speaks Chinese to this user. The titles follow the system
/// UI language; both spellings stay searchable either way.
#[cfg(target_os = "windows")]
fn chinese_ui() -> bool {
    use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;
    // LANGID: the low ten bits are the primary language; 4 is Chinese.
    unsafe { (GetUserDefaultUILanguage() & 0x3FF) == 4 }
}

/// Open what a [`SystemEntry`] points at.
///
/// A `shell:` place goes through Explorer, which is the only thing that
/// understands it. Everything else - a `ms-settings:` URI, a snap-in, a
/// program - goes through the shell's `start`, so it opens the way a
/// double-click on it would, console programs included.
#[cfg(target_os = "windows")]
pub fn open(target: &str) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    let mut command = if target.starts_with("shell:") {
        let mut command = std::process::Command::new("explorer.exe");
        command.arg(target);
        command
    } else {
        let mut command = std::process::Command::new("cmd");
        command.args(["/C", "start", ""]).arg(target);
        command
    };
    command
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .status()
        .map(|_| ())
}

#[cfg(not(target_os = "windows"))]
pub fn open(_target: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "system entries exist on Windows only",
    ))
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    #[test]
    fn every_entry_can_be_drawn_and_searched() {
        let entries = entries();
        assert!(entries.len() > 10, "only {} entries", entries.len());
        for entry in &entries {
            assert!(!entry.title.is_empty());
            assert!(!entry.aliases.is_empty(), "{} has no alias", entry.title);
            assert!(!entry.target.is_empty());
            // The places exist on every Windows, whatever else is installed.
            if entry.target.starts_with("shell:") {
                assert_eq!(entry.subtitle, PLACE);
            }
        }
    }

    #[test]
    fn a_chinese_name_is_reachable_from_pinyin() {
        // Regardless of the UI language, one of the two spellings of 控制面板
        // is the title and the other its first alias.
        let panel = entries()
            .into_iter()
            .find(|entry| entry.target == "shell:ControlPanelFolder")
            .expect("Control Panel is always listed");
        let names: Vec<&str> = std::iter::once(panel.title.as_str())
            .chain(panel.aliases.iter().map(String::as_str))
            .collect();
        assert!(names.contains(&"控制面板") && names.contains(&"Control Panel"));
        assert!(
            panel.aliases.iter().any(|alias| alias == "kongzhimianban"),
            "pinyin missing: {:?}",
            panel.aliases
        );
    }

    #[test]
    fn a_program_this_machine_lacks_is_not_listed() {
        let dirs = program_dirs();
        for entry in entries() {
            if entry.target.ends_with(".msc") || entry.target.ends_with(".exe") {
                assert!(program_exists(&entry.target, &dirs), "{}", entry.target);
            }
        }
    }

    #[test]
    fn the_registry_editor_is_found_outside_system32() {
        // `regedit.exe` lives in the Windows directory; only that copy exists.
        let dirs = program_dirs();
        let windows_dir = std::env::var_os("SystemRoot")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        assert!(!windows_dir.join("System32").join("regedit.exe").is_file());
        assert!(program_exists("regedit.exe", &dirs));
        assert!(!program_exists("no-such-tool.exe", &dirs));
        let listed = entries()
            .into_iter()
            .any(|entry| entry.target == "regedit.exe");
        assert!(listed, "the registry editor belongs in the list");
    }
}
