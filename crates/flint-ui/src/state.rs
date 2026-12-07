//! Framework-agnostic view state for the launcher window.
//!
//! The shell should contain layout and drawing only: selection, filtering,
//! keyboard handling and "what is visible in the list" all live here, so the
//! behaviour survives a change of UI toolkit and can be unit-tested headlessly.

use flint_protocol::{ActionKind, Detail, LauncherItem, Query, QueryResult};

use crate::theme::{Appearance, GlassMode, Theme};

/// How many rows fit on screen at once. The list renders this many regardless
/// of how many results the engine returned.
pub const WINDOW_ROWS: usize = 9;

#[derive(Debug)]
pub struct LauncherState {
    pub input: String,
    pub results: Vec<LauncherItem>,
    pub selected: usize,
    /// Scroll offset in rows, kept in sync with `selected`.
    pub scroll: usize,
    pub appearance: Appearance,
    pub glass: GlassMode,
    /// Mirrors the macOS "reduce transparency" accessibility setting. When set,
    /// glass is forced to solid regardless of `glass`.
    pub reduce_transparency: bool,
    pub took_us: u64,
    /// True while the input method is composing (pinyin). Search must not run
    /// on composing text, or every keystroke reorders the list under the user.
    pub composing: bool,
    /// The second-level page, when one is open. A single optional page is
    /// enough for a launcher: the list stays visible beside it, so there is
    /// never more than one pane deep.
    pub detail: Option<Detail>,
    /// Selected row in the window switcher, when it is open.
    pub switcher: Option<usize>,
    /// Text the input method is still composing.
    ///
    /// Shown after the committed text and never fed to the search: while the
    /// user is typing pinyin, "shezhi" must not filter the results.
    pub marked: String,
    /// A plugin is asking permission to do something dangerous.
    ///
    /// While this is set the launcher is a modal: arrows and text go nowhere,
    /// Enter means "yes" and Escape means "no".
    pub prompt: Option<flint_host::ConfirmationRequest>,
    /// A transient line of feedback, e.g. "too many windows open".
    ///
    /// Set when an action is refused. Silence would be the worst outcome: the
    /// user pressed Enter and nothing happened.
    pub notice: Option<String>,
    /// Every surface the launcher can show, including home itself.
    ///
    /// `input` is always the *active* page's buffer: switching saves the current
    /// text into the page and loads the target's. That is why a page keeps what
    /// was typed into it - nobody cleared it, it was just parked.
    pub pages: crate::page::PageStack,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            input: String::new(),
            results: Vec::new(),
            selected: 0,
            scroll: 0,
            appearance: Appearance::Dark,
            glass: GlassMode::Frosted,
            reduce_transparency: false,
            took_us: 0,
            composing: false,
            detail: None,
            switcher: None,
            notice: None,
            marked: String::new(),
            prompt: None,
            pages: crate::page::PageStack::default(),
        }
    }
}

impl LauncherState {
    pub fn theme(&self) -> Theme {
        Theme::for_state(self.appearance, self.glass, self.reduce_transparency)
    }

    pub fn toggle_appearance(&mut self) {
        self.appearance = self.appearance.toggled();
    }

    pub fn cycle_glass(&mut self) {
        self.glass = self.glass.next();
    }

    /// The query to run, or `None` when the engine must not be bothered.
    pub fn query(&self) -> Option<Query> {
        if self.composing || self.input.trim().is_empty() {
            None
        } else {
            Some(Query::new(self.input.clone()))
        }
    }

    pub fn apply(&mut self, result: QueryResult) {
        self.took_us = result.took_us;
        self.results = result.items;
        self.selected = 0;
        self.scroll = 0;
        // A detail belongs to the row that produced it; once the result set
        // changes, keeping it open would show stale information.
        self.detail = None;
    }

    /// Clear everything. Called when the window hides, so the next invocation
    /// starts from a blank query instead of whatever was typed last time.
    pub fn reset(&mut self) {
        self.input.clear();
        self.results.clear();
        self.selected = 0;
        self.scroll = 0;
        self.took_us = 0;
        self.composing = false;
        self.detail = None;
        self.pages = crate::page::PageStack::default();
    }

    pub fn open_detail(&mut self, detail: Detail) {
        self.detail = Some(detail);
    }

    pub fn close_detail(&mut self) -> bool {
        self.detail.take().is_some()
    }

    pub fn detail_open(&self) -> bool {
        self.detail.is_some()
    }

    /// Park the live input into the active page.
    fn save_active_input(&mut self) {
        self.pages.active_mut().state.input = self.input.clone();
    }

    /// Adopt the active page's input as the live buffer.
    fn load_active_input(&mut self) {
        self.input = self.pages.active().state.input.clone();
    }

    /// Open a host page (or switch to it if already open).
    ///
    /// Returns false when the page limit is reached.
    /// What the input row shows: committed text plus the composition.
    pub fn display_text(&self) -> String {
        if self.page_owns_input() {
            let mut text = self.pages.active().state.input.clone();
            text.push_str(&self.marked);
            text
        } else {
            let mut text = self.search_text().to_string();
            text.push_str(&self.marked);
            text
        }
    }

