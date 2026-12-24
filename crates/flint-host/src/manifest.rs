//! Plugin manifest: `plugin.toml`.
//!
//! A plugin is a directory containing this file plus an entry point. The format
//! is deliberately boring - id, name, entry, declared capabilities - because the
//! manifest is the security boundary: the host reads it *before* running
//! anything, and refuses to start a plugin that declares nothing.

use std::path::{Path, PathBuf};

use flint_protocol::Capability;
use serde::{Deserialize, Serialize};

/// `schema` version this host understands.
pub const SCHEMA: &str = "spark/1";

#[allow(deprecated)]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema: String,
    /// Stable identity. Doubles as the item `source` and the capability bucket.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// Command to spawn, relative to the plugin directory.
    pub entry: String,
    /// Argument passed after the entry point; optional.
    #[serde(default)]
    pub args: Vec<String>,
    /// Prefix that scopes the launcher to this plugin, e.g. `"un"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyword: Option<String>,
    /// Everything the plugin may ask the host to do. Empty means "display only".
    #[serde(default)]
    pub capabilities: Vec<Capability>,
    /// Deprecated: kept only so old manifests still load.
    ///
    /// Every plugin window opens as a tab in the shared workspace; legacy
    /// `window = "attached" | "detached"` values are accepted and ignored.
    #[deprecated(note = "plugin windows always open in the shared tabbed workspace")]
    #[serde(default)]
    #[allow(deprecated)]
    pub window: flint_protocol::WindowMode,
    /// Deprecated: kept only so old manifests still load.
    ///
    /// Plugin windows never get their own taskbar/Dock entry; the shared
    /// workspace window belongs to Flint itself.
    #[deprecated(note = "plugin windows always open in the shared tabbed workspace")]
    #[serde(default)]
    pub standalone: bool,
    /// Path to the plugin's icon, relative to the plugin directory. Shown on
    /// the tab in the shared workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("reading {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("parsing {path}: {source}")]
    Parse {
        path: PathBuf,
        /// Boxed because `toml::de::Error` is large, and an error enum is
        /// returned by value from every `? ` in this module - clippy refuses
        /// a `Result` whose error outweighs its success value.
        source: Box<toml::de::Error>,
    },
    #[error("unsupported schema {found:?}, this host speaks {expected:?}")]
    Schema { found: String, expected: String },
    #[error("plugin id {0:?} is not a valid identifier")]
    BadId(String),
    #[error("plugin id {0:?} is reserved for a built-in plugin")]
    ReservedId(String),
    #[error("icon path {0:?} must be relative and stay inside the plugin directory")]
    BadIconPath(String),
}

/// Ids the host itself uses. A plugin must not be able to impersonate a
/// built-in, because the id is also the capability bucket.
const RESERVED_IDS: &[&str] = &["dev.flint.files"];

