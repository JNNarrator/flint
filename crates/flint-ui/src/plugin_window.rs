//! A plugin's window when it lives on its own.
//!
//! The attached mode reuses the launcher's page stack: the plugin's content sits
//! below the search box and the window strip switches between them. Detached
//! mode has none of that - it is a real OS window with its own title bar, its
//! own focus and its own lifetime.
//!
//! Both modes render the same `View` from the same plugin, which is the point:
//! where a window lives is a user preference, not a plugin concern.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use flint_host::Engine;
use flint_protocol::{NoticeLevel, TreeNode, View, WindowEvent, WindowEventKind};
use gpui::{
    App, Context, FocusHandle, IntoElement, KeyDownEvent, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::*, px,
};

use crate::gpui_window::{color, view_pane};
use crate::theme::Theme;

const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(80);
const WINDOW_WIDTH: f32 = 960.0;

/// Everything a detached window needs to exist.
///
/// Bundled rather than passed as six arguments: the call sites read better and
/// clippy stops counting.
#[derive(Debug, Clone)]
pub struct WindowSpec {
    pub source: String,
    pub window: u64,
    pub title: String,
    pub input_label: String,
    pub input: String,
    pub view: View,
    /// The plugin's requested initial size, if any.
    pub size_hint: Option<(u32, u32)>,
    /// Palette to draw with, resolved by the caller from the user's preference.
    pub appearance: crate::theme::Appearance,
    /// Set to false when the window goes away.
    ///
    /// The launcher keeps a handle to every detached window so the strip can
    /// list them. Without a flag it would keep offering windows that no longer
    /// exist, because GPUI gives no "this handle is dead" query.
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

pub struct PluginWindowView {
    /// Which palette to draw with. A detached window is still Flint's window:
    /// an OS title bar would be the one piece of chrome we do not control.
    appearance: crate::theme::Appearance,
    engine: Arc<Engine>,
    source: String,
    window: u64,
    title: String,
    input_label: String,
    input: String,
    /// Caret column in the input, so arrows and clicks can move it. The input is
    /// hand-drawn (for the input method), so the caret is ours to track.
    caret: usize,
    view: Option<View>,
    /// The plugin's requested initial size, kept for re-opening.
    size_hint: Option<(u32, u32)>,
    /// Editor/tree split ratio, shared with the window-level drag listener
    /// (a 'static closure cannot borrow `self`).
    split_ratio: std::sync::Arc<std::sync::Mutex<f32>>,
    /// Select-all in the editor: whole input selected until the next edit.
    select_all: bool,
    /// Selection anchor: a caret move with Shift extends from here; a plain
    /// move collapses to it. Selection is [anchor, caret] - Zed's degenerate-
    /// selection model, so there is one concept of "selected", not two.
    selection_anchor: Option<usize>,
    /// Where the caret bar is drawn, gliding toward `caret` each frame. Zed's
    /// cursor_animation: the bar eases to its new position instead of jumping,
    /// which is most of what "smooth" feels like.
    caret_display: f32,
    /// Whether a mouse drag is selecting text in the editor.
    dragging: bool,
    /// The editor column's left edge in window coordinates, measured by the
    /// canvas at the top of the editor each frame. Mouse events arrive in
    /// window coordinates; without the true origin every column computation
    /// drifts by whatever padding, gutter and splitter sit to the left.
    editor_origin_x: f32,
    /// Drag state for the splitter: where it started and what ratio that was.
    drag_start: std::sync::Arc<std::sync::Mutex<Option<(f32, f32)>>>,
    /// Nodes expanded in a tree view, keyed by their dotted path ("a.b.c"). A
    /// tree is data plus a view state: the plugin hands over the document, the
    /// host decides what is open.
    tree_expanded: HashSet<String>,
    /// The tree's search filter. Empty shows everything.
    tree_search: String,
    /// What was just copied from the tree, shown briefly so a copy is felt.
    copied_node: Option<String>,
    /// Whether the tree has been auto-expanded once. Without this, collapse
    /// all empties the set and the next render "helpfully" expands it again -
    /// collapse all would do nothing.
    tree_auto_expanded: bool,
    /// Focus for the tree's search box, separate from the editor's input.
    search_focus: FocusHandle,
    focus_handle: FocusHandle,
    caret_on: bool,
    pending: Option<(Instant, String)>,
    tx: std::sync::mpsc::Sender<String>,
    rx: std::sync::mpsc::Receiver<View>,
    /// Set when the window should close: the controller below owns the window
    /// handle, the key handler only owns the intent.
    close_requested: bool,
    /// Flipped off in `Drop`, which is what tells the launcher to forget it.
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl PluginWindowView {
    pub fn new(engine: Arc<Engine>, spec: WindowSpec, cx: &mut Context<Self>) -> Self {
        // Kept before the destructuring moves `spec`: the persisted input is
        // read after it, and a moved field cannot be read again.
        let initial_input = spec.input.clone();
        let WindowSpec {
            source,
            window,
            title,
            input_label,
            input,
            view,
            size_hint,
            appearance,
            alive,
        } = spec;
        let _ = appearance;
        let (tx, request_rx) = std::sync::mpsc::channel::<String>();
        let (result_tx, rx) = std::sync::mpsc::channel::<View>();

        // Same shape as the attached mode's worker: the plugin call must never
        // run on the UI thread, or a slow plugin freezes the window mid-word.
        {
            let engine = engine.clone();
            let source = source.clone();
            std::thread::Builder::new()
                .name("flint-plugin-window-detached".to_string())
                .spawn(move || {
                    while let Ok(text) = request_rx.recv() {
                        let event = WindowEvent {
                            window,
                            kind: WindowEventKind::Input,
                            text,
                        };
                        if let Some(response) = engine.window_event(&source, window, &event)
                            && result_tx.send(response.view).is_err()
                        {
                            break;
                        }
                    }
                })
                .ok();
        }

        // A reopened window comes back with what was typed last time: the input
        // is persisted per plugin + window, so minimizing and closing are not
        // lossy.
        // The persistence directory must exist before any write; fs::write
        // does not create parent directories, so without this every save was
        // a silent failure and every reopen started empty.
        let _ = std::fs::create_dir_all("/tmp/flint-plugin-input");
        let loaded = {
            // Keyed by plugin only: the window id increments on every open,
            // so including it would make each reopen a fresh file that never
            // holds what the previous session typed.
            let path = std::path::Path::new("/tmp/flint-plugin-input")
                .join(format!("{}.txt", sanitize(&source)));
            std::fs::read_to_string(&path).unwrap_or_else(|_| initial_input)
        };
        // Read again for the reopen re-query: the literal below moves `loaded`.
        // The snapshot seeds the debounce queue: a reopened window holds what
        // the last session typed, and the tree must parse it without waiting
        // for the user to touch a key. The timer loop sends it on its first
        // tick, the worker answers with a tree, and the pane fills itself.
        let loaded_snapshot = loaded.clone();
        let view = Self {
            appearance,
            engine,
            source,
            window,
            title,
            input_label,
            input: loaded,
            caret: 0,
            view: Some(view),
            size_hint,
            split_ratio: std::sync::Arc::new(std::sync::Mutex::new(0.5)),
            select_all: false,
            selection_anchor: None,
            caret_display: 0.0,
            dragging: false,
            editor_origin_x: 0.0,
            drag_start: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tree_expanded: HashSet::new(),
            tree_search: String::new(),
            copied_node: None,
            tree_auto_expanded: false,
            search_focus: cx.focus_handle(),
            focus_handle: cx.focus_handle(),
            caret_on: true,
            // Empty text has nothing to parse; skip the round-trip.
            pending: (!loaded_snapshot.trim().is_empty())
                .then(|| (std::time::Instant::now(), loaded_snapshot)),
            tx,
            rx,
            close_requested: false,
            alive,
        };

        view.start_timers(cx);
        view
    }

    /// Debounce and result draining, on the window's own clock.
    fn start_timers(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut ticks: u64 = 0;
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(16))
                    .await;
                ticks += 1;
                let blink = ticks.is_multiple_of(31);
                if this
                    .update(cx, |view, cx| {
                        let mut dirty = false;
                        if blink {
                            view.caret_on = !view.caret_on;
                            dirty = true;
                        }
                        // The caret bar glides toward its target each frame:
                        // easing toward it makes arrow keys feel smooth
                        // instead of teleporting (Zed's cursor_animation).
                        if (view.caret as f32 - view.caret_display).abs() > 0.5 {
                            view.caret_display += (view.caret as f32 - view.caret_display) * 0.3;
                            dirty = true;
                        }
                        if let Some((at, _)) = &view.pending
                            && at.elapsed() >= DEBOUNCE
                            && let Some((_, text)) = view.pending.take()
                        {
                            let _ = view.tx.send(text);
                        }
                        while let Ok(next) = view.rx.try_recv() {
                            view.view = Some(next);
                            dirty = true;
                        }
                        if dirty {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    // The window is gone.
                    break;
                }
            }
        })
        .detach();
    }

