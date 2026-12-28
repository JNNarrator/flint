use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// Every privileged operation a plugin may *request*. A plugin never performs
/// one itself; it asks the host, and the host decides.
///
/// Names are dotted (`fs.read`) rather than snake_case, because they are read
/// by humans in manifests, audit logs and permission prompts. The rename is
/// explicit per variant rather than a blanket rule: a blanket rule would make
/// `process.set_priority` and `app.uninstall` look inconsistent with each other
/// the moment either gains a second word in the wrong place.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Capability {
    #[serde(rename = "fs.read")]
    FsRead,
    #[serde(rename = "fs.list")]
    FsList,
    #[serde(rename = "fs.scan")]
    FsScan,
    #[serde(rename = "fs.trash")]
    FsTrash,
    #[serde(rename = "fs.quarantine")]
    FsQuarantine,
    #[serde(rename = "fs.hash")]
    FsHash,
    #[serde(rename = "app.list")]
    AppList,
    #[serde(rename = "app.launch")]
    AppLaunch,
    #[serde(rename = "app.uninstall")]
    AppUninstall,
    #[serde(rename = "process.list")]
    ProcessList,
    #[serde(rename = "process.kill")]
    ProcessKill,
    #[serde(rename = "process.set_priority")]
    ProcessSetPriority,
    #[serde(rename = "shell.exec")]
    ShellExec,
    #[serde(rename = "shell.elevate")]
    ShellElevate,
    #[serde(rename = "clipboard.read")]
    ClipboardRead,
    #[serde(rename = "clipboard.write")]
    ClipboardWrite,
    #[serde(rename = "clipboard.watch")]
    ClipboardWatch,
    #[serde(rename = "storage.kv")]
    StorageKv,
    #[serde(rename = "storage.blob")]
    StorageBlob,
    // `ui.detail` was removed: a plugin's detail panel is produced by the
    // `detail` RPC method, not by a capability. Keeping a second name for the
    // same thing only invited confusion in manifests and permission prompts.
    #[serde(rename = "ui.form")]
    UiForm,
    /// Open a window of the plugin's own, with its own input area.
    #[serde(rename = "ui.window")]
    UiWindow,
    #[serde(rename = "ui.pin")]
    UiPin,
    #[serde(rename = "net.http")]
    NetHttp,
    #[serde(rename = "notify")]
    Notify,
    #[serde(rename = "hotkey")]
    Hotkey,
}

impl Capability {
    /// What this capability lets a plugin do, in plain language.
    ///
    /// Written for someone deciding whether to trust a plugin, not for a
    /// developer reading an API: no jargon, no euphemism, and the harm stated
    /// rather than implied. Shown both when installing and when a plugin asks
    /// to use the capability.
    pub fn consequence(self) -> &'static str {
        match self {
            Capability::FsRead => "读取你能读到的文件内容，包括文档、配置和密钥文件。",
            Capability::FsList => "查看目录里有哪些文件和子目录。",
            Capability::FsScan => "遍历整个磁盘的文件列表。",
            Capability::FsTrash => "把文件移入隔离区（可以撤销，但不会先问你）。",
            Capability::FsQuarantine => "把文件移进隔离区，稍后可以恢复。",
            Capability::FsHash => "计算文件的指纹，用来比对内容是否相同。",
            Capability::AppList => "列出你安装了哪些应用。",
            Capability::AppLaunch => "启动你电脑上已安装的应用。",
            Capability::AppUninstall => "卸载应用，把应用包移入隔离区（可以恢复）。",
            Capability::ProcessList => "列出正在运行的程序。",
            Capability::ProcessKill => "强制结束其他程序，对方未保存的内容会丢失。",
            Capability::ProcessSetPriority => "调整程序的运行优先级，让别的程序变慢。",
            Capability::ShellExec => {
                "在你电脑上运行任意命令。它可以删除文件、安装软件、把数据发到网上——确认框只能告诉你它要跑什么，拦不住命令本身的破坏力。"
            }
            Capability::ShellElevate => "以管理员身份运行命令，破坏力没有上限。",
            Capability::ClipboardRead => "读取剪贴板内容，包括你复制的密码和验证码。",
            Capability::ClipboardWrite => "改写剪贴板内容。",
            Capability::ClipboardWatch => {
                "持续读取你之后复制的每一项内容（包括密码、验证码和图片），并记录复制时所在的应用。"
            }
            Capability::StorageKv => "在插件自己的目录里保存少量数据，其他插件读不到。",
            Capability::StorageBlob => {
                "在插件自己的目录里保存较大的文件（有容量上限），其他插件读不到。"
            }
            Capability::UiForm => "在面板里显示一个可以填写的表单。",
            Capability::UiWindow => "打开属于它自己的窗口，里面可以放任何内容。",
            Capability::UiPin => "把插件自己的窗口钉在屏幕最前面，并放到你指定的位置。",
            Capability::NetHttp => "连接互联网，把你输入的内容发送到外部服务器。",
            Capability::Notify => "在你的屏幕上弹出系统通知，内容由插件决定。",
            Capability::Hotkey => "注册一个全局快捷键，按下时通知插件。",
        }
    }

    /// The same sentence with the risk spelled out, for a list the user scans.
    pub fn disclosure(self) -> String {
        let risk = match self.risk() {
            Risk::Low => "低",
            Risk::Medium => "中",
            Risk::High => "高",
            Risk::Critical => "极高",
        };
        format!("{} · {}风险：{}", self.as_str(), risk, self.consequence())
    }
}

