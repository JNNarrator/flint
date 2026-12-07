//! Makes the plugin manager findable.
//!
//! Same shape as the settings entry: a provider that returns one item, which
//! opens a page. The page is where permissions are actually visible - until now
//! the only way to see what a plugin had been granted was the command line.

use flint_host::Provider;
use flint_protocol::{Action, ActionKind, Icon, LauncherItem, Query};

pub const PLUGIN_ID: &str = "dev.flint.plugins";

const ALIASES: &[&str] = &["插件", "插件管理", "plugins", "plugin", "扩展"];

pub struct PluginsProvider;

impl Provider for PluginsProvider {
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

        let exact = ALIASES.iter().any(|alias| *alias == needle);
        let mut item = LauncherItem::new(1, "插件")
            .subtitle("已安装的插件、状态与权限")
            .icon(Icon::Symbol {
                name: "puzzlepiece".into(),
            })
            .source(PLUGIN_ID);
        item.score = if exact { 1000.0 } else { 700.0 };
        item.actions
            .push(Action::primary("open", "打开", ActionKind::Open));
        vec![item]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_is_findable_by_chinese_and_english() {
        for query in ["插件", "plugin", "plugins"] {
            assert_eq!(
                PluginsProvider.query(&Query::new(query), 10).len(),
                1,
                "query {query:?}"
            );
        }
        assert!(PluginsProvider.query(&Query::new("chrome"), 10).is_empty());
    }
}