    fn queue(&mut self) {
        self.pending = Some((Instant::now(), self.input.clone()));
        // Typing is persisted too, not just toolbar actions: a crash or a
        // close mid-thought should not lose the sentence being written.
        let path = std::path::Path::new("/tmp/flint-plugin-input")
            .join(format!("{}.txt", sanitize(&self.source)));
        let _ = std::fs::write(&path, &self.input);
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.close_requested = true;
                window.remove_window();
            }
            // Word motion: Option+arrows on macOS, Ctrl+arrows on Windows.
            // Skip the whitespace, then the word - the standard text-mate step.
            _ if event.keystroke.key == "left" && is_word_modifier(&event.keystroke) => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.word_left();
                cx.notify();
            }
            _ if event.keystroke.key == "right" && is_word_modifier(&event.keystroke) => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.word_right();
                cx.notify();
            }
            // Line ends: ⌘←/→ on macOS, Home/End on Windows. Ctrl+Home/End on
            // Windows and ⌘↑/↓ on macOS go to the document ends. Shift holds
            // the anchor, so every motion doubles as a selection extension.
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "left" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.line_start_char();
                cx.notify();
            }
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "right" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.line_end_char();
                cx.notify();
            }
            _ if is_modifier(&event.keystroke)
                && matches!(event.keystroke.key.as_str(), "up" | "arrowup") =>
            {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = 0;
                cx.notify();
            }
            _ if is_modifier(&event.keystroke)
                && matches!(event.keystroke.key.as_str(), "down" | "arrowdown") =>
            {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.input.chars().count();
                cx.notify();
            }
            _ if event.keystroke.key == "home" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = if is_modifier(&event.keystroke) {
                    0
                } else {
                    self.line_start_char()
                };
                cx.notify();
            }
            _ if event.keystroke.key == "end" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = if is_modifier(&event.keystroke) {
                    self.input.chars().count()
                } else {
                    self.line_end_char()
                };
                cx.notify();
            }
            // Arrows move the caret. gpui names them "left"/"right"; matching
            // both spellings costs nothing and survives a framework rename.
            "left" | "arrowleft" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = self.caret.saturating_sub(1);
                cx.notify();
            }
            "right" | "arrowright" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                self.caret = (self.caret + 1).min(self.input.chars().count());
                cx.notify();
            }
            // Up/down move between lines: to the start of the previous/next
            // line, clamped at the document ends. Without these the arrows
            // half-work - left/right only.
            "up" | "arrowup" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                // The previous line's start: scan back from this line's start.
                let line_start = caret_line_start(&self.input, self.caret);
                let prev = if line_start == 0 {
                    0
                } else {
                    self.input[..line_start - 1]
                        .rfind('\n')
                        .map_or(0, |i| i + 1)
                };
                // Same column on the previous line, clamped.
                let column = self.caret - self.input[..line_start].chars().count();
                let prev_line: String = self.input[prev..].to_string();
                let clamped = column.min(prev_line.chars().count());
                let placed: String = prev_line.chars().take(clamped).collect();
                self.caret = self.input[..prev].chars().count() + placed.chars().count();
                cx.notify();
            }
            "down" | "arrowdown" => {
                if !event.keystroke.modifiers.shift {
                    self.selection_anchor = None;
                }
                // The next line, at the same column: an editor that jumps to a
                // line's start on every down press loses the column the user
                // was aiming at.
                let line_start = caret_line_start(&self.input, self.caret);
                let column = self.caret - self.input[..line_start].chars().count();
                let next = match self.input[line_start..].find('\n') {
                    Some(i) => line_start + i + 1,
                    None => self.input.len(),
                };
                let next_line: String = self.input[next..].to_string();
                let clamped = column.min(next_line.chars().count());
                let placed: String = next_line.chars().take(clamped).collect();
                self.caret = self.input[..next].chars().count() + placed.chars().count();
                cx.notify();
            }
            // Copy / paste. The editor is hand-drawn, so without these the only
            // way to move text in or out is the toolbar - and a user who reaches
            // for ⌘C gets nothing.
            // Select all: the one editing shortcut a text editor cannot be
            // without. The whole input becomes selected until the next edit;
            // the caret stays where it was, the selection is a separate fact.
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "a" => {
                self.select_all = true;
                cx.notify();
            }
            // Cut: the selection if there is one, otherwise the whole current
            // line including its newline (the TextEdit convention).
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "x" => {
                if let Some((lo, hi)) = self.selection_range() {
                    let selected: String = self.input.chars().skip(lo).take(hi - lo).collect();
                    let _ = flint_platform::copy_to_clipboard(&selected);
                    self.delete_selection();
                } else {
                    let start = caret_line_start(&self.input, self.caret);
                    let end = self.input[start..]
                        .find('\n')
                        .map_or(self.input.len(), |i| start + i + 1);
                    let line = self.input[start..end].trim_end_matches('\n').to_string();
                    let _ = flint_platform::copy_to_clipboard(&line);
                    self.input.replace_range(start..end, "");
                    self.caret = self.input[..start].chars().count();
                    self.select_all = false;
                    self.selection_anchor = None;
                }
                self.queue();
                cx.notify();
            }
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "c" => {
                if self.select_all {
                    let _ = flint_platform::copy_to_clipboard(&self.input);
                } else if let Some(anchor) = self.selection_anchor {
                    // Copy the selection: [min, max) of the anchor and caret.
                    let lo = anchor.min(self.caret);
                    let hi = anchor.max(self.caret);
                    let selected: String = self.input.chars().skip(lo).take(hi - lo).collect();
                    let _ = flint_platform::copy_to_clipboard(&selected);
                } else {
                    self.copy_input();
                }
                cx.notify();
            }
            _ if is_modifier(&event.keystroke) && event.keystroke.key == "v" => {
                self.paste(cx);
            }
            // Tab indents with two spaces: JSON never uses literal tabs, and a
            // hard tab in a hand-drawn editor misaligns every row after it.
            "tab" => {
                self.delete_selection();
                let before: String = self.input.chars().take(self.caret).collect();
                let after: String = self.input.chars().skip(self.caret).collect();
                self.input = format!("{before}  {after}");
                self.caret += 2;
                self.queue();
                cx.notify();
            }
            // Enter breaks the line, replacing whatever is selected first.
            "enter" => {
                self.delete_selection();
                let before: String = self.input.chars().take(self.caret).collect();
                let after: String = self.input.chars().skip(self.caret).collect();
                self.input = format!("{before}\n{after}");
                self.caret += 1;
                self.queue();
                cx.notify();
            }
            // Backspace deletes the selection when there is one - ⌘A then
            // Del must empty the document, which is the editor behavior the
            // user reached for - and only otherwise the character before
            // the caret.
            "backspace" => {
                if !self.delete_selection() && self.caret > 0 {
                    // Delete the character before the caret, keeping it in place
                    // relative to what is left of it.
                    let before: String = self.input.chars().take(self.caret - 1).collect();
                    let after: String = self.input.chars().skip(self.caret).collect();
                    self.input = before + &after;
                    self.caret -= 1;
                }
                self.queue();
                cx.notify();
            }
            // Forward delete (fn+⌫ / Del on Windows): the selection, or the
            // character after the caret.
            "delete" => {
                let len = self.input.chars().count();
                if !self.delete_selection() && self.caret < len {
                    let before: String = self.input.chars().take(self.caret).collect();
                    let after: String = self.input.chars().skip(self.caret + 1).collect();
                    self.input = format!("{before}{after}");
                }
                self.queue();
                cx.notify();
            }
            _ => {
                let typed: Vec<char> = event
                    .keystroke
                    .key_char
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                if !typed.is_empty() {
                    // Typing over a selection replaces it: collapse first, or
                    // ⌘A then a letter would insert at the caret instead.
                    self.delete_selection();
                    // Insert at the caret, not the end: typing in the middle of
                    // a document must edit the middle, not append.
                    let inserted: String = typed.into_iter().collect();
                    let before: String = self.input.chars().take(self.caret).collect();
                    let after: String = self.input.chars().skip(self.caret).collect();
                    self.input = format!("{before}{inserted}{after}");
                    self.caret += inserted.chars().count();
                    self.queue();
                    cx.notify();
                }
            }
        }
    }

    /// The split body: editor on the left, tree on the right. The right pane
    /// shows a notice until the JSON is valid, but the two are always side by
    /// side - hiding the editor until then is where typed text gets lost.
    fn editor_pane(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        // The split is draggable: a grab strip between the two panes, like any
        // real tool's splitter. The ratio is clamped so neither pane can vanish.
        let editor_w = px(*self.split_ratio.lock().unwrap_or_else(|e| e.into_inner()) * 900.0);
        div()
            .flex()
            .flex_row()
            .size_full()
            .child(self.input_editor(theme, cx).w(editor_w))
            .child(
                div()
                    .w(px(12.0))
                    .cursor_pointer()
                    .bg(color(theme.separator))
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener({
                            let drag = self.drag_start.clone();
                            let ratio = self.split_ratio.clone();
                            move |_view: &mut Self, e: &gpui::MouseDownEvent, _w, _c| {
                                *drag.lock().unwrap_or_else(|e| e.into_inner()) = Some((
                                    e.position.x / px(1.0),
                                    *ratio.lock().unwrap_or_else(|e| e.into_inner()),
                                ));
                            }
                        }),
                    ),
            )
            .child(div().flex_1().child(self.tree_pane(theme, cx)))
    }

    /// Pretty-print the input, push it back, and let the plugin re-parse.
    fn format(&mut self, cx: &mut Context<Self>) {
        if self.input.is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&self.input) {
            self.set_input(
                &serde_json::to_string_pretty(&value).unwrap_or_default(),
                cx,
            );
        }
    }

    /// Compact the input, push it back, and let the plugin re-parse.
    fn minify(&mut self, cx: &mut Context<Self>) {
        if self.input.is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&self.input) {
            self.set_input(&serde_json::to_string(&value).unwrap_or_default(), cx);
        }
    }

    /// Copy the raw input to the clipboard.
    fn copy_input(&self) {
        if self.input.is_empty() {
            return;
        }
        let _ = flint_platform::copy_to_clipboard(&self.input);
    }

    /// Paste the clipboard into the input at the caret.
    fn paste(&mut self, cx: &mut Context<Self>) {
        // A paste replaces whatever is selected - select-all, a drag, or a
        // shift-arrow run - like every editor. Without this ⌘A ⌘V appended
        // and left the old text in place.
        self.delete_selection();
        if let Ok(contents) = flint_platform::clipboard_text() {
            if contents.is_empty() {
                return;
            }
            let before: String = self.input.chars().take(self.caret).collect();
            let after: String = self.input.chars().skip(self.caret).collect();
            self.input = format!("{before}{contents}{after}");
            self.caret += contents.chars().count();
            self.queue();
            cx.notify();
        }
    }

    /// Replace the input text and re-ask the plugin, keeping the caret at the
    /// end (the text it just produced is what the user now reads). The text is
    /// persisted so a reopened window starts where the user left off.
    fn set_input(&mut self, text: &str, cx: &mut Context<Self>) {
        self.input = text.to_string();
        self.caret = self.input.chars().count();
        let _ = self.tx.send(text.to_string());
        let path = std::path::Path::new("/tmp/flint-plugin-input")
            .join(format!("{}.txt", sanitize(&self.source)));
        let _ = std::fs::write(&path, text);
        cx.notify();
    }

    /// The window's input editor: a line-number gutter beside syntax-highlighted
    /// JSON text, with a caret drawn at its column. A click moves the caret.
    fn input_editor(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        // Empty: a placeholder and a caret, nothing else - no gutter of one
        // number, no highlight block floating beside nothing.
        if self.input.is_empty() {
            return div()
                .flex_col()
                .size_full()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .px(px(crate::gpui_window::INPUT_PADDING_X))
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child(SharedString::from(self.input_label.clone())),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(crate::gpui_window::INPUT_PADDING_X))
                        .child(
                            div()
                                .w(px(1.5))
                                .h(px(18.0))
                                .mx(px(0.5))
                                .rounded(px(1.0))
                                .bg(color(theme.input_text)),
                        )
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(color(theme.hint_text))
                                .child("输入 JSON…".to_string()),
                        ),
                );
        }

        let lines: Vec<String> = self.input.split('\n').map(String::from).collect();

        // The gutter: one number per line.
        let mut gutter = div().flex().flex_col().w(px(34.0));
        for (i, _line) in lines.iter().enumerate() {
            gutter = gutter.child(
                div()
                    .h(px(20.0))
                    .text_size(px(11.5))
                    .text_color(color(theme.hint_text))
                    .child(SharedString::from((i + 1).to_string())),
            );
        }

        // The text: each line highlighted, caret bar at its column. The caret
        // is a global character count; each line needs its own offset so the
        // bar can land mid-line, which is what a click sets.
        // The bar is drawn at `caret_display`, which glides toward `caret`:
        // the easing is what makes arrow keys feel smooth.
        let display_caret = self.caret_display.round() as usize;
        // Measure the text column's true left edge, every frame, with a
        // zero-height canvas: mouse events arrive in window coordinates, and
        // this origin is what turns them into columns. Everything to the left
        // (window padding, gutter, splitter) is invisible to the row itself.
        let entity = cx.entity();
        let measure = gpui::canvas(
            |_, _, _| (),
            move |bounds, _t, _window, cx: &mut gpui::App| {
                let origin = bounds.origin.x / px(1.0);
                let _ = entity.update(cx, |view, _| {
                    if view.editor_origin_x != origin {
                        view.editor_origin_x = origin;
                    }
                });
            },
        )
        .h(px(0.0));
        let mut body = div().flex().flex_col().flex_1().child(measure);
        let mut offset = 0usize;
        for (i, line) in lines.iter().enumerate() {
            let is_current = i == caret_line(&self.input, self.caret);
            // A selection covers the rows between the anchor and the caret;
            // a caret alone covers its own row.
            let in_selection = self.select_all
                || self
                    .selection_anchor
                    .map(|anchor| {
                        let lo = anchor.min(self.caret) as usize;
                        let hi = anchor.max(self.caret) as usize;
                        let row_lo = caret_line(&self.input, lo);
                        let row_hi = caret_line(&self.input, hi);
                        i >= row_lo && i <= row_hi && (row_lo != row_hi || lo != hi)
                    })
                    .unwrap_or(false)
                || is_current;
            let line_caret = display_caret.saturating_sub(offset);
            // Each row handles its own click: gpui routes the event to the
            // row under the cursor, so there is no global y->line math to drift.
            // The row's own leading spaces are part of its text, so a click
            // maps straight through the measured column origin.
            // Owned copy: the click closures below outlive this loop iteration,
            // and borrowing `line` from `lines` would dangle with it. Each
            // closure gets its own clone.
            let line_text = line.clone();
            let line_text2 = line.clone();
            let mut row = div()
                .flex()
                .items_center()
                .text_size(px(13.0))
                .h(px(20.0))
                .when(in_selection, |el| el.bg(color(theme.item_selected_bg)))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(
                        move |view: &mut Self, event: &gpui::MouseDownEvent, window, cx| {
                            let x = event.position.x / px(1.0) - view.editor_origin_x;
                            let column = click_column(window, &line_text, x);
                            view.select_all = false;
                            view.caret = offset + column.min(line_text.chars().count());
                            view.selection_anchor = Some(view.caret);
                            // A click is a jump, not a glide: the bar lands
                            // where the pointer did, immediately.
                            view.caret_display = view.caret as f32;
                            view.dragging = true;
                            cx.notify();
                        },
                    ),
                )
                .on_mouse_move(cx.listener(
                    move |view: &mut Self, event: &gpui::MouseMoveEvent, window, cx| {
                        if view.dragging {
                            let x = event.position.x / px(1.0) - view.editor_origin_x;
                            let column = click_column(window, &line_text2, x);
                            view.caret = offset + column.min(line_text2.chars().count());
                            view.caret_display = view.caret as f32;
                            cx.notify();
                        }
                    },
                ))
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(|view: &mut Self, _e, _w, _c| {
                        view.dragging = false;
                    }),
                );
            row = row.child(
                json_highlighted(line, line_caret, is_current && !self.select_all, theme)
                    .font_family(SharedString::from("Menlo")),
            );
            body = body.child(row);
            offset += line.chars().count() + 1;
        }

        div()
            .flex_col()
            .size_full()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(crate::gpui_window::INPUT_PADDING_X))
                    .text_size(px(11.0))
                    .text_color(color(theme.hint_text))
                    .child(SharedString::from(self.input_label.clone())),
            )
            .child(
                div()
                    .flex()
                    .cursor_text()
                    .on_mouse_down(
                        gpui::MouseButton::Right,
                        cx.listener(|view: &mut Self, _e, _w, cx| {
                            view.paste(cx);
                        }),
                    )
                    .child(gutter)
                    .child(div().h(px(1.0)).bg(color(theme.separator)))
                    .child(body),
            )
    }

    /// The split body: editor on the left, tree on the right.
    fn tree_split(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        div()
            .flex()
            .flex_row()
            .size_full()
            .child(self.input_editor(theme, cx).w(px(280.0)))
            .child(div().w(px(1.0)).bg(color(theme.separator)))
            .child(div().flex_1().child(self.tree_pane(theme, cx)))
    }
    /// The right pane: a search box over a tree, with expand-all / collapse-all.
    fn tree_pane(&self, theme: Theme, cx: &mut Context<PluginWindowView>) -> gpui::Div {
        let query = self.tree_search.to_ascii_lowercase();
        let count = self
            .view
            .as_ref()
            .map(|v| match v {
                View::Tree { root } => root.size(),
                _ => 0,
            })
            .unwrap_or(0);

        let has_tree = self
            .view
            .as_ref()
            .is_some_and(|v| matches!(v, View::Tree { .. }));
        let mut pane = div()
            .flex()
            .flex_col()
            .size_full()
            .px(px(crate::gpui_window::INPUT_PADDING_X))
            .py(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .flex_wrap()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(color(theme.item_text))
                            .child(SharedString::from("树形视图")),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(color(theme.hint_text))
                            .child(SharedString::from(format!("{count} 节点"))),
                    )
                    .child(tool_button(
                        "展开全部",
                        theme,
                        cx,
                        Box::new(|v: &mut PluginWindowView, _cx| v.expand_all()),
                        has_tree,
                    ))
                    .child(tool_button(
                        "折叠全部",
                        theme,
                        cx,
                        Box::new(|v: &mut PluginWindowView, _cx| v.collapse_all()),
                        has_tree,
                    ))
                    .when_some(self.copied_node.as_ref(), |el, just_copied| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(color(theme.accent))
                                .child(SharedString::from(format!("已复制：{just_copied}"))),
                        )
                    }),
            );

        if !has_tree {
            // Nothing parsed yet: say so rather than showing a black rectangle.
            pane = pane.child(
                div().flex_1().items_center().child(
                    div()
                        .text_size(px(12.0))
                        .text_color(color(theme.hint_text))
                        .child(SharedString::from("输入 JSON 后在这里展示树形结构")),
                ),
            );
        }
        if let Some(flint_protocol::View::Tree { root }) = &self.view {
            pane = pane.child(div().flex_1().overflow_hidden().child(tree_node_row(
                root,
                String::new(),
                0,
                &self.tree_expanded,
                &query,
                theme,
                cx,
            )));
        }
        pane
    }

    /// Open every node in the tree.
    fn expand_all(&mut self) {
        if let Some(View::Tree { root }) = &self.view {
            collect_paths(root, String::new(), &mut self.tree_expanded);
        }
    }

    /// Close every node.
    fn collapse_all(&mut self) {
        self.tree_expanded.clear();
    }
}

