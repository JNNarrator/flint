//! Checking GitHub for a newer release of the launcher itself.
//!
//! Separate from the plugin registry: a plugin is discovered through an index
//! this project controls, while the launcher is whatever the newest GitHub
//! release says. Same download and verify machinery, different source.
//!
//! # It tells you, it does not install
//!
//! The app is ad-hoc signed. Replacing its own bundle from inside is the kind
//! of thing that leaves a user with a half-written app and no launcher to fix
//! it with, so this reports the version, the notes and where to get it, and
//! stops there.

use serde::Deserialize;

/// The GitHub API endpoint for the newest published release.
pub const LATEST_URL: &str = "https://api.github.com/repos/JNNarrator/flint/releases/latest";

/// How often the check may run on its own.
///
/// The API allows 60 unauthenticated requests an hour; more importantly a
/// launcher that announces an update every launch is a launcher people turn
/// the feature off on.
pub const CHECK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    #[error("{0}")]
    Network(#[from] flint_platform::fetch::FetchError),
    #[error("the release feed could not be read: {0}")]
    Parse(String),
    #[error("this release has no installer for {0}")]
    NoAsset(String),
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    Checksum { expected: String, actual: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

/// A version as this project writes them: major.minor.patch.
///
/// Deliberately small. Pre-release tags and build metadata are not used here,
/// and pretending to support them would mean carrying a parser for rules the
/// project does not follow.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    pub fn parse(text: &str) -> Option<Self> {
        // Releases are tagged v1.2.3; the field itself is 1.2.3.
        let text = text.trim().trim_start_matches('v');
        let mut parts = text.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next()?.parse().ok()?;
        // A two-part version is read as .0: "1.4" is a legitimate way for a
        // human to write it, and refusing it would fail a real update.
        let patch = match parts.next() {
            Some(patch) => patch.parse().ok()?,
            None => 0,
        };
        if parts.next().is_some() {
            return None;
        }
        Some(Self {
            major,
            minor,
            patch,
        })
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The parts of the release feed worth reading.
#[derive(Debug, Clone, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

impl Release {
    pub fn version(&self) -> Option<Version> {
        Version::parse(&self.tag_name)
    }

    /// The asset this platform installs.
    ///
    /// macOS ships a dmg, Windows a setup exe; the checksum file is not an
    /// installer and must never be picked.
    pub fn asset_for(&self, platform: &str) -> Option<&ReleaseAsset> {
        let wanted = if platform.starts_with("macos") {
            ".dmg"
        } else if platform.starts_with("windows") {
            "setup.exe"
        } else {
            return None;
        };
        self.assets
            .iter()
            .find(|asset| asset.name.ends_with(wanted))
    }

    /// The archive an in-place update unpacks.
    ///
    /// macOS uses the same DMG as the manual installer. Windows prefers the
    /// portable zip because it contains the bare `flint.exe`: that can replace
    /// either an NSIS-installed copy or a portable one without asking the
    /// installer where Flint lives.
    pub fn update_asset_for(&self, platform: &str) -> Option<&ReleaseAsset> {
        if platform.starts_with("macos") {
            self.asset_for(platform)
        } else if platform.starts_with("windows") {
            self.assets.iter().find(|asset| {
                let name = asset.name.to_lowercase();
                name.ends_with(".zip") && name.contains("windows")
            })
        } else {
            None
        }
    }

    pub fn checksums(&self) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|asset| asset.name == "SHA256SUMS")
    }
}

/// The outcome of a check.
#[derive(Debug, Clone)]
pub enum Outcome {
    UpToDate {
        current: Version,
    },
    Available {
        current: Version,
        latest: Version,
        release: Release,
    },
}

/// Compare the running version with the feed.
pub fn compare(current: &str, release: &Release) -> Result<Outcome, UpdateError> {
    let current = Version::parse(current)
        .ok_or_else(|| UpdateError::Parse(format!("this build reports version {current:?}")))?;
    let latest = release.version().ok_or_else(|| {
        UpdateError::Parse(format!("tag {:?} is not a version", release.tag_name))
    })?;

    Ok(if latest > current {
        Outcome::Available {
            current,
            latest,
            release: release.clone(),
        }
    } else {
        Outcome::UpToDate { current }
    })
}

/// Ask GitHub what the newest release is.
///
/// FLINT_RELEASE_FEED overrides the URL. A fork points at its own repository;
/// the tests point at a file, so the download-and-verify path is exercised
/// without inventing a release on GitHub.
pub fn fetch_latest() -> Result<Release, UpdateError> {
    let url = std::env::var("FLINT_RELEASE_FEED").unwrap_or_else(|_| LATEST_URL.to_string());
    let text = flint_platform::fetch::text(&url)?;
    serde_json::from_str(&text).map_err(|error| UpdateError::Parse(error.to_string()))
}

/// What one downloaded installer produced.
#[derive(Debug)]
pub struct Downloaded {
    pub path: std::path::PathBuf,
    /// Whether a `SHA256SUMS` entry matched the file. False means the only
    /// guarantee is HTTPS; the caller should say so instead of implying more.
    pub verified: bool,
}

