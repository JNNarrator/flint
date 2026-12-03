use flint_protocol::Capability;

/// One record per privileged attempt, successful or not. The design doc asks
/// for 30 days of retention; retention policy is a storage concern, this is
/// only the record shape.
#[derive(Debug, Clone)]
pub struct AuditRecord {
    pub unix_ms: i64,
    pub plugin: String,
    pub capability: Capability,
    pub allowed: bool,
    pub detail: String,
}

#[derive(Debug, Default)]
pub struct AuditLog {
    records: Vec<AuditRecord>,
    capacity: usize,
}

impl AuditLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            records: Vec::new(),
            capacity,
        }
    }

    pub fn record(&mut self, record: AuditRecord) {
        if self.capacity > 0 && self.records.len() >= self.capacity {
            self.records.remove(0);
        }
        self.records.push(record);
    }

    pub fn records(&self) -> &[AuditRecord] {
        &self.records
    }

    pub fn len(&self) -> usize {
        self.records.len()
    }

    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(plugin: &str) -> AuditRecord {
        AuditRecord {
            unix_ms: 0,
            plugin: plugin.to_string(),
            capability: Capability::FsRead,
            allowed: true,
            detail: String::new(),
        }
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
}