#[derive(Clone, Copy)]
enum TokenKind {
    Key,
    String,
    Number,
    Punct,
    Plain,
}

/// Flush one token into the segment list.
fn push_segment(
    segments: &mut Vec<(String, u32)>,
    buf: &mut String,
    kind: TokenKind,
    theme: Theme,
) {
    if !buf.is_empty() {
        let color = match kind {
            TokenKind::Key => theme.json_key,
            TokenKind::String => theme.json_string,
            TokenKind::Number => theme.json_number,
            TokenKind::Punct => theme.json_punct,
            TokenKind::Plain => theme.item_text,
        };
        segments.push((buf.clone(), color));
        buf.clear();
    }
}

/// Every dotted path in the tree, for expand-all.
fn collect_paths(node: &TreeNode, path: String, out: &mut HashSet<String>) {
    let self_path = if path.is_empty() {
        node.key.clone()
    } else {
        format!("{path}.{}", node.key)
    };
    if !node.children.is_empty() {
        out.insert(self_path.clone());
        for child in &node.children {
            collect_paths(child, self_path.clone(), out);
        }
    }
}

/// A plugin id is not a safe filename: turn it into one.
fn sanitize(id: &str) -> String {
    id.replace('.', "_").replace(':', "_").replace('/', "_")
}

