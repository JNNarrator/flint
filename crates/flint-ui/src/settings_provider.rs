//! Makes the settings page findable.
//!
//! Settings used to be a hard-coded shortcut and a special branch in the
//! renderer. It is now just another provider: typing "设置" or "settings" finds
//! it, Enter opens it, and the UI needs no special case - the page stack does
//! the work.
//!
//! The same mechanism will carry plugin pages once the protocol grows an
//! `OpenPage` action; this provider is the proof that it fits.

use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.settings";

/// Words that should surface the settings entry.
const ALIASES: &[&str] = &["设置", "设置页", "settings", "preferences", "偏好设置"];

pub struct SettingsProvider;

impl Provider for SettingsProvider {
    fn id(&self) -> &str {
        PLUGIN_ID
    }

    fn display_name(&self) -> &str {
        "Flint"
    }

    fn query(&self, query: &Query, _limit: usize) -> Vec<LauncherItem> {
        let needle = query.normalized();
        if needle.is_empty() {
            return Vec::new();
        }
        if !ALIASES
            .iter()
            .any(|alias| alias.contains(&needle) || needle.contains(alias))
        {
            return Vec::new();
        }

        // An exact hit on a command alias is a stronger signal than a fuzzy
        // hit on a file name. Without this the entry is buried under the dozens
        // of files called "settings" that every project has.
        let exact = ALIASES.iter().any(|alias| *alias == needle);
        let score = if exact { 1000.0 } else { 700.0 };

        let mut item = LauncherItem::new(1, "设置")
            .subtitle("开机启动 · 明暗主题 · 玻璃效果")
            .icon(Icon::Symbol {
                name: "settings".into(),
            })
            .source(PLUGIN_ID);
        item.score = score;
        item.actions
            .push(Action::primary("open", "打开", ActionKind::Open));
        vec![item]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query(text: &str) -> Vec<LauncherItem> {
        SettingsProvider.query(&Query::new(text), 10)
    }

    #[test]
    fn chinese_and_english_both_find_it() {
        assert_eq!(query("设置").len(), 1);
        assert_eq!(query("settings").len(), 1);
        assert_eq!(query("setting").len(), 1, "a prefix of the alias is enough");
    }

    #[test]
    fn an_exact_alias_outranks_file_matches() {
        // File matches top out around 600; the command entry must clear that.
        let item = query("settings").pop().unwrap();
        assert!(item.score > 600.0, "score was {}", item.score);
    }

    #[test]
    fn unrelated_queries_do_not() {
        assert!(query("chrome").is_empty());
        assert!(query("").is_empty());
    }

    #[test]
    fn the_entry_carries_its_source_so_the_ui_can_route_it() {
        let item = query("设置").pop().unwrap();
        assert_eq!(item.source.as_deref(), Some(PLUGIN_ID));
        assert!(item.primary_action().is_some());
    }
}
