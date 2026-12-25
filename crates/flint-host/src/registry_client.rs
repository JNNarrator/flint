//! Fetching the index and installing from it.
//!
//! Split from [crate::registry] so the format can be tested without a network
//! and the network can be tested without inventing a second format.

use std::path::{Path, PathBuf};

use crate::package::{self, PackageError};
use crate::registry::{Asset, Entry, Index, RegistryError};

/// Where the public index lives. Overridable so a test - or a fork that wants
/// its own index - does not have to reach the real one.
pub const DEFAULT_INDEX_URL: &str =
    "https://raw.githubusercontent.com/JNNarrator/flint/main/registry/index.json";

/// A CDN copy of the same file.
///
/// `raw.githubusercontent.com` answers 503 on some networks (a proxy or a DNS
/// filter, not GitHub: the same file loads from here and from the API). One
/// host being unreachable must not leave the plugin manager with no list.
pub const MIRROR_INDEX_URL: &str =
    "https://cdn.jsdelivr.net/gh/JNNarrator/flint@main/registry/index.json";

/// The GitHub contents API. It hands the file back base64-encoded inside JSON
/// and is rate limited per IP, so it is the last resort rather than the first.
pub const CONTENTS_INDEX_URL: &str =
    "https://api.github.com/repos/JNNarrator/flint/contents/registry/index.json";

