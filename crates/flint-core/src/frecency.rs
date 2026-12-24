//! Frequency × recency, keyed by an opaque caller-chosen string.
//!
//! The key is deliberately opaque: callers hash what they remember (a path),
//! so the file on disk never lists what the user opened. `flint-host` owns the
//! hashing (`FrecencyStore`); this crate stays dependency-free and testable.
//!
//! Ranking rules, borrowed from how search engines age signals:
//!
//! - frequency decays with a **14-day half-life** - a folder opened ten times
//!   last month should not beat one opened twice this week;
//! - recency decays with a **3-day half-life**, so the thing you used an hour
//!   ago wins ties even at equal counts;
//! - the table is capped and evicted least-recently-used, so a long-lived
//!   launcher does not grow an unbounded history file.
//!
//! The bonus is intentionally small next to the name/app scores (a few tens vs
//! hundreds): it breaks ties between things that already match, it does not
//! promote things that do not.

use std::fs;
use std::io;
use std::path::Path;

use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Upper bound on remembered keys. A launcher needs a short memory, not a
/// history: 512 entries is several screens of "things I actually use".
pub const MAX_ENTRIES: usize = 512;

/// Entries older than this are dropped on load. Nothing that was last opened
/// half a year ago should influence today's ordering.
const MAX_AGE_DAYS: i64 = 180;

const FREQUENCY_HALF_LIFE_DAYS: f32 = 14.0;
const RECENCY_HALF_LIFE_DAYS: f32 = 3.0;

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
        let mut loaded: Self = match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes).unwrap_or_default(),
            Err(_) => Self::default(),
        };
        loaded.prune_expired(now_seconds());
        loaded
    }

    /// Write the table back, atomically and privately.
    ///
    /// A half-written history file is not worth recovering, but it also must
    /// not be readable by other users on a shared machine: it names the
    /// documents someone works with, even hashed.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
            }
        }
        let json = serde_json::to_vec(self).map_err(io::Error::other)?;
        let temporary = path.with_extension("json.tmp");
        fs::write(&temporary, json)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&temporary, fs::Permissions::from_mode(0o600));
        }
        fs::rename(&temporary, path)
    }

    /// Record one use. `now` is unix seconds, passed in so tests can travel.
    pub fn touch(&mut self, key: &str, now: i64) {
        if key.is_empty() {
            return;
        }
        let entry = self.entries.entry(key.to_string()).or_insert(Entry {
            count: 0,
            last_used: now,
        });
        entry.count = entry.count.saturating_add(1);
        entry.last_used = now;
        self.evict_overflow();
    }

    /// The ranking bonus for `key`, in the same units as a name score.
    pub fn bonus(&self, key: &str, now: i64) -> f32 {
        let Some(entry) = self.entries.get(key) else {
            return 0.0;
        };
        let age_days = ((now - entry.last_used) as f32 / 86_400.0).max(0.0);
        let frequency =
            (entry.count as f32).sqrt() * 10.0 * halve(age_days, FREQUENCY_HALF_LIFE_DAYS);
        let recency = 6.0 * halve(age_days, RECENCY_HALF_LIFE_DAYS);
        frequency + recency
    }

    /// Re-key entries once, for a file written before keys were hashed.
    ///
    /// `rekey` returns `Some(new_key)` for keys that should be replaced. When
    /// two old keys collapse into one, the counts are added and the later use
    /// wins, which is what "opened the same file by two paths" means.
    pub fn migrate_keys(&mut self, rekey: impl Fn(&str) -> Option<String>) -> bool {
        let mut changed = false;
        let mut merged: FxHashMap<String, Entry> = FxHashMap::default();
        for (key, entry) in self.entries.drain() {
            let target = rekey(&key);
            changed |= target.is_some();
            let key = target.unwrap_or(key);
            match merged.get_mut(&key) {
                Some(existing) => {
                    existing.count = existing.count.saturating_add(entry.count);
                    existing.last_used = existing.last_used.max(entry.last_used);
                }
                None => {
                    merged.insert(key, entry);
                }
            }
        }
        self.entries = merged;
        changed
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn prune_expired(&mut self, now: i64) {
        let cutoff = now - MAX_AGE_DAYS * 86_400;
        self.entries.retain(|_, entry| entry.last_used >= cutoff);
    }

    /// Keep the table small by dropping the least recently used entry.
    ///
    /// A linear scan over at most a few hundred entries, and only on a touch
    /// that overflowed the cap - cheaper than maintaining a second index for a
    /// write this rare.
    fn evict_overflow(&mut self) {
        while self.entries.len() > MAX_ENTRIES {
            let Some(oldest) = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| entry.last_used)
                .map(|(key, _)| key.clone())
            else {
                break;
            };
            self.entries.remove(&oldest);
        }
    }
}

fn halve(age_days: f32, half_life_days: f32) -> f32 {
    0.5f32.powf(age_days / half_life_days)
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("flint-frecency-{}-{name}", std::process::id()))
    }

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

    #[test]
    fn recency_beats_an_old_lead() {
        let mut f = Frecency::default();
        let now = 1_000_000_000;
        for _ in 0..5 {
            f.touch("old", now - 86_400 * 60);
        }
        f.touch("fresh", now);
        assert!(
            f.bonus("fresh", now) > f.bonus("old", now),
            "a month-old lead must not outrank this morning"
        );
    }

    #[test]
    fn the_table_is_capped_and_drops_the_least_recent() {
        let mut f = Frecency::default();
        let now = 1_000_000_000;
        for i in 0..(MAX_ENTRIES + 10) {
            f.touch(&format!("key-{i}"), now + i as i64);
        }
        assert_eq!(f.len(), MAX_ENTRIES);
        assert_eq!(f.bonus("key-0", now + 600), 0.0, "the oldest is gone");
        assert!(f.bonus("key-520", now + 600) > 0.0, "the newest is kept");
    }

    #[test]
    fn touching_the_same_key_does_not_grow_the_table() {
        let mut f = Frecency::default();
        for i in 0..100 {
            f.touch("same", 1_000_000_000 + i);
        }
        assert_eq!(f.len(), 1);
    }

    #[test]
    fn a_round_trip_keeps_the_bonus() {
        let path = temp("roundtrip.json");
        let _ = std::fs::remove_file(&path);
        let now = now_seconds();

        let mut f = Frecency::default();
        f.touch("k", now);
        f.save(&path).unwrap();

        let loaded = Frecency::load(&path);
        assert_eq!(loaded.len(), 1);
        assert!((loaded.bonus("k", now) - f.bonus("k", now)).abs() < 0.01);

        let _ = std::fs::remove_file(&path);
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = temp("private").join("frecency.json");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
        Frecency::default().save(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "history names what the user opens");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn legacy_keys_are_rekeyed_and_merged() {
        let mut f = Frecency::default();
        f.touch("/Users/me/a.md", 100);
        f.touch("/Users/me/a.md", 200);
        f.touch("/Users/me/b.md", 150);

        let changed = f.migrate_keys(|key| key.starts_with('/').then(|| format!("h:{key}")));
        assert!(changed);
        assert_eq!(f.len(), 2);
        assert!(f.bonus("h:/Users/me/a.md", 200) > 0.0);
        assert_eq!(f.bonus("/Users/me/a.md", 200), 0.0);
    }

    #[test]
    fn a_corrupt_file_is_an_empty_history() {
        let path = temp("corrupt.json");
        std::fs::write(&path, b"not json").unwrap();
        assert!(Frecency::load(&path).is_empty());
        let _ = std::fs::remove_file(&path);
    }
}
