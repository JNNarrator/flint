//! A general-purpose HTTP client, for the `net.http` capability.
//!
//! Same reasoning as [`crate::fetch`]: shell out to `curl`, which both target
//! platforms ship. Unlike a download, the caller is a plugin, so everything
//! here is bounded:
//!
//! - only `http` and `https` (also after redirects), never `file:` or `gopher:`;
//! - a method allow-list, so a plugin cannot send `CONNECT` or `TRACE`;
//! - header names and values are checked for CR/LF before they reach curl, and
//!   the request body goes through stdin, never through a command line;
//! - a hard response cap: curl is killed once the body file grows past it;
//! - a wall-clock timeout that also bounds a server that trickles bytes.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Request body ceiling. A plugin sending more than this is not making a
/// request, it is uploading a file, which is a different capability.
pub const MAX_BODY_BYTES: usize = 1024 * 1024;
pub const MAX_HEADER_COUNT: usize = 64;
pub const MAX_HEADER_VALUE_BYTES: usize = 8 * 1024;
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(15);
/// The response ceiling. Enough for a JSON API reply, small enough that a
/// plugin cannot pull a gigabyte into the host's memory.
pub const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
pub const DEFAULT_RESPONSE_BYTES: usize = 256 * 1024;

/// Methods that cannot change state in surprising ways, plus the ordinary
/// write methods. `CONNECT` and `TRACE` are deliberately absent.
const METHODS: &[&str] = &["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub max_bytes: usize,
}

impl Request {
    pub fn get(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            method: "GET".to_string(),
            headers: Vec::new(),
            body: None,
            timeout: DEFAULT_TIMEOUT,
            max_bytes: DEFAULT_RESPONSE_BYTES,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
    pub truncated: bool,
}

/// Check a request before it runs. Also called from the dispatcher's precheck,
/// so a bad request is refused before the user is asked to approve it.
pub fn validate(request: &Request) -> Result<(), String> {
    check_url(&request.url)?;

    let method = request.method.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(format!("unsupported HTTP method {:?}", request.method));
    }
    if method == "HEAD" && request.body.is_some() {
        return Err("HEAD requests cannot carry a body".to_string());
    }

    if request.headers.len() > MAX_HEADER_COUNT {
        return Err(format!(
            "too many headers ({}; at most {MAX_HEADER_COUNT})",
            request.headers.len()
        ));
    }
    for (name, value) in &request.headers {
        check_header(name, value)?;
    }

    if let Some(body) = &request.body
        && body.len() > MAX_BODY_BYTES
    {
        return Err(format!(
            "request body is {} bytes; the limit is {MAX_BODY_BYTES}",
            body.len()
        ));
    }
    if request.timeout.is_zero() || request.timeout > MAX_TIMEOUT {
        return Err(format!(
            "timeout must be between 1ms and {}s",
            MAX_TIMEOUT.as_secs()
        ));
    }
    if request.max_bytes == 0 || request.max_bytes > MAX_RESPONSE_BYTES {
        return Err(format!(
            "max_bytes must be between 1 and {MAX_RESPONSE_BYTES}"
        ));
    }
    Ok(())
}

/// Only absolute `http`/`https` URLs with a host, and no control characters.
///
/// A control character is how a URL escapes into a header or a terminal; the
/// check is cheap and there is no legitimate request that needs one.
pub fn check_url(url: &str) -> Result<(), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("url contains whitespace or control characters".to_string());
    }
    let lower = url.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return Err("only http and https URLs are allowed".to_string());
    };
    let authority = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default();
    if authority.is_empty() {
        return Err("url has no host".to_string());
    }
    Ok(())
}

fn check_header(name: &str, value: &str) -> Result<(), String> {
    if name.is_empty() || !name.bytes().all(is_token_byte) {
        return Err(format!("invalid header name {name:?}"));
    }
    if value.len() > MAX_HEADER_VALUE_BYTES {
        return Err(format!(
            "header {name:?} is longer than {MAX_HEADER_VALUE_BYTES} bytes"
        ));
    }
    if value.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
        return Err(format!("header {name:?} contains a line break"));
    }
    Ok(())
}

/// RFC 7230 `tchar`, which is also what curl accepts as a header name.
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Run the request. Blocking; the dispatcher calls it off the UI thread.
pub fn execute(request: &Request) -> Result<Response, String> {
    validate(request)?;

    let body_path = temp_path("body");
    let header_path = temp_path("headers");
    let result = run_curl(request, &body_path, &header_path);
    let _ = std::fs::remove_file(&body_path);
    let _ = std::fs::remove_file(&header_path);
    result
}