/// The index is cached for a day: it changes when someone merges a pull
/// request, which is not something a launcher needs to notice instantly.
pub const CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("{0}")]
    Registry(#[from] RegistryError),
    // Transparent: the fetch error already says what went wrong, and anyhow
    // would otherwise print the same sentence twice ("Error: ... Caused by: ...").
    #[error(transparent)]
    Network(#[from] flint_platform::fetch::FetchError),
    #[error("{0}")]
    Package(#[from] PackageError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Invalid(String),
}

/// The sources to try, in order. `FLINT_REGISTRY` replaces the whole list, so
/// a fork or a private index never falls back to ours.
fn index_urls() -> Vec<String> {
    match std::env::var("FLINT_REGISTRY") {
        Ok(url) => vec![url],
        Err(_) => vec![
            DEFAULT_INDEX_URL.to_string(),
            MIRROR_INDEX_URL.to_string(),
            CONTENTS_INDEX_URL.to_string(),
        ],
    }
}

fn cache_path(data_dir: &Path) -> PathBuf {
    data_dir.join("registry-index.json")
}

/// The index, from cache when it is fresh.
pub fn index(data_dir: &Path, refresh: bool) -> Result<Index, ClientError> {
    index_with(data_dir, refresh, flint_platform::fetch::text).map(|(index, _)| index)
}

/// The index, preferring a fresh fetch and falling back to the cached copy.
///
/// A 503 or a dead link is not a reason to show an empty plugin list when
/// yesterday's copy is sitting in the data directory. The second value says
/// the list is stale, and why, so the caller can say so instead of pretending
/// the fetch worked.
pub fn index_or_cached(data_dir: &Path) -> Result<(Index, Option<String>), ClientError> {
    index_with(data_dir, true, flint_platform::fetch::text)
}

fn index_with(
    data_dir: &Path,
    refresh: bool,
    fetch: impl Fn(&str) -> Result<String, flint_platform::fetch::FetchError>,
) -> Result<(Index, Option<String>), ClientError> {
    let path = cache_path(data_dir);

    if !refresh && let Some(index) = fresh_cache(&path) {
        return Ok((index, None));
    }

    let mut first_error: Option<ClientError> = None;
    let mut tried = 0;
    for url in index_urls() {
        tried += 1;
        let answer = fetch_text(&url, &fetch).and_then(|text| parse_and_store(&path, &text));
        match answer {
            Ok(index) => {
                if tried > 1 {
                    tracing::debug!(target: "flint", source = %url, "registry: a fallback source answered");
                }
                return Ok((index, None));
            }
            Err(error) => {
                tracing::debug!(target: "flint", %url, %error, "registry fetch failed");
                first_error.get_or_insert(error);
            }
        }
    }

    // Nothing answered: yesterday's copy is still a list, and saying which
    // list is on screen beats an empty page.
    let reason = first_error.map(|error| error.to_string());
    match read_cache(&path) {
        Some(index) => Ok((index, reason)),
        None => Err(ClientError::Invalid(match reason {
            Some(reason) => format!("拉取失败：{reason}"),
            None => "没有可用的插件源".to_string(),
        })),
    }
}

/// Fetch one source and turn it into the index text.
///
/// The contents API wraps the file in JSON with base64; the others serve it
/// as-is.
fn fetch_text(
    url: &str,
    fetch: &impl Fn(&str) -> Result<String, flint_platform::fetch::FetchError>,
) -> Result<String, ClientError> {
    let body = fetch(url)?;
    if url != CONTENTS_INDEX_URL {
        return Ok(body);
    }
    #[derive(serde::Deserialize)]
    struct Contents {
        content: String,
    }
    let parsed: Contents = serde_json::from_str(&body)
        .map_err(|error| ClientError::Invalid(format!("contents API: not JSON ({error})")))?;
    // The API wraps the base64 at 60 characters; whitespace is not part of it.
    let cleaned: String = parsed.content.split_whitespace().collect();
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(cleaned)
        .map_err(|error| ClientError::Invalid(format!("contents API: not base64 ({error})")))?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Parse, validate, and only then cache: a truncated download must not become
/// tomorrow's index.
fn parse_and_store(path: &Path, text: &str) -> Result<Index, ClientError> {
    let index: Index = serde_json::from_str(text)
        .map_err(|error| ClientError::Invalid(format!("the index is not valid JSON: {error}")))?;
    index.validate()?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, text);
    Ok(index)
}

/// The cached index when it is young enough to trust without asking.
fn fresh_cache(path: &Path) -> Option<Index> {
    let metadata = std::fs::metadata(path).ok()?;
    let modified = metadata.modified().ok()?;
    if modified.elapsed().unwrap_or(CACHE_TTL) >= CACHE_TTL {
        return None;
    }
    read_cache(path)
}

/// The cached index, however old. Only used when the network said no.
fn read_cache(path: &Path) -> Option<Index> {
    let text = std::fs::read_to_string(path).ok()?;
    let index: Index = serde_json::from_str(&text).ok()?;
    index.validate().ok()?;
    Some(index)
}

/// A search hit with this platform's availability already resolved, so the
/// caller can say "not for your machine" without attempting a download.
pub struct Candidate<'a> {
    pub entry: &'a Entry,
    pub asset: Option<&'a Asset>,
}

pub fn search<'a>(index: &'a Index, term: &str) -> Vec<Candidate<'a>> {
    let platform = flint_platform::platform_key();
    index
        .search(term)
        .into_iter()
        .map(|entry| Candidate {
            entry,
            asset: entry.asset_for(platform),
        })
        .collect()
}