    /// Commit text from the input method.
    pub fn commit_text(&mut self, text: &str) {
        self.marked.clear();
        for character in text.chars() {
            if self.page_owns_input() {
                self.pages.active_mut().state.input.push(character);
            } else {
                self.push_char(character);
            }
        }
    }

    pub fn prompt_open(&self) -> bool {
        self.prompt.is_some()
    }

    /// Answer the open prompt and forget it.
    pub fn answer_prompt(&mut self, decision: flint_host::confirm::Decision) -> bool {
        let Some(request) = self.prompt.take() else {
            return false;
        };
        // A failed send means the plugin already gave up waiting; nothing to do.
        let _ = request.reply.send(decision);
        true
    }

    pub fn set_notice(&mut self, message: impl Into<String>) {
        self.notice = Some(message.into());
    }

    pub fn clear_notice(&mut self) -> bool {
        self.notice.take().is_some()
    }

    pub fn open_switcher(&mut self) {
        self.switcher = Some(self.pages.active_index());
    }

    pub fn close_switcher(&mut self) -> bool {
        self.switcher.take().is_some()
    }

    pub fn switcher_open(&self) -> bool {
        self.switcher.is_some()
    }

    pub fn move_switcher(&mut self, delta: i32, rows: usize) {
        let Some(selected) = self.switcher else {
            return;
        };
        if rows == 0 {
            return;
        }
        self.switcher = Some((selected as i32 + delta).clamp(0, rows as i32 - 1) as usize);
    }

    pub fn open_host_page(&mut self, body: crate::page::PageBody) -> bool {
        self.save_active_input();
        let opened = self.pages.open(crate::page::Page::host(body)).is_ok();
        self.load_active_input();
        opened
    }

    /// Open a page a plugin asked for.
    pub fn open_plugin_page(&mut self, page: crate::page::Page) -> bool {
        self.save_active_input();
        let opened = self.pages.open(page).is_ok();
        self.load_active_input();
        opened
    }

    pub fn activate_page(&mut self, index: usize) -> bool {
        self.save_active_input();
        let switched = self.pages.activate(index);
        self.load_active_input();
        switched
    }

    /// Back to the search box, leaving pages open.
    pub fn go_home(&mut self) -> bool {
        if self.pages.is_home() {
            return false;
        }
        self.save_active_input();
        self.pages.activate_home();
        self.load_active_input();
        true
    }

    /// Close the active page. Falls back to home.
    pub fn close_active_page(&mut self) -> bool {
        self.save_active_input();
        let closed = self.pages.close_active();
        if closed {
            self.load_active_input();
        }
        closed
    }

    /// Selected row on the settings page. Stored on the page, so leaving and
    /// returning keeps the cursor where it was.
    pub fn settings_selection(&self) -> usize {
        self.pages.active().state.selection
    }

    pub fn move_settings_selection(&mut self, delta: i32, rows: usize) {
        if rows == 0 {
            return;
        }
        let current = self.pages.active().state.selection;
        let next = (current as i32 + delta).clamp(0, rows as i32 - 1) as usize;
        self.pages.active_mut().state.selection = next;
    }

    pub fn active_body(&self) -> &crate::page::PageBody {
        &self.pages.active().body
    }

    /// The launcher's search text.
    ///
    /// While a plugin page owns the input, `input` belongs to that page. The
    /// search box must keep showing what the user searched, or going back to
    /// home would look like the query was thrown away.
    pub fn search_text(&self) -> &str {
        if self.page_owns_input() {
            &self.pages.pages()[0].state.input
        } else {
            &self.input
        }
    }

    /// Does the active page draw its own input area?
    pub fn page_owns_input(&self) -> bool {
        self.pages.active().owns_input()
    }

    pub fn is_home(&self) -> bool {
        self.pages.is_home()
    }

    /// Pages shown in the strip, i.e. everything except home.
    pub fn strip_pages(&self) -> &[crate::page::Page] {
        self.pages.open_pages()
    }

    pub fn active_strip_slot(&self) -> Option<usize> {
        let index = self.pages.active_index();
        index.checked_sub(1)
    }

    pub fn push_char(&mut self, ch: char) {
        self.input.push(ch);
    }

    pub fn backspace(&mut self) {
        self.input.pop();
    }

    /// Close one layer. Returns true when the caller should hide the window.
    ///
    /// Order matters: the detail pane is the innermost layer, so Escape has to
    /// close it before touching the query.
    pub fn escape(&mut self) -> bool {
        // The switcher is the outermost overlay: it closes first.
        if self.close_switcher() {
            return false;
        }
        // Leaving a page is one layer, like closing the detail pane: the page
        // stays open, the search box comes back.
        if self.go_home() {
            return false;
        }
        if self.close_detail() {
            return false;
        }
        if self.input.is_empty() {
            return true;
        }
        self.input.clear();
        self.results.clear();
        self.selected = 0;
        self.scroll = 0;
        false
    }