impl Manifest {
    pub fn load(path: &Path) -> Result<Self, ManifestError> {
        let text = std::fs::read_to_string(path).map_err(|source| ManifestError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let manifest: Manifest = toml::from_str(&text).map_err(|source| ManifestError::Parse {
            path: path.to_path_buf(),
            source: Box::new(source),
        })?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        if self.schema != SCHEMA {
            return Err(ManifestError::Schema {
                found: self.schema.clone(),
                expected: SCHEMA.to_string(),
            });
        }
        // Ids end up in file paths, log lines and audit records; keep them
        // boring so none of those need escaping.
        let valid = !self.id.is_empty()
            && self.id.len() <= 128
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !valid {
            return Err(ManifestError::BadId(self.id.clone()));
        }
        if RESERVED_IDS.contains(&self.id.as_str()) {
            return Err(ManifestError::ReservedId(self.id.clone()));
        }
        if let Some(icon) = &self.icon {
            // The icon is read from disk by the UI, so the manifest is the
            // only place that can say "this path is allowed to be a path".
            // `../../.ssh/id_rsa` would otherwise be a file the launcher
            // opens on behalf of a plugin that never asked for `fs.read`.
            let path = std::path::Path::new(icon);
            // `Component::Prefix` is Windows-only, so the drive-letter case
            // is covered by `is_absolute` rather than by a match arm that
            // would not compile on the other platform.
            let escapes = path.is_absolute()
                || path.components().any(|component| {
                    matches!(
                        component,
                        std::path::Component::ParentDir | std::path::Component::RootDir
                    )
                });
            if icon.is_empty() || escapes {
                return Err(ManifestError::BadIconPath(icon.clone()));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(text: &str) -> (PathBuf, tempdir::TempDir) {
        let dir = tempdir::TempDir::new();
        let path = dir.path().join("plugin.toml");
        std::fs::write(&path, text).unwrap();
        (path, dir)
    }

    /// A tiny stand-in so the tests do not need an extra dependency.
    mod tempdir {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicU64, Ordering};

        static NEXT: AtomicU64 = AtomicU64::new(0);

        pub struct TempDir(PathBuf);

        impl TempDir {
            pub fn new() -> Self {
                let unique = format!(
                    "flint-manifest-{}-{}-{}",
                    std::process::id(),
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_nanos())
                        .unwrap_or(0),
                    NEXT.fetch_add(1, Ordering::Relaxed)
                );
                let path = std::env::temp_dir().join(unique);
                std::fs::create_dir_all(&path).unwrap();
                Self(path)
            }

            pub fn path(&self) -> &Path {
                &self.0
            }
        }

        impl Drop for TempDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }

    const VALID: &str = r#"
schema = "spark/1"
id = "dev.example.hello"
name = "Hello"
version = "0.1.0"
entry = "run.sh"
capabilities = ["fs.read"]
"#;

    #[test]
    fn parses_a_valid_manifest() {
        let (path, _dir) = write(VALID);
        let manifest = Manifest::load(&path).unwrap();
        assert_eq!(manifest.id, "dev.example.hello");
        assert_eq!(manifest.capabilities, vec![Capability::FsRead]);
    }

    #[test]
    fn rejects_a_future_schema() {
        let text = VALID.replace("spark/1", "spark/2");
        let (path, _dir) = write(&text);
        assert!(matches!(
            Manifest::load(&path),
            Err(ManifestError::Schema { .. })
        ));
    }

    #[test]
    fn rejects_a_reserved_id() {
        let text = VALID.replace("dev.example.hello", "dev.flint.files");
        let (path, _dir) = write(&text);
        assert!(matches!(
            Manifest::load(&path),
            Err(ManifestError::ReservedId(_))
        ));
    }

    #[test]
    fn rejects_an_id_that_would_need_escaping() {
        let text = VALID.replace("dev.example.hello", "dev/example hello");
        let (path, _dir) = write(&text);
        assert!(matches!(
            Manifest::load(&path),
            Err(ManifestError::BadId(_))
        ));
    }

    #[test]
    fn rejects_unknown_fields() {
        let text = format!("{VALID}\nnonsense = 1\n");
        let (path, _dir) = write(&text);
        assert!(matches!(
            Manifest::load(&path),
            Err(ManifestError::Parse { .. })
        ));
    }

    #[test]
    fn missing_file_is_reported_with_the_path() {
        let err = Manifest::load(Path::new("/nonexistent/plugin.toml")).unwrap_err();
        assert!(err.to_string().contains("/nonexistent/plugin.toml"));
    }

    #[test]
    fn accepts_a_relative_icon() {
        let text = format!("{VALID}\nicon = \"assets/icon.png\"\n");
        let (path, _dir) = write(&text);
        let manifest = Manifest::load(&path).unwrap();
        assert_eq!(manifest.icon.as_deref(), Some("assets/icon.png"));
    }

    #[test]
    fn rejects_an_icon_that_escapes_the_plugin_directory() {
        // The icon is opened by the UI on the plugin's behalf. A path that
        // climbs out would be a file read the plugin never declared.
        for icon in [
            "../../.ssh/id_rsa",
            "/etc/passwd",
            "assets/../../secret.png",
        ] {
            let text = format!("{VALID}\nicon = \"{icon}\"\n");
            let (path, _dir) = write(&text);
            assert!(
                matches!(Manifest::load(&path), Err(ManifestError::BadIconPath(_))),
                "{icon} should not be accepted"
            );
        }
    }

    #[test]
    #[allow(deprecated)]
    fn legacy_window_and_standalone_still_parse() {
        // Old manifests declared their own placement and Dock/taskbar entry.
        // Both fields are ignored now, but a file that contains them must
        // keep loading: refusing it would strand every installed plugin.
        let text = format!("{VALID}\nwindow = \"detached\"\nstandalone = true\n");
        let (path, _dir) = write(&text);
        let manifest = Manifest::load(&path).unwrap();
        assert_eq!(
            manifest.window,
            flint_protocol::WindowMode::Detached,
            "old key remains parseable"
        );
        assert!(manifest.standalone, "old key remains parseable");
    }
}
