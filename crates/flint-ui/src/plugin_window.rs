//! A plugin's window when it lives on its own.
//!
//! The attached mode reuses the launcher's page stack: the plugin's content sits
//! below the search box and the window strip switches between them. Detached
//! mode has none of that - it is a real OS window with its own title bar, its
//! own focus and its own lifetime.
//!
//! Both modes render the same `View` from the same plugin, which is the point:
//! where a window lives is a user preference, not a plugin concern.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use flint_host::Engine;
use flint_protocol::{
    Action, Icon, LauncherItem, ListFilter, NoticeLevel, TreeNode, View, WindowEvent,
    WindowEventKind,
};
use gpui::{
    App, Context, FocusHandle, ImageSource, IntoElement, KeyDownEvent, ParentElement, Render,
    ScrollHandle, ScrollStrategy, SharedString, Styled, UniformListScrollHandle, Window, div, img,
    point, prelude::*, px, uniform_list,
};

use crate::gpui_window::color;
use crate::theme::Theme;

const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(80);
const WINDOW_WIDTH: f32 = 960.0;
/// The line-number column's width. The click mapping adds this to the row's
/// measured left edge to get the text column's origin, so both must agree.
const GUTTER_W: f32 = 34.0;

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
    /// Font size for the editor pane.
    pub editor_font_size: u32,
    /// Font size for the tree pane.
    pub tree_font_size: u32,
    /// Set to false when the window goes away.
    pub alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether this plugin wants its own taskbar/Dock entry.
    pub standalone: bool,
    /// The plugin's icon path, if declared.
    pub icon: Option<std::path::PathBuf>,
}

