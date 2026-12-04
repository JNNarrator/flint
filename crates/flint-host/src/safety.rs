//! The last line of defence before anything touches the filesystem.
//!
//! Every other layer trusts something: the manifest trusts the plugin, the plan
//! trusts the operation, the executor trusts the plan. This module trusts
//! nothing. It answers one question - "is this path allowed to be modified?" -
//! and it is deliberately boring and hard-coded, because it is the layer that
//! has to hold when every other layer is wrong or malicious.
//!
//! The list is compiled in, not configurable. A user who could add a path here
//! could not also be protected by it.

use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    #[error("path {0} is not absolute")]
    NotAbsolute(PathBuf),
    #[error("path {0} contains a parent-directory component")]
    ParentTraversal(PathBuf),
    #[error("path {0} is protected: it lives under {1}")]
    ProtectedRoot(PathBuf, PathBuf),
    #[error("path {0} is the root of the filesystem")]
    FilesystemRoot(PathBuf),
}

/// Paths that may never be modified, no matter what a plugin asks for.
///
/// Two kinds, for two different reasons:
///
/// - System roots: damaging them breaks the machine, and no launcher feature is
///   worth that risk.
/// - The user's own document folders: these hold the only copy of things people
///   cannot re-download. A cleaner that deletes a draft because it was "old" is
///   the failure mode this list exists to prevent.
const PROTECTED: &[&str] = &[
    // macOS
    "/System",
    "/usr",
    "/bin",
    "/sbin",
    "/etc",
    "/private/etc",
    "/private/var/db",
    "/Library/Apple",
    "/Library/Extensions",
    "/Applications", // uninstalling is a separate, deliberate flow
    // Windows
    "C:\\Windows",
    "C:\\Program Files",
    "C:\\Program Files (x86)",
    "C:\\ProgramData\\Microsoft",
];

/// Home-relative folders that are protected by default.
const PROTECTED_IN_HOME: &[&str] = &[
    "Documents",
    "Desktop",
    "Pictures",
    "Movies",
    "Music",
    ".ssh",
    ".gnupg",
    "Library/Keychains",
];

#[derive(Debug, Clone, Default)]
pub struct PathGuard {
    protected: Vec<PathBuf>,
}

impl PathGuard {
    /// The standard guard: compiled-in roots plus the current user's protected
    /// folders.
    pub fn standard() -> Self {
        let mut protected: Vec<PathBuf> = PROTECTED.iter().map(PathBuf::from).collect();
        if let Some(home) = dirs::home_dir() {
            for folder in PROTECTED_IN_HOME {
                protected.push(home.join(folder));
            }
        }
        Self { protected }
    }

    /// Test constructor: only the given roots.
    pub fn with_roots(roots: impl IntoIterator<Item = PathBuf>) -> Self {
        Self {
            protected: roots.into_iter().collect(),
        }
    }

    pub fn protected_roots(&self) -> &[PathBuf] {
        &self.protected
    }

    /// Is this path safe to modify?
    ///
    /// Canonicalisation is attempted first so a symlink cannot be used to reach
    /// a protected directory. When the path does not exist (already deleted, or
    /// a path a plugin intends to create) the lexical form is used instead -
    /// refusing on "cannot canonicalise" would break legitimate undo of a path
    /// that has already been moved.
    pub fn check(&self, path: &Path) -> Result<(), Refusal> {
        if !path.is_absolute() {
            return Err(Refusal::NotAbsolute(path.to_path_buf()));
        }
        if path.components().any(|c| matches!(c, Component::ParentDir)) {
            return Err(Refusal::ParentTraversal(path.to_path_buf()));
        }
        if path.parent().is_none() {
            return Err(Refusal::FilesystemRoot(path.to_path_buf()));
        }

        let resolved = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        for root in &self.protected {
            let root = root.canonicalize().unwrap_or_else(|_| root.clone());
            if resolved == root || resolved.starts_with(&root) {
                return Err(Refusal::ProtectedRoot(path.to_path_buf(), root));
            }
        }
        Ok(())
    }

    /// Check many paths, returning every refusal rather than the first. A plan
    /// that fails should tell the user everything that is wrong with it.
    pub fn check_all<'a>(
        &self,
        paths: impl IntoIterator<Item = &'a PathBuf>,
    ) -> Vec<(PathBuf, Refusal)> {
        paths
            .into_iter()
            .filter_map(|path| self.check(path).err().map(|reason| (path.clone(), reason)))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Paths that mean the same thing on every platform.
    ///
    /// The first version of these tests hard-coded macOS paths, which are not
    /// absolute on Windows - CI caught it, a macOS-only test run could not.
    fn temp(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("flint-safety-{}-{name}", std::process::id()))
    }

    fn protected_root() -> PathBuf {
        temp("protected")
    }

    fn guard() -> PathGuard {
        PathGuard::with_roots(vec![protected_root()])
    }

    #[test]
    fn refuses_a_protected_root_and_anything_under_it() {
        let guard = guard();
        assert!(matches!(
            guard.check(&protected_root()),
            Err(Refusal::ProtectedRoot(_, _))
        ));
        assert!(matches!(
            guard.check(&protected_root().join("notes.txt")),
            Err(Refusal::ProtectedRoot(_, _))
        ));
    }

    #[test]
    fn allows_an_ordinary_path() {
        assert!(guard().check(&temp("ok").join("notes.txt")).is_ok());
    }

    #[test]
    fn refuses_relative_paths() {
        assert!(matches!(
            guard().check(Path::new("notes.txt")),
            Err(Refusal::NotAbsolute(_))
        ));
    }

    #[test]
    fn refuses_parent_traversal() {
        // A plugin must not be able to climb out of an allowed directory.
        let sneaky = temp("ok").join("..").join("..").join("elsewhere");
        assert!(matches!(
            guard().check(&sneaky),
            Err(Refusal::ParentTraversal(_))
        ));
    }

    #[test]
    fn refuses_the_filesystem_root() {
        // The root of whichever filesystem this is. On Unix that is "/", on
        // Windows "C:\" - deriving it beats hard-coding either, which is what
        // made this test fail on Windows for two rounds.
        let here = std::env::current_dir().expect("a working directory");
        let root = here.ancestors().last().expect("a filesystem root");

        assert!(matches!(
            guard().check(root),
            Err(Refusal::FilesystemRoot(_))
        ));
    }

    #[test]
    fn a_sibling_with_the_same_prefix_is_not_protected() {
        // "usr2" must not be treated as being under "usr". String prefix
        // comparison would get this wrong; path components do not.
        let protected = temp("usr");
        let guard = PathGuard::with_roots(vec![protected.clone()]);
        let sibling = PathBuf::from(format!("{}2", protected.display()));
        assert!(
            guard.check(&sibling).is_ok(),
            "a sibling directory must not inherit protection"
        );
    }

    #[test]
    fn check_all_reports_every_refusal() {
        let guard = guard();
        let paths = vec![
            protected_root().join("a"),
            temp("ok").join("b"),
            protected_root().join("c"),
        ];
        let refusals = guard.check_all(&paths);
        assert_eq!(refusals.len(), 2, "one allowed path, two refused");
    }
}
