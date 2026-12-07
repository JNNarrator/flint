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
    #[serde(rename = "storage.kv")]
    StorageKv,
    #[serde(rename = "ui.detail")]
    UiDetail,
    #[serde(rename = "ui.form")]
    UiForm,
    /// Open a window of the plugin's own, with its own input area.
    #[serde(rename = "ui.window")]
    UiWindow,
    #[serde(rename = "net.http")]
    NetHttp,
    #[serde(rename = "notify")]
    Notify,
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
    Capability::StorageKv,
    Capability::UiDetail,
    Capability::UiForm,
    Capability::UiWindow,
    Capability::NetHttp,
    Capability::Notify,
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
            Capability::StorageKv => "storage.kv",
            Capability::UiDetail => "ui.detail",
            Capability::UiForm => "ui.form",
            Capability::UiWindow => "ui.window",
            Capability::NetHttp => "net.http",
            Capability::Notify => "notify",
        }
    }

    pub fn risk(self) -> Risk {
        use Capability::*;
        match self {
            FsRead | FsList | FsScan | FsHash | AppList | AppLaunch | ProcessList
            | ClipboardRead | StorageKv | UiDetail | UiForm | UiWindow | Notify => Risk::Low,

            ProcessKill | ProcessSetPriority | ClipboardWrite | FsQuarantine | NetHttp => {
                Risk::Medium
            }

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
        assert_eq!(seen.len(), 22);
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
