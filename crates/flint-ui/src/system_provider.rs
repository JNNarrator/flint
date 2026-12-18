//! Makes the system's own places and tools findable.
//!
//! `控制面板`, `此电脑`, `回收站` and the administrative snap-ins are not
//! files, so the disk scan never lists them. Here they are a provider like any
//! other: the name in Chinese, English or pinyin finds them, Enter opens them,
//! and the list needs no special case. Today only Windows has such a list; on
//! a platform without one the provider simply has nothing to say.

use flint_host::Provider;
use flint_platform::system::SystemEntry;
use flint_protocol::{Action, ActionKind, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.system";

pub struct SystemProvider {
    entries: Vec<SystemEntry>,
}

impl SystemProvider {
    /// Reads the system's list once: a query must not touch the disk.
    pub fn new() -> Self {
        Self {
            entries: flint_platform::system::entries(),
        }
    }
}

impl Default for SystemProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl Provider for SystemProvider {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn display_name(&self) -> &str {
        "系统"
    }

    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() {
            return Vec::new();
        }
        // `this pc` and `thispc` are the same thing typed two ways.
        let compact = needle.replace(' ', "");
        let mut hits: Vec<(f32, &SystemEntry)> = self
            .entries
            .iter()
            .filter_map(|entry| score(entry, &needle, &compact).map(|score| (score, entry)))
            .collect();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.title.cmp(&b.1.title)));

        hits.iter()
            .take(limit)
            .enumerate()
            .map(|(index, (score, entry))| {
                let mut item = LauncherItem::new((index as u32 + 1).into(), entry.title.clone())
                    .subtitle(entry.subtitle)
                    .icon(Icon::Symbol {
                        name: entry.icon.to_string(),
                    })
                    .source(PLUGIN_ID);
                // What `open` needs rides on the path: a system entry has no
                // file for the path to name.
                item.path = Some(entry.target.clone());
                item.score = *score;
                item.actions
                    .push(Action::primary("open", "打开", ActionKind::Open));
                item
            })
            .collect()
    }
}

/// How well `needle` names an entry. An exact alias is the strongest signal,
/// a prefix the next, and a query that merely contains the name ("打开控制面板")
/// the weakest. File matches top out around 600, and Flint's own commands sit
/// at 1000: a system place belongs between the two.
///
/// A one-letter ASCII query only counts as an exact match, or `w` would list
/// half of Windows.
fn score(entry: &SystemEntry, needle: &str, compact: &str) -> Option<f32> {
    let short = needle.len() == 1 && needle.is_ascii();
    std::iter::once(&entry.title)
        .chain(entry.aliases.iter())
        .filter_map(|name| {
            let name = name.to_lowercase();
            let name_compact = name.replace(' ', "");
            if name == needle || name_compact == compact {
                Some(950.0)
            } else if short {
                None
            } else if name.starts_with(needle) || name_compact.starts_with(compact) {
                Some(750.0)
            } else if needle.contains(&name) || compact.contains(&name_compact) {
                Some(600.0)
            } else {
                None
            }
        })
        .fold(None, |best: Option<f32>, score| match best {
            Some(previous) if previous >= score => Some(previous),
            _ => Some(score),
        })
}

#[cfg(all(test, target_os = "windows"))]
mod tests {
    use super::*;

    fn query(text: &str) -> Vec<String> {
        SystemProvider::new()
            .query(&Query::new(text), 10)
            .into_iter()
            .map(|item| item.title)
            .collect()
    }

    fn target_of(text: &str) -> Option<String> {
        SystemProvider::new()
            .query(&Query::new(text), 10)
            .into_iter()
            .find(|item| item.path.as_deref() == Some("shell:ControlPanelFolder"))
            .and_then(|item| item.path)
    }

    #[test]
    fn the_control_panel_is_found_by_any_of_its_names() {
        // Whichever language Windows speaks, all three spellings resolve to
        // the one entry.
        for needle in [
            "控制面板",
            "kongzhimianban",
            "kzmb",
            "control panel",
            "controlpanel",
        ] {
            assert_eq!(
                target_of(needle).as_deref(),
                Some("shell:ControlPanelFolder"),
                "{needle}"
            );
        }
        // An exact alias outranks everything that merely contains it.
        let top = SystemProvider::new()
            .query(&Query::new("control panel"), 10)
            .into_iter()
            .next()
            .expect("Control Panel is listed");
        assert_eq!(top.path.as_deref(), Some("shell:ControlPanelFolder"));
    }

    #[test]
    fn a_query_that_merely_contains_the_name_still_works() {
        assert!(!query("打开回收站").is_empty());
        assert!(!query("open recycle bin").is_empty());
    }

    #[test]
    fn one_ascii_letter_lists_nothing_but_an_exact_alias() {
        assert!(query("w").is_empty());
        let hits = SystemProvider::new().query(&Query::new("cmd"), 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].path.as_deref(), Some("cmd.exe"));
    }

    #[test]
    fn an_item_carries_how_to_open_it() {
        let item = SystemProvider::new()
            .query(&Query::new("此电脑"), 10)
            .into_iter()
            .next()
            .expect("This PC is always listed");
        assert_eq!(item.source.as_deref(), Some(PLUGIN_ID));
        assert_eq!(item.path.as_deref(), Some("shell:MyComputerFolder"));
        assert_eq!(
            item.primary_action().map(|action| action.kind),
            Some(ActionKind::Open)
        );
    }

    #[test]
    fn unrelated_queries_match_nothing() {
        assert!(query("chrome").is_empty());
        assert!(query("").is_empty());
    }
}
