//! The audit trail.
//!
//! Every privileged attempt lands here - applied, refused, skipped or undone -
//! because the value of an audit log is answering "what did this plugin do to
//! my machine" *after* something went wrong. A log that only records successes
//! cannot answer that.
//!
//! Records are appended to a JSONL file as well as kept in memory. JSONL rather
//! than a single JSON array so an interrupted write costs one line, not the
//! whole history, and so the file can be read with `tail` and `grep`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use flint_protocol::Capability;
use serde::{Deserialize, Serialize};

/// How long records are kept. The design doc asks for 30 days.
pub const RETENTION_DAYS: u64 = 30;

/// What was attempted. Kept as a string rather than an enum so a future
/// operation does not require an audit-schema change to be recorded.
pub const ACTION_TRASH: &str = "trash";
pub const ACTION_UNDO: &str = "undo";
pub const ACTION_REFUSE: &str = "refuse";
pub const ACTION_SKIP: &str = "skip";
/// A capability a plugin asked the host to perform.
pub const ACTION_CALL: &str = "call";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuditRecord {
    /// Milliseconds since the Unix epoch.
    pub unix_ms: i64,
    pub plugin: String,
    pub capability: Capability,
    /// One of the `ACTION_*` constants.
    pub action: String,
    /// False when the host refused or the operation failed.
    pub allowed: bool,
    /// The plan this belongs to, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_id: Option<String>,
    /// Human-readable specifics: which path, which reason.
    pub detail: String,
}

impl AuditRecord {
    pub fn now(
        plugin: impl Into<String>,
        capability: Capability,
        action: impl Into<String>,
        allowed: bool,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            unix_ms: now_ms(),
            plugin: plugin.into(),
            capability,
            action: action.into(),
            allowed,
            plan_id: None,
            detail: detail.into(),
        }
    }

    pub fn with_plan(mut self, plan_id: impl Into<String>) -> Self {
        self.plan_id = Some(plan_id.into());
        self
    }
}

#[derive(Debug, Default)]
pub struct AuditLog {
    records: Vec<AuditRecord>,
    capacity: usize,
    /// Append target. `None` keeps the log memory-only, which is what tests and
    /// throwaway hosts want.
    path: Option<PathBuf>,
}

impl AuditLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            records: Vec::new(),
            capacity,
            path: None,
        }
    }

    /// Load recent history from `path` and append future records to it.
    ///
    /// A missing or corrupt line is skipped rather than fatal: an audit log that
    /// refuses to open because one record was truncated is worse than a log with
    /// a gap.
    pub fn with_file(path: impl Into<PathBuf>, capacity: usize) -> Self {
        let path = path.into();
        let records = fs::read_to_string(&path)
            .map(|text| {
                text.lines()
                    .filter_map(|line| serde_json::from_str::<AuditRecord>(line).ok())
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();

        let mut log = Self {
            records,
            capacity,
            path: Some(path),
        };
        log.trim();
        log
    }

    pub fn record(&mut self, record: AuditRecord) {
        if let Some(path) = &self.path {
            if let Some(parent) = path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            // Best effort: losing an audit line must never fail the operation it
            // was describing.
            if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
                && let Ok(line) = serde_json::to_string(&record)
            {
                let _ = writeln!(file, "{line}");
            }
        }
        self.records.push(record);
        self.trim();
    }

    fn trim(&mut self) {
        if self.capacity > 0 && self.records.len() > self.capacity {
            let excess = self.records.len() - self.capacity;
            self.records.drain(0..excess);
        }
    }

    pub fn records(&self) -> &[AuditRecord] {
        &self.records
    }

    /// Newest first, capped.
    pub fn recent(&self, limit: usize) -> Vec<&AuditRecord> {
        self.records.iter().rev().take(limit).collect()
    }

    pub fn for_plugin(&self, plugin: &str) -> Vec<&AuditRecord> {
        self.records
            .iter()
            .filter(|record| record.plugin == plugin)
            .collect()
    }

    /// Drop records older than the retention window, in memory and on disk.
    pub fn purge_older_than(&mut self, days: u64) -> usize {
        let cutoff = now_ms() - (days as i64) * 86_400_000;
        let before = self.records.len();
        self.records.retain(|record| record.unix_ms >= cutoff);
        let removed = before - self.records.len();

        if removed > 0
            && let Some(path) = &self.path
        {
            let kept: Vec<String> = self
                .records
                .iter()
                .filter_map(|record| serde_json::to_string(record).ok())
                .collect();
            let _ = fs::write(path, kept.join("\n"));
        }
        removed
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(plugin: &str) -> AuditRecord {
        AuditRecord::now(plugin, Capability::FsRead, ACTION_TRASH, true, "x")
    }

    #[test]
    fn evicts_oldest_at_capacity() {
        let mut log = AuditLog::new(2);
        log.record(rec("a"));
        log.record(rec("b"));
        log.record(rec("c"));
        assert_eq!(log.len(), 2);
        assert_eq!(log.records()[0].plugin, "b");
    }

    #[test]
    fn records_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("flint-audit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("audit.jsonl");

        {
            let mut log = AuditLog::with_file(&path, 100);
            log.record(rec("dev.example").with_plan("plan-1"));
        }

        let reopened = AuditLog::with_file(&path, 100);
        assert_eq!(reopened.len(), 1);
        assert_eq!(reopened.records()[0].plugin, "dev.example");
        assert_eq!(reopened.records()[0].plan_id.as_deref(), Some("plan-1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_line_is_skipped_not_fatal() {
        let dir = std::env::temp_dir().join(format!("flint-audit-bad-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("audit.jsonl");
        fs::write(&path, "not json\n{\"broken\":").unwrap();

        let log = AuditLog::with_file(&path, 100);
        assert!(
            log.is_empty(),
            "unreadable lines are dropped, not panicked on"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn purge_drops_records_outside_the_window() {
        let mut log = AuditLog::new(100);
        let mut old = rec("old");
        old.unix_ms -= 40 * 86_400_000;
        log.record(old);
        log.record(rec("fresh"));

        assert_eq!(log.purge_older_than(RETENTION_DAYS), 1);
        assert_eq!(log.len(), 1);
        assert_eq!(log.records()[0].plugin, "fresh");
    }

    #[test]
    fn filtering_by_plugin_works() {
        let mut log = AuditLog::new(100);
        log.record(rec("a"));
        log.record(rec("b"));
        log.record(rec("a"));
        assert_eq!(log.for_plugin("a").len(), 2);
    }
}
