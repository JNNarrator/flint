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
    /// Which settings row is selected, when the settings page is open.
    ///
    /// The rows themselves are derived from live state at render time - the
    /// autostart row must reflect the OS, not a cached boolean.
    pub settings: Option<usize>,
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
            settings: None,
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
        self.settings = None;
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

    pub fn open_settings(&mut self) {
        self.settings = Some(0);
    }

    pub fn close_settings(&mut self) -> bool {
        self.settings.take().is_some()
    }

    pub fn settings_open(&self) -> bool {
        self.settings.is_some()
    }

    /// Move the settings selection, clamped to `rows`.
    pub fn move_settings(&mut self, delta: i32, rows: usize) {
        let Some(selected) = self.settings else {
            return;
        };
        if rows == 0 {
            self.settings = Some(0);
            return;
        }
        let next = selected as i32 + delta;
        self.settings = Some(next.clamp(0, rows as i32 - 1) as usize);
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
        // Settings is a modal layer: it closes before the detail pane, the
        // query and the window.
        if self.close_settings() {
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
