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
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use flint_host::Engine;
use flint_protocol::{
    Action, Icon, LauncherItem, ListFilter, NoticeLevel, TreeNode, View, WindowEvent,
    WindowEventKind,
};
use gpui::{
    App, Context, Entity, FocusHandle, ImageSource, IntoElement, KeyDownEvent, ParentElement,
    Render, SharedString, Styled, Window, div, img, point, prelude::*, px,
};
use gpui_base::input::language_config::{BracketPair, IndentationRules, LanguageConfig};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::input::{
    EditorState, Escape, Input, InputEditsEvent, InputEvent, InputState, Search,
    set_language_config,
};
use gpui_component::list::{List, ListItem, ListState};
use gpui_component::tag::Tag;
use gpui_component::tree::{Tree, TreeEvent, TreeItem, TreeState};
use gpui_component::{Disableable as _, IconName, Sizable};
use regex::Regex;

use crate::gpui_window::{color, platform_panel_radius};
use crate::theme::Theme;

const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(80);
const WINDOW_WIDTH: f32 = 960.0;

/// The `group` value a plugin puts on a `ListFilter` to have it drawn on the
/// mode row instead of the filter row.
const MODE_GROUP: &str = "mode";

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
    /// The plugin declared its input a code editor (wave 4): the window stays
    /// on the split-editor path even when the plugin answers with a notice,
    /// and the notice renders beside the editor instead of replacing it.
    pub editor: bool,
    /// Render this surface as a tab in the shared workspace window instead of
    /// its own OS window.
    pub in_workspace: bool,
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
    /// Drag state for the splitter: where it started and what ratio that was.
    drag_start: std::sync::Arc<std::sync::Mutex<Option<(f32, f32)>>>,
    /// The JSON tree as a gpui-kit Tree (wave 7): virtual scrolling,
    /// keyboard navigation and expansion state come from the component. The
    /// view mirrors its `tree_expanded` paths into this state before render.
    tree_state: Entity<TreeState>,
    /// Keeps the tree's expand/collapse events mirrored into `tree_expanded`.
    _tree_state_sub: gpui::Subscription,
    /// Nodes expanded in a tree view, keyed by their dotted path ("a.b.c"). A
    /// tree is data plus a view state: the plugin hands over the document, the
    /// host decides what is open.
    tree_expanded: HashSet<String>,
    /// Rebuild the tree items from the current document and expansion set on
    /// the next tree render. Clicking a node toggles state inside the kit Tree
    /// itself and does not set this.
    tree_dirty: bool,
    /// Whether the kit Tree has been populated with items at least once.
    tree_items_built: bool,
    /// The lowercased search query the current TreeItems were filtered with.
    tree_built_query: String,
    /// The value text for each tree item's dotted path, for rendering the
    /// value beside the key without storing it in TreeItem's label.
    tree_values: Rc<HashMap<String, String>>,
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
    /// The gpui-kit list state for a `View::List` window. Created once; the
    /// delegate snapshots rows into it after every plugin answer.
    list_state: Option<Entity<ListState<crate::list_adapter::PluginListDelegate>>>,
    /// The gpui-kit input state for a generic window's search/filter row.
    /// Created lazily on first render (needs a `&mut Window`); its Change
    /// events feed the generic EditorModel and the plugin debounce queue.
    search_input: Option<Entity<InputState>>,
    /// Keeps the search input subscription alive as long as the view.
    _search_input_sub: Option<gpui::Subscription>,
    /// The gpui-kit editor state for the JSON editor pane (wave 4): the kit
    /// owns text, caret and selection, and its own rendering. Created lazily
    /// on the pane's first render - the view constructor has no `Window`.
    /// `EditorModel` stays for the generic filter box.
    editor_kit: Option<Entity<EditorState>>,
    /// The plugin declared its input a code editor (wave 4): the window keeps
    /// the split-editor layout even when the plugin answers with a notice.
    spec_editor: bool,
    /// The gpui window handle, captured each frame so edit-fixup code (the
    /// closer-outdent) can reach a `Window` outside of render.
    gpui_handle: Option<gpui::AnyWindowHandle>,
    /// When this view is a tab inside the shared workspace window, the
    /// workspace that owns it. `None` means a standalone OS window.
    embed: Option<gpui::WeakEntity<crate::workspace::WorkspaceView>>,
    /// A user action is in flight: the next plugin answer's notice (e.g.
    /// 已复制到剪贴板) becomes a toast even when its text is unchanged.
    awaiting_action: bool,
    /// Last notice text seen in a plugin answer; a change alone (an error
    /// arriving without an action) also produces a toast.
    last_notice: Option<String>,
    /// Notice waiting to be pushed as a notification. The tick has no Window;
    /// render takes it and pushes through `window.defer`.
    pending_toast: Option<String>,
    /// Last seen scroll offsets of both panes, for synchronized scrolling:
    /// whichever pane moved maps its progress onto the other. Cached so the
    /// tick can tell "the user moved this pane" from "we just moved that one".
    sync_editor_scroll: f64,
    sync_tree_scroll: f32,
    /// Guards the closer-outdent fixup against its own edit event: the
    /// fixup sheds one level per typed `}`, never two.
    outdenting: bool,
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
        Self::new_with(engine, spec, None, cx)
    }

    /// Create a view that lives as a tab in the shared workspace window.
    pub(crate) fn new_embedded(
        engine: Arc<Engine>,
        spec: WindowSpec,
        workspace: gpui::WeakEntity<crate::workspace::WorkspaceView>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with(engine, spec, Some(workspace), cx)
    }

    fn new_with(
        engine: Arc<Engine>,
        spec: WindowSpec,
        embed: Option<gpui::WeakEntity<crate::workspace::WorkspaceView>>,
        cx: &mut Context<Self>,
    ) -> Self {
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
            editor: spec_editor,
            in_workspace: _,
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
        //
        // The worker also carries the host's push signal: when something
        // outside the window changed the plugin's state (a clipboard change
        // delivered to a `clipboard.watch` subscriber), the engine raises a
        // refresh flag. The worker turns it into an ordinary `Refresh` event
        // and applies the answer like any other view - one request in flight
        // at a time, so a refresh can never overtake the answer to what the
        // user just typed.
        {
            let engine = engine.clone();
            let source = source.clone();
            std::thread::Builder::new()
                .name("flint-plugin-window-detached".to_string())
                .spawn(move || {
                    loop {
                        if engine.take_window_refresh(&source) {
                            let event = WindowEvent {
                                window,
                                kind: WindowEventKind::Refresh,
                                text: String::new(),
                                item: None,
                                action: None,
                            };
                            if let Some(response) = engine.window_event(&source, window, &event)
                                && result_tx.send(response.view).is_err()
                            {
                                break;
                            }
                            continue;
                        }
                        match request_rx.recv_timeout(std::time::Duration::from_millis(40)) {
                            Ok(event) => {
                                if let Some(response) = engine.window_event(&source, window, &event)
                                    && result_tx.send(response.view).is_err()
                                {
                                    break;
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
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
        // The tree is a kit Tree element; its state is created here because
        // expand/collapse events must reach the view even before the tree pane
        // has rendered once. The subscriber mirrors the kit's expansion into
        // `tree_expanded`, which is also what expand-all/collapse-all edit.
        let tree_state = cx.new(|cx| TreeState::new(cx));
        let tree_state_sub = cx.subscribe(
            &tree_state,
            |view: &mut Self, _state, event: &TreeEvent, cx| {
                match event {
                    TreeEvent::Expanded(id) => {
                        view.tree_expanded.insert(id.to_string());
                    }
                    TreeEvent::Collapsed(id) => {
                        view.tree_expanded.remove(&id.to_string());
                    }
                }
                cx.notify();
            },
        );
        let mut view = Self {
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
            drag_start: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tree_state,
            _tree_state_sub: tree_state_sub,
            tree_expanded: HashSet::new(),
            tree_dirty: true,
            tree_items_built: false,
            tree_built_query: String::new(),
            tree_values: Rc::new(HashMap::new()),
            tree_search: String::new(),
            search_query: String::new(),
            search_focused: false,
            match_index: 0,
            copied_node: None,
            copied_at: None,
            tree_auto_expanded: false,
            editor_kit: None,
            spec_editor,
            gpui_handle: None,
            embed,
            awaiting_action: false,
            last_notice: None,
            pending_toast: None,
            sync_editor_scroll: 0.0,
            sync_tree_scroll: 0.0,
            outdenting: false,
            focus_handle: cx.focus_handle(),
            caret_on: true,
            // Empty text has nothing to parse; skip the round-trip.
            pending: (!loaded_snapshot.trim().is_empty())
                .then(|| (std::time::Instant::now(), loaded_snapshot)),
            tx,
            rx,
            blob_icons: HashMap::new(),
            list_state: None,
            search_input: None,
            _search_input_sub: None,
            close_requested: false,
            alive,
            standalone,
            icon,
        };

        view.refresh_tree_state(cx);
        view.start_timers(cx);
        view
    }

    pub(crate) fn is_embedded(&self) -> bool {
        self.embed.is_some()
    }

    pub(crate) fn icon_source(&self) -> Option<ImageSource> {
        self.icon.clone()
    }

    pub(crate) fn focus_handle(&self) -> FocusHandle {
        self.focus_handle.clone()
    }

    /// `Some(true)` when the current view offers an unpin action, `Some(false)`
    /// when it offers pin, and `None` when it has no pin action.
    pub(crate) fn pin_prompt(&self) -> Option<bool> {
        match &self.view {
            Some(View::List { actions, .. }) => {
                if actions.iter().any(|a| a.id == "unpin") {
                    Some(true)
                } else if actions.iter().any(|a| a.id == "pin") {
                    Some(false)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Send the pin / unpin action from the workspace tab bar.
    pub(crate) fn trigger_pin(&mut self, cx: &mut Context<Self>) {
        let Some(pinned) = self.pin_prompt() else {
            return;
        };
        let action_id = if pinned { "unpin" } else { "pin" };
        self.awaiting_action = true;
        let _ = self.tx.send(WindowEvent {
            window: self.window,
            kind: WindowEventKind::Action,
            text: String::new(),
            item: None,
            action: Some(action_id.to_string()),
        });
        cx.notify();
    }

    /// Close this surface: a standalone window closes itself, a workspace tab
    /// asks the workspace to drop the tab (and its window when it was last).
    fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        crate::mac_window::disable_touch_bar();
        if let Some(workspace) = self.embed.clone() {
            if let Some(workspace) = workspace.upgrade() {
                workspace.update(cx, |workspace, cx| {
                    workspace.close_plugin(self.window, cx);
                });
            }
            return;
        }
        self.close_requested = true;
        window.remove_window();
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
                        // The kit editor draws its own caret (wave 4) - the
                        // old gliding overlay bar is gone with the hand-drawn
                        // renderer.
                        // Two-pane scroll follow: whichever pane the user
                        // moved maps its progress onto the other (the kit
                        // editor exposes its scroll, so this survives the
                        // migration).
                        if view.sync_scrolling(cx) {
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
                            let notice = notice_text(&next);
                            let changed = notice != view.last_notice;
                            view.last_notice = notice.clone();
                            if let Some(message) = notice
                                && (view.awaiting_action || changed)
                            {
                                view.pending_toast = Some(message);
                            }
                            view.awaiting_action = false;
                            view.view = Some(next);
                            view.tree_dirty = true;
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
                        // The tree's document, expansion set, or search query
                        // may have changed; rebuild its kit items off-render.
                        if view.refresh_tree_state(cx) {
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

    fn queue(&mut self, cx: &Context<Self>) {
        // The kit editor owns the JSON pane's text (wave 4); the generic
        // filter box still lives in `EditorModel`. Whichever surface is
        // active supplies the text the plugin re-parses.
        let text = match &self.editor_kit {
            Some(state) => state.read(cx).text().to_string(),
            None => self.editor.text().to_string(),
        };
        self.pending = Some((Instant::now(), text.clone()));
        // Typing is persisted too, not just toolbar actions: a crash or a
        // close mid-thought should not lose the sentence being written.
        let path = std::path::Path::new("/tmp/flint-plugin-input")
            .join(format!("{}.txt", sanitize(&self.source)));
        let _ = std::fs::write(&path, text);
    }

    /// True when the plugin declared its input a code editor: the window
    /// keeps the split-editor layout regardless of what views arrive.
    fn is_generic_view(&self) -> bool {
        !self.spec_editor
            && matches!(
                self.view,
                Some(View::List { .. }) | Some(View::Text { .. }) | Some(View::Notice { .. })
            )
    }

    /// The host palette for the list delegate. Detached windows draw solid:
    /// they have no blur behind them to tint.
    pub(crate) fn theme_snapshot(&self) -> Theme {
        Theme::build(self.appearance, crate::theme::GlassMode::Solid)
    }

    /// The current list items, when this window is showing a `View::List`.
    /// Shared with the list adapter so it does not reach into private state.
    pub(crate) fn list_items(&self) -> Option<&[LauncherItem]> {
        match self.view.as_ref()? {
            View::List { items, .. } => Some(items),
            _ => None,
        }
    }

    /// The kit search input, when a generic window has one.
    pub(crate) fn search_input(&self) -> Option<Entity<InputState>> {
        self.search_input.clone()
    }

    /// Put focus back in the search input: clicking list chrome (rows, chips,
    /// actions) moves focus off it, and the next keystroke should keep
    /// filtering rather than vanish.
    fn refocus_search_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.search_input.clone() {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    /// The decoded thumbnail for a blob key, if this window has it cached.
    pub(crate) fn blob_icon(&self, key: &str) -> Option<&ImageSource> {
        self.blob_icons.get(key).and_then(|icon| icon.as_ref())
    }

    /// Send one list interaction (row click, filter chip, toolbar action) to
    /// the plugin and let its answer replace the view.
    pub(crate) fn send_action(
        &mut self,
        action: Option<String>,
        item: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.send_action_silent(action, item);
        cx.notify();
    }

    /// Send without notifying: the tick loop drains the plugin's answer
    /// and notifies on its own schedule. Used from the list's confirm
    /// callback, which runs inside event handling - notifying there
    /// re-renders a window mid-event, which GPUI rejects.
    pub(crate) fn send_action_silent(&mut self, action: Option<String>, item: Option<u64>) {
        if action.is_some() {
            self.awaiting_action = true;
        }
        let event = WindowEvent {
            window: self.window,
            kind: WindowEventKind::Action,
            text: self.editor.text().to_string(),
            item,
            action,
        };
        let _ = self.tx.send(event);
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
            // The tree filter follows the search box; the kit Tree's items
            // are rebuilt off-render.
            self.refresh_tree_state(cx);
            cx.notify();
            return;
        }

        // List/text windows use the window's input as a single-line filter
        // box: no JSON grammar, no find-in-document panel. The kit Input owns
        // editing keys while focused; this handler keeps Escape as a fallback.
        if self.is_generic_view() {
            if key == "escape" {
                self.request_close(window, cx);
                return;
            }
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

        // The kit editor owns the typing surface (wave 4): with focus it
        // consumes every editing key - motions, undo, pair handling - through
        // its own key context, and this handler never sees them. The window
        // keeps only the shortcuts that must work regardless of focus.
        match key {
            "escape" => self.request_close(window, cx),
            // ⌘↩ runs the primary toolbar action (format the input) - the
            // shortcut the "执行 ⌘↩" button has always promised.
            "enter" if command => self.format(window, cx),
            _ => {}
        }
    }

    /// The window's modes on their own line, as a segmented control.
    ///
    /// A row of chips would read as "filters", and these are not filters:
    /// choosing one replaces the rows. Keeping them apart also keeps the chip
    /// row the same shape in every mode.
    fn mode_bar(&self, modes: &[&ListFilter], theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        let mut segments = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(6.0))
            .bg(color(theme.item_selected_bg));
        for mode in modes {
            let id = mode.id.clone();
            let label = match mode.count {
                Some(count) => format!("{} {}", mode.label, count),
                None => mode.label.clone(),
            };
            let selected = mode.selected;
            let weak = cx.weak_entity();
            let hover_bg = if selected {
                color(theme.accent)
            } else {
                color(theme.accent_soft)
            };
            segments = segments.child(
                div()
                    .id(SharedString::from(format!("plugin-mode-{}", mode.id)))
                    .flex()
                    .items_center()
                    .h(px(22.0))
                    .px(px(10.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .bg(if selected {
                        color(theme.accent)
                    } else {
                        gpui::rgba(0x00000000)
                    })
                    .text_color(if selected {
                        color(theme.panel)
                    } else {
                        color(theme.item_text)
                    })
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(move |_event, window, cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |view, cx| {
                                view.send_action(Some(id.clone()), None, cx);
                                view.refocus_search_input(window, cx);
                            });
                        }
                    })
                    .child(label),
            );
        }
        div()
            .flex()
            .items_center()
            .px(px(14.0))
            .pt(px(10.0))
            .pb(px(2.0))
            .child(segments)
    }

    /// The generic list view: filter chips, toolbar actions, and rows that
    /// send their primary action on click and render secondary actions as
    /// buttons (e.g. 删除). Thumbnails come from `Icon::Blob`. Rows are
    /// rendered by gpui-kit's `List` through `list_adapter`; the chips bar is
    /// host-drawn because the kit has no chip component.
    fn list_body(
        &mut self,
        _items: &[LauncherItem],
        filters: &[ListFilter],
        actions: &[Action],
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
        let mut body = div().flex().flex_col().flex_1().min_h(px(0.0));
        // Modes (可升级 / 缓存) are not filters over the rows: switching one
        // replaces them. Keeping them on the chip row made that row change
        // length with the mode, so they get their own line as a segmented
        // control. `group` is additive: a host without it draws every chip in
        // one row, exactly as before.
        let (modes, chips): (Vec<&ListFilter>, Vec<&ListFilter>) = filters
            .iter()
            .partition(|filter| filter.group.as_deref() == Some(MODE_GROUP));
        if !modes.is_empty() {
            body = body.child(self.mode_bar(&modes, theme, cx));
        }
        if !chips.is_empty() || !actions.is_empty() {
            let mut bar = div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .px(px(14.0))
                .pt(px(if modes.is_empty() { 8.0 } else { 4.0 }))
                .pb(px(8.0));
            for filter in chips {
                let id = filter.id.clone();
                let label = match filter.count {
                    Some(count) => format!("{} {}", filter.label, count),
                    None => filter.label.clone(),
                };
                let selected = filter.selected;
                let weak = cx.weak_entity();
                // A plain chip rather than a kit Button: the button's hover
                // and selected states both use the accent, so merely hovering
                // "监听端口" made it look selected while the list was showing
                // 进程. Keep the selected chip solid accent and give the
                // unselected chips a neutral hover.
                let chip_bg = if selected {
                    color(theme.accent)
                } else {
                    color(theme.item_selected_bg)
                };
                let chip_text = if selected {
                    color(theme.panel)
                } else {
                    color(theme.item_text)
                };
                let hover_bg = color(if selected {
                    theme.accent
                } else {
                    theme.item_selected_bg
                });
                let chip = div()
                    .id(SharedString::from(format!("plugin-filter-{}", filter.id)))
                    .flex()
                    .items_center()
                    .h(px(22.0))
                    .px(px(8.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_size(px(11.0))
                    .bg(chip_bg)
                    .text_color(chip_text)
                    .hover(move |style| style.bg(hover_bg))
                    .on_click(move |_event, window, cx| {
                        if let Some(view) = weak.upgrade() {
                            view.update(cx, |view, cx| {
                                view.send_action(Some(id.clone()), None, cx);
                                view.refocus_search_input(window, cx);
                            });
                        }
                    })
                    .child(label);
                bar = bar.child(chip);
            }
            for action in actions {
                if action.id == "pin" || action.id == "unpin" || action.id == "notice" {
                    // The title-bar pin button owns pin/unpin; notices render
                    // as kit notifications (toasts) instead of a toolbar chip.
                    continue;
                }
                let id = action.id.clone();
                let weak = cx.weak_entity();
                bar = bar.child(
                    Button::new(format!("toolbar-{}", action.id))
                        .ghost()
                        .xsmall()
                        .h(px(22.0))
                        .px(px(8.0))
                        .text_size(px(11.0))
                        .bg(color(theme.item_selected_bg))
                        .text_color(color(theme.item_text))
                        .label(action.title.clone())
                        .on_click(move |_event, window, cx| {
                            if let Some(view) = weak.upgrade() {
                                view.update(cx, |view, cx| {
                                    view.send_action(Some(id.clone()), None, cx);
                                    view.refocus_search_input(window, cx);
                                });
                            }
                        }),
                );
            }
            // A plugin action can take seconds (a package scan, a network
            // query). Without this the window looks frozen: the click changes
            // nothing until the answer arrives.
            if self.awaiting_action {
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .w(px(7.0))
                                .h(px(7.0))
                                .rounded(px(3.5))
                                .bg(color(theme.accent)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(color(theme.hint_text))
                                .child(SharedString::from("处理中…")),
                        ),
                );
            }
            body = body
                .child(bar)
                .child(div().h(px(1.0)).bg(color(theme.separator)));
        }

        // gpui-kit List: rows, selection, keyboard navigation and virtual
        // scrolling come from the component. The delegate snapshots rows
        // from the view here, so a plugin answer (search, filter, action)
        // reaches the renderer without a second copy of the data.
        if self.list_state.is_none() {
            let state = crate::list_adapter::PluginListDelegate::new(cx.weak_entity(), window, cx);
            self.list_state = Some(state);
        }
        let state = self.list_state.as_ref().expect("list state just created");
        // Snapshot the rows synchronously, before the List element renders
        // in this same frame. No `notify` here: notifying the list state
        // from inside the view's render invalidates the window's render
        // tree and re-enters this render - an infinite loop.
        state.update(cx, |state, _cx| {
            state.delegate_mut().refresh(self);
        });
        body.child(List::new(state))
    }

    /// The split body: editor on the left, tree on the right. The right pane
    /// shows a notice until the JSON is valid, but the two are always side by
    /// side - hiding the editor until then is where typed text gets lost.
    fn editor_pane(
        &mut self,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> gpui::Div {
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
            .child(self.input_editor(window, cx).w(editor_w))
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
    /// The JSON pane's text: the kit editor when it exists (wave 4), the
    /// model otherwise (before the pane's first render, generic windows).
    fn editor_text(&self, cx: &Context<Self>) -> String {
        match &self.editor_kit {
            Some(state) => state.read(cx).text().to_string(),
            None => self.editor.text().to_string(),
        }
    }

    /// Pretty-print the input, push it back, and let the plugin re-parse.
    fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if text.is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            self.set_input(
                &serde_json::to_string_pretty(&value).unwrap_or_default(),
                window,
                cx,
            );
        }
    }

    /// Compact the input, push it back, and let the plugin re-parse.
    fn minify(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.editor_text(cx);
        if text.is_empty() {
            return;
        }
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
            self.set_input(
                &serde_json::to_string(&value).unwrap_or_default(),
                window,
                cx,
            );
        }
    }

    /// Replace the input text and re-ask the plugin, keeping the caret at the
    /// end (the text it just produced is what the user now reads). The text is
    /// persisted so a reopened window starts where the user left off.
    fn set_input(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        // A programmatic set, the same contract as `EditorModel::set_text`:
        // the undo history is not expected to revert a format the toolbar
        // applied, so the kit's set_value runs with its own ignoring semantics.
        match self.editor_kit.as_ref() {
            Some(state) => state.update(cx, |state, cx| state.set_value(text, window, cx)),
            None => self.editor.set_text(text),
        }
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

    /// Move to the previous/next occurrence of the search query and put
    /// the caret on it. Occurrences are case-insensitive, at char offsets;
    /// the caret lands on the first character of the match. Match rows are
    /// no longer filtered out of the pane - the kit editor renders every
    /// line - but the caret still walks the occurrences.
    fn step_match(&mut self, delta: i32, cx: &mut Context<Self>) {
        if self.search_query.is_empty() {
            return;
        }
        let text = self.editor_text(cx);
        let occurrences = match_occurrences(&text, &self.search_query);
        if occurrences.is_empty() {
            return;
        }
        let len = occurrences.len() as i64;
        let mut idx = self.match_index as i64 + delta as i64;
        idx = idx.rem_euclid(len);
        self.match_index = idx as usize;
        let caret = occurrences[idx as usize];
        match self.editor_kit.as_ref() {
            Some(state) => state.update(cx, |state, cx| {
                state.set_selected_range(caret..caret, cx);
            }),
            None => self.editor.click(caret),
        }
        cx.notify();
    }

    /// Zed's auto-outdent, which the kit editor lacks: a `}` typed on a line
    /// that is otherwise whitespace sheds one indent level as it lands
    /// (`{\n  ⎮` + `}` → `{\n}⎮`). The spike (`spikes/editor-kit`) showed the
    /// kit's decrease-indent rule only applies on Enter, never on typing, so
    /// this is the behavior as a post-edit fixup: after the kit has inserted
    /// the brace, remove one INDENT right before it. The caret lands back
    /// after the brace, exactly where the user was.
    ///
    /// Runs only for single-byte inserts (the subscriber filters): a paste or
    /// an IME burst lands verbatim, matching Flint's `insert_raw`. The
    /// `outdenting` flag keeps the fixup's own edit from re-triggering it.
    fn maybe_outdent_closer(&mut self, cx: &mut Context<Self>) {
        if self.outdenting {
            return;
        }
        let Some(state) = self.editor_kit.as_ref() else {
            return;
        };
        let text = state.read(cx).text().to_string();
        let caret = state.read(cx).selected_range().end;
        // Everything between the line start and the shed indent must be
        // whitespace: the brace is the line's first real character.
        let Some(range) = outdent_range(&text, caret) else {
            return;
        };
        let Some(handle) = self.gpui_handle else {
            return;
        };
        let state = state.clone();
        let weak = cx.weak_entity();
        self.outdenting = true;
        // Deferred: this method runs inside the editor's `InputEditsEvent`
        // subscriber, while the plugin view is being updated. Updating the
        // view again synchronously from here panics ("cannot update
        // PluginWindowView while it is already being updated"), and the
        // panic aborts through the window procedure. The deferred effect runs
        // once the current update has unwound.
        //
        // The handle update is only used to get a `&mut Window` and app
        // context; the view is reached through its weak entity, so this works
        // whether the root view is the plugin view (standalone) or the
        // workspace that embeds it (tabs).
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_root, window, cx| {
                if let Some(view) = weak.upgrade() {
                    view.update(cx, |view, cx| {
                        state.update(cx, |state, cx| {
                            // Select the two spaces before the brace, delete
                            // them, and park the caret back after the brace
                            // (byte offsets: the selection API speaks bytes,
                            // see `selection.rs`).
                            state.set_selected_range(range.clone(), cx);
                            state.replace("", window, cx);
                            state.set_selected_range(range.start + 1..range.start + 1, cx);
                        });
                        view.outdenting = false;
                        cx.notify();
                    });
                }
            });
        });
    }

    /// Map whichever pane just scrolled onto the other, proportionally, the
    /// way the hand-drawn editor used to. The kit editor exposes its own
    /// scroll (`scroll_y_f64` / `set_scroll_y_f64`), so the two-pane follow
    /// survives the migration; both offsets are cached so the tick can tell
    /// "the user moved this pane" from "we just moved that one".
    fn sync_scrolling(&mut self, cx: &mut App) -> bool {
        let Some(state) = self.editor_kit.as_ref() else {
            return false;
        };
        let editor_off = -state.read(cx).scroll_y_f64();
        let tree_handle = self.tree_state.read(cx).scroll_handle().clone();
        let tree_off = -f64::from(tree_handle.0.borrow().base_handle.offset().y / px(1.0));
        let tree_max = f64::from(tree_handle.0.borrow().base_handle.max_offset().y / px(1.0));
        let editor_moved = (editor_off - self.sync_editor_scroll).abs() > 0.5;
        let tree_moved = (tree_off - f64::from(self.sync_tree_scroll)).abs() > 0.5;
        self.sync_editor_scroll = editor_off;
        self.sync_tree_scroll = tree_off as f32;

        let editor_viewport = f64::from(state.read(cx).input_bounds().size.height / px(1.0));
        let editor_max = (state.read(cx).content_height_f64() - editor_viewport).max(1.0);
        if editor_moved && !tree_moved && editor_max > 1.0 && tree_max > 1.0 {
            // The editor scrolled: the tree follows at the same progress.
            let target = (editor_off / editor_max * tree_max).clamp(0.0, tree_max);
            tree_handle
                .0
                .borrow()
                .base_handle
                .set_offset(point(px(0.0), px(-target as f32)));
            return true;
        }
        if tree_moved && !editor_moved && editor_max > 1.0 && tree_max > 1.0 {
            // The tree scrolled: the editor follows at the same progress.
            let target = (tree_off / tree_max * editor_max).clamp(0.0, editor_max);
            state.update(cx, |state, cx| state.set_scroll_y_f64(-target, cx));
            return true;
        }
        false
    }

    /// The window's input editor: gpui-kit's `Editor` (wave 4). The kit owns
    /// text, caret, selection, scrolling, the gutter and highlighting; the
    /// theme bridge keeps its palette on Flint's. Created lazily - the view
    /// constructor has no `Window`, and `EditorState::new` wants one.
    fn input_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> gpui::Div {
        if self.editor_kit.is_none() {
            // One global language config: the bracket pairs and the two
            // indent regexes the spike validated. `IndentationRules::default()`
            // leaves both patterns unset - that is "no auto-indent at all".
            set_language_config(
                "json",
                LanguageConfig::default()
                    .brackets([BracketPair::new("{", "}"), BracketPair::new("[", "]")])
                    .indentation_rules(IndentationRules::new(
                        Regex::new(r"[:{\[]\s*$").unwrap(),
                        Regex::new(r"^\s*[}\]]").unwrap(),
                    )),
                cx,
            );
            let state = cx.new(|cx| {
                gpui_component::input::EditorState::new(window, cx)
                    .default_value(self.editor.text().to_string())
                    .placeholder(self.input_label.clone())
                    .language("json")
            });
            self.editor_kit = Some(state.clone());
            // The kit emits `InputEvent::Change` per edit; that feeds the
            // same debounce/persist pipeline the hand-drawn key handler did.
            cx.subscribe(&state, |this: &mut Self, _state, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.queue(cx);
                    cx.notify();
                }
            })
            .detach();
            // The edit batch rides alongside the Change event: a typed `}`
            // (single-byte insert) is what the closer-outdent fixup serves;
            // pastes and IME bursts insert verbatim, like Flint's insert_raw.
            cx.subscribe(
                &state,
                |this: &mut Self, _state, event: &InputEditsEvent, cx| {
                    let typed_one = event
                        .edits()
                        .last()
                        .is_some_and(|(edit, _)| edit.new_end_byte == edit.old_end_byte + 1);
                    if typed_one {
                        this.maybe_outdent_closer(cx);
                    }
                },
            )
            .detach();
        }
        let state = self.editor_kit.as_ref().expect("editor state just created");
        div().flex_col().size_full().overflow_hidden().child(
            gpui_component::input::Editor::new(state)
                .text_size(px(self.editor_font_size as f32))
                .h_full(),
        )
    }
    /// Rebuild the kit Tree's items when the document, expansion set, or
    /// search filter changed. Returns true when the items were rebuilt.
    ///
    /// Runs outside render on purpose: `TreeState::set_items` notifies the
    /// tree entity, which must not happen while the window is drawing.
    fn refresh_tree_state(&mut self, cx: &mut Context<Self>) -> bool {
        // The ⌘F query filters the tree too; the tree's own box stays for
        // filtering after the search is closed.
        let query = if self.search_query.is_empty() {
            self.tree_search.to_lowercase()
        } else {
            self.search_query.to_lowercase()
        };
        if !matches!(self.view, Some(View::Tree { .. })) {
            return false;
        }
        if self.tree_items_built && !self.tree_dirty && self.tree_built_query == query {
            return false;
        }
        let Some(View::Tree { root }) = self.view.clone() else {
            return false;
        };
        // A freshly parsed tree starts open: a formatter the user has to
        // click "展开全部" to see anything hides its answer.
        if !self.tree_auto_expanded && self.tree_expanded.is_empty() {
            collect_paths(&root, String::new(), &mut self.tree_expanded);
            self.tree_auto_expanded = true;
        }
        let (items, values) = build_tree_items(&root, &self.tree_expanded, &query);
        self.tree_state
            .update(cx, |state, cx| state.set_items(items, cx));
        self.tree_values = Rc::new(values);
        self.tree_items_built = true;
        self.tree_dirty = false;
        self.tree_built_query = query;
        true
    }

    /// The right pane: a search box over a tree, with expand-all / collapse-all.
    fn tree_pane(&mut self, theme: Theme, cx: &mut Context<PluginWindowView>) -> gpui::Div {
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
                        "tree-expand-all",
                        "展开全部",
                        theme,
                        cx,
                        Box::new(|v: &mut PluginWindowView, _window, cx| {
                            v.expand_all();
                            v.refresh_tree_state(cx);
                        }),
                        has_tree,
                    ))
                    .child(tool_button(
                        "tree-collapse-all",
                        "折叠全部",
                        theme,
                        cx,
                        Box::new(|v: &mut PluginWindowView, _window, cx| {
                            v.collapse_all();
                            v.refresh_tree_state(cx);
                        }),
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
            // A notice (invalid JSON mid-edit) renders its message here, in
            // the tree pane, beside the still-editable editor — replacing the
            // editor with it is where typed text gets lost.
            let (message, ink) = match &self.view {
                Some(View::Notice { level, message }) => {
                    let ink = match level {
                        NoticeLevel::Error => theme.json_string,
                        NoticeLevel::Warning => theme.accent,
                        _ => theme.hint_text,
                    };
                    (message.clone(), ink)
                }
                _ => (
                    "输入 JSON 后在这里展示树形结构".to_string(),
                    theme.hint_text,
                ),
            };
            pane = pane.child(
                div().flex_1().items_center().child(
                    div()
                        .text_size(px(self.tree_font_size as f32))
                        .text_color(color(ink))
                        .child(SharedString::from(message)),
                ),
            );
        }
        if let Some(flint_protocol::View::Tree { .. }) = &self.view {
            let font_size = self.tree_font_size;
            let values = self.tree_values.clone();
            let weak = cx.weak_entity();
            let row_height = font_size as f32 + 9.5;
            pane = pane.child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(Tree::new(
                        &self.tree_state,
                        move |_ix, entry, _selected, _window, _cx| {
                            let item = entry.item();
                            let path = item.id.to_string();
                            let key = item.label.to_string();
                            let value = values.get(path.as_str()).cloned().unwrap_or_default();
                            let depth = entry.depth();

                            // Indent guides: one thin vertical line per level
                            // above this one, at each 14px step before the
                            // node's own arrow.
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

                            let arrow = if entry.is_folder() {
                                div()
                                    .flex_none()
                                    .w(px(14.0))
                                    .h(px(14.0))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded(px(3.0))
                                    .text_size(px(10.0))
                                    .text_color(color(theme.hint_text))
                                    .child(SharedString::from(if entry.is_expanded() {
                                        "\u{25BE}"
                                    } else {
                                        "\u{25B8}"
                                    }))
                            } else {
                                div().flex_none().w(px(14.0))
                            };

                            // key + colon, then the value in its own color: a
                            // string is green, a number amber, anything else
                            // plain. Clicking either copies just that token;
                            // the handler stops propagation so the kit Tree's
                            // row click does not also select/toggle the node.
                            let weak_key = weak.clone();
                            let key_text = key.clone();
                            let key_el = div()
                                .flex_none()
                                .text_size(px(font_size as f32))
                                .text_color(color(theme.json_key))
                                .child(key.clone())
                                .on_mouse_down(gpui::MouseButton::Left, move |_e, _w, cx| {
                                    cx.stop_propagation();
                                    if let Some(view) = weak_key.upgrade() {
                                        let _ = flint_platform::copy_to_clipboard(&key_text);
                                        view.update(cx, |view, cx| {
                                            view.copied_node = Some(key_text.clone());
                                            view.copied_at = Some(Instant::now());
                                            cx.notify();
                                        });
                                    }
                                });

                            let mut content = div()
                                .flex()
                                .flex_row()
                                .items_center()
                                .gap(px(6.0))
                                .w_full()
                                .min_w(px(0.0))
                                .overflow_hidden()
                                .child(guides)
                                .child(arrow)
                                .child(key_el)
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(font_size as f32))
                                        .text_color(color(theme.json_punct))
                                        .child(SharedString::from(":")),
                                );

                            if !value.is_empty() {
                                let value_color = if value.starts_with('"') {
                                    theme.json_string
                                } else if value.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                                    theme.json_number
                                } else {
                                    theme.item_text
                                };
                                let weak_value = weak.clone();
                                let value_text = value.clone();
                                content = content.child(
                                    div()
                                        .text_size(px(font_size as f32 - 1.0))
                                        .text_color(color(value_color))
                                        .child(SharedString::from(value.clone()))
                                        .on_mouse_down(
                                            gpui::MouseButton::Left,
                                            move |_e, _w, cx| {
                                                cx.stop_propagation();
                                                if let Some(view) = weak_value.upgrade() {
                                                    let _ = flint_platform::copy_to_clipboard(
                                                        &value_text,
                                                    );
                                                    view.update(cx, |view, cx| {
                                                        view.copied_node = Some(value_text.clone());
                                                        view.copied_at = Some(Instant::now());
                                                        cx.notify();
                                                    });
                                                }
                                            },
                                        ),
                                );
                            }

                            ListItem::new(format!("tree-{path}"))
                                .w_full()
                                .min_w(px(0.0))
                                .h(px(row_height))
                                .px(px(6.0))
                                .py(px(0.0))
                                .child(content)
                        },
                    )),
            );
        }
        pane
    }

    /// Open every node in the tree.
    fn expand_all(&mut self) {
        if let Some(View::Tree { root }) = &self.view {
            collect_paths(root, String::new(), &mut self.tree_expanded);
            self.tree_dirty = true;
        }
    }

    /// Close every node.
    fn collapse_all(&mut self) {
        self.tree_expanded.clear();
        self.tree_dirty = true;
    }
}

/// The generic window's search row, rendered with the kit Input. Same geometry
/// as the old hand-drawn row; the field is borderless so the panel colour shows
/// through and the caret/selection/IME come from the kit engine.
fn kit_input_row(label: &str, input: &Entity<InputState>, theme: Theme) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(4.0))
        .h(px(crate::gpui_window::PAGE_INPUT_HEIGHT))
        .px(px(crate::gpui_window::INPUT_PADDING_X))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(color(theme.hint_text))
                .child(if label.is_empty() {
                    "输入".to_string()
                } else {
                    label.to_string()
                }),
        )
        .child(
            Input::new(input)
                .appearance(false)
                .focus_bordered(false)
                .p_0()
                .text_size(px(15.0)),
        )
}

