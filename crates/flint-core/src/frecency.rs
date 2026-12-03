use std::fs;
use std::io;
use std::path::Path;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Frequency x recency, persisted between runs. Small enough to rewrite whole
/// on exit; if this ever grows past a few thousand keys it should move to a
/// log-structured store.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Frecency {
    entries: FxHashMap<String, Entry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Entry {
    pub count: u32,
    pub last_used: i64,
}

impl Frecency {
    pub fn load(path: &Path) -> Self {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_vec(self)?;
        fs::write(path, json)
    }

    pub fn touch(&mut self, key: &str, now: i64) {
        let entry = self.entries.entry(key.to_string()).or_insert(Entry {
            count: 0,
            last_used: now,
        });
        entry.count = entry.count.saturating_add(1);
        entry.last_used = now;
    }

    pub fn bonus(&self, key: &str, now: i64) -> f32 {
        match self.entries.get(key) {
            None => 0.0,
            Some(e) => {
                let age_days = ((now - e.last_used) as f32 / 86_400.0).max(0.0);
                let recency = 1.0 / (1.0 + age_days / 14.0);
                (e.count as f32).sqrt() * 12.0 * recency
            }
        }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_and_frequent_wins() {
        let mut f = Frecency::default();
        let now = 1_000_000_000;
        f.touch("a", now);
        f.touch("a", now);
        f.touch("a", now);
        f.touch("b", now - 86_400 * 30);
        assert!(f.bonus("a", now) > f.bonus("b", now));
        assert_eq!(f.bonus("missing", now), 0.0);
    }
}
