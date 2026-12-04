//! Applying plans, and undoing them.
//!
//! This is the only module that actually changes the user's disk, and it does
//! so in one narrow way: move into the quarantine. Everything else - building
//! the plan, checking paths, asking the user - happened before we got here.
//!
//! Every applied plan leaves a journal entry. The journal is the reason "undo"
//! survives a restart: it records what moved where, not what we intended to do.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::audit::{ACTION_REFUSE, ACTION_SKIP, ACTION_TRASH, ACTION_UNDO, AuditLog, AuditRecord};
use crate::plan::Plan;
use crate::quarantine::{Quarantine, Quarantined};
use crate::safety::{PathGuard, Refusal};

/// One applied plan, enough to reverse it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppliedRecord {
    pub id: String,
    pub plan_id: String,
    pub plugin: String,
    pub summary: String,
    pub entries: Vec<Quarantined>,
    pub bytes: u64,
    pub applied_at: u64,
}

#[derive(Debug, thiserror::Error)]
pub enum ExecuteError {
    #[error("io: {0}")]
    Io(#[from] io::Error),
    #[error("{path}: {reason}")]
    Refused { path: PathBuf, reason: Refusal },
    #[error("no applied plan with id {0}")]
    Unknown(String),
    #[error("journal is corrupt: {0}")]
    Journal(String),
}

/// The result of applying a plan.
#[derive(Debug, Clone)]
pub struct Outcome {
    pub record_id: String,
    pub applied: Vec<Quarantined>,
    /// Paths that had already disappeared between planning and applying.
    pub skipped: Vec<PathBuf>,
    pub bytes: u64,
}

/// The result of undoing one.
#[derive(Debug, Clone)]
pub struct UndoOutcome {
    pub restored: usize,
    /// Entries that could not be put back, with the reason.
    pub failed: Vec<(PathBuf, String)>,
}

/// Persisted undo journal.
pub struct Journal {
    path: PathBuf,
    records: Vec<AppliedRecord>,
}

impl Journal {
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let records = fs::read_to_string(&path)
            .ok()
            .and_then(|text| serde_json::from_str::<Vec<AppliedRecord>>(&text).ok())
            .unwrap_or_default();
        Self { path, records }
    }

    pub fn records(&self) -> &[AppliedRecord] {
        &self.records
    }

    pub fn get(&self, id: &str) -> Option<&AppliedRecord> {
        self.records.iter().find(|record| record.id == id)
    }

    fn push(&mut self, record: AppliedRecord) -> io::Result<()> {
        self.records.push(record);
        self.save()
    }

    fn remove(&mut self, id: &str) -> Option<AppliedRecord> {
        let index = self.records.iter().position(|record| record.id == id)?;
        let record = self.records.remove(index);
        let _ = self.save();
        Some(record)
    }

    fn save(&self) -> io::Result<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec_pretty(&self.records)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        fs::write(&self.path, json)
    }
}

pub struct Executor {
    guard: PathGuard,
    quarantine: Quarantine,
    journal: Journal,
    /// Shared with the host: the same log the rest of the application reads.
    audit: Arc<Mutex<AuditLog>>,
}

impl Executor {
    pub fn new(guard: PathGuard, quarantine: Quarantine, journal_path: impl Into<PathBuf>) -> Self {
        Self {
            guard,
            quarantine,
            journal: Journal::load(journal_path),
            audit: Arc::new(Mutex::new(AuditLog::new(10_000))),
        }
    }

    /// Share an audit log with the rest of the application.
    pub fn with_audit(mut self, audit: Arc<Mutex<AuditLog>>) -> Self {
        self.audit = audit;
        self
    }

    /// Record one attempt. Best effort: a full log must never fail an operation.
    fn audit(&self, record: AuditRecord) {
        self.audit
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .record(record);
    }

    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn quarantine(&self) -> &Quarantine {
        &self.quarantine
    }

