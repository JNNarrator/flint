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
        let needle = query.normalized();

        if needle.is_empty() {
            return QueryResult::default();
        }

        let mut items = Vec::with_capacity(self.per_provider * self.registry.len().max(1));
        let mut truncated = false;

        for provider in self.registry.providers() {
            let mut produced = provider.query(query, self.per_provider);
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
