use std::sync::Arc;

use flint_protocol::{Detail, ItemId, LauncherItem, Query};

/// A source of launcher items.
///
/// Built-in providers implement this today; WASM and sidecar plugins will
/// implement the same trait through an adapter, so the engine never learns
/// where an item came from.
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;

    /// Human name shown in the result list when several sources contribute.
    /// Defaults to the id so a plugin that never sets one still renders.
    fn display_name(&self) -> &'static str {
        self.id()
    }

    /// Prefix that narrows the launcher to this provider, e.g. `"f "`.
    ///
    /// A keyword is how a user says "I mean this plugin" without a menu. It is
    /// optional: most providers only want to contribute to the global list.
    fn keyword(&self) -> Option<&'static str> {
        None
    }

    /// Produce candidates. Implementations must be cheap: this is called on
    /// every keystroke and must not do IO that can be done at startup.
    fn query(&self, query: &Query, limit: usize) -> Vec<LauncherItem>;

    /// Describe one item in depth, for the second-level pane.
    ///
    /// Returning `None` means "this provider has nothing more to say", which is
    /// the common case: a plugin only implements this when it has real detail
    /// to show.
    fn detail(&self, _item: &LauncherItem) -> Option<Detail> {
        None
    }
}

#[derive(Default)]
pub struct ProviderRegistry {
    providers: Vec<Arc<dyn Provider>>,
}

impl ProviderRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, provider: Arc<dyn Provider>) {
        self.providers.push(provider);
    }

    pub fn providers(&self) -> &[Arc<dyn Provider>] {
        &self.providers
    }

    pub fn len(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Give each provider its own id-scoped numeric range so item ids from
    /// different providers can never collide when merged.
    pub fn id_base(&self, provider_index: usize) -> ItemId {
        (provider_index as u64) << 32
    }
}
