//! Downloading over HTTPS.
//!
//! Shells out to `curl`, which both target platforms ship (macOS bundles it,
//! Windows 10 1803 and later include it). The alternative was a dependency
//! with its own TLS stack, which is a lot of code to adopt for "get one file".
//!
//! Nothing here is on a hot path: it runs when the user installs a plugin or
//! refreshes the index, both of which are explicitly requested.

use std::path::Path;
use std::process::Command;

/// A short timeout: an unreachable host should fail while the user is still
/// looking at the spinner, not after they have moved on.
const CONNECT_TIMEOUT: &str = "10";
const MAX_TIME: &str = "120";
/// A download is an installer: tens of megabytes from GitHub, which on a slow
/// link is minutes. The same cap as a feed fetch cut real downloads short.
const DOWNLOAD_MAX_TIME: &str = "900";

#[derive(Debug, thiserror::Error)]
pub enum FetchError {
    #[error("curl is not available")]
    NoCurl,
    #[error("{0}")]
    Failed(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

#[cfg(target_os = "windows")]
fn curl_command(args: &[&str], max_time: &str) -> Result<std::process::Output, FetchError> {
    use std::os::windows::process::CommandExt;
    Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            CONNECT_TIMEOUT,
            "--max-time",
            max_time,
        ])
        .args(args)
        .creation_flags(0x08000000) // CREATE_NO_WINDOW
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => FetchError::NoCurl,
            _ => FetchError::Io(error),
        })
}

#[cfg(not(target_os = "windows"))]
fn curl_command(args: &[&str], max_time: &str) -> Result<std::process::Output, FetchError> {
    Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--connect-timeout",
            CONNECT_TIMEOUT,
            "--max-time",
            max_time,
        ])
        .args(args)
        .output()
        .map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => FetchError::NoCurl,
            _ => FetchError::Io(error),
        })
}

fn curl(args: &[&str], max_time: &str) -> Result<std::process::Output, FetchError> {
    let output = curl_command(args, max_time)?;

    if output.status.success() {
        Ok(output)
    } else {
        let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(FetchError::Failed(if message.is_empty() {
            format!("curl exited with {}", output.status)
        } else {
            message
        }))
    }
}

/// Fetch a small file into memory. For the index, which is a few kilobytes.
pub fn text(url: &str) -> Result<String, FetchError> {
    let output = curl(&[url], MAX_TIME)?;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Download a file to `dest`, creating the parent directory.
pub fn to_file(url: &str, dest: &Path) -> Result<(), FetchError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let dest = dest.to_string_lossy().into_owned();
    curl(&["--output", dest.as_str(), url], DOWNLOAD_MAX_TIME)?;
    Ok(())
}