/// The byte offset of the line the offset sits on. `offset` is a character
/// count; slicing by it would panic on multibyte input, so walk characters.
fn caret_line_start(input: &str, offset: usize) -> usize {
    let mut byte = 0;
    let mut chars = 0;
    for (i, c) in input.char_indices() {
        if chars >= offset {
            return input[..i].rfind('\n').map_or(0, |j| j + 1);
        }
        chars += 1;
        byte = i;
    }
    input[..byte].rfind('\n').map_or(0, |j| j + 1)
}

/// Map a click's x offset from the line's left edge to a column, the way
/// Zed's editor does it: layout the line with the real text system and take
/// the closest character boundary. Dividing by an average character width
/// drifts as soon as the line is not pure ASCII monospace - a CJK glyph in a
/// JSON string is double-width, a digit is not - while the layout's glyph
/// positions are exactly where the text is drawn.
fn click_column(window: &mut gpui::Window, line: &str, x: f32) -> usize {
    let run = gpui::TextRun {
        len: line.len(),
        font: gpui::font("Menlo"),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = window
        .text_system()
        .layout_line(line, px(13.0), &[run], None);
    let boundary = layout.closest_index_for_x(px(x));
    // The layout speaks UTF-8 byte indices; the caret counts characters.
    line.char_indices()
        .take_while(|(i, _)| *i < boundary)
        .count()
}

/// Is this keystroke a copy/paste modifier (⌘ on macOS, Ctrl elsewhere)?
fn is_modifier(keystroke: &gpui::Keystroke) -> bool {
    #[cfg(target_os = "macos")]
    {
        keystroke.modifiers.platform
    }
    #[cfg(not(target_os = "macos"))]
    {
        keystroke.modifiers.control
    }
}

/// Word motion: Option+arrows on macOS, Ctrl+arrows on Windows. On Windows
/// the plain Ctrl+arrow is the word shortcut, so it must not also be read as
/// the line-end command modifier.
fn is_word_modifier(keystroke: &gpui::Keystroke) -> bool {
    #[cfg(target_os = "macos")]
    {
        keystroke.modifiers.alt && !keystroke.modifiers.platform
    }
    #[cfg(not(target_os = "macos"))]
    {
        keystroke.modifiers.control && !keystroke.modifiers.platform
    }
}

impl PluginWindowView {
    /// The active selection as (lo, hi) character offsets, if there is one:
    /// select-all covers the whole document, a drag or shift-arrows cover
    /// [anchor, caret).
    fn selection_range(&self) -> Option<(usize, usize)> {
        if self.select_all {
            return Some((0, self.input.chars().count()));
        }
        self.selection_anchor
            .map(|a| (a.min(self.caret), a.max(self.caret)))
    }

    /// Delete the active selection and park the caret at its start. Every
    /// edit - typing, Enter, Backspace, Delete, paste - collapses through
    /// here first: an editor where ⌘A then Del keeps the text is not an
    /// editor. Returns whether anything was removed.
    fn delete_selection(&mut self) -> bool {
        let Some((lo, hi)) = self.selection_range() else {
            return false;
        };
        let before: String = self.input.chars().take(lo).collect();
        let after: String = self.input.chars().skip(hi).collect();
        self.input = format!("{before}{after}");
        self.caret = lo;
        self.select_all = false;
        self.selection_anchor = None;
        true
    }

    /// One word left of the caret: past the whitespace, then past the word.
    fn word_left(&self) -> usize {
        let chars: Vec<char> = self.input.chars().collect();
        let mut i = self.caret;
        while i > 0 && chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }

    /// One word right of the caret: past the whitespace, then the word.
    fn word_right(&self) -> usize {
        let chars: Vec<char> = self.input.chars().collect();
        let mut i = self.caret;
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        i
    }

    /// The character offset of the start of the caret's line. The caret
    /// counts characters while the line helper speaks UTF-8 bytes.
    fn line_start_char(&self) -> usize {
        self.input[..caret_line_start(&self.input, self.caret)]
            .chars()
            .count()
    }

    /// The character offset of the end of the caret's line, before the \n.
    fn line_end_char(&self) -> usize {
        let start = caret_line_start(&self.input, self.caret);
        let end = self.input[start..]
            .find('\n')
            .map_or(self.input.len(), |i| start + i);
        self.input[..end].chars().count()
    }
}

fn caret_line(input: &str, caret: usize) -> usize {
    // caret is a character count; slicing by it would panic the moment the
    // input holds a multibyte character (Chinese keys are valid JSON). Walk
    // characters instead.
    input.chars().take(caret).filter(|c| *c == '\n').count()
}

/// One editor line: JSON syntax highlighted segment by segment.
///
/// Keys are the word before a colon outside a string; strings are quoted runs;
/// numbers and punctuation get their own colors. A per-line walk rather than a
/// full parser - enough to read a document at a glance.
fn json_highlighted(line: &str, caret: usize, is_current: bool, theme: Theme) -> gpui::Div {
    let mut segments: Vec<(String, u32)> = Vec::new();
    let mut buf = String::new();
    let mut in_string = false;

    let mut flush =
        |buf: &mut String, kind: TokenKind, theme: &Theme, segments: &mut Vec<(String, u32)>| {
            if !buf.is_empty() {
                let color = match kind {
                    TokenKind::Key => theme.json_key,
                    TokenKind::String => theme.json_string,
                    TokenKind::Number => theme.json_number,
                    TokenKind::Punct => theme.json_punct,
                    TokenKind::Plain => theme.item_text,
                };
                segments.push((buf.clone(), color));
                buf.clear();
            }
        };

    for c in line.chars() {
        match c {
            '"' => {
                // The word before this quote, if any, ends as plain: it is a
                // key only when a colon follows it.
                flush(&mut buf, TokenKind::Plain, &theme, &mut segments);
                in_string = !in_string;
                buf.push(c);
            }
            ':' if !in_string => {
                // The buffer is the key: flush it as one, then the colon as
                // punctuation. Without this keys rendered as plain white.
                flush(&mut buf, TokenKind::Key, &theme, &mut segments);
                segments.push((":".to_string(), theme.json_punct));
            }
            _ if in_string => {
                buf.push(c);
            }
            _ if c.is_ascii_digit() => {
                flush(&mut buf, TokenKind::Plain, &theme, &mut segments);
                buf.push(c);
            }
            _ => {
                flush(&mut buf, TokenKind::Plain, &theme, &mut segments);
                if c.is_whitespace() {
                    segments.push((c.to_string(), theme.item_text));
                } else {
                    segments.push((c.to_string(), theme.json_punct));
                }
            }
        }
    }
    flush(
        &mut buf,
        if in_string {
            TokenKind::String
        } else {
            TokenKind::Plain
        },
        &theme,
        &mut segments,
    );

    // A run of digits is a number: the walk above cannot know whether a digit
    // run ends until the next character, so reclassify whole-digit segments.
    for seg in segments.iter_mut() {
        if !seg.0.is_empty() && seg.0.chars().all(|c| c.is_ascii_digit()) {
            seg.1 = theme.json_number;
        }
    }

    // Build the row: each segment is split at the caret so the bar renders
    // at any character position, not just between segments. Without this the
    // bar only appeared at segment boundaries - and most segments are several
    // characters, so the caret was almost never visible.
    let mut row = div().flex().items_center();
    let mut col = 0usize;
    for (text, seg_color) in segments.iter() {
        if is_current && col < caret && col + text.chars().count() > caret {
            // The caret falls inside this segment: split it.
            let chars: Vec<char> = text.chars().collect();
            let before: String = chars.iter().take(caret - col).collect();
            let after: String = chars.iter().skip(caret - col).collect();
            row = row.child(
                div()
                    .text_color(color(*seg_color))
                    .child(SharedString::from(before)),
            );
            row = row.child(caret_bar(theme));
            row = row.child(
                div()
                    .text_color(color(*seg_color))
                    .child(SharedString::from(after)),
            );
        } else {
            row = row.child(
                div()
                    .text_color(color(*seg_color))
                    .child(SharedString::from(text.clone())),
            );
        }
        col += text.chars().count();
    }
    if is_current && col == caret {
        row = row.child(caret_bar(theme));
    }
    if is_current && segments.is_empty() && caret == 0 {
        row = row.child(caret_bar(theme));
    }
    row
}

fn caret_bar(theme: Theme) -> gpui::Div {
    div()
        .w(px(1.5))
        .h(px(18.0))
        .mx(px(0.5))
        .rounded(px(1.0))
        .bg(color(theme.input_text))
}

impl Drop for PluginWindowView {
    fn drop(&mut self) {
        self.alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // The window is going away: let the plugin release its per-window state.
        self.engine.close_window(&self.source, self.window);
    }
}

impl Render for PluginWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // While dragging the splitter, capture mouse moves at the window level:
        // the strip is 12px, and a fast drag leaves it - the window listener
        // keeps the ratio following the cursor anywhere on screen. Registered
        // per frame, so it exists exactly while a drag is in progress.
        if self
            .drag_start
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            let drag = self.drag_start.clone();
            let ratio = self.split_ratio.clone();
            // The window listener gets &mut App, not the view's Context: notify
            // through the entity id captured here.
            let entity = cx.entity_id();
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, _phase, _win, cx| {
                if let Some((start_x, start_ratio)) =
                    *drag.lock().unwrap_or_else(|e| e.into_inner())
                {
                    let dx = event.position.x / px(1.0) - start_x;
                    *ratio.lock().unwrap_or_else(|e| e.into_inner()) =
                        (start_ratio + dx / 900.0).clamp(0.2, 0.8);
                    cx.notify(entity);
                }
            });
            let drag_for_up = self.drag_start.clone();
            window.on_mouse_event(move |_event: &gpui::MouseUpEvent, _phase, _win, _cx| {
                *drag_for_up.lock().unwrap_or_else(|e| e.into_inner()) = None;
            });
        }

        // Solid, not frosted: a detached window has no blur behind it to tint -
        // the launcher's vibrancy comes from a GPUI window background this one
        // does not use. A translucent panel here just shows the desktop through
        // the text.
        let theme = Theme::build(self.appearance, crate::theme::GlassMode::Solid);

        // Our own title bar. The OS one would be the single piece of chrome we
        // cannot theme, and it would sit above a panel that is otherwise ours.
        let title_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(38.0))
            .px(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(color(theme.item_text))
                            .child(SharedString::from(self.title.clone())),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(color(theme.hint_text))
                            .child(SharedString::from("独立窗口")),
                    ),
            )
            .child(
                // Minimize, then close: a window the user only wants out of
                // the way should come back with its input intact, so minimize is
                // not a loss.
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(5.0))
                            .hover(|style| style.bg(color(theme.item_selected_bg)))
                            .text_size(px(12.0))
                            .text_color(color(theme.hint_text))
                            .child(SharedString::from("–"))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|_view: &mut Self, _event, window, _cx| {
                                    window.minimize_window();
                                }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(5.0))
                            .hover(|style| style.bg(color(theme.item_selected_bg)))
                            .text_size(px(12.0))
                            .text_color(color(theme.hint_text))
                            .child(SharedString::from("✕"))
                            .on_mouse_down(
                                gpui::MouseButton::Left,
                                cx.listener(|_view: &mut Self, _event, window, _cx| {
                                    window.remove_window();
                                }),
                            ),
                    ),
            )
            // Dragging the bar moves the window, exactly like a native one.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|_view: &mut Self, _event, window, _cx| {
                    window.start_window_move();
                }),
            );

        div()
            .id("plugin-window")
            .track_focus(&self.focus_handle)
            .on_key_down(
                cx.listener(|view: &mut Self, event: &KeyDownEvent, window, cx| {
                    view.on_key(event, window, cx);
                }),
            )
            .flex()
            .flex_col()
            .size_full()
            // Rounded corners need a transparent window behind them; without
            // this the square OS background shows through the radius.
            .rounded(px(12.0))
            .overflow_hidden()
            .border_1()
            .border_color(color(theme.panel_border))
            .bg(color(theme.panel))
            .child(title_bar)
            .child(toolbar(theme, self, cx))
            .child(div().h(px(1.0)).bg(color(theme.separator)))
            // The editor and the tree are always side by side: the tree is
            // empty until JSON is valid, but the editor is usable from the
            // first keystroke, and hiding it until then is the worst place to
            // lose what was typed.
            .child({
                // A freshly parsed tree starts open: a formatter the user has to
                // click "展开全部" to see anything hides its answer.
                if self
                    .view
                    .as_ref()
                    .is_some_and(|v| matches!(v, View::Tree { .. }))
                    && !self.tree_auto_expanded
                    && self.tree_expanded.is_empty()
                {
                    if let Some(View::Tree { root }) = &self.view {
                        collect_paths(root, String::new(), &mut self.tree_expanded);
                    }
                    self.tree_auto_expanded = true;
                }
                self.editor_pane(theme, cx)
            })
    }
}

