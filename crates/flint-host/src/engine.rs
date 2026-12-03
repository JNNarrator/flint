use std::time::Instant;

use flint_protocol::{Detail, LauncherItem, Query, QueryResult};

use crate::provider::ProviderRegistry;

/// Fans a query out to every provider and merges the results.
pub struct Engine {
    registry: ProviderRegistry,
    /// Hard cap on merged results handed to the UI.
    pub max_results: usize,
    /// Per-provider cap. Providers that return more than this are truncated
    /// before the merge, so one greedy provider cannot starve the others.
    pub per_provider: usize,
}

impl Engine {
    pub fn new(registry: ProviderRegistry) -> Self {
        Self {
            registry,
            max_results: 100,
            per_provider: 32,
        }
    }

    pub fn registry(&self) -> &ProviderRegistry {
        &self.registry
    }

    /// Display name for a source id, for the list's section headers.
    pub fn source_name(&self, source: &str) -> Option<&'static str> {
        self.registry
            .providers()
            .iter()
            .find(|provider| provider.id() == source)
            .map(|provider| provider.display_name())
    }

    /// How many distinct sources produced this result set. A single-source
    /// list needs no section headers; showing one would be pure noise.
    pub fn source_count(&self, items: &[LauncherItem]) -> usize {
        let mut sources: Vec<&str> = items.iter().filter_map(|i| i.source.as_deref()).collect();
        sources.sort_unstable();
        sources.dedup();
        sources.len()
    }

    /// Ask the provider that produced this item to describe it.
    ///
    /// Routed by `source` rather than by asking everyone: a plugin should only
    /// ever see its own items.
    pub fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        let source = item.source.as_deref()?;
        self.registry
            .providers()
            .iter()
            .find(|provider| provider.id() == source)
            .and_then(|provider| provider.detail(item))
    }

    pub fn search(&self, query: &Query) -> QueryResult {
        let started = Instant::now();
        let raw = query.text.trim();

        // A keyword narrows the search to one provider and strips itself from
        // the text, so the provider never has to know about keywords.
        let scope = self.scope_for(raw);
        let (needle, providers): (String, Vec<&std::sync::Arc<dyn crate::provider::Provider>>) =
            match &scope {
                Some(scope) => (
                    scope.text.trim().to_lowercase(),
                    self.registry
                        .providers()
                        .iter()
                        .filter(|p| p.id() == scope.provider)
                        .collect(),
                ),
                None => (
                    raw.to_lowercase(),
                    self.registry.providers().iter().collect(),
                ),
            };

        if needle.is_empty() {
            return QueryResult::default();
        }

        let mut items = Vec::with_capacity(self.per_provider * self.registry.len().max(1));
        let mut truncated = false;

        let scoped_query = Query {
            text: needle.clone(),
            generation: query.generation,
        };
        for provider in providers {
            let mut produced = provider.query(&scoped_query, self.per_provider);
            if produced.len() >= self.per_provider {
                truncated = true;
            }
            items.append(&mut produced);
        }

        items.sort_by(|a, b| b.score.total_cmp(&a.score));
        if items.len() > self.max_results {
            items.truncate(self.max_results);
            truncated = true;
        }

        QueryResult {
            items,
            took_us: started.elapsed().as_micros() as u64,
            truncated,
        }
    }
}

/// Which provider the query is narrowed to, and the text left for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Provider id.
    pub provider: &'static str,
    /// Provider display name, for the hint line.
    pub display: &'static str,
    /// The keyword the user typed.
    pub keyword: &'static str,
    /// Everything after the keyword, trimmed.
    pub text: String,
}

impl Engine {
    /// Detect a `keyword rest` query.
    ///
    /// The space is required: without it, typing "f" on the way to "finder"
    /// would flash into the files scope. A keyword only takes effect once the
    /// user commits to it.
    pub fn scope_for(&self, input: &str) -> Option<Scope> {
        let trimmed = input.trim_start();
        let (head, rest) = match trimmed.split_once(char::is_whitespace) {
            Some((head, rest)) => (head, rest.trim_start()),
            None => return None,
        };
        if head.is_empty() {
            return None;
        }
        let provider = self
            .registry
            .providers()
            .iter()
            .find(|p| p.keyword().is_some_and(|k| k.eq_ignore_ascii_case(head)))?;
        Some(Scope {
            provider: provider.id(),
            display: provider.display_name(),
            keyword: provider.keyword().unwrap_or_default(),
            text: rest.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use flint_protocol::{LauncherItem, Query};

    use super::*;
    use crate::provider::{Provider, ProviderRegistry};

    struct Fixed(&'static str, f32);

    impl Provider for Fixed {
        fn id(&self) -> &'static str {
            self.0
        }

        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            // Providers rank and score their own candidates; the engine only
            // merges and sorts across them.
            let mut item = LauncherItem::new(1, self.0).source(self.0);
            item.score = self.1;
            vec![item]
        }
    }

    fn engine() -> Engine {
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(Fixed("low", 1.0)));
        registry.register(Arc::new(Fixed("high", 9.0)));
        Engine::new(registry)
    }

    struct Keyworded(&'static str, &'static str);

    impl Provider for Keyworded {
        fn id(&self) -> &'static str {
            self.0
        }
        fn display_name(&self) -> &'static str {
            self.1
        }
        fn keyword(&self) -> Option<&'static str> {
            Some(self.0)
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            let mut item = LauncherItem::new(1, self.0).source(self.0);
            item.score = 1.0;
            vec![item]
        }
    }

    fn scoped_engine() -> Engine {
        let mut registry = ProviderRegistry::new();
        registry.register(Arc::new(Keyworded("files", "Files")));
        registry.register(Arc::new(Keyworded("apps", "Apps")));
        Engine::new(registry)
    }

    #[test]
    fn keyword_requires_a_space() {
        let engine = scoped_engine();
        // Still typing the keyword: must not flash into the scope yet.
        assert!(engine.scope_for("file").is_none());
        assert!(engine.scope_for("files").is_none());
        assert_eq!(engine.scope_for("files report").unwrap().text, "report");
    }

    #[test]
    fn keyword_scopes_the_search_to_one_provider() {
        let engine = scoped_engine();
        let result = engine.search(&Query::new("files report"));
        assert_eq!(result.items.len(), 1, "only the scoped provider may answer");
        assert_eq!(result.items[0].source.as_deref(), Some("files"));
    }

    #[test]
    fn unknown_keyword_is_just_text() {
        let engine = scoped_engine();
        assert!(engine.scope_for("nothing here").is_none());
        // And it must not silently produce an empty list.
        let result = engine.search(&Query::new("nothing here"));
        assert_eq!(
            result.items.len(),
            2,
            "an unknown keyword searches normally"
        );
    }

    #[test]
    fn merges_and_sorts_across_providers() {
        let result = engine().search(&Query::new("x"));
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].title, "high");
    }

    #[test]
    fn empty_query_returns_nothing() {
        assert!(engine().search(&Query::new("  ")).items.is_empty());
    }

    #[test]
    fn caps_total_results() {
        let mut e = engine();
        e.max_results = 1;
        let result = e.search(&Query::new("x"));
        assert_eq!(result.items.len(), 1);
        assert!(result.truncated);
    }
}