/// Every capability, in a stable order. Used by the manifest parser and the
/// permission UI so neither has to keep its own list.
pub const ALL: &[Capability] = &[
    Capability::FsRead,
    Capability::FsList,
    Capability::FsScan,
    Capability::FsTrash,
    Capability::FsQuarantine,
    Capability::FsHash,
    Capability::AppList,
    Capability::AppLaunch,
    Capability::AppUninstall,
    Capability::ProcessList,
    Capability::ProcessKill,
    Capability::ProcessSetPriority,
    Capability::ShellExec,
    Capability::ShellElevate,
    Capability::ClipboardRead,
    Capability::ClipboardWrite,
    Capability::ClipboardWatch,
    Capability::StorageKv,
    Capability::StorageBlob,
    Capability::UiForm,
    Capability::UiWindow,
    Capability::UiPin,
    Capability::NetHttp,
    Capability::Notify,
    Capability::Hotkey,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

impl Capability {
    pub fn as_str(self) -> &'static str {
        match self {
            Capability::FsRead => "fs.read",
            Capability::FsList => "fs.list",
            Capability::FsScan => "fs.scan",
            Capability::FsTrash => "fs.trash",
            Capability::FsQuarantine => "fs.quarantine",
            Capability::FsHash => "fs.hash",
            Capability::AppList => "app.list",
            Capability::AppLaunch => "app.launch",
            Capability::AppUninstall => "app.uninstall",
            Capability::ProcessList => "process.list",
            Capability::ProcessKill => "process.kill",
            Capability::ProcessSetPriority => "process.set_priority",
            Capability::ShellExec => "shell.exec",
            Capability::ShellElevate => "shell.elevate",
            Capability::ClipboardRead => "clipboard.read",
            Capability::ClipboardWrite => "clipboard.write",
            Capability::ClipboardWatch => "clipboard.watch",
            Capability::StorageKv => "storage.kv",
            Capability::StorageBlob => "storage.blob",
            Capability::UiForm => "ui.form",
            Capability::UiWindow => "ui.window",
            Capability::UiPin => "ui.pin",
            Capability::NetHttp => "net.http",
            Capability::Notify => "notify",
            Capability::Hotkey => "hotkey",
        }
    }

    pub fn risk(self) -> Risk {
        use Capability::*;
        match self {
            FsRead | FsList | FsScan | FsHash | AppList | AppLaunch | ProcessList
            | ClipboardRead | StorageKv | StorageBlob | UiForm | UiWindow | UiPin | Notify
            | Hotkey => Risk::Low,

            ProcessKill | ProcessSetPriority | ClipboardWrite | ClipboardWatch | FsQuarantine => {
                Risk::Medium
            }

            // Sending a request is sending the user's data somewhere. The
            // request itself is bounded, but who receives it is not something
            // the host can check, so it is a per-call decision.
            NetHttp => Risk::High,

            // Uninstalling moves an application out of the system, which is the
            // same kind of act as trashing a file - so the same risk, and the
            // same per-call confirmation.
            FsTrash | ShellExec | AppUninstall => Risk::High,
            ShellElevate => Risk::Critical,
        }
    }

    /// Privileged capabilities need a confirmation every time they run.
    pub fn needs_confirmation(self) -> bool {
        self.risk() >= Risk::High
    }
}

