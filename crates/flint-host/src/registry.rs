//! The plugin index: what exists, where it lives, and what it may do.
//!
//! There is no server. A plugin entry is a TOML file in this repository under
//! `registry/plugins/`, added by pull request and reviewed by a human. CI turns
//! those files into `registry/index.json`, which the launcher downloads and
//! caches. Anything that grows into a storefront is out of scope on purpose.
//!
//! # Why an entry pins a commit
//!
//! `github.com/you/plugin` is a moving target: the author can force-push, and
//! tags can be moved. Reviewing "the plugin" means nothing if what gets
//! downloaded afterwards can differ. So an entry pins the **commit** that was
//! reviewed, and the **SHA-256** of each asset built from it. An update is a
//! pull request that changes both.
//!
//! # Why assets are listed per platform
//!
//! A plugin is a native executable. One archive cannot serve a Mac and a PC, so
//! an entry lists one asset per platform it supports; a launcher with no
//! matching asset reports "this plugin does not support your machine" instead of
//! downloading something that will fail to spawn.

use std::path::PathBuf;

use flint_protocol::Capability;
use serde::{Deserialize, Serialize};

/// The schema tag every entry carries, so a future format is detected rather
/// than misparsed.
pub const SCHEMA: &str = "flint-plugin/1";

/// The wire version of the plugin protocol this index speaks.
pub const PROTOCOL: u32 = 1;

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("{0}")]
    Invalid(String),
}

/// One downloadable build of a plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Asset {
    /// `{os}-{arch}`, e.g. `macos-aarch64`.
    pub platform: String,
    /// Release asset file name.
    pub file: String,
    /// Lowercase hex SHA-256 of that file.
    pub sha256: String,
}

/// One installable plugin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub schema: String,
    /// Reverse-domain identity, matching the plugin's own manifest.
    pub id: String,
    pub name: String,
    /// One sentence saying what it does. Shown in search results, so it is
    /// information rather than marketing.
    #[serde(default)]
    pub summary: String,
    /// Repository the releases live in.
    pub repo: String,
    pub version: String,
    /// The release tag the assets hang off, when it differs from `v<version>`.
    ///
    /// Needed when one release carries several plugins (a monorepo, or this
    /// repository's own example): the plugin's version and the release tag are
    /// then independent numbers, and deriving one from the other would point at
    /// a tag that does not exist.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    /// The exact commit that was reviewed.
    pub commit: String,
    pub protocol: u32,
    pub license: String,
    #[serde(default)]
    pub maintainer: String,
    /// What the plugin will ask for, shown before anything is downloaded.
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Whether the plugin wants its own taskbar/Dock entry.
    ///
    /// Copied from the plugin's own manifest here for one reason: it changes
    /// what installing the plugin does to the user's Dock or taskbar, and that
    /// is worth saying before the download rather than after. Skipped when
    /// false so every entry that does not care keeps the shape it had.
    #[serde(default, skip_serializing_if = "is_false")]
    pub standalone: bool,
    /// At least one, or there is nothing to install.
    #[serde(default)]
    pub assets: Vec<Asset>,
}

