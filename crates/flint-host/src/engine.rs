use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::Instant;

use flint_protocol::{
    Detail, LauncherItem, Query, QueryResult, WindowEvent, WindowRequest, WindowResponse,
};

use crate::provider::{Provider, ProviderRegistry};

/// Which provider the query is narrowed to, and the text left for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scope {
    /// Provider id.
    pub provider: String,
    /// Provider display name, for the hint line.
    pub display: String,
    /// The keyword the user typed.
    pub keyword: String,
    /// Everything after the keyword, trimmed.
    pub text: String,
}

/// Fans a query out to every provider and merges the results.
pub struct Engine {
    registry: Arc<ProviderRegistry>,
    /// Hard cap on merged results handed to the UI.
    pub max_results: usize,
    /// Per-provider cap. Providers that return more than this are truncated
    /// before the merge, so one greedy provider cannot starve the others.
    pub per_provider: usize,
}

impl Engine {
    pub fn new(registry: Arc<ProviderRegistry>) -> Self {
        Self {
            registry,
            max_results: 100,
            per_provider: 32,
        }
    }

    pub fn registry(&self) -> &Arc<ProviderRegistry> {
        &self.registry
    }

    /// Display name for a source id, for the list's section headers.
    pub fn source_name(&self, source: &str) -> Option<String> {
        self.registry
            .get(source)
            .map(|provider| provider.display_name().to_string())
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
    /// ever see its own items. A provider that was unloaded mid-session simply
    /// has nothing to say, which is the correct degradation.
    pub fn detail(&self, item: &LauncherItem) -> Option<Detail> {
        let source = item.source.as_deref()?;
        self.registry.get(source)?.detail(item)
    }

    /// Ask the item's provider for a window to open.
    pub fn open_window(&self, item: &LauncherItem) -> Option<WindowRequest> {
        let source = item.source.as_deref()?;
        self.registry.get(source)?.open_window(item)
    }

    /// Route a window event back to the provider that opened it.
    ///
    /// The source is passed in rather than looked up because a window outlives
    /// the item that opened it: the plugin may have been reloaded in between,
    /// and the window still belongs to that plugin id.
    pub fn window_event(
        &self,
        source: &str,
        window: u64,
        event: &WindowEvent,
    ) -> Option<WindowResponse> {
        self.registry.get(source)?.window_event(window, event)
    }

    pub fn close_window(&self, source: &str, window: u64) {
        if let Some(provider) = self.registry.get(source) {
            provider.close_window(window);
        }
    }

    /// Whether the provider behind `source` has something new for an open
    /// window to show (see [`Provider::take_window_refresh`]). True once.
    pub fn take_window_refresh(&self, source: &str) -> bool {
        self.registry
            .get(source)
            .is_some_and(|provider| provider.take_window_refresh())
    }

    /// Detect a `keyword rest` query.
    ///
    /// The space is required: without it, typing "f" on the way to "finder"
    /// would flash into the files scope. A keyword only takes effect once the
    /// user commits to it.
    pub fn scope_for(&self, input: &str) -> Option<Scope> {
        let trimmed = input.trim_start();
        let (head, rest) = trimmed.split_once(char::is_whitespace)?;
        if head.is_empty() {
            return None;
        }
        let provider = self
            .registry
            .snapshot()
            .into_iter()
            .find(|p| p.keyword().is_some_and(|k| k.eq_ignore_ascii_case(head)))?;
        Some(Scope {
            provider: provider.id().to_string(),
            display: provider.display_name().to_string(),
            keyword: provider.keyword().unwrap_or_default().to_string(),
            text: rest.trim_start().to_string(),
        })
    }

    pub fn search(&self, query: &Query) -> QueryResult {
        let started = Instant::now();
        let raw = query.text.trim();

        // One snapshot per query: an unload that lands mid-query cannot pull a
        // provider out from under us, and no lock is held while plugin code runs.
        let snapshot = self.registry.snapshot();

        // A keyword narrows the search to one provider and strips itself from
        // the text, so the provider never has to know about keywords.
        let scope = self.scope_for(raw);
        let needle = match &scope {
            Some(scope) => scope.text.trim().to_lowercase(),
            None => raw.to_lowercase(),
        };
        let probe = Query {
            text: needle.clone(),
            generation: query.generation,
        };
        let providers: Vec<Arc<dyn Provider>> = match &scope {
            Some(scope) => snapshot
                .into_iter()
                .filter(|p| p.id() == scope.provider)
                .collect(),
            None => snapshot.into_iter().filter(|p| p.wants(&probe)).collect(),
        };

        if needle.is_empty() {
            return QueryResult::default();
        }

        let mut items = Vec::with_capacity(self.per_provider * providers.len().max(1));
        let mut truncated = false;
        let scoped_query = Query {
            text: needle,
            generation: query.generation,
        };
        let per_provider = self.per_provider;

        // Every provider runs at the same time. Sidecars answer over a pipe
        // with a 400ms timeout each; querying them one after another made the
        // worst case the *sum* of those timeouts, which is long enough to be
        // felt on every keystroke. Results are reassembled in provider order,
        // so this is invisible in the output: a stable sort with the same
        // tie-break as the sequential version.
        //
        // A provider that panics contributes nothing. Panicking the whole
        // query would take the launcher down, and a broken plugin is already
        // treated as "returned no items" everywhere else.
        let ask_one = |provider: &dyn Provider| ask(provider, &scoped_query, per_provider);
        let mut produced: Vec<(usize, Vec<LauncherItem>)> = if providers.len() <= 1 {
            // The scoped case (`f text`) has exactly one provider; spawning a
            // thread to ask it would cost more than the query itself.
            providers
                .iter()
                .enumerate()
                .map(|(index, provider)| (index, ask_one(&**provider)))
                .collect()
        } else {
            std::thread::scope(|scope| {
                let handles: Vec<_> = providers
                    .iter()
                    .enumerate()
                    .map(|(index, provider)| {
                        let provider = Arc::clone(provider);
                        scope.spawn(move || (index, ask_one(&*provider)))
                    })
                    .collect();
                handles
                    .into_iter()
                    .filter_map(|handle| handle.join().ok())
                    .collect()
            })
        };
        produced.sort_by_key(|(index, _)| *index);

        for (_, mut batch) in produced {
            if batch.len() >= per_provider {
                truncated = true;
            }
            items.append(&mut batch);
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

/// Ask one provider, turning a panic into an empty answer.
///
/// A broken plugin must not take the launcher down. "No items" is the same
/// degradation every other provider failure already gets (a timeout, a dead
/// process, a malformed reply).
fn ask(provider: &dyn Provider, query: &Query, limit: usize) -> Vec<LauncherItem> {
    catch_unwind(AssertUnwindSafe(|| provider.query(query, limit))).unwrap_or_else(|_| {
        tracing::warn!(
            target: "flint",
            provider = %provider.id(),
            "provider panicked; it contributes nothing to this query"
        );
        Vec::new()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use flint_protocol::{LauncherItem, Retention, View};

    struct Fixed(&'static str, f32);

    impl Provider for Fixed {
        fn id(&self) -> &str {
            self.0
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            let mut item = LauncherItem::new(1, self.0).source(self.0);
            item.score = self.1;
            vec![item]
        }
    }

    /// A provider that opens windows and echoes text back.
    struct Windowing {
        closed: std::sync::Arc<std::sync::Mutex<Vec<u64>>>,
    }

    impl Provider for Windowing {
        fn id(&self) -> &str {
            "dev.test.window"
        }

        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            let mut item = LauncherItem::new(1, "window").source("dev.test.window");
            item.actions.push(flint_protocol::Action::primary(
                "open",
                "打开",
                flint_protocol::ActionKind::OpenWindow,
            ));
            vec![item]
        }

        fn open_window(&self, _item: &LauncherItem) -> Option<WindowRequest> {
            Some(WindowRequest {
                title: "T".into(),
                icon: flint_protocol::Icon::None,
                input_label: "in".into(),
                input: String::new(),
                view: View::text("hello"),
                editor: false,
                retention: Retention::Session,
                size_hint: None,
            })
        }

        fn window_event(&self, window: u64, event: &WindowEvent) -> Option<WindowResponse> {
            Some(WindowResponse {
                view: View::text(format!("{window}:{}", event.text)),
                input: None,
            })
        }

        fn close_window(&self, window: u64) {
            self.closed.lock().unwrap().push(window);
        }
    }

    #[test]
    fn a_window_request_routes_to_the_owning_provider() {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Windowing {
            closed: Default::default(),
        }));
        let engine = Engine::new(registry);

        let mut item = LauncherItem::new(1, "window").source("dev.test.window");
        item.actions.push(flint_protocol::Action::primary(
            "open",
            "打开",
            flint_protocol::ActionKind::OpenWindow,
        ));

        let request = engine
            .open_window(&item)
            .expect("the provider offers a window");
        assert_eq!(request.title, "T");
        assert_eq!(request.input_label, "in");
    }

    #[test]
    fn an_item_without_a_source_opens_nothing() {
        let engine = Engine::new(Arc::new(ProviderRegistry::new()));
        assert!(
            engine
                .open_window(&LauncherItem::new(1, "orphan"))
                .is_none()
        );
    }

    #[test]
    fn window_events_route_by_source_not_by_item() {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Windowing {
            closed: Default::default(),
        }));
        let engine = Engine::new(registry);

        let event = WindowEvent {
            window: 7,
            kind: flint_protocol::WindowEventKind::Input,
            text: "abc".into(),
            item: None,
            action: None,
            values: Default::default(),
        };
        let response = engine
            .window_event("dev.test.window", 7, &event)
            .expect("the provider answers");
        assert_eq!(response.view, View::text("7:abc"));

        // An unknown source is ignored rather than panicking: a window can
        // outlive the plugin that opened it.
        assert!(engine.window_event("dev.gone", 7, &event).is_none());
    }

    #[test]
    fn closing_a_window_reaches_the_provider() {
        let closed = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Windowing {
            closed: closed.clone(),
        }));
        let engine = Engine::new(registry);

        engine.close_window("dev.test.window", 42);
        assert_eq!(*closed.lock().unwrap(), vec![42]);

        // Unknown sources are a no-op.
        engine.close_window("dev.gone", 1);
        assert_eq!(*closed.lock().unwrap(), vec![42]);
    }

