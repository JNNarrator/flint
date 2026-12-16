//! A single-line-and-up text editor as pure logic, no UI.
//!
//! Every text surface the host owns - a detached plugin window's document
//! editor, a plugin page's input, the launcher's query box - is the same
//! problem: text, a caret, a selection, and the keyboard grammar that edits
//! them. Implementing that grammar once here means a plugin gets Zed's
//! editing behavior wherever the host draws it a text field, and the
//! behaviors stay consistent across all of them.
//!
//! The model is UI-free on purpose: no gpui types, no rendering facts, no
//! window. The view layer measures pixels and maps them to offsets; the
//! model owns everything from the offset inward.

/// The indent unit, matching the formatter's output and the Tab key.
const INDENT: &str = "  ";

/// The pairs Zed's editor auto-closes: the opener typed alone becomes a
/// pair with the caret inside; the closer typed next to its own twin steps
/// over it.
const PAIRS: &[(char, char)] = &[('{', '}'), ('[', ']'), ('(', ')'), ('"', '"'), ('\'', '\'')];

/// The debouncer the host view drives; the model itself is synchronous.
pub const DEBOUNCE_HINT_MS: u64 = 80;

/// One editor: text plus caret plus selection, and the keyboard grammar.
///
/// Offsets count characters, never bytes - the model must survive Chinese
/// keys and values, where slicing by byte would panic. Selection is one
/// fact: select-all and a drag or shift-arrow range both collapse through
/// the same delete-first path, so `⌘A` then Del empties the document and
/// typing over a drag replaces it.
pub struct EditorModel {
    text: String,
    caret: usize,
    /// Whole-text selection, until the next edit or motion.
    select_all: bool,
    /// One end of a range selection; the caret is the other.
    anchor: Option<usize>,
    /// The column a run of up/down presses is aiming at. A short line in
    /// between clamps the caret but must not erase where the user was
    /// heading - the goal column, as every real editor calls it.
    goal_column: Option<usize>,
    /// Saved states before each edit, newest last.
    undo_stack: Vec<Snapshot>,
    /// States undone and waiting to be redone.
    redo_stack: Vec<Snapshot>,
    /// Which kind of edit the top undo snapshot belongs to. Consecutive
    /// edits of the same kind merge into one step until a motion breaks it.
    undo_group: Option<UndoGroup>,
}

/// How consecutive edits are grouped into one undo step.
#[derive(Clone, Copy, PartialEq, Eq)]
enum UndoGroup {
    Typing,
    Deleting,
}

/// One saved editor state for undo/redo.
struct Snapshot {
    text: String,
    caret: usize,
    select_all: bool,
    anchor: Option<usize>,
}

/// Most undo steps kept. Enough for a long edit, bounded so a huge document
/// does not multiply itself without limit.
const UNDO_LIMIT: usize = 200;
/// Byte budget for all undo snapshots together.
const UNDO_BYTE_LIMIT: usize = 8 * 1024 * 1024;

