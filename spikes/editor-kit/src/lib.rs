//! Spike: can gpui-kit's Editor reproduce flint-core::EditorModel's
//! JSON editing behaviors? Five assets to check:
//!
//! 1. Auto-indent: inherit, +1 after `{`/`[`, split Enter between `{}`,
//!    +1 after a JSON colon.
//! 2. Backspace collapses an empty pair.
//! 3. Undo grouping: consecutive typing merges into one step.
//! 4. Goal column: up/down keep the column.
//! 5. JSON syntax highlighting via tree-sitter.
//!
//! Editing is driven through keystrokes (the real input path), not direct
//! method calls, so the test also proves the keystroke mapping works.

use gpui::{AppContext as _, ParentElement as _, Styled as _, TestAppContext, VisualTestContext, div};
use gpui_base::input::language_config::{BracketPair, IndentationRules, LanguageConfig};
use gpui_component::input::{Editor, EditorState, set_language_config};
use regex::Regex;

/// The editor must be in the element tree for keystrokes to land: the kit
/// dispatches input through the focused `Editor` element, not the bare
/// `EditorState`. A view rendering an empty `div()` accepts nothing - which
/// is why the first spike run saw every keystroke vanish.
struct EditorView {
    state: gpui::Entity<EditorState>,
}

impl gpui::Render for EditorView {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        div().size_full().child(Editor::new(&self.state))
    }
}

/// One JSON editor; returns the state and the visual test context the kit's
/// own tests use (`add_window_view` hands back a `&mut VisualTestContext`).
fn json_editor(cx: &mut TestAppContext) -> (gpui::Entity<EditorState>, &mut VisualTestContext) {
    cx.update(gpui_component::init);
    let mut state = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let editor = cx
            .new(|cx| EditorState::new(window, cx).default_value("").language("json"));
        state = Some(editor.clone());
        EditorView { state: editor }
    });
    let state = state.unwrap();
    cx.update(|window, cx| {
        set_language_config(
            "json",
            LanguageConfig::default()
                .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
                // `default()` leaves both patterns None - i.e. no auto-indent
                // at all. The rules must be written out: increase when the
                // line before the caret ends in an opener or a colon,
                // decrease when the line after it starts with a closer.
                .indentation_rules(IndentationRules::new(
                    Regex::new(r"[:{\[]\s*$").unwrap(),
                    Regex::new(r"^\s*[}\]]").unwrap(),
                )),
            cx,
        );
        state.update(cx, |state, cx| state.focus(window, cx));
    });
    (state, cx)
}

fn read(state: &gpui::Entity<EditorState>, cx: &mut VisualTestContext) -> String {
    cx.read(|cx| state.read(cx).text().to_string())
}

/// Flint contract (`newline_after_an_opener_adds_a_level`): inherit the
/// leading whitespace and add one INDENT level. No auto-close involved -
/// the `{` comes from a loaded document, not from typing.
#[gpui::test]
fn spike_auto_indent_opener(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("  {", window, cx);
            s.set_selected_range(3..3, cx);
            s.focus(window, cx);
        });
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(read(&state, &mut cx), "  {\n    ", "enter after an opener inherits ws + one level");
}

/// Flint contract (`newline_after_a_json_colon_adds_a_level`).
#[gpui::test]
fn spike_auto_indent_colon(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("  \"key\":", window, cx);
            s.set_selected_range(9..9, cx);
            s.focus(window, cx);
        });
    });
    cx.simulate_keystrokes("enter");
    assert_eq!(read(&state, &mut cx), "  \"key\":\n    ", "enter after a JSON colon adds a level");
}

/// Flint contract (`typing_an_opener_auto_closes_it` +
/// `newline_between_a_spread_pair_gives_three_lines`): typing `{` lands the
/// pair with the caret inside; Enter then spreads it over three lines.
#[gpui::test]
fn spike_enter_spreads_pair(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.simulate_keystrokes("{ enter");
    assert_eq!(read(&state, &mut cx), "{\n  \n}", "autoclose then enter spreads the pair");
}

/// Flint contract (`an_empty_pair_collapses_on_backspace`): backspace with
/// the caret directly between `{}` removes both characters.
#[gpui::test]
fn spike_backspace_collapses_empty_pair(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.simulate_keystrokes("{ backspace");
    assert_eq!(read(&state, &mut cx), "", "backspace between an empty pair removes both");
}

/// Flint contract: with `{ }` (a space between), backspace deletes ONLY the
/// space - the pair collapse requires the caret directly between the pair.
/// The kit's first spike run deleted the space AND the closer, leaving `{`.
#[gpui::test]
fn spike_backspace_with_space_deletes_only_space(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.simulate_keystrokes("{ space backspace");
    assert_eq!(read(&state, &mut cx), "{}", "backspace after a space must not eat the closer");
}

/// Flint contract (`typing_the_closer_over_its_twin_steps_over`): typing `}`
/// next to its twin moves over it instead of doubling it.
#[gpui::test]
fn spike_step_over_twin(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.simulate_keystrokes("{ }");
    let text = read(&state, &mut cx);
    let caret = cx.read(|cx| state.read(cx).selected_range().end);
    assert_eq!(text, "{}", "typing the closer steps over the twin");
    assert_eq!(caret, 2, "caret lands after the pair, not between");
}

/// Flint contract (`a_closer_starting_a_line_outdents_it`): a `}` typed at
/// the end of an indented line sheds one indent level.
#[gpui::test]
fn spike_closer_outdents(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("{\n  ", window, cx);
            s.set_selected_range(4..4, cx);
            s.focus(window, cx);
        });
    });
    cx.simulate_keystrokes("}");
    assert_eq!(read(&state, &mut cx), "{\n}", "a closer at line start outdents to its opener");
}

/// Flint contract: consecutive typing merges into ONE undo step (8 MB byte
/// budget). gpui keystroke syntax is `cmd-z`, not `cmd+z` - the plus form
/// typed the literal characters instead of undoing.
#[gpui::test]
fn spike_undo_grouping(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.simulate_keystrokes("a b c");
    cx.simulate_keystrokes("cmd-z");
    assert_eq!(read(&state, &mut cx), "", "undo must revert the whole typing run");
}

#[gpui::test]
fn spike_goal_column(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("{\n  aaa\n  bb\n", window, cx);
            // Caret at the content start of "bb" (column 2, after the two-space
            // indent): 10 is that offset, not 11 - an off-by-one here would
            // make "keep the column" look broken when it is not.
            s.set_selected_range(10..10, cx);
            s.focus(window, cx);
        });
    });
    cx.simulate_keystrokes("up");
    let text = read(&state, &mut cx);
    let caret = cx.read(|cx| state.read(cx).selected_range().start);
    let line_start = text[..caret].rfind('\n').map(|i| i + 1).unwrap_or(0);
    let col = text[line_start..caret].chars().count();
    assert_eq!(col, 2, "up must keep the goal column 2");
}

#[gpui::test]
fn spike_json_highlight(cx: &mut TestAppContext) {
    let (state, mut cx) = json_editor(cx);
    cx.update(|window, cx| {
        state.update(cx, |s, cx| {
            s.set_value("{\"a\": 1}", window, cx);
            s.focus(window, cx);
        });
    });
    // The tree-sitter JSON provider resolves string/key contexts; drawing
    // without a panic is the first check (syntax_context_at is crate-private,
    // so a fuller check would need the kit to expose it).
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
}
