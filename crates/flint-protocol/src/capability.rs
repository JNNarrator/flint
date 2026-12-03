use serde::{Deserialize, Serialize};

/// Every privileged operation a plugin may *request*. A plugin never performs
/// one itself; it asks the host, and the host decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    FsRead,
    FsList,
    FsScan,
    FsTrash,
    FsQuarantine,
    FsHash,
    AppList,
    AppLaunch,
    AppUninstall,
    ProcessList,
    ProcessKill,
    ProcessSetPriority,
    ShellExec,
    ShellElevate,
    ClipboardRead,
    ClipboardWrite,
    StorageKv,
    UiDetail,
    UiForm,
    NetHttp,
    Notify,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    Low,
    Medium,
    High,
    Critical,
}

impl Capability {
    pub fn risk(self) -> Risk {
        use Capability::*;
        match self {
            FsRead | FsList | FsScan | FsHash | AppList | AppLaunch | ProcessList
            | ClipboardRead | StorageKv | UiDetail | UiForm | Notify => Risk::Low,

            ProcessKill | ProcessSetPriority | ClipboardWrite | FsQuarantine | NetHttp
            | AppUninstall => Risk::Medium,

            FsTrash | ShellExec => Risk::High,
            ShellElevate => Risk::Critical,
        }
    }

    /// Privileged capabilities need a confirmation every time they run.
    pub fn needs_confirmation(self) -> bool {
        self.risk() >= Risk::High
    }
}