pub struct PluginWindowView {
    /// Which palette to draw with. A detached window is still Flint's window:
    /// an OS title bar would be the one piece of chrome we do not control.
    appearance: crate::theme::Appearance,
    /// Font size for the editor pane, from the user's settings.
    editor_font_size: u32,
    /// Font size for the tree pane, from the user's settings.
    tree_font_size: u32,
    engine: Arc<Engine>,
    source: String,
    window: u64,
    title: String,
    input_label: String,
    /// The document plus its keyboard grammar, in the host's shared
    /// `EditorModel`: every text surface the host draws gets the same
    /// editing behavior, and the rules are tested without a window.
    editor: flint_core::EditorModel,
    view: Option<View>,
    /// Editor/tree split ratio, shared with the window-level drag listener
    /// (a 'static closure cannot borrow `self`).
    split_ratio: std::sync::Arc<std::sync::Mutex<f32>>,
    /// Where the caret bar is drawn, gliding toward the caret each frame. Zed's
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
    /// The editor line list's scroll handle: the wheel scrolls the pane and
    /// caret motion scrolls the viewport to keep the caret visible.
    editor_scroll: UniformListScrollHandle,
    /// The tree pane's scroll handle: the wheel scrolls an overflowing tree.
    tree_scroll: ScrollHandle,
    /// Last seen scroll offsets of both panes, for synchronized scrolling:
    /// whichever pane moved maps its progress onto the other. Cached so the
    /// tick can tell "the user moved this pane" from "we just moved that one".
    sync_editor_scroll: f32,
    sync_tree_scroll: f32,
    /// Drag state for the splitter: where it started and what ratio that was.
    drag_start: std::sync::Arc<std::sync::Mutex<Option<(f32, f32)>>>,
    /// Nodes expanded in a tree view, keyed by their dotted path ("a.b.c"). A
    /// tree is data plus a view state: the plugin hands over the document, the
    /// host decides what is open.
    tree_expanded: HashSet<String>,
    /// The tree's search filter. Empty shows everything.
    tree_search: String,
    /// The ⌘F search box's query. When non-empty the editor shows only
    /// matching lines (highlighted) and ↑↓ jump between occurrences.
    search_query: String,
    /// Whether the search box has focus: keystrokes edit the query instead
    /// of the document until it closes.
    search_focused: bool,
    /// Which occurrence of the search query the caret sits on.
    match_index: usize,
    /// What was just copied from the tree, shown briefly so a copy is felt.
    /// `copied_at` retires the note on the next tick past two seconds - a
    /// "已复制" that never leaves is a stale lie.
    copied_node: Option<String>,
    copied_at: Option<Instant>,
    /// Whether the tree has been auto-expanded once. Without this, collapse
    /// all empties the set and the next render "helpfully" expands it again -
    /// collapse all would do nothing.
    tree_auto_expanded: bool,
    focus_handle: FocusHandle,
    caret_on: bool,
    pending: Option<(Instant, String)>,
    tx: std::sync::mpsc::Sender<WindowEvent>,
    rx: std::sync::mpsc::Receiver<View>,
    /// Decoded thumbnails for `Icon::Blob` entries of this plugin, keyed by
    /// blob key. Loaded once per key; a bad image caches `None` so it is not
    /// decoded again every frame.
    blob_icons: HashMap<String, Option<ImageSource>>,
    /// Scroll position of the generic list view.
    list_scroll: ScrollHandle,
    /// Set when the window should close: the controller below owns the window
    /// handle, the key handler only owns the intent.
    close_requested: bool,
    /// Flipped off in `Drop`, which is what tells the launcher to forget it.
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Whether this plugin wants its own taskbar/Dock entry. Read when the
    /// window goes away: on macOS that entry belongs to the process, so the
    /// window has to hand it back.
    standalone: bool,
    /// The plugin's icon, decoded once when the window is built.
    ///
    /// Decoded here rather than per frame: the title bar is redrawn on every
    /// caret blink, and a PNG decode on that clock would be pure waste. `None`
    /// means the plugin declared no icon, or declared one that is not a usable
    /// image - the title bar simply shows the name.
    icon: Option<ImageSource>,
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
            input: _,
            view,
            size_hint: _,
            appearance,
            editor_font_size,
            tree_font_size,
            alive,
            standalone,
            icon,
        } = spec;
        let _ = appearance;
        // Read and decode once. A malformed icon is not worth refusing the
        // window over: the plugin still works, its title bar is just plainer.
        let icon_png = icon.as_deref().and_then(crate::icons::png_bytes_from_path);
        let icon = icon_png.as_deref().and_then(crate::icons::image_from_png);
        let (tx, request_rx) = std::sync::mpsc::channel::<WindowEvent>();
        let (result_tx, rx) = std::sync::mpsc::channel::<View>();

        // Same shape as the attached mode's worker: the plugin call must never
        // run on the UI thread, or a slow plugin freezes the window mid-word.
        {
            let engine = engine.clone();
            let source = source.clone();
            std::thread::Builder::new()
                .name("flint-plugin-window-detached".to_string())
                .spawn(move || {
                    while let Ok(event) = request_rx.recv() {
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
            std::fs::read_to_string(&path).unwrap_or(initial_input)
        };
        // Read again for the reopen re-query: the literal below moves `loaded`.
        // The snapshot seeds the debounce queue: a reopened window holds what
        // the last session typed, and the tree must parse it without waiting
        // for the user to touch a key. The timer loop sends it on its first
        // tick, the worker answers with a tree, and the pane fills itself.
        let loaded_snapshot = loaded.clone();
        let view = Self {
            appearance,
            editor_font_size,
            tree_font_size,
            engine,
            source,
            window,
            title,
            input_label,
            editor: flint_core::EditorModel::new(loaded),
            view: Some(view),
            split_ratio: std::sync::Arc::new(std::sync::Mutex::new(0.5)),
            caret_display: 0.0,
            dragging: false,
            editor_origin_x: 0.0,
            editor_scroll: UniformListScrollHandle::new(),
            tree_scroll: ScrollHandle::new(),
            sync_editor_scroll: 0.0,
            sync_tree_scroll: 0.0,
            drag_start: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tree_expanded: HashSet::new(),
            tree_search: String::new(),
            search_query: String::new(),
            search_focused: false,
            match_index: 0,
            copied_node: None,
            copied_at: None,
            tree_auto_expanded: false,
            focus_handle: cx.focus_handle(),
            caret_on: true,
            // Empty text has nothing to parse; skip the round-trip.
            pending: (!loaded_snapshot.trim().is_empty())
                .then(|| (std::time::Instant::now(), loaded_snapshot)),
            tx,
            rx,
            blob_icons: HashMap::new(),
            list_scroll: ScrollHandle::new(),
            close_requested: false,
            alive,
            standalone,
            icon,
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
                        let caret = view.editor.caret() as f32;
                        if (caret - view.caret_display).abs() > 0.5 {
                            view.caret_display += (caret - view.caret_display) * 0.3;
                            dirty = true;
                        } else if (caret - view.caret_display).abs() > 0.01 {
                            // Snap when close: the easing asymptotes, and a
                            // caret_display that never lands exactly on the
                            // caret makes the overlay draw nothing at rest -
                            // Enter at the end of the document parked the caret
                            // one past the last row's slice and it vanished.
                            view.caret_display = caret;
                            dirty = true;
                        }
                        if let Some((at, _)) = &view.pending
                            && at.elapsed() >= DEBOUNCE
                            && let Some((_, text)) = view.pending.take()
                        {
                            let _ = view.tx.send(WindowEvent {
                                window: view.window,
                                kind: WindowEventKind::Input,
                                text,
                                item: None,
                                action: None,
                            });
                        }
                        while let Ok(next) = view.rx.try_recv() {
                            view.view = Some(next);
                            dirty = true;
                        }
                        // The copy note retires after two seconds.
                        if let Some(at) = view.copied_at
                            && at.elapsed() >= std::time::Duration::from_secs(2)
                        {
                            view.copied_node = None;
                            view.copied_at = None;
                            dirty = true;
                        }
                        // Synchronized scrolling: whichever pane the user
                        // just moved maps its progress (0..1 of its own
                        // scrollable height) onto the other. Comparing both
                        // panes against the cached offsets is what keeps the
                        // two mappings from feeding back into each other.
                        if view.sync_scrolling() {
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
        self.pending = Some((Instant::now(), self.editor.text().to_string()));
        // Typing is persisted too, not just toolbar actions: a crash or a
        // close mid-thought should not lose the sentence being written.
        let path = std::path::Path::new("/tmp/flint-plugin-input")
            .join(format!("{}.txt", sanitize(&self.source)));
        let _ = std::fs::write(&path, self.editor.text());
    }

    /// True when the plugin is driving a plain list/text window rather than
    /// the JSON split editor.
    fn is_generic_view(&self) -> bool {
        matches!(
            self.view,
            Some(View::List { .. }) | Some(View::Text { .. }) | Some(View::Notice { .. })
        )
    }

    /// Send one list interaction (row click, filter chip, toolbar action) to
    /// the plugin and let its answer replace the view.
    fn send_action(&mut self, action: Option<String>, item: Option<u64>, cx: &mut Context<Self>) {
        let event = WindowEvent {
            window: self.window,
            kind: WindowEventKind::Action,
            text: self.editor.text().to_string(),
            item,
            action,
        };
        let _ = self.tx.send(event);
        cx.notify();
    }

    /// Load and decode any `Icon::Blob` thumbnails the current list uses.
    fn ensure_blob_icons(&mut self) {
        let Some(View::List { items, .. }) = &self.view else {
            return;
        };
        let data_dir = flint_platform::data_dir();
        let mut missing = Vec::new();
        for item in items {
            if let Icon::Blob { key } = &item.icon
                && !self.blob_icons.contains_key(key)
            {
                missing.push(key.clone());
            }
        }
        for key in missing {
            let decoded = flint_host::blob::get(&data_dir, &self.source, &key)
                .ok()
                .flatten()
                .and_then(|bytes| crate::icons::image_from_png(&bytes));
            self.blob_icons.insert(key, decoded);
        }
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let command = is_modifier(&event.keystroke);

        // The search box takes every keystroke while it is open: typing
        // edits the query, ↑↓ walk matches, Enter/Escape close it.
        if self.search_focused {
            match key {
                "escape" | "enter" => {
                    self.search_focused = false;
                    cx.notify();
                }
                "backspace" => {
                    self.search_query.pop();
                    self.match_index = 0;
                    cx.notify();
                }
                "up" | "arrowup" => self.step_match(-1, cx),
                "down" | "arrowdown" => self.step_match(1, cx),
                _ => {
                    if let Some(ch) = event.keystroke.key_char.as_deref()
                        && !ch.is_empty()
                        && !ch.chars().any(|c| c.is_control())
                    {
                        self.search_query.push_str(ch);
                        self.match_index = 0;
                        cx.notify();
                    }
                }
            }
            return;
        }

        // List/text windows use the window's input as a single-line filter
        // box: no JSON grammar, no find-in-document panel.
        if self.is_generic_view() {
            if key == "escape" {
                self.close_requested = true;
                window.remove_window();
                return;
            }
            match key {
                "enter" | "tab" => {}
                "backspace" => {
                    self.editor.backspace();
                    self.queue();
                }
                "v" if command => self.paste(cx),
                "a" if command => self.editor.select_all(),
                "left" | "arrowleft" => self.editor.move_left(false),
                "right" | "arrowright" => self.editor.move_right(false),
                "home" => self.editor.move_line_start(false),
                "end" => self.editor.move_line_end(false),
                _ => {
                    let typed: String = event
                        .keystroke
                        .key_char
                        .as_deref()
                        .unwrap_or_default()
                        .chars()
                        .filter(|c| !c.is_control())
                        .collect();
                    if !typed.is_empty() {
                        let chars: Vec<char> = typed.chars().collect();
                        if let [ch] = chars[..] {
                            self.editor.type_char(ch);
                        } else {
                            self.editor.insert_raw(&typed);
                        }
                        self.queue();
                    }
                }
            }
            cx.notify();
            return;
        }

        // ⌘F opens (or closes) the search box - the standard door.
        if command && key == "f" {
            self.search_focused = !self.search_focused;
            if self.search_focused {
                self.match_index = 0;
            }
            cx.notify();
            return;
        }

        // The editing grammar lives in `flint_core::EditorModel`; this
        // handler only maps keystrokes onto it. The model owns text, caret
        // and selection as one fact, so every edit path replaces what is
        // selected and every motion doubles as a selection with Shift.
        let extend = event.keystroke.modifiers.shift;
        let word = is_word_modifier(&event.keystroke);
        match key {
            "escape" => {
                self.close_requested = true;
                window.remove_window();
                return;
            }
            // Word motion: Option+arrows on macOS, Ctrl+arrows on Windows.
            _ if word && key == "left" => self.editor.move_word_left(extend),
            _ if word && key == "right" => self.editor.move_word_right(extend),
            // Line ends: ⌘←/→ on macOS, Home/End on Windows. ⌘↑/↓ and
            // Ctrl+Home/End go to the document ends.
            _ if command && key == "left" => self.editor.move_line_start(extend),
            _ if command && key == "right" => self.editor.move_line_end(extend),
            _ if command && matches!(key, "up" | "arrowup") => self.editor.move_doc_start(extend),
            _ if command && matches!(key, "down" | "arrowdown") => self.editor.move_doc_end(extend),
            // Arrows, both spellings (gpui names them "left"/"right").
            "left" | "arrowleft" => self.editor.move_left(extend),
            "right" | "arrowright" => self.editor.move_right(extend),
            // Up/down keep the goal column across shorter lines - the
            // model remembers where a run of presses was heading.
            "up" | "arrowup" => self.editor.move_up(extend),
            "down" | "arrowdown" => self.editor.move_down(extend),
            "home" => {
                if command {
                    self.editor.move_doc_start(extend);
                } else {
                    self.editor.move_line_start(extend);
                }
            }
            "end" => {
                if command {
                    self.editor.move_doc_end(extend);
                } else {
                    self.editor.move_line_end(extend);
                }
            }
            // ⌘↩ runs the primary toolbar action (format the input) - the
            // shortcut the "执行 ⌘↩" button has always promised.
            "enter" if command => self.format(cx),
            // Enter with Zed's auto-indent; Backspace collapses an empty
            // pair; forward delete takes the character after the caret.
            "enter" => {
                self.editor.newline();
                self.queue();
            }
            "backspace" => {
                self.editor.backspace();
                self.queue();
            }
            "delete" => {
                self.editor.delete_forward();
                self.queue();
            }
            // Tab indents two spaces: JSON never uses literal tabs, and a
            // hard tab in a hand-drawn editor misaligns every row after it.
            "tab" => {
                self.editor.indent();
                self.queue();
            }
            // Clipboard. ⌘C copies the selection or the whole document;
            // ⌘X cuts the selection or the whole current line, the
            // TextEdit convention.
            "a" if command => self.editor.select_all(),
            // Undo/redo: ⌘Z / ⇧⌘Z on macOS, Ctrl+Z / Ctrl+Y and Ctrl+Shift+Z
            // elsewhere. The model coalesces typing runs and keeps redo until
            // a new edit replaces it.
            "z" if command => {
                let changed = if extend {
                    self.editor.redo()
                } else {
                    self.editor.undo()
                };
                if changed {
                    self.queue();
                }
            }
            "y" if command => {
                if self.editor.redo() {
                    self.queue();
                }
            }
            "c" if command => {
                let text = self.editor.copy_text();
                if !text.is_empty() {
                    let _ = flint_platform::copy_to_clipboard(&text);
                }
            }
            "x" if command => {
                let cut = self.editor.cut_text();
                if !cut.is_empty() {
                    let _ = flint_platform::copy_to_clipboard(&cut);
                }
                self.queue();
            }
            "v" if command => self.paste(cx),
            _ => {
                let typed: String = event
                    .keystroke
                    .key_char
                    .as_deref()
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| !c.is_control())
                    .collect();
                if !typed.is_empty() {
                    // One plain character goes through Zed's rules:
                    // auto-close a pair, step over a twin closer,
                    // auto-outdent a closer that starts a line. A burst
                    // (an IME commit) inserts as-is.
                    let chars: Vec<char> = typed.chars().collect();
                    if let [ch] = chars[..] {
                        self.editor.type_char(ch);
                    } else {
                        self.editor.insert_raw(&typed);
                    }
                    self.queue();
                }
            }
        }
        // Keep the caret row in view: arrows, Home/End and edits all land on
        // some line, and the viewport follows at Nearest distance.
        let line = caret_line(self.editor.text(), self.editor.caret());
        self.editor_scroll
            .scroll_to_item(line, ScrollStrategy::Nearest);
        cx.notify();
    }

    /// The generic list view: filter chips, toolbar actions, and rows that
    /// send their primary action on click and render secondary actions as
    /// buttons (e.g. 删除). Thumbnails come from `Icon::Blob`.
    fn list_body(
        &self,
        items: &[LauncherItem],
        filters: &[ListFilter],
        actions: &[Action],
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut body = div().flex().flex_col().flex_1().min_h(px(0.0));
        if !filters.is_empty() || !actions.is_empty() {
            let mut bar = div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .px(px(14.0))
                .py(px(8.0));
            for filter in filters {
                let id = filter.id.clone();
                let label = match filter.count {
                    Some(count) => format!("{} {}", filter.label, count),
                    None => filter.label.clone(),
                };
                let selected = filter.selected;
                bar = bar.child(
                    div()
                        .id(format!("filter-{}", filter.id))
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .text_size(px(11.0))
                        .bg(color(if selected {
                            theme.accent
                        } else {
                            theme.item_selected_bg
                        }))
                        .text_color(color(if selected {
                            theme.panel
                        } else {
                            theme.item_text
                        }))
                        .hover(move |style| style.bg(color(theme.accent)))
                        .child(label)
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut Self, _event, _window, cx| {
                                view.send_action(Some(id.clone()), None, cx);
                            }),
                        ),
                );
            }
            for action in actions {
                let id = action.id.clone();
                bar = bar.child(
                    div()
                        .id(format!("toolbar-{}", action.id))
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .text_size(px(11.0))
                        .bg(color(theme.item_selected_bg))
                        .text_color(color(theme.item_text))
                        .hover(move |style| style.bg(color(theme.accent)))
                        .child(action.title.clone())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut Self, _event, _window, cx| {
                                view.send_action(Some(id.clone()), None, cx);
                            }),
                        ),
                );
            }
            body = body
                .child(bar)
                .child(div().h(px(1.0)).bg(color(theme.separator)));
        }

        if items.is_empty() {
            return body.child(
                div()
                    .flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .text_size(px(12.0))
                    .text_color(color(theme.hint_text))
                    .child("没有内容".to_string()),
            );
        }

        let artwork = crate::brand::Artwork::for_appearance(theme.appearance);
        let mut list = div().flex().flex_col().py(px(4.0));
        for item in items {
            let item_id = item.id;
            let primary = item.primary_action().map(|action| action.id.clone());
            let mut row = div()
                .id(("list-row", item_id))
                .flex()
                .items_center()
                .gap_3()
                .px(px(14.0))
                .py(px(8.0))
                .cursor_pointer()
                .hover(move |style| style.bg(color(theme.item_selected_bg)))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |view: &mut Self, _event, _window, cx| {
                        view.send_action(
                            Some(primary.clone().unwrap_or_else(|| "open".to_string())),
                            Some(item_id),
                            cx,
                        );
                    }),
                );
            let icon = match &item.icon {
                Icon::Blob { key } => self.blob_icons.get(key).cloned().flatten().map(|icon| {
                    gpui::img(icon)
                        .w(px(40.0))
                        .h(px(40.0))
                        .rounded(px(4.0))
                        .flex_shrink_0()
                        .into_any_element()
                }),
                Icon::Symbol { name } => crate::ui_icons::icon(name, artwork).map(|icon| {
                    gpui::img(icon)
                        .w(px(16.0))
                        .h(px(16.0))
                        .flex_shrink_0()
                        .into_any_element()
                }),
                _ => None,
            };
            if let Some(icon) = icon {
                row = row.child(icon);
            }
            let mut texts = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(color(theme.item_text))
                        .child(item.title.clone()),
                );
            if let Some(subtitle) = &item.subtitle {
                texts = texts.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.item_subtitle))
                        .child(subtitle.clone()),
                );
            }
            row = row.child(texts);
            for action in item.actions.iter().filter(|action| !action.primary) {
                let action_id = action.id.clone();
                row = row.child(
                    div()
                        .id(format!("row-action-{}-{}", item_id, action.id))
                        .cursor_pointer()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .text_size(px(11.0))
                        .text_color(color(theme.accent))
                        .hover(move |style| style.bg(color(theme.item_selected_bg)))
                        .child(action.title.clone())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut Self, _event, _window, cx| {
                                view.send_action(Some(action_id.clone()), Some(item_id), cx);
                            }),
                        ),
                );
            }
            list = list.child(row);
        }
        body.child(
            div()
                .id("plugin-list-scroll")
                .flex_1()
                .min_h(px(0.0))
                .overflow_scroll()
                .track_scroll(&self.list_scroll)
                .child(list),
        )
    }

    /// The split body: editor on the left, tree on the right. The right pane
    /// shows a notice until the JSON is valid, but the two are always side by
    /// side - hiding the editor until then is where typed text gets lost.
    fn editor_pane(&self, theme: Theme, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        // The split is draggable: a grab strip between the two panes, like any
        // real tool's splitter. The ratio is clamped so neither pane can vanish.
        // The row width comes from the live window, never a constant: the
        // plugin's size hint and the user resizing both leave any guess behind,
        // and the panes must split the true width or they drift unequal.
        let ratio = *self.split_ratio.lock().unwrap_or_else(|e| e.into_inner());
        let row_w = (window.bounds().size.width / px(1.0) - 2.0).max(12.0);
        let editor_w = px(ratio * (row_w - 12.0));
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
        if self.editor.text().is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(self.editor.text()) {
            self.set_input(
                &serde_json::to_string_pretty(&value).unwrap_or_default(),
                cx,
            );
        }
    }

    /// Compact the input, push it back, and let the plugin re-parse.
    fn minify(&mut self, cx: &mut Context<Self>) {
        if self.editor.text().is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(self.editor.text()) {
            self.set_input(&serde_json::to_string(&value).unwrap_or_default(), cx);
        }
    }

    /// Paste the clipboard into the input at the caret, replacing whatever
    /// is selected - select-all, a drag, or a shift-arrow run.
    fn paste(&mut self, cx: &mut Context<Self>) {
        if let Ok(contents) = flint_platform::clipboard_text()
            && !contents.is_empty()
        {
            self.editor.paste(&contents);
            self.queue();
            self.follow_caret();
            cx.notify();
        }
    }

    /// Replace the input text and re-ask the plugin, keeping the caret at the
    /// end (the text it just produced is what the user now reads). The text is
    /// persisted so a reopened window starts where the user left off.
    fn set_input(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor.set_text(text);
        self.caret_display = text.chars().count() as f32;
        self.follow_caret();
        let _ = self.tx.send(WindowEvent {
            window: self.window,
            kind: WindowEventKind::Input,
            text: text.to_string(),
            item: None,
            action: None,
        });
        let path = std::path::Path::new("/tmp/flint-plugin-input")
            .join(format!("{}.txt", sanitize(&self.source)));
        let _ = std::fs::write(&path, text);
        cx.notify();
    }

    /// Scroll the line list so the caret's row is visible. Called after any
    /// edit that can move the caret far (paste, format) - the keyboard path
    /// does the same at the end of `on_key`.
    fn follow_caret(&mut self) {
        let line = caret_line(self.editor.text(), self.editor.caret());
        self.editor_scroll
            .scroll_to_item(line, ScrollStrategy::Nearest);
    }

    /// Move to the previous/next occurrence of the search query and put
    /// the caret on it. Occurrences are case-insensitive, at char offsets;
    /// the caret lands on the first character of the match.
    fn step_match(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.search_query.is_empty() {
            return;
        }
        let text = self.editor.text().to_string();
        let occurrences = match_occurrences(&text, &self.search_query);
        if occurrences.is_empty() {
            return;
        }
        let len = occurrences.len() as i64;
        let mut idx = self.match_index as i64 + delta as i64;
        idx = idx.rem_euclid(len);
        self.match_index = idx as usize;
        let caret = occurrences[idx as usize];
        self.editor.click(caret);
        self.caret_display = caret as f32;
        self.follow_caret();
        cx.notify();
    }

    /// Map whichever pane just scrolled onto the other, proportionally. True
    /// when a pane moved and the other was re-positioned.
    ///
    /// GPUI scroll offsets run negative (scrolling down drives y toward
    /// -max_offset), so the progress is read as -offset and written back
    /// negated: a positive offset would clamp to zero and the pane would
    /// never move.
    fn sync_scrolling(&mut self) -> bool {
        let editor_off = -self.editor_scroll.0.borrow().base_handle.offset().y / px(1.0);
        let tree_off = -self.tree_scroll.offset().y / px(1.0);
        let editor_moved = (editor_off - self.sync_editor_scroll).abs() > 0.5;
        let tree_moved = (tree_off - self.sync_tree_scroll).abs() > 0.5;
        self.sync_editor_scroll = editor_off;
        self.sync_tree_scroll = tree_off;

        let editor_max = self.editor_scroll.0.borrow().base_handle.max_offset().y / px(1.0);
        let tree_max = self.tree_scroll.max_offset().y / px(1.0);
        if editor_moved && !tree_moved && editor_max > 1.0 && tree_max > 1.0 {
            // The editor scrolled: the tree follows at the same progress.
            let target = (editor_off / editor_max * tree_max).clamp(0.0, tree_max);
            self.tree_scroll.set_offset(point(px(0.0), px(-target)));
            return true;
        }
        if tree_moved && !editor_moved && editor_max > 1.0 && tree_max > 1.0 {
            // The tree scrolled: the editor follows at the same progress.
            let target = (tree_off / tree_max * editor_max).clamp(0.0, editor_max);
            self.editor_scroll
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(-target)));
            return true;
        }
        false
    }

    /// The window's input editor: a line-number gutter beside syntax-highlighted
    /// JSON text, with a caret drawn at its column. A click moves the caret.
    fn input_editor(&self, theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        // Empty: a placeholder and a blinking caret - and the whole pane is
        // already the editor. A click anywhere parks the caret (there is only
        // one place for it: the start), instead of the pane ignoring the
        // mouse until text exists.
        if self.editor.text().is_empty() {
            return div()
                .flex_col()
                .size_full()
                .cursor_text()
                .on_mouse_down(
                    gpui::MouseButton::Right,
                    cx.listener(|view: &mut Self, _e, _w, cx| {
                        view.paste(cx);
                    }),
                )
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
                .child({
                    // Measure the text column's origin so the overlay caret
                    // lands at the true first column, the same as the
                    // populated branch does for its rows.
                    let entity = cx.entity();
                    let measure = gpui::canvas(
                        |_, _, _| (),
                        move |bounds, _t, _window, cx: &mut gpui::App| {
                            let origin = bounds.origin.x / px(1.0);
                            entity.update(cx, |view, _| {
                                if view.editor_origin_x != origin {
                                    view.editor_origin_x = origin;
                                }
                            });
                        },
                    )
                    .h(px(0.0));
                    div()
                        .flex()
                        .flex_1()
                        .flex_col()
                        .items_start()
                        .px(px(crate::gpui_window::INPUT_PADDING_X))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(|view: &mut Self, _e, _w, cx| {
                                view.editor.click(0);
                                view.caret_display = 0.0;
                                view.dragging = true;
                                cx.notify();
                            }),
                        )
                        .on_mouse_move(cx.listener(|view: &mut Self, _e, _w, cx| {
                            if view.dragging {
                                view.editor.drag(0);
                                cx.notify();
                            }
                        }))
                        .on_mouse_up(
                            gpui::MouseButton::Left,
                            cx.listener(|view: &mut Self, _e, _w, _c| {
                                view.dragging = false;
                            }),
                        )
                        .child(measure)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                // An explicit height: the overlay caret's
                                // h_full resolves against it, and an auto-height
                                // row leaves it 0 - the bar vanished in the
                                // empty editor.
                                .h(px(editor_row_height(self.editor_font_size)))
                                .child(
                                    div()
                                        .text_size(px(self.editor_font_size as f32))
                                        .text_color(color(theme.hint_text))
                                        .child("输入 JSON…".to_string()),
                                )
                                // Last child, so the caret paints OVER the
                                // placeholder glyph it sits at - the first
                                // column is exactly where that glyph begins,
                                // and a bar underneath it would be invisible.
                                .child(caret_overlay(
                                    cx.entity(),
                                    String::new(),
                                    0,
                                    theme.input_text,
                                    0,
                                    true,
                                )),
                        )
                });
        }

        let lines: Vec<String> = self.editor.text().split('\n').map(String::from).collect();
        // Row height follows the font: the caret bar, the selection highlight
        // and the click hit area all scale with the setting instead of the
        // text outgrowing its 20px rows at large sizes.
        let row_h = editor_row_height(self.editor_font_size);

        // Per-line start offsets: what slice of the document each row owns,
        // for click mapping and the caret overlay. Computed once per frame.
        let mut starts: Vec<usize> = Vec::with_capacity(lines.len());
        let mut offset = 0usize;
        for line in &lines {
            starts.push(offset);
            offset += line.chars().count() + 1;
        }
        let text = self.editor.text().to_string();
        let sel = self.editor.selection_range();
        let caret_row = caret_line(&text, self.editor.caret());
        let font_size = self.editor_font_size as f32;

        // The ⌘F filter: only matching lines are rows (their numbers stay
        // original), and the matched text is highlighted in each row.
        let query = self.search_query.to_lowercase();
        let visible: Vec<usize> = (0..lines.len())
            .filter(|&i| query.is_empty() || lines[i].to_lowercase().contains(&query))
            .collect();

        // The line list, virtualized: only the visible rows are built, and the
        // wheel scrolls the pane. Line numbers live in each row, so the gutter
        // and the text can never drift apart while scrolling.
        let entity = cx.entity();
        let entity_fill = entity.clone();
        let entity_drag_end = entity.clone();
        let entity_up = entity.clone();
        let list = uniform_list("editor-lines", visible.len(), move |range, _window, _cx| {
            let mut out = Vec::with_capacity(range.len());
            for &i in &visible[range.clone()] {
                let line = &lines[i];
                let offset = starts[i];
                let is_current = i == caret_row;
                // A selection covers the rows between its ends; a caret
                // alone covers its own row.
                let in_selection = sel
                    .map(|(lo, hi)| {
                        let row_lo = caret_line(&text, lo);
                        let row_hi = caret_line(&text, hi);
                        i >= row_lo && i <= row_hi && (row_lo != row_hi || lo != hi)
                    })
                    .unwrap_or(false)
                    || is_current;
                // Owned copies: the closures below outlive this loop
                // iteration, and borrowing would dangle with it.
                let line_text = line.clone();
                let line_text2 = line.clone();
                let entity_click = entity.clone();
                let entity_drag = entity.clone();
                let entity_overlay = entity.clone();

                // The first visible row measures the text column's true
                // left edge with a zero-size canvas: mouse events arrive
                // in window coordinates, and this origin is what turns
                // them into columns.
                let is_first = i == range.start;
                // Full width, not content width: a content-sized row
                // shrinks an empty line to gutter + caret width, and the
                // row's overflow mask then clips the caret off at the
                // gutter's edge - the "caret disappears after Enter" the
                // screenshot kept showing. Full-width rows also give the
                // selection highlight and the click hit area the entire
                // line, which is what a real editor draws.
                let mut row = div().flex().h(px(row_h)).overflow_hidden().w_full();
                if is_first {
                    let entity = entity.clone();
                    row = row.child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |bounds, _t, _window, cx: &mut gpui::App| {
                                let origin = bounds.origin.x / px(1.0) + GUTTER_W;
                                entity.update(cx, |view, _| {
                                    if view.editor_origin_x != origin {
                                        view.editor_origin_x = origin;
                                    }
                                });
                            },
                        )
                        .w(px(0.0))
                        .h(px(0.0)),
                    );
                }
                row = row
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        move |event: &gpui::MouseDownEvent, window, cx| {
                            let (origin_x, font_size) = entity_click.update(cx, |view, _| {
                                (view.editor_origin_x, view.editor_font_size as f32)
                            });
                            let x = event.position.x / px(1.0) - origin_x;
                            let column = click_column(window, &line_text, x, font_size);
                            entity_click.update(cx, |view, cx| {
                                view.editor
                                    .click(offset + column.min(line_text.chars().count()));
                                // A click is a jump, not a glide: the bar
                                // lands where the pointer did, immediately.
                                view.caret_display = view.editor.caret() as f32;
                                view.dragging = true;
                                cx.notify();
                            });
                            // The row handled it: the list's own
                            // click-to-end listener must not fire too.
                            cx.stop_propagation();
                        },
                    )
                    .on_mouse_move(move |event: &gpui::MouseMoveEvent, window, cx| {
                        let dragging = entity_drag.update(cx, |view, _| view.dragging);
                        if !dragging {
                            return;
                        }
                        let (origin_x, font_size) = entity_drag.update(cx, |view, _| {
                            (view.editor_origin_x, view.editor_font_size as f32)
                        });
                        let x = event.position.x / px(1.0) - origin_x;
                        let column = click_column(window, &line_text2, x, font_size);
                        entity_drag.update(cx, |view, cx| {
                            view.editor
                                .drag(offset + column.min(line_text2.chars().count()));
                            view.caret_display = view.editor.caret() as f32;
                            cx.notify();
                        });
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .w(px(GUTTER_W))
                            .h(px(row_h))
                            .flex_none()
                            .text_right()
                            .pr(px(6.0))
                            .border_r_1()
                            .border_color(color(theme.separator))
                            .text_size(px(font_size - 1.5))
                            .text_color(color(theme.hint_text))
                            .child(SharedString::from((i + 1).to_string())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_1()
                            .text_size(px(font_size))
                            .when(in_selection, |el| el.bg(color(theme.item_selected_bg)))
                            .child(
                                highlighted_line(line, &query, theme)
                                    .font_family(SharedString::from("Menlo")),
                            )
                            // The caret is an overlay painted over the
                            // text (last child, so it lands on top),
                            // never an inline element: a bar that takes
                            // layout space shoves the characters after
                            // it sideways.
                            .child(caret_overlay(
                                entity_overlay,
                                line.clone(),
                                offset,
                                theme.input_text,
                                text.chars().count(),
                                i + 1 == lines.len(),
                            )),
                    );
                out.push(row);
            }
            out
        })
        .track_scroll(&self.editor_scroll)
        .flex_1()
        .min_h(px(0.0))
        .cursor_text()
        // Below the last line the pane is still the editor: a click parks the
        // caret at the end of the LAST LINE - not the very end of the text,
        // because a document ending in a newline puts that position on an
        // empty row the user cannot see below the text they read. Clicking the
        // black area is the imprecise way to say "go to the end of what is
        // written", so that is where it must land. Rows stop propagation, so
        // this fires only on the blank space under the text.
        .on_mouse_down(gpui::MouseButton::Left, move |_event, _window, cx| {
            entity_fill.update(cx, |view, cx| {
                let end = last_line_end(view.editor.text());
                view.editor.click(end);
                view.caret_display = end as f32;
                view.dragging = true;
                cx.notify();
            });
        })
        .on_mouse_move(move |_event, _window, cx| {
            entity_drag_end.update(cx, |view, cx| {
                if view.dragging {
                    let end = last_line_end(view.editor.text());
                    view.editor.drag(end);
                    view.caret_display = end as f32;
                    cx.notify();
                }
            });
        })
        .on_mouse_up(gpui::MouseButton::Left, move |_event, _window, cx| {
            entity_up.update(cx, |view, _| {
                view.dragging = false;
            });
        });

        // The ⌘F search box: a single row above the list while it has focus.
        // Typing goes to the query (see `on_key`), ↑↓ walk matches, Enter/Escape
        // close it and drop the caret back into the document.
        let search_row = if self.search_focused {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(crate::gpui_window::INPUT_PADDING_X))
                .py(px(4.0))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child(SharedString::from("搜索")),
                )
                .child(
                    div()
                        .flex_1()
                        .min_h(px(24.0))
                        .flex()
                        .items_center()
                        .bg(color(theme.item_selected_bg))
                        .rounded(px(6.0))
                        .px(px(8.0))
                        .text_size(px(13.0))
                        .text_color(color(theme.item_text))
                        .child(if self.search_query.is_empty() {
                            SharedString::from("输入关键字，↑↓ 切换匹配")
                        } else {
                            SharedString::from(self.search_query.clone())
                        }),
                )
        } else {
            div()
        };

        // The pane is the editor, all of it: the caret blinks on its half-second
        // tick, right-click paste works in the blank space too, and the list
        // stretches the full height so it owns every scroll and click. The
        // explicit `.flex()` matters: display defaults to block, and a block
        // parent computes the list's height as 0 - an all-black pane.
        div()
            .flex()
            .flex_col()
            .size_full()
            .cursor_text()
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|view: &mut Self, _e, _w, cx| {
                    view.paste(cx);
                }),
            )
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
            .child(search_row)
            .child(list)
    }

    /// The right pane: a search box over a tree, with expand-all / collapse-all.
    fn tree_pane(&self, theme: Theme, cx: &mut Context<PluginWindowView>) -> gpui::Div {
        // The ⌘F query filters the tree too; the tree's own box stays for
        // filtering after the search is closed.
        let query = if self.search_query.is_empty() {
            self.tree_search.to_lowercase()
        } else {
            self.search_query.to_lowercase()
        };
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
                            .text_size(px(self.tree_font_size as f32))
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
                        .text_size(px(self.tree_font_size as f32))
                        .text_color(color(theme.hint_text))
                        .child(SharedString::from("输入 JSON 后在这里展示树形结构")),
                ),
            );
        }
        if let Some(flint_protocol::View::Tree { root }) = &self.view {
            // A scroll container, not a clip: the tree renders at its natural
            // height and the wheel moves the viewport, so long documents stay
            // reachable. tree_node_row stays recursive - node rows are of one
            // height, but nesting state changes make virtualization churn.
            pane = pane.child(
                div()
                    .id("tree-scroll")
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_scroll()
                    .track_scroll(&self.tree_scroll)
                    .child(tree_node_row(
                        root,
                        String::new(),
                        0,
                        &self.tree_expanded,
                        &query,
                        TreeStyle {
                            theme,
                            font_size: self.tree_font_size,
                        },
                        cx,
                    )),
            );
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
    id.replace(['.', ':', '/'], "_")
}