impl Entry {
    pub fn validate(&self) -> Result<(), RegistryError> {
        let invalid = |message: String| Err(RegistryError::Invalid(message));

        if self.schema != SCHEMA {
            return invalid(format!(
                "{}: schema {:?} is not {SCHEMA:?}",
                self.id, self.schema
            ));
        }
        if !self.id.contains('.') {
            return invalid(format!(
                "{}: an id must be a reverse-domain name (dev.you.thing)",
                self.id
            ));
        }
        if self.version.is_empty() {
            return invalid(format!("{}: no version", self.id));
        }
        if self.commit.len() < 7 {
            return invalid(format!(
                "{}: commit {:?} is too short to identify a revision",
                self.id, self.commit
            ));
        }
        if self.protocol != PROTOCOL {
            return invalid(format!(
                "{}: targets protocol {}, this launcher speaks {PROTOCOL}",
                self.id, self.protocol
            ));
        }
        // GitHub is where public releases live. file: is allowed so a test or a
        // fork can serve an index locally - and it costs nothing, because
        // whoever controls the index URL already controls what gets installed.
        let hosted =
            self.repo.starts_with("https://github.com/") || self.repo.starts_with("file://");
        if !hosted {
            return invalid(format!(
                "{}: repo must be a GitHub HTTPS URL or a file: path, got {:?}",
                self.id, self.repo
            ));
        }
        if self.assets.is_empty() {
            return invalid(format!("{}: lists no assets", self.id));
        }
        for asset in &self.assets {
            if asset.sha256.len() != 64 || !asset.sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return invalid(format!(
                    "{}: {} has an invalid sha256",
                    self.id, asset.platform
                ));
            }
            if asset.file.is_empty() {
                return invalid(format!("{}: {} has no file name", self.id, asset.platform));
            }
        }
        Ok(())
    }

    /// The release tag the assets hang off.
    pub fn tag(&self) -> String {
        self.release
            .clone()
            .unwrap_or_else(|| format!("v{}", self.version))
    }

    /// Where a given platform's asset is downloaded from.
    pub fn download_url(&self, asset: &Asset) -> String {
        format!(
            "{}/releases/download/{}/{}",
            self.repo.trim_end_matches('/'),
            self.tag(),
            asset.file
        )
    }

    /// The asset for this platform, if the plugin supports it.
    pub fn asset_for(&self, platform: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.platform == platform)
    }

    /// Whether a search term matches. Generous on purpose: an id, a name, a
    /// word in the summary, or the maintainer all count.
    pub fn matches(&self, term: &str) -> bool {
        let term = term.trim().to_lowercase();
        if term.is_empty() {
            return true;
        }
        self.id.to_lowercase().contains(&term)
            || self.name.to_lowercase().contains(&term)
            || self.summary.to_lowercase().contains(&term)
            || self.maintainer.to_lowercase().contains(&term)
    }

    /// Whether any requested capability needs a per-call confirmation.
    pub fn has_high_risk(&self) -> bool {
        self.capabilities
            .iter()
            .any(|capability| capability.needs_confirmation())
    }
}

/// Keeps `standalone` out of the generated index when it is false.
///
/// Only the plugins that asked for a taskbar/Dock entry should carry the
/// field: an index where every entry says `standalone = false` makes the one
/// that says `true` harder to notice than the absence would.
fn is_false(value: &bool) -> bool {
    !*value
}

/// The downloadable index: every entry in the repository, in one file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Index {
    #[serde(default)]
    pub entries: Vec<Entry>,
}

impl Index {
    pub fn search(&self, term: &str) -> Vec<&Entry> {
        let mut found: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|entry| entry.matches(term))
            .collect();
        found.sort_by(|a, b| {
            let exact_a = a.id.eq_ignore_ascii_case(term.trim());
            let exact_b = b.id.eq_ignore_ascii_case(term.trim());
            exact_b.cmp(&exact_a).then_with(|| a.name.cmp(&b.name))
        });
        found
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn validate(&self) -> Result<(), RegistryError> {
        let mut seen = std::collections::HashSet::new();
        for entry in &self.entries {
            entry.validate()?;
            if !seen.insert(entry.id.clone()) {
                return Err(RegistryError::Invalid(format!(
                    "{}: listed twice",
                    entry.id
                )));
            }
        }
        Ok(())
    }
}