/// Download this platform's installer into `dest_dir` and verify it against
/// the release's `SHA256SUMS` when one is published.
///
/// The hash is checked **after** the download and before returning the path:
/// a mismatched file is deleted rather than handed to the user as an
/// installer. A release without checksums still downloads - HTTPS is the fallback.
pub fn download_installer(
    release: &Release,
    platform: &str,
    dest_dir: &std::path::Path,
) -> Result<Downloaded, UpdateError> {
    let asset = release
        .asset_for(platform)
        .ok_or_else(|| UpdateError::NoAsset(platform.to_string()))?;
    download_asset(release, asset, dest_dir)
}

/// Download the archive an in-place update needs (see
/// [`Release::update_asset_for`]) and verify it just like an installer.
pub fn download_update_bundle(
    release: &Release,
    platform: &str,
    dest_dir: &std::path::Path,
) -> Result<Downloaded, UpdateError> {
    let asset = release
        .update_asset_for(platform)
        .ok_or_else(|| UpdateError::NoAsset(platform.to_string()))?;
    download_asset(release, asset, dest_dir)
}

fn download_asset(
    release: &Release,
    asset: &ReleaseAsset,
    dest_dir: &std::path::Path,
) -> Result<Downloaded, UpdateError> {
    std::fs::create_dir_all(dest_dir)?;
    let path = dest_dir.join(&asset.name);
    // curl leaves whatever it had fetched when the clock runs out. A half
    // installer under the real name is worse than no file at all.
    if let Err(error) = flint_platform::fetch::to_file(&asset.browser_download_url, &path) {
        let _ = std::fs::remove_file(&path);
        return Err(error.into());
    }

    let mut verified = false;
    if let Some(checksums) = release.checksums() {
        let text = flint_platform::fetch::text(&checksums.browser_download_url)?;
        let expected = text.lines().find_map(|line| {
            let mut parts = line.split_whitespace();
            let hash = parts.next()?;
            let name = parts.next()?.trim_start_matches('*');
            (name == asset.name).then(|| hash.to_lowercase())
        });
        if let Some(expected) = expected {
            let bytes = std::fs::read(&path)?;
            let actual = crate::sha256::hex_digest(&bytes);
            if actual != expected {
                let _ = std::fs::remove_file(&path);
                return Err(UpdateError::Checksum { expected, actual });
            }
            verified = true;
        }
    }
    Ok(Downloaded { path, verified })
}

fn stamp_path(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("update-check.json")
}

/// When the check last ran.
pub fn last_checked(data_dir: &std::path::Path) -> Option<std::time::SystemTime> {
    let text = std::fs::read_to_string(stamp_path(data_dir)).ok()?;
    let seconds: u64 = serde_json::from_str(&text).ok()?;
    Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(seconds))
}

pub fn record_check(data_dir: &std::path::Path) -> std::io::Result<()> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    std::fs::create_dir_all(data_dir)?;
    std::fs::write(stamp_path(data_dir), serde_json::to_vec(&now)?)
}