/// Download, verify and unpack one plugin.
///
/// The order matters: the hash is checked **before** anything is extracted, so
/// a tampered or truncated download never reaches the plugins directory.
pub fn install(
    entry: &Entry,
    platform: &str,
    plugins_dir: &Path,
    staging_dir: &Path,
    force: bool,
) -> Result<crate::manifest::Manifest, ClientError> {
    let asset = entry.asset_for(platform).ok_or_else(|| {
        ClientError::Invalid(format!(
            "{} does not support {platform}; it offers {}",
            entry.id,
            entry
                .assets
                .iter()
                .map(|asset| asset.platform.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ))
    })?;

    std::fs::create_dir_all(staging_dir)?;
    let download = staging_dir.join(&asset.file);
    let url = entry.download_url(asset);
    flint_platform::fetch::to_file(&url, &download)?;

    let bytes = std::fs::read(&download)?;
    let actual = crate::sha256::hex_digest(&bytes);
    if actual != asset.sha256.to_lowercase() {
        let _ = std::fs::remove_file(&download);
        return Err(ClientError::Invalid(format!(
            "{}: the download does not match the index (expected {}, got {actual})",
            entry.id, asset.sha256
        )));
    }

    let manifest = package::install(&download, plugins_dir, force)?;
    let _ = std::fs::remove_file(&download);
    Ok(manifest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{Asset, Index, PROTOCOL, SCHEMA};
    use flint_protocol::Capability;
    use std::io::Write;

    fn base(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-client-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn package_bytes() -> Vec<u8> {
        // A minimal archive, the same shape install() unpacks.
        let mut buffer = std::io::Cursor::new(Vec::new());
        {
            let mut zip = zip::ZipWriter::new(&mut buffer);
            let options = zip::write::SimpleFileOptions::default();
            zip.start_file("plugin.toml", options).unwrap();
            zip.write_all(
                b"schema = \"spark/1\"\nid = \"dev.test.thing\"\nname = \"T\"\nversion = \"0.1.0\"\nentry = \"bin\"\n",
            )
            .unwrap();
            zip.start_file("bin", options).unwrap();
            zip.write_all(b"#!/bin/sh\n").unwrap();
            zip.finish().unwrap();
        }
        buffer.into_inner()
    }

    fn entry(repo: &str, sha: &str, platform: &str) -> Entry {
        Entry {
            schema: SCHEMA.to_string(),
            id: "dev.test.thing".to_string(),
            name: "Thing".to_string(),
            summary: "does a thing".to_string(),
            repo: repo.to_string(),
            version: "0.1.0".to_string(),
            release: None,
            commit: "9f2c1a3".to_string(),
            protocol: PROTOCOL,
            license: "MIT".to_string(),
            maintainer: "you".to_string(),
            capabilities: vec![Capability::UiWindow],
            standalone: false,
            assets: vec![Asset {
                platform: platform.to_string(),
                file: "thing.flintplugin".to_string(),
                sha256: sha.to_string(),
            }],
        }
    }

    fn valid_index_json() -> String {
        let index = Index {
            entries: vec![entry(
                "file:///nowhere",
                &"a".repeat(64),
                flint_platform::platform_key(),
            )],
        };
        serde_json::to_string(&index).unwrap()
    }

    #[test]
    fn a_mirror_answers_when_the_canonical_host_fails() {
        let dir = base("mirror");
        let body = valid_index_json();
        // The first source is the 503 the user hit; the mirror serves the file.
        let fetch = move |url: &str| {
            if url.contains("raw.githubusercontent.com") {
                Err(flint_platform::fetch::FetchError::Failed(
                    "服务器暂时不可用（HTTP 503）".to_string(),
                ))
            } else if url.contains("jsdelivr") {
                Ok(body.clone())
            } else {
                Err(flint_platform::fetch::FetchError::Failed("no".to_string()))
            }
        };
        let (index, warning) = index_with(&dir, true, fetch).expect("the mirror must answer");
        assert_eq!(index.entries.len(), 1);
        assert!(warning.is_none(), "a mirror that answered is not a failure");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_contents_api_answer_is_base64() {
        let body = valid_index_json();
        use base64::Engine as _;
        let wrapped = serde_json::json!({
            "encoding": "base64",
            "content": base64::engine::general_purpose::STANDARD.encode(body.as_bytes()),
        })
        .to_string();
        let fetch = move |_: &str| Ok(wrapped.clone());
        let text = fetch_text(CONTENTS_INDEX_URL, &fetch).expect("the API body decodes");
        assert_eq!(text, body);
    }

    #[test]
    fn a_failed_refresh_still_answers_from_the_cache() {
        let dir = base("fallback");
        let cached = Index {
            entries: vec![entry(
                "file:///nowhere",
                &"a".repeat(64),
                flint_platform::platform_key(),
            )],
        };
        std::fs::write(cache_path(&dir), serde_json::to_string(&cached).unwrap()).unwrap();

        // A server that answers 503.
        let failed = |_: &str| {
            Err(flint_platform::fetch::FetchError::Failed(
                "服务器暂时不可用（HTTP 503）".to_string(),
            ))
        };
        let (index, warning) =
            index_with(&dir, true, failed).expect("the cache is still an answer");
        assert_eq!(index.entries.len(), 1);
        assert!(warning.unwrap().contains("503"));

        // With nothing cached, the network error is the answer.
        let empty = base("fallback-none");
        let error = index_with(&empty, true, failed).unwrap_err();
        assert!(error.to_string().contains("503"));

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn a_matching_hash_installs() {
        let dir = base("ok");
        let bytes = package_bytes();
        let sha = crate::sha256::hex_digest(&bytes);

        // Mirror the release layout so the URL shape under test is the real one.
        let release = dir.join("releases/download/v0.1.0");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("thing.flintplugin"), &bytes).unwrap();

        let repo = format!("file://{}", dir.display());
        let entry = entry(&repo, &sha, flint_platform::platform_key());

        let plugins = dir.join("plugins");
        let manifest = install(
            &entry,
            flint_platform::platform_key(),
            &plugins,
            &dir.join("staging"),
            false,
        )
        .expect("a matching hash must install");

        assert_eq!(manifest.id, "dev.test.thing");
        assert!(plugins.join("dev.test.thing/bin").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mismatched_hash_is_refused_and_leaves_nothing_behind() {
        let dir = base("bad");
        let release = dir.join("releases/download/v0.1.0");
        std::fs::create_dir_all(&release).unwrap();
        std::fs::write(release.join("thing.flintplugin"), package_bytes()).unwrap();

        // Well-formed but wrong: the shape a tampered download takes.
        let entry = entry(
            &format!("file://{}", dir.display()),
            &"b".repeat(64),
            flint_platform::platform_key(),
        );

        let plugins = dir.join("plugins");
        let error = install(
            &entry,
            flint_platform::platform_key(),
            &plugins,
            &dir.join("staging"),
            false,
        )
        .unwrap_err();

        assert!(
            error.to_string().contains("does not match the index"),
            "{error}"
        );
        assert!(
            !plugins.join("dev.test.thing").exists(),
            "nothing may be installed"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_platform_without_an_asset_is_refused_before_downloading() {
        let dir = base("platform");
        let entry = entry(
            &format!("file://{}", dir.display()),
            &"a".repeat(64),
            "plan9-mips",
        );

        let error = install(
            &entry,
            flint_platform::platform_key(),
            &dir.join("plugins"),
            &dir.join("staging"),
            false,
        )
        .unwrap_err();

        assert!(error.to_string().contains("does not support"), "{error}");
        assert!(
            !dir.join("staging").exists(),
            "nothing should have been downloaded"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn search_reports_platform_availability() {
        let mut here = entry(
            "https://github.com/you/thing",
            &"a".repeat(64),
            "macos-aarch64",
        );
        here.id = "dev.test.here".to_string();
        let mut elsewhere = entry(
            "https://github.com/you/thing",
            &"a".repeat(64),
            "plan9-mips",
        );
        elsewhere.id = "dev.test.elsewhere".to_string();

        let index = Index {
            entries: vec![here, elsewhere],
        };
        let found = search(&index, "dev.test");
        let platform = flint_platform::platform_key();

        for candidate in &found {
            let expected = candidate.entry.id == "dev.test.here" && platform == "macos-aarch64";
            assert_eq!(
                candidate.asset.is_some(),
                expected,
                "{}",
                candidate.entry.id
            );
        }
    }
}