/// Read one entry file.
pub fn load_entry(path: &std::path::Path) -> Result<Entry, RegistryError> {
    let text = std::fs::read_to_string(path).map_err(|source| RegistryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let entry: Entry = toml::from_str(&text).map_err(|source| RegistryError::Parse {
        path: path.to_path_buf(),
        source: Box::new(source),
    })?;
    entry.validate()?;
    Ok(entry)
}

/// Read every entry in a directory, sorted by id.
pub fn load_dir(dir: &std::path::Path) -> Result<Index, RegistryError> {
    let entries = std::fs::read_dir(dir).map_err(|source| RegistryError::Io {
        path: dir.to_path_buf(),
        source,
    })?;

    let mut all = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path
            .extension()
            .is_some_and(|extension| extension == "toml")
        {
            continue;
        }
        // TEMPLATE.toml is documentation: an entry-shaped file that must never
        // become an entry. Underscore-prefixed names are drafts.
        let stem = path.file_stem().unwrap_or_default().to_string_lossy();
        if stem == "TEMPLATE" || stem.starts_with('_') {
            continue;
        }
        all.push(load_entry(&path)?);
    }
    all.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Index { entries: all })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset() -> Asset {
        Asset {
            platform: "macos-aarch64".to_string(),
            file: "thing-0.1.0-macos-arm64.flintplugin".to_string(),
            sha256: "a".repeat(64),
        }
    }

    fn entry(id: &str) -> Entry {
        Entry {
            schema: SCHEMA.to_string(),
            id: id.to_string(),
            name: "Test".to_string(),
            summary: "does a thing".to_string(),
            repo: "https://github.com/you/plugin".to_string(),
            version: "0.1.0".to_string(),
            release: None,
            commit: "9f2c1a3".to_string(),
            protocol: PROTOCOL,
            license: "MIT".to_string(),
            maintainer: "you".to_string(),
            capabilities: vec![Capability::UiWindow],
            standalone: false,
            assets: vec![asset()],
        }
    }

    #[test]
    fn a_well_formed_entry_passes() {
        entry("dev.you.thing").validate().unwrap();
    }

    #[test]
    fn a_short_hash_is_rejected() {
        let mut bad = entry("dev.you.thing");
        bad.assets[0].sha256 = "abc".to_string();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn a_non_hex_hash_is_rejected() {
        let mut bad = entry("dev.you.thing");
        bad.assets[0].sha256 = "z".repeat(64);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn an_id_without_a_dot_is_rejected() {
        assert!(entry("thing").validate().is_err());
    }

    #[test]
    fn a_future_protocol_is_rejected() {
        let mut bad = entry("dev.you.thing");
        bad.protocol = PROTOCOL + 1;
        assert!(bad.validate().is_err());
    }

    #[test]
    fn a_non_github_repo_is_rejected() {
        // The release URL is derived from it; another host would mean another
        // download path and another set of assumptions.
        let mut bad = entry("dev.you.thing");
        bad.repo = "https://gitlab.com/you/plugin".to_string();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn an_entry_with_no_assets_is_rejected() {
        let mut bad = entry("dev.you.thing");
        bad.assets.clear();
        assert!(bad.validate().is_err());
    }

    #[test]
    fn the_download_url_is_a_release_asset() {
        let thing = entry("dev.you.thing");
        assert_eq!(
            thing.download_url(&thing.assets[0]),
            "https://github.com/you/plugin/releases/download/v0.1.0/thing-0.1.0-macos-arm64.flintplugin"
        );
    }

    #[test]
    fn a_platform_without_an_asset_gets_none() {
        // The point of the per-platform list: never hand back a Mac binary to
        // a Windows machine.
        let thing = entry("dev.you.thing");
        assert!(thing.asset_for("macos-aarch64").is_some());
        assert!(thing.asset_for("windows-x86_64").is_none());
    }

    #[test]
    fn search_prefers_an_exact_id() {
        let index = Index {
            entries: vec![entry("dev.you.thing"), entry("dev.you.thing.extra")],
        };
        assert_eq!(index.search("dev.you.thing")[0].id, "dev.you.thing");
    }

    #[test]
    fn search_matches_name_summary_and_maintainer() {
        let index = Index {
            entries: vec![entry("dev.you.thing")],
        };
        assert_eq!(index.search("test").len(), 1);
        assert_eq!(index.search("a thing").len(), 1);
        assert_eq!(index.search("you").len(), 1);
        assert_eq!(index.search("nonsense").len(), 0);
    }

    #[test]
    fn standalone_survives_a_round_trip_through_the_index() {
        // The entry is generated from the TOML files and read back by the
        // launcher: a field that only serializes would silently disappear,
        // and the install-time notice would stop mentioning it.
        let mut entry = entry("dev.you.thing");
        entry.standalone = true;
        let json = serde_json::to_string(&Index {
            entries: vec![entry],
        })
        .unwrap();
        assert!(json.contains("\"standalone\":true"));
        let back: Index = serde_json::from_str(&json).unwrap();
        assert!(back.entries[0].standalone);
    }

    #[test]
    fn an_entry_without_standalone_reads_as_false() {
        // Entries written before the field existed must still load.
        let text = r#"
schema = "flint-plugin/1"
id = "dev.you.thing"
name = "Thing"
repo = "https://github.com/you/plugin"
version = "0.1.0"
commit = "9f2c1a3"
protocol = 1
license = "MIT"

[[assets]]
platform = "macos-aarch64"
file = "thing.flintplugin"
sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"#;
        let parsed: Entry = toml::from_str(text).unwrap();
        assert!(!parsed.standalone);
    }

    #[test]
    fn a_duplicate_id_is_refused() {
        let index = Index {
            entries: vec![entry("dev.you.thing"), entry("dev.you.thing")],
        };
        assert!(index.validate().is_err());
    }

    #[test]
    fn a_dangerous_plugin_is_flagged() {
        let mut dangerous = entry("dev.you.thing");
        dangerous.capabilities = vec![Capability::ShellExec];
        assert!(dangerous.has_high_risk());
        assert!(!entry("dev.you.thing").has_high_risk());
    }
}