/// Map a click's x offset from the line's left edge to a column, the way
/// Zed's editor does it: layout the line with the real text system and take
/// the closest character boundary. Dividing by an average character width
/// drifts as soon as the line is not pure ASCII monospace - a CJK glyph in a
/// JSON string is double-width, a digit is not - while the layout's glyph
/// positions are exactly where the text is drawn.
fn click_column(window: &mut gpui::Window, line: &str, x: f32, font_size: f32) -> usize {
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
        .layout_line(line, px(font_size), &[run], None);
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

fn caret_line(input: &str, caret: usize) -> usize {
    // caret is a character count; slicing by it would panic the moment the
    // input holds a multibyte character (Chinese keys are valid JSON). Walk
    // characters instead.
    input.chars().take(caret).filter(|c| *c == '\n').count()
}

/// The caret offset of the end of the last line that shows text: the full
/// length, minus one trailing newline if there is one.
///
/// "The end of the document" after a trailing newline sits on an empty row the
/// user never sees; "the end of the last line" is where their reading stops,
/// and where a click into the blank area below the text should land.
fn last_line_end(text: &str) -> usize {
    let end = text.chars().count();
    if text.ends_with('\n') { end - 1 } else { end }
}

/// One editor row's height for a font size: room for the glyphs plus the
/// leading, scaled with the setting (13px font rode in a 20px row).
fn editor_row_height(font: u32) -> f32 {
    font as f32 + 7.0
}

/// One line's runs, as (text, class) pairs. The classes are what the tests
/// assert; `json_highlighted` turns them into colors.
///
/// What a run of a JSON line is, before it becomes a color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Key,
    String,
    Number,
    Punct,
    Plain,
}

