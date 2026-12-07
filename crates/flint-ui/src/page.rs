//! Pages: everything the launcher can show besides its own search list.
//!
//! The design decision that makes this simple: **the home screen is a page too**,
//! it is just the one that always exists and cannot be closed. Everything that
//! follows - switching, closing, per-page input, restoring state - then has a
//! single code path instead of a special case for "the main thing" plus a
//! separate one for "the page you opened".
//!
//! # Two kinds of page
//!
//! A **host page** (home, settings) uses the launcher's search box as its input.
//! A **plugin page** has an input area of its own: the search box stays a search
//! box, because turning it into a JSON editor would make "what am I typing
//! into" ambiguous and losing the query on the way back.

use flint_protocol::{Retention, View};

/// Hard cap on open pages, matching the `⌘1`..`⌘9` switch keys.
pub const MAX_PAGES: usize = 9;

pub type PageId = u64;

/// Which surface a page shows.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PageBody {
    /// The launcher's own search surface.
    Home,
    /// Built-in settings.
    Settings,
    /// Installed plugins, their state and their permissions.
    Plugins,
    /// A window opened by a plugin. The id is the owning provider.
    Plugin { id: String },
}

impl PageBody {
    pub fn static_title(&self) -> Option<&'static str> {
        match self {
            PageBody::Home => Some("首页"),
            PageBody::Settings => Some("设置"),
            PageBody::Plugins => Some("插件"),
            PageBody::Plugin { .. } => None,
        }
    }

    /// Stable identifier, used in the recents file and for item ids.
    pub fn key(&self) -> String {
        match self {
            PageBody::Home => "home".to_string(),
            PageBody::Settings => "settings".to_string(),
            PageBody::Plugins => "plugins".to_string(),
            PageBody::Plugin { id } => format!("plugin:{id}"),
        }
    }

    /// The host pages that can appear in recents. Plugin pages are not listed:
    /// reopening one needs the item that opened it, not just an id.
    pub fn host_pages() -> &'static [PageBody] {
        &[PageBody::Settings, PageBody::Plugins]
    }

    pub fn from_key(key: &str) -> Option<PageBody> {
        if key == "home" {
            return Some(PageBody::Home);
        }
        if let Some(id) = key.strip_prefix("plugin:") {
            return Some(PageBody::Plugin { id: id.to_string() });
        }
        Self::host_pages()
            .iter()
            .find(|body| body.key() == key)
            .cloned()
    }

    /// Deterministic item id, so selection survives a rebuild of the list.
    pub fn item_id(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.key().hash(&mut hasher);
        hasher.finish()
    }
}

/// How long a page's state survives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageRetention {
    /// Lives as long as the process. Default.
    Session,
    /// Written to disk and restored on the next launch.
    Persistent,
    /// Dropped as soon as the page loses focus.
    Ephemeral,
}

impl From<Retention> for PageRetention {
    fn from(value: Retention) -> Self {
        match value {
            Retention::Session => PageRetention::Session,
            Retention::Persistent => PageRetention::Persistent,
        }
    }
}

/// Per-page state that must survive switching away and back.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageState {
    /// This page's own input buffer.
    pub input: String,
    pub selection: usize,
    pub scroll: usize,
}

/// One open page.
#[derive(Debug, Clone)]
pub struct Page {
    pub id: PageId,
    pub body: PageBody,
    /// Shown in the window strip.
    pub title: String,
    pub retention: PageRetention,
    /// What a plugin asked the host to draw. `None` for host pages.
    pub view: Option<View>,
    /// Caption for the page's own input area, e.g. "JSON".
    pub input_label: String,
    pub state: PageState,
}

impl Page {
    /// A host page: home or settings.
    pub fn host(body: PageBody) -> Self {
        let title = body.static_title().unwrap_or_default().to_string();
        let retention = match body {
            PageBody::Settings | PageBody::Plugins => PageRetention::Persistent,
            _ => PageRetention::Session,
        };
        Self {
            id: 0,
            body,
            title,
            retention,
            view: None,
            input_label: String::new(),
            state: PageState::default(),
        }
    }

    /// True when the page draws its own input area.
    pub fn owns_input(&self) -> bool {
        matches!(self.body, PageBody::Plugin { .. })
    }
}

/// One page as written to `pages.json`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedPage {
    pub body: PageBody,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub input_label: String,
    #[serde(default)]
    pub input: String,
    #[serde(default)]
    pub selection: usize,
    #[serde(default)]
    pub scroll: usize,
}