impl EditorModel {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            caret: 0,
            select_all: false,
            anchor: None,
            goal_column: None,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            undo_group: None,
        }
    }

    // --- undo / redo ------------------------------------------------------

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            text: self.text.clone(),
            caret: self.caret,
            select_all: self.select_all,
            anchor: self.anchor,
        }
    }

    /// Record `before` as an undo step unless the edit changed nothing or
    /// continues the same run of typing or deleting.
    fn record_edit(&mut self, before: Snapshot, group: Option<UndoGroup>) {
        if self.text == before.text {
            self.undo_group = None;
            return;
        }
        self.redo_stack.clear();
        if group.is_some() && self.undo_group == group {
            // Same burst as the top snapshot: keep the earlier state, so one
            // undo takes the whole run back instead of one character.
            return;
        }
        self.undo_stack.push(before);
        while self.undo_stack.len() > 1
            && (self.undo_stack.len() > UNDO_LIMIT
                || self.undo_stack.iter().map(|s| s.text.len()).sum::<usize>() > UNDO_BYTE_LIMIT)
        {
            self.undo_stack.remove(0);
        }
        self.undo_group = group;
    }

    /// Undo the last edit. False when there is nothing to undo.
    pub fn undo(&mut self) -> bool {
        let Some(previous) = self.undo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.redo_stack.push(current);
        self.restore(previous);
        true
    }

    /// Redo the last undone edit. False when there is nothing to redo.
    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        let current = self.snapshot();
        self.undo_stack.push(current);
        self.restore(next);
        true
    }

    fn restore(&mut self, snapshot: Snapshot) {
        self.text = snapshot.text;
        self.caret = snapshot.caret;
        self.select_all = snapshot.select_all;
        self.anchor = snapshot.anchor;
        self.goal_column = None;
        self.undo_group = None;
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    /// The caret's column within its line.
    pub fn column(&self) -> usize {
        self.caret - self.line_start()
    }

    /// Whether the whole text is selected (the `⌘A` state).
    pub fn is_select_all(&self) -> bool {
        self.select_all
    }

    /// The active selection as (start, end), if there is one. A click
    /// parks the anchor on the caret for a drag that may never come; that
    /// empty range is no selection, or every edit after a click would
    /// collapse through it and be swallowed.
    pub fn selection_range(&self) -> Option<(usize, usize)> {
        if self.select_all {
            return Some((0, self.text.chars().count()));
        }
        self.anchor
            .filter(|a| *a != self.caret)
            .map(|a| (a.min(self.caret), a.max(self.caret)))
    }

    /// The text a copy would put on the clipboard: the selection, or
    /// (with nothing selected) the whole document.
    pub fn copy_text(&self) -> String {
        match self.selection_range() {
            Some((lo, hi)) => self.slice(lo, hi),
            None => self.text.clone(),
        }
    }

    /// `⌘X`: the selection, or with nothing selected the whole current
    /// line including its newline - the TextEdit convention.
    pub fn cut_text(&mut self) -> String {
        let before = self.snapshot();
        let cut = self.cut_text_inner();
        self.record_edit(before, None);
        cut
    }

    fn cut_text_inner(&mut self) -> String {
        if let Some((lo, hi)) = self.selection_range() {
            let cut = self.slice(lo, hi);
            self.delete_selection();
            return cut;
        }
        let len = self.text.chars().count();
        let ls = self.line_start();
        let line_end = self.line_end();
        let cut_end = if line_end < len { line_end + 1 } else { len };
        let line: String = self.slice(ls, cut_end);
        let chars: Vec<char> = self.text.chars().collect();
        self.text =
            chars[..ls].iter().collect::<String>() + &chars[cut_end..].iter().collect::<String>();
        self.caret = ls;
        self.select_all = false;
        self.anchor = None;
        line
    }

    /// Replace the whole text (a format, a file load) and park the caret
    /// at the end, which is what the user just received and now reads.
    pub fn set_text(&mut self, text: impl Into<String>) {
        let before = self.snapshot();
        self.text = text.into();
        self.caret = self.text.chars().count();
        self.select_all = false;
        self.anchor = None;
        self.record_edit(before, None);
    }

    /// `⌘A`: everything selected until the next edit or motion. The
    /// caret head sits at the selection's end, where every real editor
    /// parks it - hiding the caret during select-all reads as the editor
    /// having lost it.
    pub fn select_all(&mut self) {
        self.select_all = true;
        self.anchor = None;
        self.caret = self.text.chars().count();
        self.goal_column = None;
        self.undo_group = None;
    }

    /// A mouse-down at a document offset: the caret moves there and a
    /// drag may extend from it.
    pub fn click(&mut self, offset: usize) {
        let len = self.text.chars().count();
        self.caret = offset.min(len);
        self.select_all = false;
        self.anchor = Some(self.caret);
        self.goal_column = None;
        self.undo_group = None;
    }

    /// A drag: the caret follows the pointer, the anchor stays put, and
    /// the range between them is the selection.
    pub fn drag(&mut self, offset: usize) {
        let len = self.text.chars().count();
        self.caret = offset.min(len);
        self.goal_column = None;
        self.undo_group = None;
    }

    /// Paste: replace the selection (or insert at the caret) with the text.
    pub fn paste(&mut self, contents: &str) {
        let before = self.snapshot();
        self.delete_selection();
        self.insert_raw_inner(contents);
        self.record_edit(before, None);
    }

    /// Enter, with Zed's auto-indent. Three rules:
    /// 1. The new line inherits the current line's leading whitespace.
    /// 2. One extra level after a block opener (`{`, `[`) or a JSON colon.
    /// 3. Enter between an opener and its matching closer spreads them over
    ///    three lines, the closer at the outer indent and the caret in the
    ///    middle: `{|}` becomes `{`, `  |`, `}`.
    pub fn newline(&mut self) {
        let before = self.snapshot();
        self.newline_inner();
        self.record_edit(before, None);
    }

    fn newline_inner(&mut self) {
        self.delete_selection();
        let chars: Vec<char> = self.text.chars().collect();
        let ws = self.leading_whitespace();
        let before = if self.caret > 0 {
            Some(chars[self.caret - 1])
        } else {
            None
        };
        let after = chars.get(self.caret).copied();

        let opens_block = |c: Option<char>| matches!(c, Some('{') | Some('['));
        let closer_for = |c: char| match c {
            '{' => '}',
            '[' => ']',
            _ => ' ',
        };

        if let (Some(b), Some(a)) = (before, after)
            && opens_block(Some(b))
            && a == closer_for(b)
        {
            // Rule 3: the closer drops to its own line at the outer indent.
            let inner = format!("{ws}{INDENT}");
            self.splice(self.caret, self.caret, &format!("\n{inner}\n{ws}"));
            self.caret += 1 + inner.chars().count();
            return;
        }

        // Rules 1 and 2: inherit, plus one level after a block opener or a
        // JSON colon (`"key": |` starts the value one level deeper).
        let extra = if opens_block(before) || before == Some(':') {
            INDENT
        } else {
            ""
        };
        let insert = format!("\n{ws}{extra}");
        let at = self.caret;
        self.splice(at, at, &insert);
        self.caret = at + insert.chars().count();
    }

    /// One typed character through Zed's rules: auto-close a pair, step
    /// over a twin closer, auto-outdent a closer that starts a line, or
    /// insert plain.
    pub fn type_char(&mut self, ch: char) {
        let before = self.snapshot();
        self.type_char_inner(ch);
        self.record_edit(before, Some(UndoGroup::Typing));
    }

    fn type_char_inner(&mut self, ch: char) {
        self.delete_selection();
        let chars: Vec<char> = self.text.chars().collect();
        let next = chars.get(self.caret).copied();

        // The closer typed next to its own twin steps over it instead of
        // doubling it - Zed's "type over the closing bracket". The quote
        // does the same, which is what closing a string feels like.
        if let Some((_, close)) = PAIRS.iter().find(|(_, c)| *c == ch)
            && next == Some(*close)
        {
            self.caret += 1;
            return;
        }

        // An opener auto-closes: the pair lands with the caret inside. A
        // quote in front of a word character does not pair - typing the
        // closing quote of `"key|` must close the string, not nest a new
        // one.
        if let Some((open, close)) = PAIRS.iter().find(|(o, _)| *o == ch) {
            let word_next = ch == '"' && next.is_some_and(|c| c.is_alphanumeric());
            if !word_next {
                self.splice(self.caret, self.caret, &format!("{open}{close}"));
                self.caret += 1;
                return;
            }
        }

        // A closer that starts a line closes the level too: the line sheds
        // one indent unit as the bracket lands. Zed's auto-outdent, the
        // reason a typed `}` arrives at the same column as its opener.
        if matches!(ch, '}' | ']' | ')') && self.outdent_one_level() {
            self.splice(self.caret, self.caret, &ch.to_string());
            self.caret += 1;
            return;
        }

        self.splice(self.caret, self.caret, &ch.to_string());
        self.caret += 1;
    }

    /// Insert text verbatim (an IME commit, a paste body): over a
    /// selection it replaces, otherwise it inserts at the caret.
    pub fn insert_raw(&mut self, text: &str) {
        let before = self.snapshot();
        self.insert_raw_inner(text);
        self.record_edit(before, Some(UndoGroup::Typing));
    }

    fn insert_raw_inner(&mut self, text: &str) {
        self.delete_selection();
        let at = self.caret;
        self.splice(at, at, text);
        self.caret = at + text.chars().count();
    }

    /// Backspace: the selection, or an empty pair (both halves), or the
    /// character before the caret.
    pub fn backspace(&mut self) {
        let before = self.snapshot();
        self.backspace_inner();
        self.record_edit(before, Some(UndoGroup::Deleting));
    }

    fn backspace_inner(&mut self) {
        if self.delete_selection() {
            return;
        }
        if self.caret == 0 {
            return;
        }
        // Zed collapses an empty pair: backspace between `{}` deletes both.
        let chars: Vec<char> = self.text.chars().collect();
        let before = chars.get(self.caret - 1).copied();
        let after = chars.get(self.caret).copied();
        let empty_pair = matches!((before, after), (Some('{'), Some('}')))
            || matches!((before, after), (Some('['), Some(']')))
            || matches!((before, after), (Some('('), Some(')')))
            || matches!((before, after), (Some('"'), Some('"')))
            || matches!((before, after), (Some('\''), Some('\'')));
        if empty_pair {
            self.splice(self.caret - 1, self.caret + 1, "");
            self.caret -= 1;
            return;
        }
        self.splice(self.caret - 1, self.caret, "");
        self.caret -= 1;
    }

    /// Forward delete: the selection, or the character after the caret.
    pub fn delete_forward(&mut self) {
        let before = self.snapshot();
        self.delete_forward_inner();
        self.record_edit(before, Some(UndoGroup::Deleting));
    }

    fn delete_forward_inner(&mut self) {
        if self.delete_selection() {
            return;
        }
        let len = self.text.chars().count();
        if self.caret < len {
            self.splice(self.caret, self.caret + 1, "");
        }
    }

    /// Tab: two spaces, replacing the selection - JSON never uses literal
    /// tabs, and a hard tab in a monospace column misaligns every row.
    pub fn indent(&mut self) {
        let before = self.snapshot();
        self.delete_selection();
        self.insert_raw_inner(INDENT);
        self.record_edit(before, None);
    }

    /// Left, possibly extending the selection.
    pub fn move_left(&mut self, extend: bool) {
        self.motion(self.caret.saturating_sub(1), extend);
    }

    pub fn move_right(&mut self, extend: bool) {
        self.motion((self.caret + 1).min(self.text.chars().count()), extend);
    }

    /// Up: the previous line, same column, clamped to its length. The
    /// column is the goal column, so a run of presses remembers where it
    /// was heading across shorter lines.
    pub fn move_up(&mut self, extend: bool) {
        let ls = self.line_start();
        let goal = self.goal_column.unwrap_or_else(|| self.caret - ls);
        self.goal_column = Some(goal);
        if ls == 0 {
            self.apply_motion(0, extend);
            return;
        }
        let prev_start = self.prev_line_start(ls);
        let prev_len = self.line_len_at(prev_start);
        self.apply_motion(prev_start + goal.min(prev_len), extend);
    }

    /// Down: the next line, same column, clamped to its length - the
    /// goal column again, so short lines do not erase the heading.
    pub fn move_down(&mut self, extend: bool) {
        let ls = self.line_start();
        let le = self.line_end();
        let len = self.text.chars().count();
        let goal = self.goal_column.unwrap_or_else(|| self.caret - ls);
        self.goal_column = Some(goal);
        if le >= len {
            self.apply_motion(len, extend);
            return;
        }
        let next_start = le + 1;
        let next_len = self.line_len_at(next_start);
        self.apply_motion(next_start + goal.min(next_len), extend);
    }

    /// One word left: past the whitespace, then past the word.
    pub fn move_word_left(&mut self, extend: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.caret;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        self.motion(i, extend);
    }

    /// One word right: past the whitespace, then the word.
    pub fn move_word_right(&mut self, extend: bool) {
        let chars: Vec<char> = self.text.chars().collect();
        let mut i = self.caret;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        self.motion(i, extend);
    }

    /// Line start (`⌘←` on macOS, Home on Windows).
    pub fn move_line_start(&mut self, extend: bool) {
        self.motion(self.line_start(), extend);
    }

    /// Line end (`⌘→` on macOS, End on Windows).
    pub fn move_line_end(&mut self, extend: bool) {
        self.motion(self.line_end(), extend);
    }

    /// Document start (`⌘↑` on macOS, Ctrl+Home on Windows).
    pub fn move_doc_start(&mut self, extend: bool) {
        self.motion(0, extend);
    }

    /// Document end (`⌘↓` on macOS, Ctrl+End on Windows).
    pub fn move_doc_end(&mut self, extend: bool) {
        self.motion(self.text.chars().count(), extend);
    }

    // --- internals --------------------------------------------------------

    /// A caret motion: with `extend`, the anchor holds and the range
    /// between it and the new caret becomes the selection; without, any
    /// selection collapses. Everything except the vertical moves forgets
    /// the goal column.
    fn motion(&mut self, to: usize, extend: bool) {
        self.goal_column = None;
        self.apply_motion(to, extend);
    }

    fn apply_motion(&mut self, to: usize, extend: bool) {
        self.undo_group = None;
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.caret);
            }
        } else {
            self.anchor = None;
            self.select_all = false;
        }
        self.caret = to;
    }

    /// Delete the active selection and park the caret at its start. Every
    /// edit collapses through here first: an editor where `⌘A` then Del
    /// keeps the text is not an editor.
    fn delete_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.selection_range() else {
            // A click parks the anchor on the caret for a drag that may
            // never come; an edit is the proof it never did. Leave the
            // anchor parked and the caret's next move turns it into a
            // phantom range the following keystroke deletes.
            self.anchor = None;
            return false;
        };
        self.splice(lo, hi, "");
        self.caret = lo;
        self.select_all = false;
        self.anchor = None;
        true
    }

    /// The current line's leading whitespace.
    fn leading_whitespace(&self) -> String {
        self.slice(self.line_start(), self.caret)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .collect()
    }

    /// If the caret sits on a whitespace-only line with an indent unit to
    /// shed, shed it and report that the caller's character takes its
    /// place. This is what lands a typed `}` at its opener's column.
    fn outdent_one_level(&mut self) -> bool {
        let chars: Vec<char> = self.text.chars().collect();
        let ls = self.line_start();
        let before = &chars[ls..self.caret];
        let rest_blank = chars[self.caret..]
            .iter()
            .take_while(|c| **c != '\n')
            .all(|c| matches!(c, ' ' | '\t'));
        let ws_only = before.iter().all(|c| matches!(c, ' ' | '\t'));
        let has_unit =
            before.len() >= 2 && before[before.len() - 2] == ' ' && before[before.len() - 1] == ' ';
        if !(ws_only && has_unit && rest_blank) {
            return false;
        }
        self.splice(self.caret - 2, self.caret, "");
        self.caret -= 2;
        true
    }

    /// The character offset where the caret's line starts.
    fn line_start(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        chars[..self.caret]
            .iter()
            .rposition(|c| *c == '\n')
            .map_or(0, |i| i + 1)
    }

    /// The character offset where the caret's line ends (before the `\n`).
    fn line_end(&self) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        chars[self.caret..]
            .iter()
            .position(|c| *c == '\n')
            .map(|i| self.caret + i)
            .unwrap_or(chars.len())
    }

    /// The start of the line before the one at `this_line_start`.
    fn prev_line_start(&self, this_line_start: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        chars[..this_line_start.saturating_sub(1)]
            .iter()
            .rposition(|c| *c == '\n')
            .map(|i| i + 1)
            .unwrap_or(0)
    }

    /// How many characters the line starting at `start` holds.
    fn line_len_at(&self, start: usize) -> usize {
        let chars: Vec<char> = self.text.chars().collect();
        chars[start..]
            .iter()
            .position(|c| *c == '\n')
            .unwrap_or(chars.len() - start)
    }

    /// The model's splice primitive: replace `lo..hi` (char offsets) with
    /// `insert`.
    fn splice(&mut self, lo: usize, hi: usize, insert: &str) {
        let chars: Vec<char> = self.text.chars().collect();
        let head: String = chars[..lo].iter().collect();
        let tail: String = chars[hi..].iter().collect();
        self.text = format!("{head}{insert}{tail}");
    }

    fn slice(&self, lo: usize, hi: usize) -> String {
        self.text
            .chars()
            .skip(lo)
            .take(hi.saturating_sub(lo))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_inherits_the_current_indent() {
        let mut editor = EditorModel::new("  \"a\": 1");
        editor.click(8);
        editor.newline();
        assert_eq!(editor.text(), "  \"a\": 1\n  ");
        assert_eq!(editor.caret(), 11);
    }

    #[test]
    fn newline_after_an_opener_adds_a_level() {
        let mut editor = EditorModel::new("  {");
        editor.click(3);
        editor.newline();
        assert_eq!(editor.text(), "  {\n    ");
        assert_eq!(editor.caret(), 8);
    }

    #[test]
    fn newline_after_a_json_colon_adds_a_level() {
        let mut editor = EditorModel::new("  \"key\":");
        editor.click(8);
        editor.newline();
        assert_eq!(editor.text(), "  \"key\":\n    ");
    }

    #[test]
    fn newline_between_a_spread_pair_gives_three_lines() {
        let mut editor = EditorModel::new("{}");
        editor.click(1);
        editor.newline();
        assert_eq!(editor.text(), "{\n  \n}");
        assert_eq!(editor.caret(), 4);
    }

    #[test]
    fn typing_an_opener_auto_closes_it() {
        let mut editor = EditorModel::new("");
        editor.type_char('{');
        assert_eq!(editor.text(), "{}");
        assert_eq!(editor.caret(), 1);
    }

    #[test]
    fn typing_the_closer_over_its_twin_steps_over() {
        let mut editor = EditorModel::new("{}");
        editor.click(1);
        editor.type_char('}');
        assert_eq!(editor.text(), "{}");
        assert_eq!(editor.caret(), 2);
    }

    #[test]
    fn a_closer_starting_a_line_outdents_it() {
        let mut editor = EditorModel::new("{\n  ");
        editor.click(4);
        editor.type_char('}');
        assert_eq!(editor.text(), "{\n}");
        assert_eq!(editor.caret(), 3);
    }

    #[test]
    fn a_quote_before_a_word_does_not_pair() {
        let mut editor = EditorModel::new("\"keyvalue");
        editor.click(4);
        editor.type_char('"');
        assert_eq!(editor.text(), "\"key\"value");
        assert_eq!(editor.caret(), 5);
    }

    #[test]
    fn a_click_leaves_no_selection_that_swallows_editing() {
        // A click parks the anchor on the caret; the next keystroke must
        // edit normally, not delete a phantom zero-width selection.
        let mut editor = EditorModel::new("hello world");
        editor.click(5);
        editor.type_char('!');
        assert_eq!(editor.text(), "hello! world");
    }

    #[test]
    fn newline_after_a_click_leaves_no_phantom_selection() {
        // The parked anchor plus Enter's caret move must not become a
        // selection: the next keystroke would delete the range and merge
        // the lines the user just split.
        let mut editor = EditorModel::new("hello world");
        editor.click(5);
        editor.newline();
        assert_eq!(editor.selection_range(), None);
        assert_eq!(editor.text(), "hello\n world");
        editor.type_char('x');
        assert_eq!(editor.text(), "hello\nx world");
    }

    #[test]
    fn backspace_after_a_click_leaves_no_phantom_selection() {
        let mut editor = EditorModel::new("hello");
        editor.click(3);
        editor.backspace();
        assert_eq!(editor.selection_range(), None);
        editor.type_char('x');
        assert_eq!(editor.text(), "hexlo");
    }

    #[test]
    fn select_all_parks_the_caret_at_the_documents_end() {
        let mut editor = EditorModel::new("{\n  \"a\": 1\n}");
        editor.click(2);
        editor.select_all();
        assert_eq!(editor.selection_range(), Some((0, 12)));
        assert_eq!(editor.caret(), 12);
        // The next edit still replaces the whole document.
        editor.type_char('x');
        assert_eq!(editor.text(), "x");
    }

    #[test]
    fn an_empty_pair_collapses_on_backspace() {
        let mut editor = EditorModel::new("{}");
        editor.click(1);
        editor.backspace();
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
    }

    #[test]
    fn select_all_then_delete_empties_the_document() {
        let mut editor = EditorModel::new("{\n  \"a\": 1\n}");
        editor.select_all();
        editor.delete_forward();
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn select_all_then_typing_replaces() {
        let mut editor = EditorModel::new("old text");
        editor.select_all();
        editor.type_char('x');
        assert_eq!(editor.text(), "x");
    }

    #[test]
    fn paste_over_a_selection_replaces_it() {
        let mut editor = EditorModel::new("keep drop keep");
        editor.click(5);
        editor.drag(9);
        editor.paste("inserted");
        assert_eq!(editor.text(), "keep inserted keep");
    }

    #[test]
    fn shift_arrows_extend_the_selection_and_typing_replaces_it() {
        let mut editor = EditorModel::new("hello world");
        editor.click(11);
        editor.move_word_left(true);
        assert_eq!(editor.selection_range(), Some((6, 11)));
        editor.insert_raw("x");
        assert_eq!(editor.text(), "hello x");
    }

    #[test]
    fn cut_without_a_selection_takes_the_whole_line() {
        let mut editor = EditorModel::new("a\nbb\nc");
        editor.click(3);
        let cut = editor.cut_text();
        assert_eq!(cut, "bb\n");
        assert_eq!(editor.text(), "a\nc");
    }

    #[test]
    fn cut_with_a_selection_takes_only_it() {
        let mut editor = EditorModel::new("aXYZb");
        editor.click(1);
        editor.drag(4);
        assert_eq!(editor.cut_text(), "XYZ");
        assert_eq!(editor.text(), "ab");
        assert_eq!(editor.caret(), 1);
    }

    #[test]
    fn up_and_down_keep_the_column_clamped() {
        let mut editor = EditorModel::new("long line here\nx\nanother long one");
        editor.click(10);
        editor.move_down(false); // the "x" line: the column clamps to its end
        assert_eq!(editor.caret(), 16);
        editor.move_down(false); // the long line again, column 10 restored
        assert_eq!(editor.caret(), 27);
        editor.move_up(false); // back to the "x" line, clamped
        assert_eq!(editor.caret(), 16);
    }

    #[test]
    fn word_motion_skips_whitespace_then_the_word() {
        let mut editor = EditorModel::new("foo  bar");
        editor.click(8);
        editor.move_word_left(false);
        assert_eq!(editor.caret(), 5);
        editor.move_word_left(false);
        assert_eq!(editor.caret(), 0);
    }

    #[test]
    fn line_ends_reach_the_bracket() {
        let mut editor = EditorModel::new("{\n  \"a\": 1\n}");
        editor.click(9);
        editor.move_line_end(false);
        assert_eq!(editor.caret(), 10);
        editor.move_line_start(false);
        assert_eq!(editor.caret(), 2);
        editor.move_doc_end(false);
        assert_eq!(editor.caret(), 12);
    }

    #[test]
    fn tab_indents_two_spaces() {
        let mut editor = EditorModel::new("a");
        editor.click(1);
        editor.indent();
        assert_eq!(editor.text(), "a  ");
    }

    #[test]
    fn chinese_text_survives_every_offset_math() {
        // The model counts characters: a Chinese key is one caret step and
        // three bytes, and nothing here may slice by byte.
        let mut editor = EditorModel::new("{\n  \"名称\": \"值\"\n}");
        editor.click(6);
        editor.move_right(false);
        assert_eq!(editor.caret(), 7);
        editor.backspace();
        assert_eq!(editor.text(), "{\n  \"名\": \"值\"\n}");
    }
    #[test]
    fn undo_takes_a_typing_run_back_as_one_step() {
        let mut editor = EditorModel::new("");
        for ch in "abc".chars() {
            editor.type_char(ch);
        }
        assert_eq!(editor.text(), "abc");
        assert!(editor.undo());
        assert_eq!(editor.text(), "");
        assert_eq!(editor.caret(), 0);
        assert!(!editor.undo());
    }

    #[test]
    fn redo_replays_an_undo_and_new_edits_clear_it() {
        let mut editor = EditorModel::new("");
        editor.type_char('a');
        editor.type_char('b');
        assert!(editor.undo());
        assert_eq!(editor.text(), "");
        assert!(editor.redo());
        assert_eq!(editor.text(), "ab");
        assert!(editor.undo());
        editor.type_char('c');
        assert_eq!(editor.text(), "c");
        assert!(!editor.redo());
    }

    #[test]
    fn undo_restores_selection_before_replacement() {
        let mut editor = EditorModel::new("hello");
        editor.select_all();
        editor.type_char('x');
        assert_eq!(editor.text(), "x");
        assert!(editor.undo());
        assert_eq!(editor.text(), "hello");
        assert!(editor.is_select_all());
        assert_eq!(editor.selection_range(), Some((0, 5)));
    }

    #[test]
    fn motions_break_a_typing_run_and_discrete_edits_undo_alone() {
        let mut editor = EditorModel::new("");
        editor.type_char('a');
        editor.move_right(false);
        editor.type_char('b');
        assert_eq!(editor.text(), "ab");
        assert!(editor.undo());
        assert_eq!(editor.text(), "a");
        assert!(editor.undo());
        assert_eq!(editor.text(), "");
    }

    #[test]
    fn paste_undoes_in_one_step() {
        let mut editor = EditorModel::new("ab");
        editor.click(1);
        editor.paste("XYZ");
        assert_eq!(editor.text(), "aXYZb");
        assert!(editor.undo());
        assert_eq!(editor.text(), "ab");
        assert_eq!(editor.caret(), 1);
    }

    #[test]
    fn backspace_runs_coalesce_and_undo_back_to_start() {
        let mut editor = EditorModel::new("abc");
        editor.click(3);
        editor.backspace();
        editor.backspace();
        assert_eq!(editor.text(), "a");
        assert!(editor.undo());
        assert_eq!(editor.text(), "abc");
    }

    #[test]
    fn formatting_can_be_undone() {
        let mut editor = EditorModel::new("{\"a\":1}");
        editor.set_text("{\n  \"a\": 1\n}");
        assert_eq!(editor.text(), "{\n  \"a\": 1\n}");
        assert!(editor.undo());
        assert_eq!(editor.text(), "{\"a\":1}");
    }
}