/// Split one line of JSON into colored runs. Pure, so the tokenizer is tested
/// without a window.
///
/// A quoted run is scanned whole, escapes included, so a `\"` inside a string
/// does not flip an "inside a string" state and paint the rest of the line as
/// a string; that parity bug is what made an escaped-quote document
/// unreadable.
fn json_tokens(line: &str) -> Vec<(String, TokenKind)> {
    let mut tokens: Vec<(String, TokenKind)> = Vec::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        // A quoted run: opening quote to its matching closer.
        if c == '"' {
            let start = i;
            i += 1;
            while i < chars.len() {
                match chars[i] {
                    '\\' => i += 2,
                    '"' => {
                        i += 1;
                        break;
                    }
                    _ => i += 1,
                }
            }
            let token: String = chars[start..i.min(chars.len())].iter().collect();
            // A key is the quoted run directly followed by a colon.
            let rest: String = chars[i.min(chars.len())..].iter().collect();
            let kind = if rest.trim_start().starts_with(':') {
                TokenKind::Key
            } else {
                TokenKind::String
            };
            tokens.push((token, kind));
            continue;
        }
        // A number: digits, with the sign/point/exponent pieces JSON allows.
        if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit()))
        {
            let start = i;
            while i < chars.len()
                && (chars[i].is_ascii_digit() || matches!(chars[i], '.' | '-' | '+' | 'e' | 'E'))
            {
                i += 1;
            }
            tokens.push((chars[start..i].iter().collect(), TokenKind::Number));
            continue;
        }
        // Punctuation.
        if matches!(c, ':' | ',' | '{' | '}' | '[' | ']') {
            tokens.push((c.to_string(), TokenKind::Punct));
            i += 1;
            continue;
        }
        // Whitespace and bare words (`true`, `false`, `null`) as plain text,
        // merged into one run so a row is a handful of segments, not a hundred.
        // The run stops before a digit or a sign that starts a number.
        let start = i;
        while i < chars.len()
            && !matches!(chars[i], '"' | ':' | ',' | '{' | '}' | '[' | ']')
            && !chars[i].is_ascii_digit()
            && !(chars[i] == '-' && chars.get(i + 1).is_some_and(|n| n.is_ascii_digit()))
        {
            i += 1;
        }
        tokens.push((chars[start..i].iter().collect(), TokenKind::Plain));
    }
    tokens
}