fn run_curl(
    request: &Request,
    body_path: &PathBuf,
    header_path: &PathBuf,
) -> Result<Response, String> {
    let method = request.method.to_ascii_uppercase();
    let timeout_secs = format!("{:.3}", request.timeout.as_secs_f64());
    let connect_secs = format!("{:.3}", request.timeout.as_secs_f64().min(10.0));
    let write_out = "\nFLINT-META:%{http_code}\n%{url_effective}\n%{content_type}\n";

    let mut command = Command::new("curl");
    command.args([
        "--silent",
        "--show-error",
        "--globoff",
        "--location",
        "--max-redirs",
        "5",
        "--proto",
        "=http,https",
        "--proto-redir",
        "=http,https",
        "--connect-timeout",
        &connect_secs,
        "--max-time",
        &timeout_secs,
        "--output",
        &body_path.to_string_lossy(),
        "--dump-header",
        &header_path.to_string_lossy(),
        "--write-out",
        write_out,
    ]);
    if method == "HEAD" {
        command.arg("--head");
    } else if method != "GET" {
        command.args(["--request", &method]);
    }
    for (name, value) in &request.headers {
        command.arg("--header").arg(format!("{name}: {value}"));
    }
    if request.body.is_some() {
        command.args(["--data-binary", "@-"]);
    }
    command.arg(&request.url);
    command
        .stdin(if request.body.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }

    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "curl is not available".to_string()
        } else {
            format!("could not start curl: {error}")
        }
    })?;

    let writer = request.body.clone().map(|body| {
        let mut stdin = child.stdin.take().expect("stdin is piped for a body");
        std::thread::spawn(move || {
            let _ = stdin.write_all(&body);
        })
    });

    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    // Poll rather than block: the response cap has to be enforced while bytes
    // are still arriving, and `wait` has no timeout.
    let deadline = Instant::now() + request.timeout + Duration::from_secs(2);
    let mut too_large = false;
    let mut timed_out = false;
    let status = loop {
        if !too_large
            && let Ok(meta) = std::fs::metadata(body_path)
            && meta.len() > request.max_bytes as u64
        {
            too_large = true;
            let _ = child.kill();
        }
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {}
            Err(error) => return Err(format!("could not wait for curl: {error}")),
        }
        if Instant::now() >= deadline {
            timed_out = true;
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    if let Some(writer) = writer {
        let _ = writer.join();
    }

    let mut meta_text = String::new();
    if let Some(stdout) = stdout.take() {
        let _ = stdout.take(64 * 1024).read_to_string(&mut meta_text);
    }
    let mut error_text = String::new();
    if let Some(stderr) = stderr.take() {
        let _ = stderr.take(64 * 1024).read_to_string(&mut error_text);
    }

    if timed_out {
        return Err(format!(
            "the request timed out after {} ms",
            request.timeout.as_millis()
        ));
    }
    if !too_large && !status.is_some_and(|status| status.success()) {
        let message = error_text.trim();
        return Err(if message.is_empty() {
            match status {
                Some(status) => format!("curl exited with {status}"),
                None => "curl was stopped".to_string(),
            }
        } else {
            message.to_string()
        });
    }

    let (status_code, effective_url, content_type) = parse_meta(&meta_text);
    let header_text = std::fs::read_to_string(header_path).unwrap_or_default();
    let (header_status, headers) = parse_headers(&header_text);
    let status = if status_code != 0 {
        status_code
    } else {
        header_status.unwrap_or(0)
    };
    if status == 0 && !too_large {
        return Err("curl returned no HTTP status".to_string());
    }

    let mut body = Vec::new();
    if let Ok(file) = std::fs::File::open(body_path) {
        file.take((request.max_bytes as u64) + 1)
            .read_to_end(&mut body)
            .map_err(|error| format!("could not read the response body: {error}"))?;
    }
    let truncated = too_large || body.len() > request.max_bytes;
    body.truncate(request.max_bytes);

    let content_type = content_type
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            headers
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.clone())
        });

    Ok(Response {
        status,
        url: if effective_url.is_empty() {
            request.url.clone()
        } else {
            effective_url
        },
        headers,
        content_type,
        body,
        truncated,
    })
}

/// The last response's status, URL and content type.
fn parse_meta(text: &str) -> (u16, String, Option<String>) {
    let Some(rest) = text.split("FLINT-META:").nth(1) else {
        return (0, String::new(), None);
    };
    let mut lines = rest.lines();
    let status = lines
        .next()
        .and_then(|line| line.trim().parse::<u16>().ok())
        .unwrap_or(0);
    let url = lines.next().unwrap_or_default().trim().to_string();
    let content_type = lines.next().map(|line| line.trim().to_string());
    (status, url, content_type)
}

/// Parse the final header block. With `--location`, curl writes one block per
/// hop; the last block is the response the caller actually gets.
fn parse_headers(text: &str) -> (Option<u16>, Vec<(String, String)>) {
    let mut status = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut current: Vec<(String, String)> = Vec::new();

    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            if !current.is_empty() {
                headers = std::mem::take(&mut current);
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("HTTP/") {
            if !current.is_empty() {
                headers = std::mem::take(&mut current);
            }
            status = rest
                .split_whitespace()
                .nth(1)
                .and_then(|code| code.parse::<u16>().ok());
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            current.push((name.trim().to_string(), value.trim().to_string()));
        }
    }
    if !current.is_empty() {
        headers = current;
    }
    (status, headers)
}