    pub fn move_selection(&mut self, delta: i32) {
        if self.results.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.results.len() - 1;
        let next = self.selected as i32 + delta;
        self.selected = next.clamp(0, last as i32) as usize;
        self.ensure_visible();
    }

    fn ensure_visible(&mut self) {
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + WINDOW_ROWS {
            self.scroll = self.selected + 1 - WINDOW_ROWS;
        }
    }

    /// Rows to draw, already sliced to the viewport.
    pub fn visible(&self) -> &[LauncherItem] {
        let start = self.scroll.min(self.results.len());
        let end = (start + WINDOW_ROWS).min(self.results.len());
        &self.results[start..end]
    }

    pub fn selected_item(&self) -> Option<&LauncherItem> {
        self.results.get(self.selected)
    }

    /// The action Enter would run right now.
    pub fn primary_action(&self) -> Option<ActionKind> {
        self.selected_item()
            .and_then(|item| item.primary_action())
            .map(|action| action.kind)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_protocol::Action;

    fn items(n: usize) -> Vec<LauncherItem> {
        (0..n)
            .map(|i| LauncherItem::new(i as u64, format!("item {i}")))
            .collect()
    }

    fn state_with(n: usize) -> LauncherState {
        let mut s = LauncherState::default();
        s.apply(QueryResult {
            items: items(n),
            took_us: 12,
            truncated: false,
        });
        s
    }

    #[test]
    fn selection_clamps_at_both_ends() {
        let mut s = state_with(3);
        s.move_selection(-1);
        assert_eq!(s.selected, 0);
        s.move_selection(10);
        assert_eq!(s.selected, 2);
    }

    #[test]
    fn scroll_follows_selection_past_the_viewport() {
        let mut s = state_with(WINDOW_ROWS * 2);
        s.move_selection(WINDOW_ROWS as i32 + 1);
        assert_eq!(s.selected, WINDOW_ROWS + 1);
        assert_eq!(s.scroll, 2);
        assert_eq!(s.visible().len(), WINDOW_ROWS);
    }

    #[test]
    fn reset_clears_everything() {
        let mut s = state_with(5);
        s.push_char('x');
        s.move_selection(3);
        s.reset();
        assert!(s.input.is_empty());
        assert!(s.results.is_empty());
        assert_eq!(s.selected, 0);
        assert_eq!(s.scroll, 0);
        assert_eq!(s.took_us, 0);
        assert!(!s.composing);
    }

    #[test]
    fn escape_closes_detail_before_the_query() {
        use flint_protocol::Detail;
        let mut s = LauncherState::default();
        s.push_char('a');
        s.open_detail(Detail::new("x"));

        assert!(
            !s.escape(),
            "closing the detail must not dismiss the window"
        );
        assert!(!s.detail_open());
        assert_eq!(s.input, "a", "the query survives closing the detail");

        assert!(!s.escape(), "the next escape clears the query");
        assert!(s.input.is_empty());
        assert!(s.escape(), "the last escape dismisses");
    }

    #[test]
    fn a_new_result_set_drops_a_stale_detail() {
        use flint_protocol::Detail;
        let mut s = LauncherState::default();
        s.open_detail(Detail::new("stale"));
        s.apply(QueryResult {
            items: items(2),
            took_us: 0,
            truncated: false,
        });
        assert!(
            !s.detail_open(),
            "a detail belongs to the row that produced it"
        );
    }

    #[test]
    fn reset_closes_the_detail() {
        use flint_protocol::Detail;
        let mut s = LauncherState::default();
        s.open_detail(Detail::new("x"));
        s.reset();
        assert!(!s.detail_open());
    }

    #[test]
    fn composing_text_does_not_query() {
        let mut s = LauncherState::default();
        s.push_char('n');
        s.composing = true;
        assert!(s.query().is_none());
        s.composing = false;
        assert!(s.query().is_some());
    }

    #[test]
    fn escape_clears_then_dismisses() {
        let mut s = state_with(3);
        s.push_char('a');
        assert!(!s.escape(), "first escape clears the query");
        assert!(s.input.is_empty() && s.results.is_empty());
        assert!(s.escape(), "second escape asks the shell to hide");
    }

    #[test]
    fn appearance_toggles_between_the_two_themes() {
        let mut s = LauncherState::default();
        assert_eq!(s.theme().appearance, Appearance::Dark);
        s.toggle_appearance();
        assert_eq!(s.theme().appearance, Appearance::Light);
    }

    #[test]
    fn primary_action_follows_selection() {
        let mut s = LauncherState::default();
        let mut item = LauncherItem::new(1, "x");
        item.actions
            .push(Action::primary("open", "Open", ActionKind::Open));
        s.apply(QueryResult {
            items: vec![item],
            took_us: 0,
            truncated: false,
        });
        assert_eq!(s.primary_action(), Some(ActionKind::Open));
    }
}