/// Whether an automatic check is due.
pub fn is_due(data_dir: &std::path::Path) -> bool {
    match last_checked(data_dir) {
        Some(when) => when.elapsed().unwrap_or(CHECK_INTERVAL) >= CHECK_INTERVAL,
        None => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[(&str, &str)]) -> Release {
        Release {
            tag_name: tag.to_string(),
            name: String::new(),
            body: String::new(),
            html_url: "https://github.com/JNNarrator/flint/releases".to_string(),
            assets: assets
                .iter()
                .map(|(name, url)| ReleaseAsset {
                    name: name.to_string(),
                    browser_download_url: url.to_string(),
                    size: 1,
                })
                .collect(),
        }
    }

    #[test]
    fn versions_compare_in_order() {
        assert!(Version::parse("1.3.0").unwrap() < Version::parse("1.3.1").unwrap());
        assert!(Version::parse("1.3.9").unwrap() < Version::parse("1.4.0").unwrap());
        assert!(Version::parse("1.9.0").unwrap() < Version::parse("2.0.0").unwrap());
        assert_eq!(Version::parse("1.3.0"), Version::parse("1.3.0"));
    }

    #[test]
    fn a_leading_v_and_a_missing_patch_are_accepted() {
        assert_eq!(Version::parse("v1.3.0"), Version::parse("1.3.0"));
        assert_eq!(
            Version::parse("1.4"),
            Some(Version {
                major: 1,
                minor: 4,
                patch: 0
            })
        );
    }

    #[test]
    fn nonsense_is_not_a_version() {
        for bad in ["", "v", "latest", "1.2.3.4", "1.x.0"] {
            assert!(Version::parse(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn a_newer_tag_is_reported_as_available() {
        match compare("1.3.0", &release("v1.3.1", &[])).unwrap() {
            Outcome::Available { latest, .. } => assert_eq!(latest.to_string(), "1.3.1"),
            other => panic!("expected an update, got {other:?}"),
        }
    }

    #[test]
    fn the_same_or_an_older_tag_is_not_an_update() {
        // Running a newer build than the published one - a local development
        // build - must not be told to update backwards.
        assert!(matches!(
            compare("1.3.0", &release("v1.3.0", &[])).unwrap(),
            Outcome::UpToDate { .. }
        ));
        assert!(matches!(
            compare("1.4.0", &release("v1.3.0", &[])).unwrap(),
            Outcome::UpToDate { .. }
        ));
    }

    #[test]
    fn the_platform_asset_is_chosen_per_os() {
        let release = release(
            "v1.3.1",
            &[
                ("Flint-1.3.1.dmg", "https://example/dmg"),
                ("Flint-1.3.1-windows-x64-setup.exe", "https://example/exe"),
                ("SHA256SUMS", "https://example/sums"),
            ],
        );
        assert_eq!(
            release.asset_for("macos-aarch64").unwrap().name,
            "Flint-1.3.1.dmg"
        );
        assert_eq!(
            release.asset_for("windows-x86_64").unwrap().name,
            "Flint-1.3.1-windows-x64-setup.exe"
        );
        assert!(
            !release
                .asset_for("macos-aarch64")
                .unwrap()
                .name
                .contains("SHA256")
        );
        assert!(release.asset_for("plan9-mips").is_none());
    }

    #[test]
    fn the_self_update_archive_is_chosen_per_os() {
        let release = release(
            "v1.4.0",
            &[
                ("Flint-1.4.0.dmg", "https://example/dmg"),
                ("Flint-1.4.0-windows-x64.zip", "https://example/zip"),
                ("Flint-1.4.0-windows-x64-setup.exe", "https://example/exe"),
                ("SHA256SUMS", "https://example/sums"),
            ],
        );
        assert_eq!(
            release.update_asset_for("macos-aarch64").unwrap().name,
            "Flint-1.4.0.dmg"
        );
        assert_eq!(
            release.update_asset_for("windows-x86_64").unwrap().name,
            "Flint-1.4.0-windows-x64.zip"
        );
        assert!(release.update_asset_for("plan9-mips").is_none());
    }

    #[test]
    fn a_release_without_checksums_says_so() {
        assert!(release("v1.3.1", &[("a.dmg", "u")]).checksums().is_none());
        assert!(
            release("v1.3.1", &[("SHA256SUMS", "u")])
                .checksums()
                .is_some()
        );
    }

    #[test]
    fn the_check_is_due_once_a_day() {
        let dir = std::env::temp_dir().join(format!("flint-update-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        assert!(is_due(&dir));
        record_check(&dir).unwrap();
        assert!(!is_due(&dir));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_broken_stamp_means_check_again() {
        // A truncated file must not silence the check forever.
        let dir = std::env::temp_dir().join(format!("flint-update-bad-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("update-check.json"), b"not json").unwrap();
        assert!(is_due(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_installer_verifies_and_saves() {
        let dir = std::env::temp_dir().join(format!("flint-update-dl-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let payload = b"installer bytes";
        let installer = dir.join("Flint-1.4.0.dmg");
        std::fs::write(&installer, payload).unwrap();
        let hash = crate::sha256::hex_digest(payload);
        let sums = dir.join("SHA256SUMS");
        std::fs::write(&sums, format!("{hash}  Flint-1.4.0.dmg\n")).unwrap();

        let release = release(
            "v1.4.0",
            &[
                (
                    "Flint-1.4.0.dmg",
                    &format!("file://{}", installer.display()),
                ),
                ("SHA256SUMS", &format!("file://{}", sums.display())),
            ],
        );
        let out = dir.join("out");
        let downloaded = download_installer(&release, "macos-aarch64", &out).unwrap();
        assert!(downloaded.verified);
        assert_eq!(downloaded.path, out.join("Flint-1.4.0.dmg"));
        assert_eq!(std::fs::read(&downloaded.path).unwrap(), payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_mismatched_installer_is_deleted_and_refused() {
        let dir =
            std::env::temp_dir().join(format!("flint-update-mismatch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let installer = dir.join("Flint-1.4.0.dmg");
        std::fs::write(&installer, b"installer bytes").unwrap();
        let sums = dir.join("SHA256SUMS");
        std::fs::write(&sums, format!("{}  Flint-1.4.0.dmg\n", "0".repeat(64))).unwrap();

        let release = release(
            "v1.4.0",
            &[
                (
                    "Flint-1.4.0.dmg",
                    &format!("file://{}", installer.display()),
                ),
                ("SHA256SUMS", &format!("file://{}", sums.display())),
            ],
        );
        let out = dir.join("out");
        let error = download_installer(&release, "macos-aarch64", &out).unwrap_err();
        assert!(error.to_string().contains("checksum mismatch"), "{error}");
        assert!(!out.join("Flint-1.4.0.dmg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