/// The open pages, with the active one selected.
///
/// Invariant: `pages[0]` is always the home page.
#[derive(Debug)]
pub struct PageStack {
    pages: Vec<Page>,
    /// Index into `pages`. Always valid.
    active: usize,
    next_id: PageId,
}

impl Default for PageStack {
    fn default() -> Self {
        Self {
            pages: vec![Page::host(PageBody::Home)],
            active: 0,
            next_id: 1,
        }
    }
}

impl PageStack {
    pub fn pages(&self) -> &[Page] {
        &self.pages
    }

    /// Mutable access to every page, for updating a view that arrived from a
    /// plugin while the user may already have switched away.
    pub fn pages_mut(&mut self) -> &mut [Page] {
        &mut self.pages
    }

    pub fn active(&self) -> &Page {
        &self.pages[self.active]
    }

    pub fn active_mut(&mut self) -> &mut Page {
        let index = self.active;
        &mut self.pages[index]
    }

    pub fn active_index(&self) -> usize {
        self.active
    }

    pub fn is_home(&self) -> bool {
        self.active == 0
    }

    /// Pages other than home, which is what the page strip shows.
    pub fn open_pages(&self) -> &[Page] {
        &self.pages[1..]
    }

    pub fn len(&self) -> usize {
        self.pages.len()
    }

    /// Always false: home is always present. Provided because clippy treats a
    /// `len` without `is_empty` as an incomplete API.
    pub fn is_empty(&self) -> bool {
        false
    }

    pub fn is_full(&self) -> bool {
        self.pages.len() > MAX_PAGES
    }

    /// Open a page, or switch to it if one for the same body is already open.
    ///
    /// Re-opening rather than duplicating is what makes "search settings, press
    /// Enter" idempotent instead of piling up identical tabs.
    pub fn open(&mut self, mut page: Page) -> Result<usize, OpenError> {
        if let Some(index) = self.pages.iter().position(|open| open.body == page.body) {
            // Refresh the content: the plugin may have new state to show.
            self.pages[index].view = page.view.take();
            self.active = index;
            return Ok(index);
        }
        if self.is_full() {
            return Err(OpenError::TooMany);
        }
        page.id = self.next_id;
        self.next_id += 1;
        self.pages.push(page);
        self.active = self.pages.len() - 1;
        Ok(self.active)
    }

    /// Switch to a page by index. Out-of-range indices are ignored.
    pub fn activate(&mut self, index: usize) -> bool {
        if index >= self.pages.len() {
            return false;
        }
        self.active = index;
        true
    }

    /// Return to home without closing anything.
    pub fn activate_home(&mut self) -> bool {
        self.activate(0)
    }

    /// Close a page. Home cannot be closed.
    ///
    /// When the active page is closed, the stack falls back to home rather than
    /// to a neighbour: a launcher should return to its search box, not to
    /// whatever tab happened to be next.
    pub fn close(&mut self, index: usize) -> bool {
        if index == 0 || index >= self.pages.len() {
            return false;
        }
        self.pages.remove(index);
        if self.active == index {
            self.active = 0;
        } else if self.active > index {
            self.active -= 1;
        }
        true
    }

    /// Close the active page, if it is not home.
    pub fn close_active(&mut self) -> bool {
        let index = self.active;
        self.close(index)
    }

    /// Pages that should be written to disk.
    pub fn saved_pages(&self) -> Vec<SavedPage> {
        self.pages
            .iter()
            .filter(|page| page.retention == PageRetention::Persistent)
            .map(|page| SavedPage {
                body: page.body.clone(),
                title: page.title.clone(),
                input_label: page.input_label.clone(),
                input: truncate(&page.state.input, MAX_SAVED_INPUT),
                selection: page.state.selection,
                scroll: page.state.scroll,
            })
            .collect()
    }

    /// Rebuild the stack from disk.
    ///
    /// Restored pages are **not** activated: the launcher always opens on its
    /// search box, with yesterday's work waiting in the strip. Opening straight
    /// into whatever was on screen when the app quit would be surprising every
    /// single launch.
    ///
    /// A restored plugin page has no view: the plugin is asked for one when the
    /// page is next focused. Replaying a stale view would show yesterday's
    /// output as if it were today's.
    pub fn restore(&mut self, saved: Vec<SavedPage>) {
        for entry in saved {
            if entry.body == PageBody::Home {
                continue;
            }
            if self.is_full() {
                break;
            }
            if self.pages.iter().any(|page| page.body == entry.body) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            let title = if entry.title.is_empty() {
                entry.body.static_title().unwrap_or("页面").to_string()
            } else {
                entry.title
            };
            self.pages.push(Page {
                id,
                body: entry.body,
                title,
                retention: PageRetention::Persistent,
                view: None,
                input_label: entry.input_label,
                state: PageState {
                    input: entry.input,
                    selection: entry.selection,
                    scroll: entry.scroll,
                },
            });
        }
        self.active = 0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("too many pages open")]
    TooMany,
}