    /// A provider that reports one out-of-band change, then nothing.
    struct Changed(std::sync::atomic::AtomicBool);

    impl Provider for Changed {
        fn id(&self) -> &str {
            "dev.test.changed"
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            Vec::new()
        }
        fn take_window_refresh(&self) -> bool {
            self.0.swap(false, std::sync::atomic::Ordering::AcqRel)
        }
    }

    #[test]
    fn a_window_refresh_is_reported_once_per_change() {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Changed(std::sync::atomic::AtomicBool::new(true))));
        let engine = Engine::new(registry);

        assert!(engine.take_window_refresh("dev.test.changed"));
        assert!(
            !engine.take_window_refresh("dev.test.changed"),
            "the host asks once per change"
        );
        // Unknown sources and providers that never push anything: nothing.
        assert!(!engine.take_window_refresh("dev.gone"));
    }

    struct Keyworded(&'static str, &'static str);

    impl Provider for Keyworded {
        fn id(&self) -> &str {
            self.0
        }
        fn display_name(&self) -> &str {
            self.1
        }
        fn keyword(&self) -> Option<&str> {
            Some(self.0)
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            let mut item = LauncherItem::new(1, self.0).source(self.0);
            item.score = 1.0;
            vec![item]
        }
    }

    fn engine_with(providers: Vec<Arc<dyn Provider>>) -> Engine {
        let registry = Arc::new(ProviderRegistry::new());
        for provider in providers {
            registry.register(provider);
        }
        Engine::new(registry)
    }

    #[test]
    fn merges_and_sorts_across_providers() {
        let engine = engine_with(vec![
            Arc::new(Fixed("low", 1.0)),
            Arc::new(Fixed("high", 9.0)),
        ]);
        let result = engine.search(&Query::new("x"));
        assert_eq!(result.items.len(), 2);
        assert_eq!(result.items[0].title, "high");
    }

    #[test]
    fn empty_query_returns_nothing() {
        let engine = engine_with(vec![Arc::new(Fixed("a", 1.0))]);
        assert!(engine.search(&Query::new("  ")).items.is_empty());
    }

    #[test]
    fn caps_total_results() {
        let mut engine = engine_with(vec![Arc::new(Fixed("a", 1.0)), Arc::new(Fixed("b", 2.0))]);
        engine.max_results = 1;
        let result = engine.search(&Query::new("x"));
        assert_eq!(result.items.len(), 1);
        assert!(result.truncated);
    }

    #[test]
    fn a_provider_unloaded_mid_session_disappears_from_results() {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Fixed("gone", 5.0)));
        registry.register(Arc::new(Fixed("stays", 1.0)));
        let engine = Engine::new(registry.clone());

        assert_eq!(engine.search(&Query::new("x")).items.len(), 2);
        registry.unregister("gone");
        let result = engine.search(&Query::new("x"));
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].source.as_deref(), Some("stays"));
    }

    #[test]
    fn detail_of_an_unloaded_provider_is_none() {
        let registry = Arc::new(ProviderRegistry::new());
        registry.register(Arc::new(Fixed("gone", 1.0)));
        let engine = Engine::new(registry.clone());
        let item = LauncherItem::new(1, "x").source("gone");
        registry.unregister("gone");
        assert!(
            engine.detail(&item).is_none(),
            "a stale row must degrade, not panic"
        );
    }

    #[test]
    fn keyword_requires_a_space() {
        let engine = engine_with(vec![
            Arc::new(Keyworded("files", "Files")),
            Arc::new(Keyworded("apps", "Apps")),
        ]);
        assert!(engine.scope_for("file").is_none());
        assert!(engine.scope_for("files").is_none());
        assert_eq!(engine.scope_for("files report").unwrap().text, "report");
    }

    #[test]
    fn keyword_scopes_the_search_to_one_provider() {
        let engine = engine_with(vec![
            Arc::new(Keyworded("files", "Files")),
            Arc::new(Keyworded("apps", "Apps")),
        ]);
        let result = engine.search(&Query::new("files report"));
        assert_eq!(result.items.len(), 1, "only the scoped provider may answer");
        assert_eq!(result.items[0].source.as_deref(), Some("files"));
    }

    #[test]
    fn unknown_keyword_is_just_text() {
        let engine = engine_with(vec![
            Arc::new(Keyworded("files", "Files")),
            Arc::new(Keyworded("apps", "Apps")),
        ]);
        assert!(engine.scope_for("nothing here").is_none());
        assert_eq!(engine.search(&Query::new("nothing here")).items.len(), 2);
    }

    /// A provider that takes its time, like a sidecar over a pipe.
    struct Slow(&'static str, std::time::Duration);

    impl Provider for Slow {
        fn id(&self) -> &str {
            self.0
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            std::thread::sleep(self.1);
            vec![LauncherItem::new(1, self.0).source(self.0)]
        }
    }

    #[test]
    fn providers_answer_concurrently() {
        // 300 ms, not 120: the assertion below allows 2×delay, and on a busy CI
        // runner thread spawn + scheduling jitter ate most of a 120 ms window
        // (a one-off flake). With 300 ms, serial would be 900 ms - still caught
        // - while overlap is ~300 ms with 300 ms of slack.
        let delay = std::time::Duration::from_millis(300);
        let engine = engine_with(vec![
            Arc::new(Slow("a", delay)),
            Arc::new(Slow("b", delay)),
            Arc::new(Slow("c", delay)),
        ]);

        let started = std::time::Instant::now();
        let result = engine.search(&Query::new("x"));
        let elapsed = started.elapsed();

        assert_eq!(result.items.len(), 3);
        assert!(
            elapsed < delay * 2,
            "three providers must overlap, not queue: took {elapsed:?}"
        );
    }

    #[test]
    fn equal_scores_keep_provider_order() {
        // `sort_by` is stable and results are merged in registration order, so
        // the list does not depend on which provider happened to finish first.
        let engine = engine_with(vec![
            Arc::new(Fixed("first", 1.0)),
            Arc::new(Fixed("second", 1.0)),
        ]);
        let result = engine.search(&Query::new("x"));
        let sources: Vec<_> = result
            .items
            .iter()
            .map(|item| item.source.as_deref().unwrap_or_default())
            .collect();
        assert_eq!(sources, vec!["first", "second"]);
    }

    struct Exploding;

    impl Provider for Exploding {
        fn id(&self) -> &str {
            "dev.test.exploding"
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            panic!("plugin bug");
        }
    }

    #[test]
    fn a_panicking_provider_contributes_nothing() {
        let engine = engine_with(vec![Arc::new(Exploding), Arc::new(Fixed("ok", 1.0))]);
        let result = engine.search(&Query::new("x"));
        assert_eq!(result.items.len(), 1);
        assert_eq!(result.items[0].source.as_deref(), Some("ok"));
    }

    /// A provider that only answers inside its own keyword scope.
    struct ScopedOnly(&'static str);

    impl Provider for ScopedOnly {
        fn id(&self) -> &str {
            self.0
        }
        fn keyword(&self) -> Option<&str> {
            Some(self.0)
        }
        fn unscoped(&self) -> bool {
            false
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            vec![LauncherItem::new(1, "content hit").source(self.0)]
        }
    }

    #[test]
    fn a_scoped_only_provider_stays_out_of_the_global_list() {
        let engine = engine_with(vec![
            Arc::new(Fixed("files", 1.0)),
            Arc::new(ScopedOnly("content")),
        ]);

        let global = engine.search(&Query::new("x"));
        assert_eq!(global.items.len(), 1, "content must not join every query");
        assert_eq!(global.items[0].source.as_deref(), Some("files"));

        let scoped = engine.search(&Query::new("content x"));
        assert_eq!(scoped.items.len(), 1);
        assert_eq!(scoped.items[0].source.as_deref(), Some("content"));
    }

    struct Recording(std::sync::Arc<std::sync::Mutex<Option<u64>>>);

    impl Provider for Recording {
        fn id(&self) -> &str {
            "dev.test.recording"
        }
        fn query(&self, query: &Query, _limit: usize) -> Vec<LauncherItem> {
            *self.0.lock().unwrap() = Some(query.generation);
            vec![LauncherItem::new(1, "x").source("dev.test.recording")]
        }
    }

    #[test]
    fn the_query_generation_reaches_providers() {
        let seen = std::sync::Arc::new(std::sync::Mutex::new(None));
        let engine = engine_with(vec![Arc::new(Recording(seen.clone()))]);
        let query = Query {
            text: "x".into(),
            generation: 7,
        };
        engine.search(&query);
        assert_eq!(*seen.lock().unwrap(), Some(7));
    }
}
