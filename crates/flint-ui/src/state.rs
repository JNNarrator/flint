//! Framework-agnostic view state for the launcher window.
//!
//! The shell should contain layout and drawing only: selection, filtering,
//! keyboard handling and "what is visible in the list" all live here, so the
//! behaviour survives a change of UI toolkit and can be unit-tested headlessly.

use flint_protocol::{Action, ActionKind, Detail, LauncherItem, Query, QueryResult};

use crate::theme::{Appearance, GlassMode, Theme};

/// How many rows fit on screen at once. The list renders this many regardless
/// of how many results the engine returned.
pub const WINDOW_ROWS: usize = 9;

#[derive(Debug)]
pub struct LauncherState {
    pub input: String,
    pub results: Vec<LauncherItem>,
    pub selected: usize,
    pub appearance: Appearance,
    pub glass: GlassMode,
    /// Mirrors the macOS "reduce transparency" accessibility setting. When set,
    /// glass is forced to solid regardless of `glass`.
    pub reduce_transparency: bool,
    pub took_us: u64,
    /// Which keystroke the current input represents.
    ///
    /// Queries run off the UI thread, so an answer can arrive after the user
    /// has typed again. Each submission carries the generation it was asked
    /// for; a result tagged with an older one is dropped instead of replacing
    /// the list under the user's fingers.
    pub generation: u64,
    /// The generation the results on screen came from.
    pub results_generation: u64,
    /// A query for the current generation is still being answered.
    ///
    /// Enter is ignored while this is set: the visible row may already belong
    /// to the previous keystroke, and opening the wrong thing is worse than
    /// asking the user to press Enter again.
    pub query_in_flight: bool,
    /// True while the input method is composing (pinyin). Search must not run
    /// on composing text, or every keystroke reorders the list under the user.
    pub composing: bool,
    /// The second-level page, when one is open. A single optional page is
    /// enough for a launcher: the list stays visible beside it, so there is
    /// never more than one pane deep.
    pub detail: Option<Detail>,
    /// The action panel for the selected row, when it is open.
    pub actions_open: bool,
    /// Selected action inside that panel.
    pub action_selected: usize,
    /// Selected row in the window switcher, when it is open.
    pub switcher: Option<usize>,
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
            appearance: Appearance::Dark,
            glass: GlassMode::Frosted,
            reduce_transparency: false,
            took_us: 0,
            generation: 0,
            results_generation: 0,
            query_in_flight: false,
            composing: false,
            detail: None,
            actions_open: false,
            action_selected: 0,
            switcher: None,
            notice: None,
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

    /// Start a new generation and return the query it stands for.
    ///
    /// Returns `None` when the engine must not be bothered (empty input, or an
    /// IME composition in progress). The generation is bumped either way: an
    /// answer still in flight belongs to text that is no longer on screen.
    pub fn begin_query(&mut self) -> Option<Query> {
        self.generation = self.generation.wrapping_add(1);
        if self.composing || self.input.trim().is_empty() {
            self.query_in_flight = false;
            return None;
        }
        self.query_in_flight = true;
        Some(Query {
            text: self.input.clone(),
            generation: self.generation,
        })
    }