/// One editor line: JSON syntax highlighted, with the search query's
/// occurrences wrapped in a highlight. The match segments reuse the tokenizer
/// so a match inside a string still reads green, just on a tinted background.
fn highlighted_line(line: &str, query: &str, theme: Theme) -> gpui::Div {
    if query.is_empty() {
        return json_highlighted(line, theme);
    }
    let chars: Vec<char> = line.chars().collect();
    let needle: Vec<char> = query.chars().collect();
    let mut row = div().flex().items_center();
    let mut from = 0usize;
    let mut pos = find_subsequence(&chars[from..], &needle);
    while let Some(p) = pos {
        let abs = from + p;
        if abs > from {
            row = row.child(json_highlighted(
                &chars[from..abs].iter().collect::<String>(),
                theme,
            ));
        }
        let matched: String = chars[abs..abs + needle.len()].iter().collect();
        row = row.child(
            div()
                .bg(color(theme.accent_soft))
                .child(json_highlighted(&matched, theme)),
        );
        from = abs + needle.len();
        pos = find_subsequence(&chars[from..], &needle);
    }
    if from < chars.len() {
        row = row.child(json_highlighted(
            &chars[from..].iter().collect::<String>(),
            theme,
        ));
    }
    row
}

/// Every char offset of `query` in `text` (case-insensitive), for the
/// search box's ↑↓ navigation and the editor's row filter.
fn match_occurrences(text: &str, query: &str) -> Vec<usize> {
    if query.is_empty() {
        return Vec::new();
    }
    // Char offsets, not byte ones: the caret counts characters, and a
    // byte offset into Chinese text would land mid-glyph.
    let hay: Vec<char> = text.to_lowercase().chars().collect();
    let needle: Vec<char> = query.to_lowercase().chars().collect();
    let mut out = Vec::new();
    let mut from = 0usize;
    while from <= hay.len() {
        match find_subsequence(&hay[from..], &needle) {
            Some(p) => {
                out.push(from + p);
                from = from + p + needle.len();
            }
            None => break,
        }
    }
    out
}