/// The top bar: title, a valid/invalid badge, and the actions.
///
/// Format and minify re-parse the input through serde_json and push the result
/// back into the editor; copy writes the raw input to the clipboard. All three
/// are host operations - the plugin only ever sees text.
fn toolbar(theme: Theme, view: &PluginWindowView, cx: &mut Context<PluginWindowView>) -> gpui::Div {
    // The title lives in the window's own title bar; repeating it here would be
    // noise. The badge is the one thing this bar adds: what the input parses to.
    let empty = view.input.is_empty();
    let (badge, badge_color) = if empty {
        ("空", theme.hint_text)
    } else {
        match &view.view {
            Some(View::Tree { .. }) => ("合法", theme.accent),
            Some(View::Notice {
                level: NoticeLevel::Error,
                ..
            }) => ("非法", theme.accent),
            _ => ("—", theme.hint_text),
        }
    };

    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(38.0))
        .px(px(14.0))
        .child(
            div()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(10.0))
                .text_size(px(11.0))
                .text_color(color(badge_color))
                .bg(color(theme.item_selected_bg))
                .child(SharedString::from(badge)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(tool_button(
                    "格式化",
                    theme,
                    cx,
                    Box::new(|v: &mut PluginWindowView, cx| v.format(cx)),
                    !empty,
                ))
                .child(tool_button(
                    "压缩",
                    theme,
                    cx,
                    Box::new(|v: &mut PluginWindowView, cx| v.minify(cx)),
                    !empty,
                ))
                .child(tool_button(
                    "复制",
                    theme,
                    cx,
                    Box::new(|_v: &mut PluginWindowView, _cx| ()),
                    false,
                ))
                .child(div().w(px(1.0)).h(px(18.0)).bg(color(theme.separator)))
                .child(
                    div()
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .text_size(px(12.0))
                        .text_color(color(theme.panel))
                        .bg(color(theme.accent))
                        .child(SharedString::from("执行 ⌘↩"))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|view: &mut PluginWindowView, _e, _w, cx| {
                                view.format(cx);
                                cx.notify();
                            }),
                        ),
                ),
        )
}

