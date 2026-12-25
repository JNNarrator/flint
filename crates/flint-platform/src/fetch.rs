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
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        Err(FetchError::Failed(describe(&stderr, output.status)))
    }
}

/// Turn curl's report into something a person can act on.
///
/// `curl: (22) The requested URL returned error: 503` in a panel is not an
/// explanation; "服务器暂时不可用（HTTP 503）" is. The exit codes curl uses for
/// the cases a launcher actually hits are spelled out; anything else keeps
/// curl's own words rather than pretending to know.
fn describe(stderr: &str, status: std::process::ExitStatus) -> String {
    if let Some(code) = http_code(stderr) {
        return match code {
            500..=599 => format!("服务器暂时不可用（HTTP {code}）"),
            404 => "服务器上找不到这个文件（HTTP 404）".to_string(),
            401 | 403 => format!("服务器拒绝访问（HTTP {code}）"),
            _ => format!("服务器返回 HTTP {code}"),
        };
    }
    match status.code() {
        // 6: could not resolve host, 7: could not connect, 28: timed out,
        // 35: TLS handshake failed.
        Some(6) => "域名解析失败（检查网络或代理）".to_string(),
        Some(7) => "连不上服务器（检查网络或代理）".to_string(),
        Some(28) => "连接超时".to_string(),
        Some(35) => "TLS 握手失败（证书或代理）".to_string(),
        _ if stderr.is_empty() => format!("curl exited with {status}"),
        _ => stderr.to_string(),
    }
}

/// The HTTP status curl reports on failure, e.g. `(22) ... error: 503`.
fn http_code(stderr: &str) -> Option<u16> {
    let tail = stderr.rsplit_once("returned error: ")?.1;
    tail.split(|c: char| !c.is_ascii_digit())
        .next()
        .filter(|digits| !digits.is_empty())
        .and_then(|digits| digits.parse().ok())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_http_failure_is_named() {
        assert_eq!(
            http_code("curl: (22) The requested URL returned error: 503"),
            Some(503)
        );
        assert_eq!(
            http_code("curl: (22) The requested URL returned error: 404"),
            Some(404)
        );
        assert_eq!(http_code("curl: (7) Failed to connect"), None);
        assert_eq!(http_code(""), None);
    }
}