    /// Apply a plan that the user has confirmed.
    ///
    /// Paths are re-checked here even though the plan already checked them:
    /// the plan was built earlier, and "the guard was checked once, some time
    /// ago" is not a guarantee this module is willing to rely on.
    ///
    /// A path that vanished between planning and applying is skipped rather
    /// than treated as an error - the desired end state already holds.
    pub fn apply(&mut self, plan: &Plan) -> Result<Outcome, ExecuteError> {
        let mut applied = Vec::new();
        let mut skipped = Vec::new();
        let capability = plan.operation.capability();

        for step in &plan.steps {
            let path = &step.target;
            if let Err(reason) = self.guard.check(path) {
                // A refusal is the most valuable thing this log can hold: it is
                // the difference between "the host blocked this" and "nothing
                // happened", and only one of those is reassuring.
                self.audit(
                    AuditRecord::now(
                        &plan.plugin,
                        capability,
                        ACTION_REFUSE,
                        false,
                        format!("{}: {reason}", path.display()),
                    )
                    .with_plan(&plan.id),
                );
                return Err(ExecuteError::Refused {
                    path: path.clone(),
                    reason,
                });
            }
            if !path.exists() {
                self.audit(
                    AuditRecord::now(
                        &plan.plugin,
                        capability,
                        ACTION_SKIP,
                        true,
                        format!("{}: already gone", path.display()),
                    )
                    .with_plan(&plan.id),
                );
                skipped.push(path.clone());
                continue;
            }
            let entry = self.quarantine.move_in(path)?;
            self.audit(
                AuditRecord::now(
                    &plan.plugin,
                    capability,
                    ACTION_TRASH,
                    true,
                    format!(
                        "{} -> {} ({} bytes)",
                        path.display(),
                        entry.stored.display(),
                        entry.bytes
                    ),
                )
                .with_plan(&plan.id),
            );
            applied.push(entry);
        }

        let bytes: u64 = applied.iter().map(|entry| entry.bytes).sum();
        let record = AppliedRecord {
            id: format!("undo-{}", now_secs()),
            plan_id: plan.id.clone(),
            plugin: plan.plugin.clone(),
            summary: plan.summary(),
            entries: applied.clone(),
            bytes,
            applied_at: now_secs(),
        };
        let record_id = record.id.clone();
        self.journal.push(record)?;

        Ok(Outcome {
            record_id,
            applied,
            skipped,
            bytes,
        })
    }

    /// Put an applied plan back.
    pub fn undo(&mut self, record_id: &str) -> Result<UndoOutcome, ExecuteError> {
        let record = self
            .journal
            .get(record_id)
            .cloned()
            .ok_or_else(|| ExecuteError::Unknown(record_id.to_string()))?;

        let mut restored = 0;
        let mut failed = Vec::new();
        // Undo is recorded under the same capability that caused the change:
        // "who moved this back" matters as much as "who moved it".
        let capability = crate::plan::Operation::Trash { paths: Vec::new() }.capability();

        for entry in &record.entries {
            match self.quarantine.restore(entry) {
                Ok(()) => {
                    restored += 1;
                    self.audit(
                        AuditRecord::now(
                            &record.plugin,
                            capability,
                            ACTION_UNDO,
                            true,
                            format!("restored {}", entry.original.display()),
                        )
                        .with_plan(&record.plan_id),
                    );
                }
                Err(error) => {
                    self.audit(
                        AuditRecord::now(
                            &record.plugin,
                            capability,
                            ACTION_UNDO,
                            false,
                            format!("{}: {error}", entry.original.display()),
                        )
                        .with_plan(&record.plan_id),
                    );
                    failed.push((entry.original.clone(), error.to_string()));
                }
            }
        }

        // The record is only dropped when everything came back; a partial undo
        // stays in the journal so the rest can be retried.
        if failed.is_empty() {
            self.journal.remove(record_id);
        }
        Ok(UndoOutcome { restored, failed })
    }

    /// What can still be undone, newest first.
    pub fn pending_undo(&self) -> Vec<AppliedRecord> {
        let mut records = self.journal.records().to_vec();
        records.sort_by_key(|record| std::cmp::Reverse(record.applied_at));
        records
    }