/// One small toolbar button.
fn tool_button(
    label: &str,
    theme: Theme,
    cx: &mut Context<PluginWindowView>,
    action: Box<dyn Fn(&mut PluginWindowView, &mut Context<PluginWindowView>)>,
    enabled: bool,
) -> gpui::Div {
    let fg = if enabled {
        theme.item_text
    } else {
        theme.hint_text
    };
    div()
        .flex()
        .items_center()
        .px(px(10.0))
        .py(px(4.0))
        .rounded(px(6.0))
        .text_size(px(12.0))
        .text_color(color(fg))
        .bg(color(theme.item_selected_bg))
        .hover(move |style| {
            if enabled {
                style.bg(color(theme.accent_soft))
            } else {
                style
            }
        })
        .child(SharedString::from(label.to_string()))
        .on_mouse_down(
            gpui::MouseButton::Left,
            cx.listener(move |view: &mut PluginWindowView, _e, _w, cx| {
                action(view, cx);
                cx.notify();
            }),
        )
}

/// One node of the tree, rendered with its children when expanded.
///
/// The path is the dotted key of this node from the root ("a.b.c"), which is
/// what expand/collapse and the search filter key on: a node is only
/// reachable when its ancestors are open, and a search that matches a deep
/// node has to open the path to it.
fn tree_node_row(
    node: &TreeNode,
    path: String,
    depth: usize,
    expanded: &HashSet<String>,
    query: &str,
    theme: Theme,
    cx: &mut Context<PluginWindowView>,
) -> gpui::Div {
    let self_path = if path.is_empty() {
        node.key.clone()
    } else {
        format!("{path}.{}", node.key)
    };
    let descendant_matches = query.is_empty()
        || node
            .children
            .iter()
            .any(|child| subtree_matches(child, query));
    let visible = query.is_empty()
        || node.key.to_ascii_lowercase().contains(query)
        || node.value.to_ascii_lowercase().contains(query)
        || descendant_matches;
    if !visible {
        return div().child(SharedString::from(""));
    }

    // While searching, a matching path is open so the match is visible rather
    // than hidden behind a collapsed parent.
    let is_open = expanded.contains(&self_path) || !query.is_empty();
    let has_children = !node.children.is_empty();

    // The root comes from the plugin with an empty key; rendering its own row
    // would show a blank line above everything. Its children start at the top.
    if node.key.is_empty() && has_children {
        let mut column = div().flex_col();
        for child in &node.children {
            column = column.child(tree_node_row(
                child,
                String::new(),
                depth,
                expanded,
                query,
                theme,
                cx,
            ));
        }
        return column;
    }

    // Indent guides: one thin vertical line per level above this one, so a
    // parent-child edge is visible without reading the numbers. The guides sit
    // at each 14px step before the node's own arrow.
    let mut guides = div().flex().items_center();
    for _ in 0..depth {
        guides = guides.child(
            div()
                .w(px(1.0))
                .h(px(16.0))
                .mr(px(13.0))
                .bg(color(theme.separator)),
        );
    }
    let mut row = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .h(px(22.0))
        .pl(px(6.0))
        .hover(|style| style.bg(color(theme.item_selected_bg)));
    row = row.child(guides);
    if has_children {
        let click_path = self_path.clone();
        row = row.child(
            div()
                .w(px(14.0))
                .h(px(14.0))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(3.0))
                .text_size(px(10.0))
                .text_color(color(theme.hint_text))
                .child(SharedString::from(if is_open {
                    "\u{25BE}"
                } else {
                    "\u{25B8}"
                }))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |view: &mut PluginWindowView, _e, _w, c| {
                        if view.tree_expanded.contains(&click_path) {
                            view.tree_expanded.remove(&click_path);
                        } else {
                            view.tree_expanded.insert(click_path.clone());
                        }
                        c.notify();
                    }),
                ),
        );
    } else {
        row = row.child(div().w(px(14.0)));
    }
    // key + colon, then the value in its own color: a string is green, a
    // number amber, anything else plain - so a row reads as a type, not just
    // text.
    row = row.child(
        div()
            .text_size(px(12.5))
            .text_color(color(theme.json_key))
            .child(SharedString::from(node.key.clone())),
    );
    row = row.child(
        div()
            .text_size(px(12.5))
            .text_color(color(theme.json_punct))
            .child(SharedString::from(":")),
    );
    if !node.value.is_empty() {
        let value_color = if node.value.starts_with('"') {
            theme.json_string
        } else if node
            .value
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            theme.json_number
        } else {
            theme.item_text
        };
        row = row.child(
            div()
                .text_size(px(11.5))
                .text_color(color(value_color))
                .child(SharedString::from(node.value.clone())),
        );
    }
    // Clicking a node copies it - its key for a container, its key=value for a
    // leaf. No per-node buttons: two "复制" on every row is noise, and the row
    // itself is the obvious thing to click.
    let copy_text = if node.value.is_empty() {
        node.key.clone()
    } else {
        format!("{}={}", node.key, node.value)
    };
    let copy_text_for_click = copy_text.clone();
    row = row.on_mouse_down(
        gpui::MouseButton::Left,
        cx.listener(move |view: &mut PluginWindowView, _e, _w, c| {
            let _ = flint_platform::copy_to_clipboard(&copy_text_for_click);
            view.copied_node = Some(copy_text_for_click.clone());
            c.notify();
        }),
    );

    // The node is a column: its row on top, its children stacked below. Without
    // this wrapper the children were appended to the same horizontal flex as the
    // row, and every node landed on one line.
    let mut column = div().flex_col().child(row);
    if has_children && is_open {
        for child in &node.children {
            column = column.child(tree_node_row(
                child,
                self_path.clone(),
                depth + 1,
                expanded,
                query,
                theme,
                cx,
            ));
        }
    }
    column
}

