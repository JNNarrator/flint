//! Launch at login.
//!
//! Both platforms have a supported mechanism and both are better than writing
//! a startup file by hand:
//!
//! - macOS 13+: `SMAppService.mainApp`, which the system manages and the user
//!   can also toggle in System Settings. The OS stays the source of truth, so
//!   this module never caches a boolean that could drift from reality.
//! - Windows: `HKCU\...\Run`, the per-user key that needs no elevation.
//!
//! # Why "state" is queried, not remembered
//!
//! A user can turn Flint off at login from System Settings without going
//! through Flint. If the app remembered a flag, the settings screen would lie.
//! Every read asks the OS.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AutostartState {
    /// Registered and will start at login.
    Enabled,
    /// Not registered.
    Disabled,
    /// Registered, but the user has to approve it in System Settings. Only
    /// macOS has this state.
    RequiresApproval,
    /// Registered, but switched off in Task Manager's startup list, which
    /// Windows obeys over the registration itself. Only Windows has this.
    DisabledBySystem,
    /// This build cannot manage autostart, with the reason.
    Unsupported(String),
}

impl AutostartState {
    pub fn is_enabled(&self) -> bool {
        matches!(self, AutostartState::Enabled)
    }

    /// What to show in a settings row.
    pub fn label(&self) -> &str {
        match self {
            AutostartState::Enabled => "开",
            AutostartState::Disabled => "关",
            AutostartState::RequiresApproval => "待授权",
            AutostartState::DisabledBySystem => "被系统禁用",
            AutostartState::Unsupported(_) => "不可用",
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AutostartError {
    #[error("{0}")]
    Os(String),
    #[error("this build cannot manage autostart: {0}")]
    Unsupported(String),
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::path::PathBuf;

    /// Label doubles as the plist file name and the launchd job name.
    const LABEL: &str = "dev.jiangnan.flint";

    /// # Why a LaunchAgent and not SMAppService
    ///
    /// SMAppService.mainApp is the modern answer and the one this module
    /// wanted. It raises an Objective-C exception when the app is not a
    /// properly registered bundle - which an ad-hoc-signed development build is
    /// not - and Rust cannot catch foreign exceptions: the process aborts.
    ///
    /// Crashing the launcher because someone clicked "launch at login" is a
    /// worse outcome than using the older mechanism, so this writes a
    /// LaunchAgent plist instead. It is fully reversible, needs no entitlement,
    /// and works for a bundle in any location.
    fn plist_path() -> Option<PathBuf> {
        dirs::home_dir().map(|home| {
            home.join("Library/LaunchAgents")
                .join(format!("{LABEL}.plist"))
        })
    }

    fn plist_contents(executable: &std::path::Path) -> String {
        // KeepAlive is deliberately absent: a launcher should start once at
        // login, not be resurrected every time the user quits it.
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>Label</key>
    <string>{LABEL}</string>
    <key>ProgramArguments</key>
    <array>
        <string>{}</string>
    </array>
    <key>RunAtLoad</key>
    <true/>
    <key>ProcessType</key>
    <string>Interactive</string>
</dict>
</plist>
"#,
            executable.display()
        )
    }

    pub fn state() -> AutostartState {
        let Some(path) = plist_path() else {
            return AutostartState::Unsupported("no home directory".into());
        };
        if !path.is_file() {
            return AutostartState::Disabled;
        }
        // The file existing is not enough: the job must also be loaded, or it
        // will not run at the next login.
        if is_loaded() {
            AutostartState::Enabled
        } else {
            AutostartState::RequiresApproval
        }
    }

    pub fn set(enabled: bool) -> Result<(), AutostartError> {
        let Some(path) = plist_path() else {
            return Err(AutostartError::Unsupported("no home directory".into()));
        };

        if enabled {
            let executable =
                std::env::current_exe().map_err(|error| AutostartError::Os(error.to_string()))?;
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| AutostartError::Os(error.to_string()))?;
            }
            std::fs::write(&path, plist_contents(&executable))
                .map_err(|error| AutostartError::Os(error.to_string()))?;

            // Boot out first so re-enabling refreshes the job definition
            // instead of failing with "already loaded".
            let _ = launchctl(&["bootout", &format!("gui/{}", uid()), path_str(&path)]);
            launchctl(&["bootstrap", &format!("gui/{}", uid()), path_str(&path)])?;
            Ok(())
        } else {
            let _ = launchctl(&["bootout", &format!("gui/{}", uid()), path_str(&path)]);
            match std::fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(AutostartError::Os(error.to_string())),
            }
        }
    }

    fn is_loaded() -> bool {
        let Ok(output) = std::process::Command::new("launchctl").arg("list").output() else {
            return false;
        };
        String::from_utf8_lossy(&output.stdout).contains(LABEL)
    }

    fn launchctl(args: &[&str]) -> Result<(), AutostartError> {
        let output = std::process::Command::new("launchctl")
            .args(args)
            .output()
            .map_err(|error| AutostartError::Os(error.to_string()))?;
        if output.status.success() {
            return Ok(());
        }
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(AutostartError::Os(if message.is_empty() {
            format!("launchctl {} failed", args.join(" "))
        } else {
            message
        }))
    }

    fn uid() -> u32 {
        unsafe { libc::getuid() }
    }

    fn path_str(path: &std::path::Path) -> &str {
        path.to_str().unwrap_or("")
    }
}

#[cfg(windows)]
mod platform {
    use super::*;