/// Cap on a single page's saved input.
///
/// A plugin could otherwise write megabytes into the config directory one
/// keystroke at a time.
pub const MAX_SAVED_INPUT: usize = 64 * 1024;

fn truncate(text: &str, limit: usize) -> String {
    if text.len() <= limit {
        return text.to_string();
    }
    // Cut on a character boundary so the saved file stays valid UTF-8.
    let mut end = limit;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plugin_page(plugin: &str) -> Page {
        let mut page = Page::host(PageBody::Plugin {
            id: plugin.to_string(),
        });
        page.title = plugin.rsplit('.').next().unwrap_or(plugin).to_uppercase();
        page
    }

    #[test]
    fn home_always_exists_and_cannot_be_closed() {
        let mut stack = PageStack::default();
        assert_eq!(stack.len(), 1);
        assert!(stack.is_home());
        assert!(!stack.close(0));
        assert_eq!(stack.len(), 1);
    }

    #[test]
    fn opening_a_page_activates_it() {
        let mut stack = PageStack::default();
        let index = stack.open(Page::host(PageBody::Settings)).unwrap();
        assert_eq!(index, 1);
        assert!(!stack.is_home());
        assert_eq!(stack.active().title, "设置");
    }

    #[test]
    fn reopening_switches_instead_of_duplicating() {
        let mut stack = PageStack::default();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        stack.activate_home();
        let index = stack.open(Page::host(PageBody::Settings)).unwrap();
        assert_eq!(index, 1, "the existing page is reused");
        assert_eq!(stack.len(), 2);
    }

    #[test]
    fn closing_the_active_page_returns_home() {
        let mut stack = PageStack::default();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        assert!(stack.close_active());
        assert!(stack.is_home());
        assert_eq!(stack.len(), 1);
    }

    #[test]
    fn closing_a_page_before_the_active_one_shifts_the_index() {
        let mut stack = PageStack::default();
        // Two distinct plugin pages: opening a body that is already open
        // switches to it instead of adding a second copy, so a duplicate Home
        // would not give the stack a third slot to test with.
        stack.open(plugin_page("dev.a")).unwrap();
        stack.open(plugin_page("dev.b")).unwrap();
        stack.activate(2);
        assert!(stack.close(1));
        assert_eq!(stack.active_index(), 1, "the active page must stay active");
        assert_eq!(stack.active().title, "B");
    }

    #[test]
    fn each_page_keeps_its_own_input() {
        let mut stack = PageStack::default();
        stack.active_mut().state.input = "query".into();
        stack.open(Page::host(PageBody::Settings)).unwrap();
        stack.active_mut().state.input = "{}".into();

        stack.activate_home();
        assert_eq!(stack.active().state.input, "query");
        stack.activate(1);
        assert_eq!(
            stack.active().state.input,
            "{}",
            "the page kept what was typed"
        );
    }

    #[test]
    fn a_plugin_page_owns_its_input() {
        let mut stack = PageStack::default();
        let mut page = Page::host(PageBody::Plugin {
            id: "dev.demo".into(),
        });
        page.title = "JSON".into();
        page.input_label = "JSON".into();
        stack.open(page).unwrap();

        assert!(stack.active().owns_input());
        assert!(!stack.pages()[0].owns_input());
    }

    #[test]
    fn plugin_bodies_round_trip_through_their_key() {
        let body = PageBody::Plugin {
            id: "dev.demo".into(),
        };
        assert_eq!(PageBody::from_key(&body.key()), Some(body));
    }

    #[test]
    fn a_restored_plugin_page_has_no_view() {
        // Showing yesterday's output as today's would be a lie.
        let mut stack = PageStack::default();
        stack.restore(vec![SavedPage {
            body: PageBody::Plugin {
                id: "dev.demo".into(),
            },
            title: "JSON".into(),
            input_label: "JSON".into(),
            input: "{}".into(),
            selection: 0,
            scroll: 0,
        }]);
        assert_eq!(stack.len(), 2);
        assert!(stack.pages()[1].view.is_none());
        assert_eq!(stack.pages()[1].state.input, "{}");
    }
}
