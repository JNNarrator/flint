use std::sync::{Arc, RwLock};

use flint_protocol::{
    Detail, ItemId, LauncherItem, Query, WindowEvent, WindowRequest, WindowResponse,
};

/// What a plugin asked the host to do after one of its hotkeys fired.
#[derive(Debug, Clone, PartialEq)]
pub enum HotkeyOutcome {
    None,
    Open(WindowRequest),
    Close,
}

/// A source of launcher items.
///
/// Built-in providers implement this directly; sidecar plugins implement it
/// through an adapter, so the engine never learns where an item came from.
///
/// Ids and names are `&str` rather than `&'static str` because plugins are
/// loaded at runtime: a compiled-in constant is the exception now, not the rule.
pub trait Provider: Send + Sync {
    fn id(&self) -> &str;

    /// Human name shown in the result list when several sources contribute.
    /// Defaults to the id so a plugin that never sets one still renders.
    fn display_name(&self) -> &str {
        self.id()
    }

    /// Prefix that narrows the launcher to this provider, e.g. `"f "`.
    ///
    /// A keyword is how a user says "I mean this plugin" without a menu. It is
    /// optional: most providers only want to contribute to the global list.
    fn keyword(&self) -> Option<&str> {
        None
    }

    /// Produce candidates. Implementations must be cheap: this is called on
    /// every keystroke and must not do IO that can be done at startup.
    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem>;

    /// Whether this provider contributes to a query that is not narrowed by a
    /// keyword.
    ///
    /// Most providers do. A content search does not: scanning a library costs
    /// milliseconds per keystroke, and the global list is for names. It
    /// answers only in its own scope (`c invoice`), which is also why it can
    /// never push a name result out of the top rows.
    fn unscoped(&self) -> bool {
        true
    }

    /// Whether this provider wants to answer this query, when no keyword
    /// narrows it.
    ///
    /// Defaults to [`unscoped`](Provider::unscoped). A content search does not
    /// join every keystroke - scanning a library costs milliseconds - but a
    /// query that names `content:` is asking for it, so it answers those.
    fn wants(&self, _query: &Query) -> bool {
        self.unscoped()
    }

    /// A line to show under the search box while this provider is the active
    /// scope, when it has something to explain about its own answer.
    ///
    /// The content search spends the first seconds after a launch building its
    /// index, and "no results" during that window is a lie. `None` - the
    /// default, and what every other provider returns - means "nothing to
    /// say".
    fn status(&self) -> Option<String> {
        None
    }

    /// Describe one item in depth, for the second-level pane.
    ///
    /// Returning `None` means "this provider has nothing more to say", which is
    /// the common case: a plugin only implements this when it has real detail
    /// to show.
    fn detail(&self, _item: &LauncherItem) -> Option<Detail> {
        None
    }

    /// Describe the window this item opens.
    ///
    /// Returning `None` means the item does not open a window. The host calls
    /// this when the user activates an item whose action is
    /// `ActionKind::OpenWindow`.
    fn open_window(&self, _item: &LauncherItem) -> Option<WindowRequest> {
        None
    }

    /// Handle an event from a window this provider opened.
    ///
    /// Returning `None` leaves the previous view on screen, which is what
    /// should happen when a plugin is slow or has nothing new to say: blanking
    /// the window mid-keystroke is worse than showing slightly stale output.
    fn window_event(&self, _window: u64, _event: &WindowEvent) -> Option<WindowResponse> {
        None
    }

    /// The window is going away. Plugins holding per-window state clean up here.
    fn close_window(&self, _window: u64) {}

    /// A clipboard change pushed by the host after `clipboard.watch`.
    fn clipboard_event(&self, _event: &serde_json::Value) {}

    /// Whether something outside the window changed this provider's state
    /// since the last check - a clipboard change delivered through
    /// [`clipboard_event`](Self::clipboard_event), say. The host answers a
    /// `true` once with a `flint_protocol::WindowEventKind::Refresh` for the
    /// open window, so the new state reaches the screen without waiting for
    /// the next keystroke.
    fn take_window_refresh(&self) -> bool {
        false
    }

    /// One of this provider's registered global shortcuts was pressed.
    fn hotkey_event(&self, _action: &str) -> HotkeyOutcome {
        HotkeyOutcome::None
    }