    /// Throw away whatever is in flight and mark the current list as current.
    ///
    /// Called when the list is rebuilt from something other than a query
    /// (recents on an empty box, a page switch, a reset).
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.query_in_flight = false;
        self.results_generation = self.generation;
    }

    /// Take an answer. Stale generations are dropped, not shown.
    pub fn apply_for(&mut self, generation: u64, result: QueryResult) -> bool {
        if generation != self.generation {
            return false;
        }
        self.results_generation = generation;
        self.query_in_flight = false;
        self.took_us = result.took_us;
        self.results = result.items;
        self.selected = 0;
        // A detail belongs to the row that produced it; once the result set
        // changes, keeping it open would show stale information.
        self.detail = None;
        self.actions_open = false;
        self.action_selected = 0;
        true
    }

    /// Apply an answer that is known to belong to the current generation.
    pub fn apply(&mut self, result: QueryResult) {
        let generation = self.generation;
        self.apply_for(generation, result);
    }

    /// Whether Enter may act on the row that is on screen.
    pub fn can_activate(&self) -> bool {
        !self.query_in_flight
    }

    /// Clear everything. Called when the window hides, so the next invocation
    /// starts from a blank query instead of whatever was typed last time.
    pub fn reset(&mut self) {
        // Anything still in flight belongs to a session that is over.
        self.invalidate();
        self.input.clear();
        self.results.clear();
        self.selected = 0;
        self.took_us = 0;
        self.composing = false;
        self.detail = None;
        self.actions_open = false;
        self.action_selected = 0;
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
    pub fn search_text(&self) -> &str {
        &self.input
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
        // The action panel sits over the selected row, so it is the
        // innermost layer.
        if self.close_actions() {
            return false;
        }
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
        self.invalidate();
        self.input.clear();
        self.results.clear();
        self.selected = 0;
        false
    }

    pub fn move_selection(&mut self, delta: i32) {
        self.actions_open = false;
        self.action_selected = 0;
        if self.results.is_empty() {
            self.selected = 0;
            return;
        }
        let last = self.results.len() - 1;
        let next = self.selected as i32 + delta;
        self.selected = next.clamp(0, last as i32) as usize;
    }

    /// Every action the selected row offers, primary first.
    pub fn actions(&self) -> &[Action] {
        self.selected_item()
            .map(|item| item.actions.as_slice())
            .unwrap_or(&[])
    }

    /// Open the action panel for the selected row. Returns whether it opened:
    /// a row with no actions has nothing to show.
    pub fn toggle_actions(&mut self) -> bool {
        if self.actions_open {
            self.close_actions();
            return false;
        }
        if self.actions().is_empty() {
            return false;
        }
        self.actions_open = true;
        self.action_selected = 0;
        true
    }

    pub fn close_actions(&mut self) -> bool {
        let was_open = self.actions_open;
        self.actions_open = false;
        self.action_selected = 0;
        was_open
    }

    /// Move the panel's highlight, wrapping at both ends.
    pub fn move_action(&mut self, delta: i32) {
        let count = self.actions().len();
        if count == 0 {
            self.action_selected = 0;
            return;
        }
        let next = self.action_selected as i32 + delta;
        self.action_selected = next.rem_euclid(count as i32) as usize;
    }

    pub fn selected_action(&self) -> Option<&Action> {
        self.actions().get(self.action_selected)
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
    fn selection_moves_past_the_viewport() {
        // The kit List owns scrolling now; the state only clamps the index.
        let mut s = state_with(WINDOW_ROWS * 2);
        s.move_selection(WINDOW_ROWS as i32 + 1);
        assert_eq!(s.selected, WINDOW_ROWS + 1);
        assert_eq!(
            s.selected_item().map(|item| item.title.clone()),
            Some(format!("item {}", WINDOW_ROWS + 1))
        );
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
        assert!(s.begin_query().is_none());
        s.composing = false;
        assert!(s.begin_query().is_some());
    }

    #[test]
    fn an_answer_from_an_older_generation_is_dropped() {
        let mut s = LauncherState::default();
        s.push_char('c');
        let first = s.begin_query().expect("a query");
        s.push_char('h');
        let second = s.begin_query().expect("a query");

        let mut stale = QueryResult {
            items: items(1),
            took_us: 1,
            truncated: false,
        };
        stale.items[0].title = "stale".into();
        assert!(!s.apply_for(first.generation, stale), "older text");
        assert!(s.results.is_empty());
        assert!(s.query_in_flight, "the newer query is still owed an answer");

        let fresh = QueryResult {
            items: items(2),
            took_us: 2,
            truncated: false,
        };
        assert!(s.apply_for(second.generation, fresh));
        assert_eq!(s.results.len(), 2);
        assert!(!s.query_in_flight);
        assert_eq!(s.results_generation, second.generation);
    }

    #[test]
    fn enter_waits_for_the_query_it_would_act_on() {
        let mut s = LauncherState::default();
        s.push_char('c');
        s.begin_query();
        assert!(
            !s.can_activate(),
            "the list still shows the previous keystroke"
        );

        s.apply_for(s.generation, QueryResult::default());
        assert!(s.can_activate());
    }

    #[test]
    fn invalidating_clears_what_is_in_flight() {
        let mut s = LauncherState::default();
        s.push_char('c');
        s.begin_query();
        assert!(s.query_in_flight);
        s.invalidate();
        assert!(!s.query_in_flight);
        assert_eq!(s.results_generation, s.generation);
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

    fn item_with_actions() -> LauncherItem {
        let mut item = LauncherItem::new(1, "x");
        item.actions
            .push(Action::primary("open", "Open", ActionKind::Open));
        item.actions
            .push(Action::secondary("reveal", "Reveal", ActionKind::Reveal));
        item
    }

    #[test]
    fn the_action_panel_opens_only_when_the_row_has_actions() {
        let mut s = LauncherState::default();
        assert!(!s.toggle_actions(), "no row, no panel");

        s.apply(QueryResult {
            items: vec![LauncherItem::new(1, "no actions")],
            took_us: 0,
            truncated: false,
        });
        assert!(!s.toggle_actions());

        s.apply(QueryResult {
            items: vec![item_with_actions()],
            took_us: 0,
            truncated: false,
        });
        assert!(s.toggle_actions());
        assert!(s.actions_open);
        assert!(!s.toggle_actions(), "the same key closes it");
        assert!(!s.actions_open);
    }

    #[test]
    fn action_selection_wraps_and_escape_closes_the_panel_first() {
        let mut s = LauncherState::default();
        s.apply(QueryResult {
            items: vec![item_with_actions()],
            took_us: 0,
            truncated: false,
        });
        s.push_char('x');
        s.toggle_actions();

        s.move_action(-1);
        assert_eq!(s.action_selected, 1, "moving up from the first wraps");
        s.move_action(1);
        assert_eq!(s.action_selected, 0);

        assert!(!s.escape(), "the first escape closes the panel only");
        assert!(!s.actions_open);
        assert_eq!(s.input, "x", "the query survives");
    }

    #[test]
    fn changing_the_result_set_closes_a_stale_action_panel() {
        let mut s = LauncherState::default();
        s.apply(QueryResult {
            items: vec![item_with_actions()],
            took_us: 0,
            truncated: false,
        });
        s.toggle_actions();
        s.apply(QueryResult {
            items: items(2),
            took_us: 0,
            truncated: false,
        });
        assert!(!s.actions_open, "the panel belongs to the old row");
    }
}