    /// Drop quarantine entries past retention, and forget journal records whose
    /// files are no longer recoverable.
    pub fn purge_expired(&mut self) -> io::Result<usize> {
        let purged = self.quarantine.purge_expired()?;
        let stale: Vec<String> = self
            .journal
            .records()
            .iter()
            .filter(|record| record.entries.iter().all(|entry| !entry.stored.exists()))
            .map(|record| record.id.clone())
            .collect();
        for id in stale {
            self.journal.remove(&id);
        }
        Ok(purged)
    }
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Where the executor keeps its state under a given data directory.
pub fn executor_paths(data_dir: &Path) -> (PathBuf, PathBuf) {
    (data_dir.join("quarantine"), data_dir.join("undo.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Operation;

    fn setup(name: &str) -> (PathBuf, Executor) {
        let base = std::env::temp_dir().join(format!("flint-exec-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let (quarantine_dir, journal_path) = executor_paths(&base.join("state"));
        let executor = Executor::new(
            PathGuard::with_roots(Vec::new()),
            Quarantine::new(quarantine_dir),
            journal_path,
        );
        (base, executor)
    }

    fn plan_for(base: &Path, files: &[&str]) -> Plan {
        let paths: Vec<PathBuf> = files
            .iter()
            .map(|name| {
                let path = base.join(name);
                fs::write(&path, b"payload").unwrap();
                path
            })
            .collect();
        Plan::build(
            "dev.example",
            Operation::Trash { paths },
            &PathGuard::with_roots(Vec::new()),
        )
        .unwrap()
    }

    #[test]
    fn applying_a_plan_moves_files_and_records_it() {
        let (base, mut executor) = setup("apply");
        let plan = plan_for(&base, &["a.txt", "b.txt"]);

        let outcome = executor.apply(&plan).unwrap();
        assert_eq!(outcome.applied.len(), 2);
        assert_eq!(outcome.bytes, 14);
        assert!(!base.join("a.txt").exists());

        let pending = executor.pending_undo();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].plan_id, plan.id);
        assert_eq!(pending[0].plugin, "dev.example");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn undo_puts_everything_back() {
        let (base, mut executor) = setup("undo");
        let plan = plan_for(&base, &["a.txt"]);

        let outcome = executor.apply(&plan).unwrap();
        let undone = executor.undo(&outcome.record_id).unwrap();

        assert_eq!(undone.restored, 1);
        assert!(undone.failed.is_empty());
        assert_eq!(fs::read(base.join("a.txt")).unwrap(), b"payload");
        assert!(
            executor.pending_undo().is_empty(),
            "a full undo clears the record"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn undoing_an_unknown_record_is_an_error() {
        let (base, mut executor) = setup("unknown");
        assert!(matches!(
            executor.undo("nope"),
            Err(ExecuteError::Unknown(_))
        ));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_path_that_vanished_is_skipped_not_failed() {
        let (base, mut executor) = setup("vanish");
        let plan = plan_for(&base, &["a.txt"]);
        fs::remove_file(base.join("a.txt")).unwrap();

        let outcome = executor.apply(&plan).unwrap();
        assert!(outcome.applied.is_empty());
        assert_eq!(outcome.skipped.len(), 1);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn a_protected_path_is_refused_even_if_the_plan_says_otherwise() {
        let base = setup("guard").0;
        let (quarantine_dir, journal_path) = executor_paths(&base.join("state"));
        // Guard protects the whole test directory, but the plan was built with
        // a permissive guard: the executor must still refuse.
        let mut executor = Executor::new(
            PathGuard::with_roots(vec![base.clone()]),
            Quarantine::new(quarantine_dir),
            journal_path,
        );
        let plan = plan_for(&base, &["a.txt"]);

        assert!(matches!(
            executor.apply(&plan),
            Err(ExecuteError::Refused { .. })
        ));
        assert!(base.join("a.txt").exists(), "nothing may move");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn the_journal_survives_a_restart() {
        let (base, mut executor) = setup("restart");
        let plan = plan_for(&base, &["a.txt"]);
        let outcome = executor.apply(&plan).unwrap();
        drop(executor);

        let (quarantine_dir, journal_path) = executor_paths(&base.join("state"));
        let mut reopened = Executor::new(
            PathGuard::with_roots(Vec::new()),
            Quarantine::new(quarantine_dir),
            journal_path,
        );
        assert_eq!(reopened.pending_undo().len(), 1);
        assert_eq!(reopened.undo(&outcome.record_id).unwrap().restored, 1);
        assert!(base.join("a.txt").exists());

        let _ = fs::remove_dir_all(&base);
    }
}