    const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
    const VALUE_NAME: &str = "Flint";
    /// Where Task Manager's startup list keeps the user's verdict. An entry
    /// can sit in `Run` and still never start: disabling it there records a
    /// value here, and Explorer obeys this key over `Run`.
    const APPROVAL_KEY: &str =
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    /// The record Windows writes for an enabled startup entry. A disabled one
    /// is the same with a first byte of 3.
    const APPROVED: [u8; 12] = [2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
    const SUPPRESSED: u8 = 3;

    pub fn state() -> AutostartState {
        match read_value() {
            Ok(Some(_)) => {}
            Ok(None) => return AutostartState::Disabled,
            Err(error) => return AutostartState::Unsupported(error.to_string()),
        }
        if read_approval().is_some_and(|record| record.first() == Some(&SUPPRESSED)) {
            return AutostartState::DisabledBySystem;
        }
        AutostartState::Enabled
    }

    pub fn set(enabled: bool) -> Result<(), AutostartError> {
        if enabled {
            let exe =
                std::env::current_exe().map_err(|error| AutostartError::Os(error.to_string()))?;
            // `gui --autostart`: the launcher with no panel on screen, waiting
            // for its hotkey. Without the flag a plain `flint.exe` would also
            // open the window over whatever the user was doing at login.
            write_value(&format!("\"{}\" gui --autostart", exe.display()))?;
            // Re-enabling has to undo the Task Manager verdict as well, or the
            // entry is registered and still ignored. No verdict means enabled.
            if read_approval().is_some_and(|record| record.first() == Some(&SUPPRESSED)) {
                write_approval(&APPROVED)?;
            }
        } else {
            delete_value()?;
            let _ = delete_approval();
        }
        Ok(())
    }

    fn read_value() -> Result<Option<String>, AutostartError> {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = match hkcu.open_subkey(RUN_KEY) {
            Ok(key) => key,
            Err(_) => return Ok(None),
        };
        match key.get_value::<String, _>(VALUE_NAME) {
            Ok(value) => Ok(Some(value)),
            Err(_) => Ok(None),
        }
    }

    fn write_value(command: &str) -> Result<(), AutostartError> {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let key = hkcu
            .open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE)
            .map_err(|error| AutostartError::Os(error.to_string()))?;
        key.set_value(VALUE_NAME, &command)
            .map_err(|error| AutostartError::Os(error.to_string()))
    }

    fn delete_value() -> Result<(), AutostartError> {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let Ok(key) = hkcu.open_subkey_with_flags(RUN_KEY, KEY_SET_VALUE) else {
            // No key at all means nothing to remove.
            return Ok(());
        };
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(AutostartError::Os(error.to_string())),
        }
    }

    fn read_approval() -> Option<Vec<u8>> {
        use winreg::RegKey;
        use winreg::enums::HKEY_CURRENT_USER;

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        hkcu.open_subkey(APPROVAL_KEY)
            .ok()?
            .get_raw_value(VALUE_NAME)
            .ok()
            .map(|value| value.bytes)
    }

    fn write_approval(record: &[u8]) -> Result<(), AutostartError> {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};
        use winreg::{RegValue, enums::RegType};

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (key, _) = hkcu
            .create_subkey_with_flags(APPROVAL_KEY, KEY_SET_VALUE)
            .map_err(|error| AutostartError::Os(error.to_string()))?;
        key.set_raw_value(
            VALUE_NAME,
            &RegValue {
                bytes: record.to_vec(),
                vtype: RegType::REG_BINARY,
            },
        )
        .map_err(|error| AutostartError::Os(error.to_string()))
    }

    fn delete_approval() -> Result<(), AutostartError> {
        use winreg::RegKey;
        use winreg::enums::{HKEY_CURRENT_USER, KEY_SET_VALUE};

        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let Ok(key) = hkcu.open_subkey_with_flags(APPROVAL_KEY, KEY_SET_VALUE) else {
            return Ok(());
        };
        match key.delete_value(VALUE_NAME) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(AutostartError::Os(error.to_string())),
        }
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod platform {
    use super::*;

    pub fn state() -> AutostartState {
        AutostartState::Unsupported("no autostart backend for this platform".into())
    }

    pub fn set(_enabled: bool) -> Result<(), AutostartError> {
        Err(AutostartError::Unsupported(
            "no autostart backend for this platform".into(),
        ))
    }
}

pub use platform::{set, state};

/// Convenience for a settings toggle.
pub fn toggle() -> Result<AutostartState, AutostartError> {
    let current = state();
    set(!current.is_enabled())?;
    Ok(state())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_distinct() {
        let unsupported = AutostartState::Unsupported("x".into());
        let labels = [
            AutostartState::Enabled.label(),
            AutostartState::Disabled.label(),
            AutostartState::RequiresApproval.label(),
            unsupported.label(),
        ];
        let unique: std::collections::HashSet<_> = labels.iter().collect();
        assert_eq!(unique.len(), labels.len());
    }

    #[test]
    fn only_enabled_counts_as_enabled() {
        assert!(AutostartState::Enabled.is_enabled());
        assert!(!AutostartState::Disabled.is_enabled());
        // "Requires approval" means it will not actually run yet.
        assert!(!AutostartState::RequiresApproval.is_enabled());
        assert!(!AutostartState::Unsupported("x".into()).is_enabled());
    }

    #[test]
    fn state_is_readable_without_panicking() {
        // The result depends on the machine; the only invariant is that asking
        // never fails or panics.
        let _ = state();
    }
}
