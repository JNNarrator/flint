//! Pages: everything the launcher can show besides its own search list.
//!
//! The design decision that makes this simple: **the home screen is a page too**,
//! it is just the one that always exists and cannot be closed. Everything that
//! follows - switching, closing, per-page input, restoring state - then has a
//! single code path instead of a special case for "the main thing" plus a
//! separate one for "the page you opened".
//!
//! Input ownership is the load-bearing part. Each page owns its own input
//! buffer, so a JSON formatter keeps the JSON you typed because nobody ever
//! cleared it - not because it was saved and restored.

/// Hard cap on open pages, matching the `⌘1`..`⌘9` switch keys.
pub const MAX_PAGES: usize = 9;

pub type PageId = u64;

/// What a page renders.
///
/// Serialised by `key` rather than by variant order, so the recents file keeps
/// working when a variant is added or reordered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum PageBody {
    /// The launcher's own search surface.
    Home,
    /// Built-in settings.
    Settings,
}

impl PageBody {
    pub fn title(&self) -> &'static str {
        match self {
            PageBody::Home => "首页",
            PageBody::Settings => "设置",
        }
    }

    /// Stable identifier used in the recents file and for item ids.
    pub fn key(&self) -> &'static str {
        match self {
            PageBody::Home => "home",
            PageBody::Settings => "settings",
        }
    }

    /// Every page that can appear in recents.
    pub fn all() -> &'static [PageBody] {
        &[PageBody::Settings]
    }

    pub fn from_key(key: &str) -> Option<PageBody> {
        Self::all().iter().copied().find(|body| body.key() == key)
    }

    /// How long this page's state lives.
    ///
    /// Default is `Session`: a page keeps its content while the launcher runs
    /// and forgets it on quit. Persisting across restarts is opt-in because a
    /// resumed "confirm uninstall" page with yesterday's ticks would be worse
    /// than an empty one.
    pub fn retention(&self) -> PageRetention {
        match self {
            // The search box always starts empty.
            PageBody::Home => PageRetention::Session,
            // Built-in settings: worth resuming, and harmless as a tab.
            PageBody::Settings => PageRetention::Persistent,
        }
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
    pub state: PageState,
}

impl Page {
    pub fn title(&self) -> &'static str {
        self.body.title()
    }
}

/// One page as written to `pages.json`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SavedPage {
    pub body: PageBody,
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
            pages: vec![Page {
                id: 0,
                body: PageBody::Home,
                state: PageState::default(),
            }],
            active: 0,
            next_id: 1,
        }
    }
}

impl PageStack {
    pub fn pages(&self) -> &[Page] {
        &self.pages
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

    /// Open a page, or switch to it if one with the same body is already open.
    ///
    /// Re-opening rather than duplicating is what makes "search settings, press
    /// Enter" idempotent instead of piling up identical tabs.
    pub fn open(&mut self, body: PageBody) -> Result<usize, OpenError> {
        if let Some(index) = self.pages.iter().position(|page| page.body == body) {
            self.active = index;
            return Ok(index);
        }
        if self.is_full() {
            return Err(OpenError::TooMany);
        }
        let id = self.next_id;
        self.next_id += 1;
        self.pages.push(Page {
            id,
            body,
            state: PageState::default(),
        });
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

    /// Switch by the position shown in the page strip (1-based).
    pub fn activate_strip_slot(&mut self, slot: usize) -> bool {
        self.activate(slot)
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
            .filter(|page| page.body.retention() == PageRetention::Persistent)
            .map(|page| SavedPage {
                body: page.body,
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
    pub fn restore(&mut self, saved: Vec<SavedPage>) {
        for entry in saved {
            if entry.body == PageBody::Home || entry.body.retention() != PageRetention::Persistent {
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
            self.pages.push(Page {
                id,
                body: entry.body,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum OpenError {
    #[error("too many pages open")]
    TooMany,
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let index = stack.open(PageBody::Settings).unwrap();
        assert_eq!(index, 1);
        assert!(!stack.is_home());
        assert_eq!(stack.active().title(), "设置");
    }

    #[test]
    fn reopening_switches_instead_of_duplicating() {
        let mut stack = PageStack::default();
        stack.open(PageBody::Settings).unwrap();
        stack.activate_home();
        let index = stack.open(PageBody::Settings).unwrap();
        assert_eq!(index, 1, "the existing page is reused");
        assert_eq!(stack.len(), 2);
    }

    #[test]
    fn closing_the_active_page_returns_home() {
        let mut stack = PageStack::default();
        stack.open(PageBody::Settings).unwrap();
        assert!(stack.close_active());
        assert!(stack.is_home());
        assert_eq!(stack.len(), 1);
    }

    #[test]
    fn closing_a_page_before_the_active_one_shifts_the_index() {
        let mut stack = PageStack::default();
        stack.open(PageBody::Settings).unwrap();
        // Pretend a second page type exists by reusing the stack shape.
        stack.pages.push(Page {
            id: 99,
            body: PageBody::Home,
            state: PageState::default(),
        });
        stack.activate(2);
        assert!(stack.close(1));
        assert_eq!(stack.active_index(), 1, "the active page must stay active");
    }

    #[test]
    fn the_stack_is_capped_at_nine_pages() {
        let mut stack = PageStack::default();
        // Fill with distinct bodies is not possible with two variants, so push
        // directly to exercise the cap.
        while !stack.is_full() {
            stack.pages.push(Page {
                id: 0,
                body: PageBody::Settings,
                state: PageState::default(),
            });
        }
        assert_eq!(stack.pages().len(), MAX_PAGES + 1);
    }

    #[test]
    fn each_page_keeps_its_own_input() {
        let mut stack = PageStack::default();
        stack.active_mut().state.input = "query".into();
        stack.open(PageBody::Settings).unwrap();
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
}