fn temp_path(suffix: &str) -> PathBuf {
    let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!("flint-net-{}-{id}.{suffix}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;

    /// A one-shot HTTP server. The test supplies the raw response so it can
    /// control status, headers and body size exactly.
    fn serve_once(response: String) -> (String, std::thread::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            // Read the request head, then the body if there is one.
            let mut content_length = 0usize;
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                if line == "\r\n" || line == "\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0u8; content_length];
            let _ = reader.read_exact(&mut body);
            let mut writer = reader.into_inner();
            let _ = writer.write_all(response.as_bytes());
        });
        (format!("http://{address}/"), handle)
    }

    fn ok_response(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    #[test]
    fn only_http_and_https_are_accepted() {
        assert!(check_url("https://example.com/a").is_ok());
        assert!(check_url("http://example.com").is_ok());
        for bad in [
            "file:///etc/passwd",
            "ftp://example.com",
            "gopher://example.com",
            "https://",
            "example.com",
            "https://example.com/a b",
            "https://example.com/\r\nX: y",
        ] {
            assert!(check_url(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn methods_are_an_allow_list() {
        let mut request = Request::get("https://example.com");
        request.method = "TRACE".to_string();
        assert!(validate(&request).is_err());
        request.method = "connect".to_string();
        assert!(validate(&request).is_err());
        request.method = "delete".to_string();
        assert!(validate(&request).is_ok());
    }

    #[test]
    fn headers_cannot_smuggle_a_second_header() {
        let mut request = Request::get("https://example.com");
        request.headers = vec![("X-Test".to_string(), "a\r\nX-Injected: yes".to_string())];
        assert!(validate(&request).is_err());

        request.headers = vec![("Bad Name".to_string(), "x".to_string())];
        assert!(validate(&request).is_err());

        request.headers = vec![("Authorization".to_string(), "Bearer x".to_string())];
        assert!(validate(&request).is_ok());
    }

    #[test]
    fn the_response_cap_is_enforced_and_reported() {
        let body = "x".repeat(500);
        let (url, server) = serve_once(ok_response(&body));
        let mut request = Request::get(url);
        request.max_bytes = 100;

        let response = execute(&request).expect("a truncated response is still a response");
        assert_eq!(response.body.len(), 100);
        assert!(response.truncated);
        assert_eq!(response.status, 200);
        let _ = server.join();
    }

    #[test]
    fn a_small_response_round_trips_with_headers() {
        let (url, server) = serve_once(ok_response(r#"{"ok":true}"#));
        let response = execute(&Request::get(url)).expect("the request succeeds");

        assert_eq!(response.status, 200);
        assert_eq!(response.body, br#"{"ok":true}"#);
        assert_eq!(response.content_type.as_deref(), Some("application/json"));
        assert!(!response.truncated);
        assert!(
            response
                .headers
                .iter()
                .any(|(name, _)| name.eq_ignore_ascii_case("content-length")),
            "headers are returned: {:?}",
            response.headers
        );
        let _ = server.join();
    }

    #[test]
    fn an_http_error_status_is_returned_not_turned_into_a_transport_error() {
        let body = "not found";
        let (url, server) = serve_once(format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ));
        let response = execute(&Request::get(url)).expect("a 404 is a response");
        assert_eq!(response.status, 404);
        assert_eq!(response.body, body.as_bytes());
        let _ = server.join();
    }

    #[test]
    fn a_post_body_reaches_the_server() {
        let (url, server) = serve_once(ok_response("{}"));
        let mut request = Request::get(url);
        request.method = "POST".to_string();
        request.headers = vec![("Content-Type".to_string(), "text/plain".to_string())];
        request.body = Some(b"hello".to_vec());
        let response = execute(&request).expect("the request succeeds");
        assert_eq!(response.status, 200);
        let _ = server.join();
    }

    #[test]
    fn a_server_that_never_answers_times_out() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            // Hold the connection open without writing a response.
            std::thread::sleep(Duration::from_millis(500));
            drop(stream);
        });

        let mut request = Request::get(format!("http://{address}/slow"));
        request.timeout = Duration::from_millis(120);
        let error = execute(&request).unwrap_err();
        assert!(
            error.contains("timed out"),
            "a silent server must time out, got {error}"
        );
        let _ = server.join();
    }

    #[test]
    fn the_last_redirect_headers_win() {
        let (status, headers) = parse_headers(
            "HTTP/1.1 302 Found\r\nLocation: /next\r\n\r\nHTTP/1.1 200 OK\r\nX-Final: yes\r\n\r\n",
        );
        assert_eq!(status, Some(200));
        assert_eq!(headers, vec![("X-Final".to_string(), "yes".to_string())]);
    }
}
