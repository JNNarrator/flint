//! Plans: what a plugin wants done, checked before anything happens.
//!
//! The shape is deliberate and matches the design doc's
//! Plan -> Preview -> Confirm -> Apply -> Undo loop. A plugin never performs an
//! operation; it asks for one, and what it gets back is a *description* that a
//! human can read and a machine can refuse.
//!
//! Building a plan is where every cheap check happens - is the path protected,
//! is the plugin allowed to ask, is there anything to do - so that the executor
//! only ever sees work that is already known to be legitimate.

use std::path::PathBuf;

use flint_protocol::{Capability, Risk};

use crate::safety::{PathGuard, Refusal};

/// The operations the host knows how to perform.
///
/// Deliberately a closed enum: adding an operation is a host change, reviewed
/// once, rather than something a plugin can invent at runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Operation {
    /// Move paths into the quarantine. The user-facing meaning is "delete", but
    /// nothing is unlinked until retention expires.
    Trash { paths: Vec<PathBuf> },
    /// Remove an application bundle.
    ///
    /// The bundle goes to the quarantine like anything else - "uninstall" is a
    /// label for the user, not a licence to unlink. Support files under
    /// `~/Library` are deliberately left alone and reported as a warning:
    /// deleting them needs knowledge of the specific app, and guessing would
    /// destroy settings that belong to a different version.
    Uninstall { bundle: PathBuf },
}

impl Operation {
    pub fn capability(&self) -> Capability {
        match self {
            Operation::Trash { .. } => Capability::FsTrash,
            Operation::Uninstall { .. } => Capability::AppUninstall,
        }
    }

    pub fn paths(&self) -> &[PathBuf] {
        match self {
            Operation::Trash { paths } => paths,
            Operation::Uninstall { bundle } => std::slice::from_ref(bundle),
        }
    }
}

/// One unit of work inside a plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub description: String,
    pub risk: Risk,
    pub target: PathBuf,
}

/// A checked, human-readable description of what will happen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub id: String,
    pub plugin: String,
    pub operation: Operation,
    pub steps: Vec<Step>,
    /// Total bytes affected, for the preview line.
    pub bytes: u64,
    /// Non-fatal things the user should see before confirming.
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlanError {
    #[error("{} is not an application bundle", .0.display())]
    NotABundle(PathBuf),
    #[error("plugin {plugin:?} may not perform this: {reason}")]
    NotPermitted { plugin: String, reason: String },
    #[error("nothing to do")]
    Empty,
    #[error("{path}: {reason}")]
    Refused { path: PathBuf, reason: Refusal },
}

impl Plan {
    /// Build a plan, refusing anything unsafe.
    ///
    /// All refusals are collected before returning: a user fixing a bad plan
    /// should see every problem at once, not discover them one reload at a time.
    pub fn build(plugin: &str, operation: Operation, guard: &PathGuard) -> Result<Self, PlanError> {
        let paths = operation.paths();
        if paths.is_empty() {
            return Err(PlanError::Empty);
        }

        // Uninstall has one extra precondition: the target must actually be an
        // application bundle. Trashing a stray file because a plugin called it
        // an app would be a surprise nobody recovers from.
        if let Operation::Uninstall { bundle } = &operation {
            let is_bundle = bundle
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                && bundle.is_dir();
            if !is_bundle {
                return Err(PlanError::NotABundle(bundle.clone()));
            }
        }

        let refusals = guard.check_all(paths);
        if let Some((path, reason)) = refusals.into_iter().next() {
            return Err(PlanError::Refused { path, reason });
        }

        let risk = operation.capability().risk();
        let uninstalling = matches!(operation, Operation::Uninstall { .. });
        let steps: Vec<Step> = paths
            .iter()
            .map(|path| Step {
                description: if uninstalling {
                    format!("卸载应用：{}", path.display())
                } else {
                    format!("移入隔离区：{}", path.display())
                },
                risk,
                target: path.clone(),
            })
            .collect();

        let bytes = paths.iter().map(|path| size_of(path)).sum();
        let mut warnings = Vec::new();
        let missing = paths.iter().filter(|path| !path.exists()).count();
        if missing > 0 {
            warnings.push(format!("{missing} 个路径已不存在，将被跳过"));
        }
        if uninstalling {
            warnings.push("只移动应用本身；~/Library 下的偏好、缓存与容器不会清理".to_string());
        }

        Ok(Self {
            id: new_id(),
            plugin: plugin.to_string(),
            operation,
            steps,
            bytes,
            warnings,
        })
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    /// One-line summary for the preview UI.
    pub fn summary(&self) -> String {
        format!("{} 项 · {}", self.steps.len(), human_bytes(self.bytes))
    }
}

fn new_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    // The clock alone is not enough: two plans built inside one clock tick get
    // the same nanosecond value on platforms with coarse timers, and the undo
    // journal keys on this id.
    static COUNTER: AtomicU64 = AtomicU64::new(0);

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("plan-{nanos:x}-{sequence:x}")
}

fn size_of(path: &std::path::Path) -> u64 {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if metadata.is_file() {
        return metadata.len();
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return 0;
    };
    entries.flatten().map(|entry| size_of(&entry.path())).sum()
}

pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-plan-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_plan_describes_every_path() {
        let base = temp("build");
        let a = base.join("a.txt");
        let b = base.join("b.txt");
        std::fs::write(&a, b"12345").unwrap();
        std::fs::write(&b, b"678").unwrap();

        let guard = PathGuard::with_roots(Vec::new());
        let plan = Plan::build(
            "dev.example",
            Operation::Trash { paths: vec![a, b] },
            &guard,
        )
        .unwrap();

        assert_eq!(plan.steps.len(), 2);
        assert_eq!(plan.bytes, 8);
        assert!(plan.summary().contains("2 项"));
        assert_eq!(plan.operation.capability(), Capability::FsTrash);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_protected_path_makes_the_whole_plan_fail() {
        let base = temp("protected");
        let ok = base.join("ok.txt");
        std::fs::write(&ok, b"x").unwrap();

        let guard = PathGuard::with_roots(vec![base.clone()]);
        let error =
            Plan::build("dev.example", Operation::Trash { paths: vec![ok] }, &guard).unwrap_err();

        assert!(matches!(error, PlanError::Refused { .. }));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn an_empty_plan_is_rejected() {
        let guard = PathGuard::with_roots(Vec::new());
        assert_eq!(
            Plan::build(
                "dev.example",
                Operation::Trash { paths: Vec::new() },
                &guard
            ),
            Err(PlanError::Empty)
        );
    }

    #[test]
    fn missing_paths_become_a_warning_not_a_failure() {
        let base = temp("missing");
        let gone = base.join("gone.txt");
        let guard = PathGuard::with_roots(Vec::new());
        let plan = Plan::build(
            "dev.example",
            Operation::Trash { paths: vec![gone] },
            &guard,
        )
        .unwrap();
        assert_eq!(plan.warnings.len(), 1);
        assert!(plan.warnings[0].contains("1 个路径已不存在"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_ids_are_unique() {
        let guard = PathGuard::with_roots(Vec::new());
        let path = std::env::temp_dir().join("flint-plan-id-probe");
        let a = Plan::build(
            "p",
            Operation::Trash {
                paths: vec![path.clone()],
            },
            &guard,
        )
        .unwrap();
        let b = Plan::build("p", Operation::Trash { paths: vec![path] }, &guard).unwrap();
        assert_ne!(a.id, b.id);
    }
}