    /// Install the handler for requests coming *from* this provider.
    ///
    /// Only sidecar plugins have anything to install; built-in providers do
    /// not talk back, so the default is a no-op. A provider that ignores this
    /// simply refuses every request, which is the safe failure.
    fn set_request_handler(&self, _handler: crate::sidecar::RequestHandler) {}
}

/// The live set of providers.
///
/// Interior mutability is deliberate: plugins are loaded and unloaded while the
/// UI holds an `Arc<Engine>`. Callers take a [`snapshot`](Self::snapshot) for
/// each query so no lock is held while plugin code runs - a slow or hung plugin
/// must not block the registry for everyone else.
#[derive(Default)]
pub struct ProviderRegistry {
    providers: RwLock<Vec<Arc<dyn Provider>>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a provider. Replaces any existing provider with the same id, which
    /// is what a plugin reload needs.
    pub fn register(&self, provider: Arc<dyn Provider>) {
        let id = provider.id().to_string();
        let mut providers = self.providers.write().unwrap_or_else(|e| e.into_inner());
        providers.retain(|existing| existing.id() != id);
        providers.push(provider);
    }

    /// Remove a provider by id. Returns it so the caller can report what was
    /// unloaded; dropping it here would also work, but the caller may want to
    /// know whether anything was there.
    pub fn unregister(&self, id: &str) -> Option<Arc<dyn Provider>> {
        let mut providers = self.providers.write().unwrap_or_else(|e| e.into_inner());
        let index = providers.iter().position(|provider| provider.id() == id)?;
        Some(providers.remove(index))
    }

    pub fn get(&self, id: &str) -> Option<Arc<dyn Provider>> {
        let providers = self.providers.read().unwrap_or_else(|e| e.into_inner());
        providers
            .iter()
            .find(|provider| provider.id() == id)
            .cloned()
    }

    /// A stable view for one query.
    ///
    /// Cloning `Arc`s is cheap and means an unload that happens mid-query does
    /// not yank a provider out from under the engine.
    pub fn snapshot(&self) -> Vec<Arc<dyn Provider>> {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn len(&self) -> usize {
        self.providers
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Give each provider its own id-scoped numeric range so item ids from
    /// different providers can never collide when merged.
    pub fn id_base(&self, provider_index: usize) -> ItemId {
        (provider_index as u64) << 32
    }
}

/// A provider that answers nothing. Shared by other modules' tests so they do
/// not each invent one.
#[cfg(test)]
pub(crate) mod tests_support {
    use super::*;

    pub struct Stub(pub &'static str);

    impl Provider for Stub {
        fn id(&self) -> &str {
            self.0
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Stub(&'static str);

    impl Provider for Stub {
        fn id(&self) -> &str {
            self.0
        }
        fn query(&self, _query: &Query, _limit: usize) -> Vec<LauncherItem> {
            Vec::new()
        }
    }

    #[test]
    fn register_and_unregister_round_trip() {
        let registry = ProviderRegistry::new();
        registry.register(Arc::new(Stub("a")));
        assert_eq!(registry.len(), 1);
        assert!(registry.unregister("a").is_some());
        assert_eq!(registry.len(), 0);
        assert!(
            registry.unregister("a").is_none(),
            "removing twice is a no-op"
        );
    }

    #[test]
    fn registering_the_same_id_replaces() {
        let registry = ProviderRegistry::new();
        registry.register(Arc::new(Stub("a")));
        registry.register(Arc::new(Stub("a")));
        assert_eq!(
            registry.len(),
            1,
            "a reload must not duplicate the provider"
        );
    }

    #[test]
    fn snapshot_survives_a_later_unregister() {
        let registry = ProviderRegistry::new();
        registry.register(Arc::new(Stub("a")));
        let snapshot = registry.snapshot();
        registry.unregister("a");
        // The query that already started keeps working.
        assert_eq!(snapshot.len(), 1);
        assert_eq!(registry.len(), 0);
    }

    #[test]
    fn dropping_the_registry_releases_providers() {
        let registry = Arc::new(ProviderRegistry::new());
        let provider = Arc::new(Stub("a"));
        registry.register(provider.clone());
        assert_eq!(Arc::strong_count(&provider), 2);
        registry.unregister("a");
        assert_eq!(
            Arc::strong_count(&provider),
            1,
            "unload must drop the host's reference"
        );
    }
}