/// The transient status a plugin puts in its action list (`id: "notice"`),
/// shown by the host as a toast rather than a toolbar chip.
fn notice_text(view: &View) -> Option<String> {
    match view {
        View::List { actions, .. } => actions
            .iter()
            .find(|action| action.id == "notice")
            .map(|action| action.title.clone())
            .filter(|title| !title.is_empty()),
        _ => None,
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

/// The indent to shed when the caret sits right after a `}` that is its
/// line's first real character and carries at least one full indent level
/// (Zed's auto-outdent; byte offsets, same unit as the kit's selection).
/// Pure so the Flint contracts stay tested without a window.
fn outdent_range(text: &str, caret: usize) -> Option<std::ops::Range<usize>> {
    let before = &text[..caret.min(text.len())];
    if !before.ends_with("  }") {
        return None;
    }
    let line_start = before[..before.len() - 3]
        .rfind('\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if !before[line_start..before.len() - 3]
        .bytes()
        .all(|b| b == b' ' || b == b'\t')
    {
        return None;
    }
    Some((caret - 3)..(caret - 1))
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

impl Drop for PluginWindowView {
    fn drop(&mut self) {
        // Tearing a window down churns the responder chain; keep AppKit's
        // touch bar finder out of it right here (macOS 27 bug).
        crate::mac_window::disable_touch_bar();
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
        // Edit-fixup code (the closer outdent) runs outside of render and
        // needs a `Window`; the handle is the only thing that survives the
        // frame, so capture it while it is live. The window root is the kit
        // Root; the plugin view is reached through `Root::view()`.
        self.gpui_handle = Some(window.window_handle());
        // A plugin notice (已复制到剪贴板 / 复制失败 …) becomes a kit
        // notification. Deferred: pushing during render would re-enter the
        // window while the tree is being laid out.
        if let Some(message) = self.pending_toast.take() {
            use gpui_component::WindowExt as _;
            let notification =
                if message.contains("失败") || message.contains("错误") || message.contains("无法")
                {
                    gpui_component::notification::Notification::error(message)
                } else {
                    gpui_component::notification::Notification::success(message)
                };
            // Plugin windows are short: a top-right toast would cover the
            // search field, so put the notice in the bottom corner.
            let notification = notification.placement(gpui::Anchor::BottomRight);
            window.defer(cx, move |window, cx| {
                window.push_notification(notification, cx);
            });
        }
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
        crate::theme_bridge::sync_if_changed(cx, &theme);

        // Our own title bar. The OS one would be the single piece of chrome we
        // cannot theme, and it would sit above a panel that is otherwise ours.
        // Pin button for the title bar: only when the view declared pin/unpin
        // actions. Constructed before the div chain because Button has a
        // lifetime that ties to &mut self.
        let has_pin_action = match &self.view {
            Some(View::List { actions, .. }) => {
                actions.iter().any(|a| a.id == "pin" || a.id == "unpin")
            }
            _ => false,
        };
        let pin_button = if has_pin_action {
            let has_unpin = match &self.view {
                Some(View::List { actions, .. }) => actions.iter().any(|a| a.id == "unpin"),
                _ => false,
            };
            let action_id = if has_unpin { "unpin" } else { "pin" };
            let tx = self.tx.clone();
            let window_id = self.window;
            Some(
                Button::new(format!("plugin-window-pin-{}", self.window))
                    .ghost()
                    .with_size(px(20.0))
                    .icon(if has_unpin {
                        gpui_kit_assets::IconName::Pin
                    } else {
                        gpui_kit_assets::IconName::PinOff
                    })
                    .accessibility_label(if has_unpin { "取消置顶" } else { "置顶" })
                    .tooltip(if has_unpin { "取消置顶" } else { "置顶" })
                    // Only colors change on state, never the box: a pin toggles
                    // without shifting its neighbors. The background tint makes
                    // the active state readable; the icon switches between
                    // Lucide pin and pin-off.
                    .when(has_unpin, |el| {
                        el.rounded(px(5.0)).bg(color(theme.accent_soft))
                    })
                    .text_color(color(if has_unpin {
                        theme.accent
                    } else {
                        theme.hint_text
                    }))
                    .on_click(move |_event, _window, app| {
                        // The title bar below is a window-drag surface; a pin
                        // click must not also start a window move.
                        app.stop_propagation();
                        let _ = tx.send(WindowEvent {
                            window: window_id,
                            kind: WindowEventKind::Action,
                            text: String::new(),
                            item: None,
                            action: Some(action_id.to_string()),
                        });
                    }),
            )
        } else {
            None
        };
        let title_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(38.0))
            .px(px(14.0))
            .child(
                div()
                    .id("plugin-title-drag")
                    // Windows moves a window only through a registered drag
                    // area; `start_window_move` below is the macOS half.
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .flex()
                    .flex_1()
                    .h_full()
                    .items_center()
                    .gap_2()
                    // Dragging the title area moves the window, exactly like a
                    // native one. Only this area is a drag surface: the window
                    // controls beside it must take their own clicks without a
                    // window move starting under the pointer.
                    .on_mouse_down(
                        gpui::MouseButton::Left,
                        cx.listener(|_view: &mut Self, _event, window, _cx| {
                            window.start_window_move();
                        }),
                    )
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
                // Pin, then minimize, then close: the pin button sits with the
                // window controls in the top-right corner, not in the actions
                // bar beside the list rows.
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when_some(pin_button, |el, btn| el.child(btn))
                    .child(
                        // The id is per window: two plugin windows live in the
                        // same process, and a shared element id would collide.
                        Button::new(format!("plugin-window-{}", self.window))
                            .ghost()
                            .with_size(px(20.0))
                            .icon(IconName::Minus)
                            .accessibility_label("最小化")
                            .tooltip("最小化")
                            .on_click(|_event, window, _cx| window.minimize_window()),
                    )
                    .child(
                        Button::new(format!("plugin-window-close-{}", self.window))
                            .ghost()
                            .with_size(px(20.0))
                            .icon(IconName::Close)
                            .accessibility_label("关闭")
                            .tooltip("关闭")
                            .on_click(|_event, window, _cx| {
                                crate::mac_window::disable_touch_bar();
                                window.remove_window();
                            }),
                    ),
            );

        if self.is_generic_view() {
            self.ensure_blob_icons();
            let view = self.view.clone();
            let body = match &view {
                Some(View::List {
                    items,
                    filters,
                    actions,
                }) => self.list_body(items, filters, actions, theme, window, cx),
                Some(View::Notice { level, message }) => {
                    generic_notice_body(*level, message, theme)
                }
                Some(View::Text { content, mono }) => generic_text_body(content, *mono, theme),
                _ => div().flex_1(),
            };
            let input_row = if matches!(view, Some(View::List { .. })) {
                if self.search_input.is_none() {
                    let initial = self.editor.text().to_string();
                    let input = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("输入内容…")
                            .default_value(initial)
                    });
                    // Mirror kit Input edits into the generic EditorModel and
                    // the plugin debounce queue, so the list filters as before.
                    let sub =
                        cx.subscribe(&input, |view: &mut Self, input, event: &InputEvent, cx| {
                            if matches!(event, InputEvent::Change) {
                                let text = input.read(cx).value().to_string();
                                if view.editor.text() != text {
                                    view.editor.set_text(text);
                                    view.queue(cx);
                                    cx.notify();
                                }
                            }
                        });
                    input.update(cx, |state, cx| state.focus(window, cx));
                    self.search_input = Some(input);
                    self._search_input_sub = Some(sub);
                }
                let input = self
                    .search_input
                    .as_ref()
                    .expect("search input just created");
                kit_input_row(
                    if self.input_label.is_empty() {
                        "搜索"
                    } else {
                        &self.input_label
                    },
                    input,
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
                // Clicks anywhere outside the field (list rows, chips, empty
                // space) would otherwise leave focus on the root/List; keep the
                // filter box focused so the next keystroke still reaches it.
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view: &mut Self, _event, window, cx| {
                        view.refocus_search_input(window, cx);
                    }),
                )
                // The kit Input context delivers Escape as an action while it
                // has focus; close the window on it like the editor branch.
                .on_action(
                    cx.listener(|view: &mut Self, _: &Escape, window: &mut Window, cx| {
                        view.request_close(window, cx);
                        cx.notify();
                    }),
                )
                .flex()
                .flex_col()
                .size_full()
                .when(!self.is_embedded(), |el| {
                    el.rounded(px(platform_panel_radius(12.0)))
                        .border_1()
                        .border_color(color(theme.panel_border))
                        .bg(color(theme.panel))
                })
                .overflow_hidden()
                .when(!self.is_embedded(), |el| el.child(title_bar))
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
            // The kit's Input context binds keys to actions instead of raw key
            // events: with the editor focused, ⌘F arrives as a `Search` action
            // and Esc as `Escape` — the key-down listener above never sees
            // them. Handle both here so the window's search and close survive
            // the editor having focus.
            .on_action(cx.listener(|view: &mut Self, _: &Search, _window, cx| {
                view.search_focused = true;
                view.match_index = 0;
                cx.notify();
            }))
            .on_action(
                cx.listener(|view: &mut Self, _: &Escape, window: &mut Window, cx| {
                    view.request_close(window, cx);
                    cx.notify();
                }),
            )
            .flex()
            .flex_col()
            .size_full()
            // Rounded corners need a transparent window behind them; without
            // this the square OS background shows through the radius. A tab
            // inside the workspace leaves that chrome to the workspace.
            .when(!self.is_embedded(), |el| {
                el.rounded(px(platform_panel_radius(12.0)))
                    .border_1()
                    .border_color(color(theme.panel_border))
                    .bg(color(theme.panel))
            })
            .overflow_hidden()
            .when(!self.is_embedded(), |el| el.child(title_bar))
            .child(toolbar(theme, self, cx))
            .child(div().h(px(1.0)).bg(color(theme.separator)))
            // The editor and the tree are always side by side: the tree is
            // empty until JSON is valid, but the editor is usable from the
            // first keystroke, and hiding it until then is the worst place to
            // lose what was typed.
            .child(self.editor_pane(theme, window, cx))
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
            Tag::new()
                .rounded(px(10.0))
                .px(px(8.0))
                .py(px(2.0))
                .text_size(px(11.0))
                .bg(color(theme.item_selected_bg))
                .text_color(color(badge_color))
                .border_color(color(theme.item_selected_bg))
                .child(SharedString::from(badge)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(tool_button(
                    "toolbar-format",
                    "格式化",
                    theme,
                    cx,
                    Box::new(|v: &mut PluginWindowView, window, cx| v.format(window, cx)),
                    !empty,
                ))
                .child(tool_button(
                    "toolbar-minify",
                    "压缩",
                    theme,
                    cx,
                    Box::new(|v: &mut PluginWindowView, window, cx| v.minify(window, cx)),
                    !empty,
                ))
                .child(tool_button(
                    "toolbar-copy",
                    "复制",
                    theme,
                    cx,
                    Box::new(|v: &mut PluginWindowView, _window, cx| {
                        let text = v.editor_text(cx);
                        if !text.is_empty() {
                            let _ = flint_platform::copy_to_clipboard(&text);
                            v.copied_node = Some("全部文本".to_string());
                            v.copied_at = Some(Instant::now());
                        }
                    }),
                    !empty,
                ))
                .child(div().w(px(1.0)).h(px(18.0)).bg(color(theme.separator)))
                .child({
                    let weak = cx.weak_entity();
                    Button::new("toolbar-run")
                        .primary()
                        .xsmall()
                        .h(px(26.0))
                        .px(px(12.0))
                        .text_size(px(12.0))
                        .label("执行 ⌘↩")
                        .on_click(move |_event, window, cx| {
                            if let Some(view) = weak.upgrade() {
                                view.update(cx, |view, cx| {
                                    view.format(window, cx);
                                    cx.notify();
                                });
                            }
                        })
                }),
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
            crate::ui_icons::icon(glyph, color(theme.item_text)),
            |el, icon| el.child(icon.with_size(px(16.0))),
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
type ToolAction = Box<dyn Fn(&mut PluginWindowView, &mut Window, &mut Context<PluginWindowView>)>;

/// One small toolbar button.
fn tool_button(
    id: &str,
    label: &str,
    theme: Theme,
    cx: &mut Context<PluginWindowView>,
    action: ToolAction,
    enabled: bool,
) -> Button {
    let weak = cx.weak_entity();
    Button::new(id.to_string())
        .ghost()
        .xsmall()
        .h(px(24.0))
        .px(px(10.0))
        .text_size(px(12.0))
        .bg(color(theme.item_selected_bg))
        .when(enabled, |button| button.text_color(color(theme.item_text)))
        .disabled(!enabled)
        .label(label.to_string())
        .on_click(move |_event, window, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |view, cx| {
                    action(view, window, cx);
                    cx.notify();
                });
            }
        })
}

/// Build the visible tree items for the kit Tree, plus each item's value
/// text keyed by its dotted path.
///
/// The root supplied by the plugin has an empty key: its children become the
/// top-level rows, so no blank row is shown above everything. A node is kept
/// when the search query matches its key or value, or one of its descendants
/// (ancestors of a match stay in so the path to it is visible); while
/// searching every shown node starts expanded so the match is not hidden
/// under a collapsed parent.
fn build_tree_items(
    root: &TreeNode,
    expanded: &HashSet<String>,
    query: &str,
) -> (Vec<TreeItem>, HashMap<String, String>) {
    let mut values = HashMap::new();
    let items = if root.key.is_empty() && !root.children.is_empty() {
        root.children
            .iter()
            .filter_map(|child| tree_item_from_node(child, "", expanded, query, &mut values))
            .collect()
    } else {
        tree_item_from_node(root, "", expanded, query, &mut values)
            .into_iter()
            .collect()
    };
    (items, values)
}

fn tree_item_from_node(
    node: &TreeNode,
    parent_path: &str,
    expanded: &HashSet<String>,
    query: &str,
    values: &mut HashMap<String, String>,
) -> Option<TreeItem> {
    let self_path = if parent_path.is_empty() {
        node.key.clone()
    } else {
        format!("{parent_path}.{}", node.key)
    };
    let visible = query.is_empty()
        || node.key.to_ascii_lowercase().contains(query)
        || node.value.to_ascii_lowercase().contains(query)
        || node
            .children
            .iter()
            .any(|child| subtree_matches(child, query));
    if !visible {
        return None;
    }
    let open = expanded.contains(&self_path) || !query.is_empty();
    let children: Vec<TreeItem> = node
        .children
        .iter()
        .filter_map(|child| tree_item_from_node(child, &self_path, expanded, query, values))
        .collect();
    values.insert(self_path.clone(), node.value.clone());
    Some(
        TreeItem::new(self_path, node.key.clone())
            .expanded(open)
            .folder(!node.children.is_empty())
            .children(children),
    )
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
    let open_result = cx.open_window::<gpui_component::Root>(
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
            // Bring the window to the Space the user is looking at, even if
            // it was left behind on another one.
            crate::mac_window::move_to_active_space(window);
            // GPUI 0.3.0 leaves the Resizable style off titlebar-less windows;
            // without it the custom-chrome plugin window has no resize handles.
            crate::mac_window::ensure_resizable(window);
            // This window draws its own title bar with minimize/close; AppKit's
            // traffic lights would sit on top of the title text (the green
            // zoom button lands on the first characters).
            crate::mac_window::hide_traffic_lights(window);
            // A new window wakes AppKit's touch bar finder again (macOS 27
            // bug: it crashes on the next window-activation churn). An
            // accessory launcher has no touch bar, so say so once more on
            // both the app and this window.
            crate::mac_window::disable_touch_bar();
            crate::mac_window::disable_touch_bar_for_window(window);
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
            // Mount the kit Root around the plugin view: it owns the overlay
            // layers (notifications, dialogs) for this window. The view paints
            // its own surface and rounded corners, so Root stays transparent.
            cx.new(|cx| gpui_component::Root::new(view, window, cx).bg(gpui::transparent_black()))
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
                // The activation churn wakes AppKit's touch bar finder again
                // (macOS 27 bug): an accessory launcher has no touch bar, so
                // say so once more, right at the churn moment.
                crate::mac_window::disable_touch_bar();
                crate::mac_window::disable_touch_bar_for_window(window);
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

#[cfg(test)]
mod tree_tests {
    use super::*;

    fn node(key: &str, value: &str, children: Vec<TreeNode>) -> TreeNode {
        TreeNode {
            key: key.to_string(),
            value: value.to_string(),
            children,
        }
    }

    #[test]
    fn tree_items_skip_the_empty_root_and_keep_values_by_path() {
        let root = node(
            "",
            "",
            vec![
                node("a", "", vec![node("b", "1", vec![])]),
                node("c", "\"x\"", vec![]),
            ],
        );
        let (items, values) = build_tree_items(&root, &HashSet::new(), "");
        assert_eq!(items.len(), 2);
        let ids: Vec<&str> = items.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c"]);
        assert!(items[0].is_folder());
        assert!(!items[0].is_expanded());
        assert_eq!(items[0].children.len(), 1);
        assert_eq!(items[0].children[0].id.as_str(), "a.b");
        assert_eq!(values.get("a.b").map(String::as_str), Some("1"));
        assert_eq!(values.get("c").map(String::as_str), Some("\"x\""));
        assert_eq!(values.get("a").map(String::as_str), Some(""));
    }

    #[test]
    fn searching_keeps_ancestors_and_opens_them() {
        let root = node(
            "",
            "",
            vec![
                node("alpha", "", vec![node("keep", "needle", vec![])]),
                node("beta", "other", vec![]),
            ],
        );
        let (items, values) = build_tree_items(&root, &HashSet::new(), "needle");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id.as_str(), "alpha");
        assert!(
            items[0].is_expanded(),
            "a match must be visible under search"
        );
        assert_eq!(items[0].children.len(), 1);
        assert_eq!(items[0].children[0].id.as_str(), "alpha.keep");
        assert!(values.contains_key("alpha.keep"));
        assert!(!values.contains_key("beta"));
    }

    #[test]
    fn expanded_paths_reopen_nodes() {
        let root = node(
            "",
            "",
            vec![
                node("a", "", vec![node("b", "1", vec![])]),
                node("c", "2", vec![]),
            ],
        );
        let mut expanded = HashSet::new();
        expanded.insert("a".to_string());
        let (items, _) = build_tree_items(&root, &expanded, "");
        assert!(items[0].is_expanded());
    }
}

#[cfg(test)]
mod outdent_tests {
    use super::*;

    // Flint contract (`a_closer_starting_a_line_outdents_it`): the caret
    // right after a typed `}` whose line is otherwise whitespace sheds one
    // indent level.
    #[test]
    fn an_indented_closer_sheds_one_level() {
        let text = "{\n  }";
        assert_eq!(outdent_range(text, 5), Some(2..4));
    }

    // Two levels deep sheds one level per keystroke, like Flint.
    #[test]
    fn a_two_level_indent_sheds_one_level() {
        let text = "{\n    }";
        assert_eq!(outdent_range(text, 7), Some(4..6));
    }

    // The shed also works at the very start of the document.
    #[test]
    fn a_closer_at_the_document_start_sheds() {
        assert_eq!(outdent_range("  }", 3), Some(0..2));
    }

    // The caret after a brace with no indent: nothing to shed.
    #[test]
    fn an_unindented_closer_stays_put() {
        assert_eq!(outdent_range("{\n}", 3), None);
    }

    // Text before the brace on the same line: not a line-start closer.
    #[test]
    fn a_closer_after_content_stays_put() {
        assert_eq!(outdent_range("{\n  x}", 6), None);
    }

    // Chinese content before the brace on a previous line must not corrupt
    // the byte math: the caret is a byte offset, and 键 is three bytes.
    #[test]
    fn chinese_content_keeps_byte_offsets_aligned() {
        let text = "{\n  \"键\": 1\n  }";
        let caret = text.len(); // the caret parked at the end
        // The shed range is the two spaces before the brace: caret-3..caret-1.
        assert_eq!(
            outdent_range(text, caret),
            Some(text.len() - 3..text.len() - 1)
        );
    }
}