/// Does this subtree contain a node matching the query? Used to keep an
/// ancestor of a match open while searching.
fn subtree_matches(node: &TreeNode, query: &str) -> bool {
    node.key.to_ascii_lowercase().contains(query)
        || node.value.to_ascii_lowercase().contains(query)
        || node
            .children
            .iter()
            .any(|child| subtree_matches(child, query))
}

/// Open a detached plugin window.
///
/// Fire-and-forget: callers run inside gpui event callbacks, where blocking
/// on the async open freezes the event loop the window needs to finish
/// opening — a deadlock, not a slow window. The window reports its own
/// failures through the log; the caller lists a placeholder in the strip.
pub fn open(cx: &mut App, engine: Arc<Engine>, spec: WindowSpec) {
    // The plugin's size hint wins over the default: a split editor and tree
    // needs room, and the host's default should not fight the plugin about it.
    let (w, h) = spec
        .size_hint
        .unwrap_or((WINDOW_WIDTH as u32, 620.0 as u32));
    let bounds = gpui::Bounds::centered(None, gpui::size(px(w as f32), px(h as f32)), cx);
    let spec_for_view = spec.clone();
    let open_result = cx.open_window::<PluginWindowView>(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            // No OS title bar: this window draws its own, so it can follow the
            // light/dark setting like every other surface Flint owns.
            titlebar: None,
            kind: gpui::WindowKind::Normal,
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            // Transparent, so the rounded corners we draw are not clipped by a
            // square OS background behind them.
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.activate_window();
            let view = cx.new(|cx| PluginWindowView::new(engine, spec_for_view, cx));
            // A window you have to click into before typing is a window that
            // feels broken. Focus the input the moment it appears.
            let handle = view.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
            view
        },
    );
    // Consume the async open task on the event loop: nothing here may
    // wait for it. Failures are logged; the window simply never appears.
    // The awaiter must be detached: a dropped task handle cancels the open,
    // and this gpui build only runs tasks that nothing drops prematurely.
    // Detached, the open completes - and the awaiter then activates the app:
    // the launcher hides itself for this window, and without activation a
    // Normal window of a background app sits behind every other window.
    cx.spawn(async move |cx| match open_result.await {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                cx.activate(true);
            });
        }
        Err(error) => {
            tracing::warn!(target: "flint", %error, "could not open a plugin window")
        }
    })
    .detach();
}