/// The first index of `needle` in `hay`, char-based so multibyte text
/// (Chinese keys) slices safely.
fn find_subsequence(hay: &[char], needle: &[char]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    if hay.len() < needle.len() {
        return None;
    }
    'outer: for start in 0..=hay.len().saturating_sub(needle.len()) {
        for (i, c) in needle.iter().enumerate() {
            if hay[start + i] != *c {
                continue 'outer;
            }
        }
        return Some(start);
    }
    None
}

/// One editor line: JSON syntax highlighted segment by segment.
///
/// Keys are the whole quoted run before a colon; string values, numbers and
/// punctuation get their own colors. A per-line walk rather than a full parser
/// - enough to read a document at a glance.
fn json_highlighted(line: &str, theme: Theme) -> gpui::Div {
    // Build the row: one colored div per segment, nothing else. The caret
    // is painted over the row as an overlay (`caret_overlay`), never spliced
    // into the text - an inline bar takes layout space and shoves every
    // character after it sideways, which no real editor does.
    let mut row = div().flex().items_center();
    for (text, kind) in json_tokens(line) {
        let seg_color = match kind {
            TokenKind::Key => theme.json_key,
            TokenKind::String => theme.json_string,
            TokenKind::Number => theme.json_number,
            TokenKind::Punct => theme.json_punct,
            TokenKind::Plain => theme.item_text,
        };
        row = row.child(
            div()
                .text_color(color(seg_color))
                .child(SharedString::from(text)),
        );
    }
    row
}