impl fmt::Display for Capability {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown capability {0:?}")]
pub struct UnknownCapability(pub String);

impl FromStr for Capability {
    type Err = UnknownCapability;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        ALL.iter()
            .copied()
            .find(|capability| capability.as_str() == value)
            .ok_or_else(|| UnknownCapability(value.to_string()))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_capability_explains_itself_in_plain_words() {
        // A plugin can ask for anything; the user has to be able to read what
        // they are agreeing to. A missing or lazy sentence fails here.
        for capability in ALL {
            let text = capability.consequence();
            assert!(
                text.chars().count() >= 8,
                "{:?} has no real explanation: {text}",
                capability
            );
            // Jargon that means nothing to a user deciding whether to trust a
            // plugin. These belong in the developer docs, not the prompt.
            for jargon in ["API", "IPC", "RPC", "sidecar", "manifest", "RPC"] {
                assert!(
                    !text.contains(jargon),
                    "{:?} explains itself with {jargon:?}: {text}",
                    capability
                );
            }
        }
    }

    #[test]
    fn the_high_risk_ones_state_the_harm() {
        // These are the ones where a vague sentence would be dishonest.
        assert!(Capability::FsTrash.consequence().contains("隔离区"));
        assert!(Capability::ProcessKill.consequence().contains("丢失"));
        assert!(Capability::AppUninstall.consequence().contains("恢复"));
        assert!(
            Capability::ShellExec.consequence().contains("删除文件"),
            "shell.exec must say what running a command can do"
        );
        assert!(Capability::ClipboardRead.consequence().contains("密码"));
        assert!(Capability::NetHttp.consequence().contains("外部服务器"));
    }

    #[test]
    fn the_disclosure_pairs_the_risk_with_the_sentence() {
        let disclosure = Capability::ShellExec.disclosure();
        assert!(disclosure.starts_with("shell.exec"), "{disclosure}");
        assert!(disclosure.contains("高风险"), "{disclosure}");
        assert!(disclosure.contains("运行任意命令"), "{disclosure}");
    }

    use super::*;

    #[test]
    fn names_round_trip_through_serde() {
        for capability in ALL {
            let json = serde_json::to_string(capability).unwrap();
            assert_eq!(json, format!("\"{}\"", capability.as_str()));
            let parsed: Capability = serde_json::from_str(&json).unwrap();
            assert_eq!(parsed, *capability);
        }
    }

    #[test]
    fn parsing_rejects_unknown_and_snake_case() {
        assert_eq!("fs.read".parse::<Capability>().unwrap(), Capability::FsRead);
        // The old spelling must not silently keep working: that would let two
        // names for one capability drift apart in manifests.
        assert!("fs_read".parse::<Capability>().is_err());
        assert!("fs.teleport".parse::<Capability>().is_err());
    }

    #[test]
    fn every_capability_is_listed_once() {
        let mut seen = std::collections::HashSet::new();
        for capability in ALL {
            assert!(
                seen.insert(capability.as_str()),
                "duplicate in ALL: {capability}"
            );
        }
        assert_eq!(seen.len(), ALL.len(), "ALL must not contain duplicates");
        assert_eq!(seen.len(), 25);
    }

    #[test]
    fn risk_levels_are_ordered() {
        assert!(Risk::Low < Risk::Medium);
        assert!(Risk::Medium < Risk::High);
        assert!(Risk::High < Risk::Critical);
    }

    #[test]
    fn high_risk_requires_confirmation() {
        assert!(Capability::FsTrash.needs_confirmation());
        assert!(Capability::ShellExec.needs_confirmation());
        assert!(!Capability::FsRead.needs_confirmation());
        assert!(!Capability::ProcessKill.needs_confirmation());
    }
}
