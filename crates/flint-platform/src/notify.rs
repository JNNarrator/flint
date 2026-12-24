//! System notifications.
//!
//! The plugin supplies the text, so it is never interpolated into a command
//! line or a script: macOS gets it through `osascript`'s argv, Windows through
//! environment variables read by a fixed PowerShell script. A title of
//! `"; rm -rf ~` is a title here, not a command.

/// A notification title is one line. Long enough for an app name and a
/// verb, short enough that the OS does not silently truncate it for us.
pub const MAX_TITLE_CHARS: usize = 200;
/// The body is a sentence or two, not a log dump.
pub const MAX_BODY_CHARS: usize = 2000;

#[derive(Debug, thiserror::Error)]
pub enum NotifyError {
    #[error("a notification needs a title")]
    EmptyTitle,
    #[error("the notification title is too long ({} characters, at most {MAX_TITLE_CHARS})", .0)]
    TitleTooLong(usize),
    #[error("the notification body is too long ({} characters, at most {MAX_BODY_CHARS})", .0)]
    BodyTooLong(usize),
    #[error("system notifications are not supported on this platform")]
    Unsupported,
    #[error("could not show the notification: {0}")]
    Failed(String),
}

/// Validate the text before anything is launched. Shared with the dispatcher
/// so a malformed request is refused before the user is asked to approve it.
pub fn check(title: &str, body: &str) -> Result<(), NotifyError> {
    let title_chars = title.chars().count();
    if title.trim().is_empty() {
        return Err(NotifyError::EmptyTitle);
    }
    if title_chars > MAX_TITLE_CHARS {
        return Err(NotifyError::TitleTooLong(title_chars));
    }
    let body_chars = body.chars().count();
    if body_chars > MAX_BODY_CHARS {
        return Err(NotifyError::BodyTooLong(body_chars));
    }
    Ok(())
}

/// Show one notification. Blocking: callers run it off the UI thread.
pub fn send(title: &str, body: &str) -> Result<(), NotifyError> {
    check(title, body)?;
    platform_send(title, body)
}

#[cfg(target_os = "macos")]
fn platform_send(title: &str, body: &str) -> Result<(), NotifyError> {
    // `on run argv` keeps the text out of the AppleScript source. Building the
    // script with `format!` would turn a quote in a notification into script.
    const SCRIPT: &str = "on run argv\n\
        display notification (item 2 of argv) with title (item 1 of argv)\n\
        end run";
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(["-e", SCRIPT, "--", title, body])
        .output()
        .map_err(|error| NotifyError::Failed(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(NotifyError::Failed(if message.is_empty() {
            format!("osascript exited with {}", output.status)
        } else {
            message
        }))
    }
}

#[cfg(target_os = "windows")]
fn platform_send(title: &str, body: &str) -> Result<(), NotifyError> {
    use std::os::windows::process::CommandExt;

    // A fixed script reads the text from the environment. No plugin string is
    // ever parsed as PowerShell, and `SecurityElement.Escape` keeps the toast
    // XML well-formed for titles containing `<` or `&`.
    const SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null
[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] > $null
$title = [System.Security.SecurityElement]::Escape($env:FLINT_NOTIFY_TITLE)
$body = [System.Security.SecurityElement]::Escape($env:FLINT_NOTIFY_BODY)
$xmlText = "<toast><visual><binding template=""ToastGeneric""><text>$title</text><text>$body</text></binding></visual></toast>"
$xml = New-Object Windows.Data.Xml.Dom.XmlDocument
$xml.LoadXml($xmlText)
$toast = New-Object Windows.UI.Notifications.ToastNotification $xml
[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('Flint').Show($toast)
"#;

    let output = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            SCRIPT,
        ])
        .env("FLINT_NOTIFY_TITLE", title)
        .env("FLINT_NOTIFY_BODY", body)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .output()
        .map_err(|error| NotifyError::Failed(error.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(NotifyError::Failed(if message.is_empty() {
            format!("powershell exited with {}", output.status)
        } else {
            message
        }))
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn platform_send(_title: &str, _body: &str) -> Result<(), NotifyError> {
    Err(NotifyError::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_is_required_and_the_limits_are_enforced() {
        assert!(matches!(check("", "body"), Err(NotifyError::EmptyTitle)));
        assert!(matches!(check("   ", "body"), Err(NotifyError::EmptyTitle)));
        assert!(check("Build", "done").is_ok());
        assert!(matches!(
            check(&"x".repeat(MAX_TITLE_CHARS + 1), ""),
            Err(NotifyError::TitleTooLong(_))
        ));
        assert!(matches!(
            check("Build", &"x".repeat(MAX_BODY_CHARS + 1)),
            Err(NotifyError::BodyTooLong(_))
        ));
    }

    #[test]
    fn the_limits_count_characters_not_bytes() {
        // Chinese titles are three bytes per character; a byte limit would
        // reject a perfectly ordinary title.
        assert!(check(&"通".repeat(MAX_TITLE_CHARS), "").is_ok());
    }
}