/// The caret, as a zero-width canvas that paints a 1.5px bar OVER the row's
/// text. Each row carries one for the slice of the document it owns
/// (`offset..=offset + line length`); the canvas resolves the gliding
/// `caret_display` column against the row's own line layout so the bar can
/// land anywhere without the text ever moving. Blinking simply skips the
/// paint - an overlay that is absent takes no space, so nothing shifts.
fn caret_overlay(
    entity: gpui::Entity<PluginWindowView>,
    line: String,
    offset: usize,
    input_ink: u32,
    // The document's character count: the caret can sit one past the last
    // row's slice (a trailing newline puts it on an empty line the rows do
    // not own), and the last row draws it at its own end then.
    doc_len: usize,
    // Whether this row is the document's last: only it may draw the
    // end-of-document caret.
    is_last: bool,
) -> gpui::Canvas<Option<gpui::Bounds<gpui::Pixels>>> {
    gpui::canvas(
        move |bounds, window, cx: &mut gpui::App| {
            // `Entity::update` on `&mut App` returns the closure's value
            // directly (no Result): the window is alive while it paints.
            // The font size rides along with the position so the layout the
            // caret is placed against is the same one the text was drawn in.
            let target: Option<(usize, f32, f32)> =
                entity.update(cx, |view: &mut PluginWindowView, _| {
                    // During select-all the caret stays drawn - it sits at
                    // the selection's end, where the model parked it. A
                    // caret that vanishes on ⌘A reads as the editor having
                    // lost it.
                    let display = view.caret_display.round() as usize;
                    let line_len = line.chars().count();
                    // The caret one past the last row's slice (the trailing
                    // newline's empty line) belongs to the last row: it
                    // draws at the row's end. Without this, Enter at the
                    // end of the document leaves the caret invisible.
                    let at_doc_end = is_last && display == doc_len;
                    if !at_doc_end && (display < offset || display > offset + line_len) {
                        return None;
                    }
                    // Blink off-beat: no quad at all. An overlay quad costs
                    // no layout, so the off-beat leaves everything in place.
                    if !view.caret_on {
                        return None;
                    }
                    Some((
                        if at_doc_end {
                            line_len
                        } else {
                            display - offset
                        },
                        view.editor_origin_x,
                        view.editor_font_size as f32,
                    ))
                });
            target.map(|(col, origin_x, font_size)| {
                // The layout speaks UTF-8 byte indices; the caret counts
                // characters. Same mapping as `click_column`, inverted.
                let byte = line.char_indices().nth(col).map_or(line.len(), |(i, _)| i);
                let run = gpui::TextRun {
                    len: line.len(),
                    font: gpui::font("Menlo"),
                    color: gpui::black(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let layout =
                    window
                        .text_system()
                        .layout_line(line.as_str(), px(font_size), &[run], None);
                let x = origin_x + layout.x_for_index(byte) / px(1.0);
                gpui::Bounds {
                    origin: gpui::point(px(x), bounds.origin.y + px(1.0)),
                    size: gpui::size(px(1.5), bounds.size.height - px(2.0)),
                }
            })
        },
        move |_, quad, window, _cx: &mut gpui::App| {
            if let Some(bounds) = quad {
                window.paint_quad(gpui::fill(bounds, color(input_ink)));
            }
        },
    )
    .w(px(0.0))
    .h_full()
}

impl Drop for PluginWindowView {
    fn drop(&mut self) {
        crate::plugin_windows::unregister(self.window);
        self.alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // The window is going away: let the plugin release its per-window state.
        self.engine.close_window(&self.source, self.window);
        // A standalone window held the process Dock entry (macOS) for as long
        // as it lived. Releasing here rather than in the close button covers
        // every way out - the button, Escape, and the OS closing the window.
        if self.standalone {
            crate::mac_window::release_standalone_entry();
        }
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
            window.on_mouse_event(move |event: &gpui::MouseMoveEvent, _phase, win, cx| {
                if let Some((start_x, start_ratio)) =
                    *drag.lock().unwrap_or_else(|e| e.into_inner())
                {
                    let dx = event.position.x / px(1.0) - start_x;
                    // The ratio follows the true row width, the same measure
                    // editor_pane uses, so a drag lands where the strip sits.
                    let row_w = (win.bounds().size.width / px(1.0) - 2.0).max(24.0);
                    *ratio.lock().unwrap_or_else(|e| e.into_inner()) =
                        (start_ratio + dx / (row_w - 12.0)).clamp(0.2, 0.8);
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
                    // The plugin's own icon, when it declared one. A plugin
                    // window without it is one of several identical panels to
                    // the user; with it, the title bar says whose window this
                    // is before the title is read.
                    .when_some(self.icon.clone(), |el, icon| {
                        el.child(img(icon).w(px(16.0)).h(px(16.0)).flex_shrink_0())
                    })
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

        if self.is_generic_view() {
            self.ensure_blob_icons();
            let view = self.view.clone();
            let body = match &view {
                Some(View::List {
                    items,
                    filters,
                    actions,
                }) => self.list_body(items, filters, actions, theme, cx),
                Some(View::Notice { level, message }) => {
                    generic_notice_body(*level, message, theme)
                }
                Some(View::Text { content, mono }) => generic_text_body(content, *mono, theme),
                _ => div().flex_1(),
            };
            let input_row = if matches!(view, Some(View::List { .. })) {
                crate::gpui_window::page_input_row(
                    if self.input_label.is_empty() {
                        "搜索"
                    } else {
                        &self.input_label
                    },
                    self.editor.text(),
                    self.caret_on,
                    theme,
                )
                .into_any_element()
            } else {
                div().into_any_element()
            };
            return div()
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
                .rounded(px(12.0))
                .overflow_hidden()
                .border_1()
                .border_color(color(theme.panel_border))
                .bg(color(theme.panel))
                .child(title_bar)
                .child(input_row)
                .child(div().h(px(1.0)).bg(color(theme.separator)))
                .child(body)
                .into_any_element();
        }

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
                self.editor_pane(theme, window, cx)
            })
            .into_any_element()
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
    let empty = view.editor.text().is_empty();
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
                    Box::new(|v: &mut PluginWindowView, _cx| {
                        let text = v.editor.text().to_string();
                        if !text.is_empty() {
                            let _ = flint_platform::copy_to_clipboard(&text);
                            v.copied_node = Some("全部文本".to_string());
                            v.copied_at = Some(Instant::now());
                        }
                    }),
                    !empty,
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

/// A generic plugin notice view.
fn generic_notice_body(level: NoticeLevel, message: &str, theme: Theme) -> gpui::Div {
    let glyph = match level {
        NoticeLevel::Info => "info",
        NoticeLevel::Success => "check",
        NoticeLevel::Warning => "warning",
        NoticeLevel::Error => "error",
    };
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_2()
        .px(px(20.0))
        .when_some(
            crate::ui_icons::icon(
                glyph,
                crate::brand::Artwork::for_appearance(theme.appearance),
            ),
            |el, icon| el.child(img(icon).w(px(16.0)).h(px(16.0))),
        )
        .child(
            div()
                .text_size(px(13.0))
                .text_color(color(theme.item_text))
                .child(message.to_string()),
        )
}

/// A generic plugin text view.
fn generic_text_body(content: &str, mono: bool, theme: Theme) -> gpui::Div {
    let mut block = div()
        .flex_1()
        .px(px(20.0))
        .py(px(14.0))
        .text_size(px(13.0))
        .text_color(color(theme.item_text))
        .child(content.to_string());
    if mono {
        block = block.font_family("Menlo".to_string());
    }
    block
}

/// One toolbar action, handed to a button as a boxed closure.
type ToolAction = Box<dyn Fn(&mut PluginWindowView, &mut Context<PluginWindowView>)>;

/// One small toolbar button.
fn tool_button(
    label: &str,
    theme: Theme,
    cx: &mut Context<PluginWindowView>,
    action: ToolAction,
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

/// Tree row styling: theme and font size, bundled so the recursive row
/// renderer keeps a manageable parameter list.
#[derive(Clone, Copy)]
struct TreeStyle {
    theme: Theme,
    font_size: u32,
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
    style: TreeStyle,
    cx: &mut Context<PluginWindowView>,
) -> gpui::Div {
    let theme = style.theme;
    let font_size = style.font_size;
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
                style,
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
        .h(px(font_size as f32 + 9.5))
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
    // text. The key and the value each carry their own click-to-copy: a
    // clipboard wants the exact token, not the whole pair fused together.
    row = row.child(
        div()
            .text_size(px(font_size as f32))
            .text_color(color(theme.json_key))
            .child(SharedString::from(node.key.clone()))
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener({
                    let key = node.key.clone();
                    move |view: &mut PluginWindowView, _e, _w, c| {
                        let _ = flint_platform::copy_to_clipboard(&key);
                        view.copied_node = Some(key.clone());
                        view.copied_at = Some(Instant::now());
                        c.notify();
                    }
                }),
            ),
    );
    row = row.child(
        div()
            .text_size(px(font_size as f32))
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
                .text_size(px(font_size as f32 - 1.0))
                .text_color(color(value_color))
                .child(SharedString::from(node.value.clone()))
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener({
                        let value = node.value.clone();
                        move |view: &mut PluginWindowView, _e, _w, c| {
                            let _ = flint_platform::copy_to_clipboard(&value);
                            view.copied_node = Some(value.clone());
                            view.copied_at = Some(Instant::now());
                            c.notify();
                        }
                    }),
                ),
        );
    }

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
                style,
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
    // Read before `spec` moves into the window closure: the failure path has to
    // give the Dock entry back, and by then the closure may never have run.
    let standalone = spec.standalone;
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
            // A new window wakes AppKit's touch bar finder again (macOS 27
            // bug: it crashes on the next window-activation churn). An
            // accessory launcher has no touch bar, so say so once more.
            crate::mac_window::disable_touch_bar();
            // A standalone plugin gets its own taskbar entry (Windows) or
            // Dock entry (macOS). On macOS the entry belongs to the process,
            // so it takes the plugin's icon at the same time - otherwise the
            // Dock would show a second flame and no way to tell the windows
            // apart.
            if spec.standalone {
                crate::mac_window::acquire_standalone_entry(window);
                crate::mac_window::set_app_icon(spec.icon.as_deref());
            }
            let source = spec_for_view.source.clone();
            let window_id = spec_for_view.window;
            let title = spec_for_view.title.clone();
            let alive = spec_for_view.alive.clone();
            let native = crate::mac_window::native_handle(window);
            let view = cx.new(|cx| PluginWindowView::new(engine, spec_for_view, cx));
            crate::plugin_windows::register(&source, window_id, &title, native, alive);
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
            tracing::warn!(target: "flint", %error, "could not open a plugin window");
            // The window never existed, so no `PluginWindowView` was built and
            // nothing will `Drop`. Without this the counter stays at one and the
            // app never goes back to being an accessory - the launcher would sit
            // in the Dock for the rest of the process's life.
            if standalone {
                crate::mac_window::release_standalone_entry();
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(line: &str) -> Vec<(String, TokenKind)> {
        json_tokens(line)
    }

    #[test]
    fn a_pair_splits_into_key_colon_and_string() {
        let tokens = kinds(r#"  "a":"a""#);
        let shape: Vec<(&str, TokenKind)> = tokens
            .iter()
            .map(|(text, kind)| (text.as_str(), *kind))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("  ", TokenKind::Plain),
                ("\"a\"", TokenKind::Key),
                (":", TokenKind::Punct),
                ("\"a\"", TokenKind::String),
            ]
        );
    }

    #[test]
    fn an_escaped_quote_stays_inside_its_string() {
        // THE parity bug: `\"` used to flip the in-string state and paint the
        // rest of the line as a string. The whole quoted run is now one token.
        let line = r#"  "p":"c:\\\"x\"","#;
        let tokens = kinds(line);
        let shape: Vec<(&str, TokenKind)> = tokens
            .iter()
            .map(|(text, kind)| (text.as_str(), *kind))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("  ", TokenKind::Plain),
                (r#""p""#, TokenKind::Key),
                (":", TokenKind::Punct),
                (r#""c:\\\"x\"""#, TokenKind::String),
                (",", TokenKind::Punct),
            ]
        );
    }

    #[test]
    fn numbers_are_one_token_with_sign_point_and_exponent() {
        let tokens = kinds(r#""n": -12.5e3"#);
        assert_eq!(tokens.last().unwrap().0, "-12.5e3");
        assert_eq!(tokens.last().unwrap().1, TokenKind::Number);
    }

    #[test]
    fn bare_words_are_plain() {
        let tokens = kinds("true");
        assert_eq!(tokens, vec![("true".to_string(), TokenKind::Plain)]);
    }

    #[test]
    fn an_unclosed_quote_is_a_string_and_does_not_panic() {
        // Mid-typing: the user has opened a string and not closed it yet.
        let tokens = kinds(r#""k": "abc"#);
        assert_eq!(tokens.last().unwrap().1, TokenKind::String);
    }

    #[test]
    fn chinese_keys_and_values_survive() {
        let tokens = kinds(r#"  "键":"值""#);
        let shape: Vec<(&str, TokenKind)> = tokens
            .iter()
            .map(|(text, kind)| (text.as_str(), *kind))
            .collect();
        assert_eq!(
            shape,
            vec![
                ("  ", TokenKind::Plain),
                ("\"键\"", TokenKind::Key),
                (":", TokenKind::Punct),
                ("\"值\"", TokenKind::String),
            ]
        );
    }

    #[test]
    fn the_last_line_end_skips_one_trailing_newline() {
        // A click into the black area lands after the last visible character,
        // not on the invisible empty row a trailing newline creates.
        assert_eq!(last_line_end("a\nb\n"), 3);
        assert_eq!(last_line_end("a\nb"), 3);
        assert_eq!(last_line_end(""), 0);
        assert_eq!(last_line_end("abc"), 3);
    }

    #[test]
    fn row_height_scales_with_the_font() {
        // The default 13px font rides a 20px row, the same as before the
        // font became a setting.
        assert_eq!(editor_row_height(13), 20.0);
        assert!(editor_row_height(20) > editor_row_height(13));
    }
}

#[cfg(test)]
mod search_tests {
    use super::*;

    #[test]
    fn occurrences_are_char_offsets_even_in_chinese_text() {
        // Byte offsets would land mid-glyph; the caret counts characters.
        let text = "{\"键\":\"值a\",\"键b\":\"值\"}";
        let hits = match_occurrences(text, "值");
        assert_eq!(hits, vec![6, 16]);
    }

    #[test]
    fn occurrences_skip_past_the_current_match() {
        let hits = match_occurrences("aaa", "a");
        assert_eq!(hits, vec![0, 1, 2]);
    }

    #[test]
    fn an_empty_query_matches_nothing() {
        assert!(match_occurrences("abc", "").is_empty());
    }

    #[test]
    fn find_subsequence_is_case_sensitive_on_chars() {
        let hay: Vec<char> = "abcABC".chars().collect();
        assert_eq!(find_subsequence(&hay, &['b']), Some(1));
        assert_eq!(find_subsequence(&hay, &['x']), None);
    }
}
