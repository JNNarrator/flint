//! Adapter: a plugin's `View::List` onto gpui-kit's `List`.
//!
//! The protocol (`flint_protocol::View`) stays the data contract between a
//! plugin and the host; gpui-kit is only the renderer. The view snapshots its
//! items into the delegate after every `View` the plugin sends, so the
//! renderer and the data cannot drift; clicks and Enter come back through
//! the delegate into the view's `send_action`.

use gpui::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement, Styled, WeakEntity,
    Window, div, prelude::*, px,
};
use gpui_component::Sizable;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::list::{ListDelegate, ListItem, ListState};

use crate::gpui_window::color;
use crate::theme::Theme;
use crate::ui_icons;

/// The caption column: wide enough for "来自 " plus an application's name,
/// and the same for every row, which is the point of it.
const CAPTION_WIDTH: f32 = 112.0;
/// Width reserved for one row action. The action column is sized from the
/// largest action count in the view, so a row with 服务 / 停止 / 重启 does not
/// squeeze the PID and CPU columns left of the rows without them.
const ACTION_SLOT_WIDTH: f32 = 42.0;
const ACTION_GAP: f32 = 6.0;
/// The subtitle column beside a caption. Fixed as well: the title is the
/// flexible cell, so a subtitle that sizes to its own text ("刚刚 · 2 字"
/// next to "12 分钟前 · 1234 字") would drag the caption column left or
/// right from one row to the next and undo the alignment.
const SUBTITLE_WIDTH: f32 = 150.0;

/// One rendered row's data, snapshotted from the view.
#[derive(Clone)]
struct Row {
    id: u64,
    title: String,
    subtitle: Option<String>,
    /// A label with its own fixed-width column, so it lines up from row to
    /// row (a source app, a status).
    caption: Option<String>,
    /// The primary action id, for Enter/click confirmation.
    primary: Option<String>,
    /// Non-primary actions, rendered as chips on the row.
    actions: Vec<flint_protocol::Action>,
    /// A decoded blob thumbnail, when the entry is image data.
    icon: Option<gpui::ImageSource>,
    /// A symbol icon name, when the entry declared one.
    symbol: Option<String>,
}

/// The delegate for one plugin window's list.
///
/// The view refreshes `rows` and `theme` after every plugin `View`; the
/// delegate is otherwise immutable, which keeps the virtual list's row
/// measurement stable.
pub struct PluginListDelegate {
    /// The view this list belongs to, for confirm/click callbacks.
    view: WeakEntity<crate::plugin_window::PluginWindowView>,
    /// The selected row, stored by `set_selected_index` (the kit calls it
    /// before `confirm`). Read here rather than from the state entity:
    /// reading the state from inside its own event handler re-borrows it
    /// while the handler already holds a mutable borrow - a RefCell panic.
    selected: Option<gpui_component::IndexPath>,
    /// Snapshot of the rows to render. Refreshed by the view.
    rows: Vec<Row>,
    /// Most actions any row in this view has; the action column reserves
    /// room for that many so all rows keep their columns aligned.
    action_slots: usize,
    /// The host palette. Refreshed by the view.
    theme: Theme,
    /// When a row's own action chip was pressed (e.g. 删除). The List turns
    /// any click inside a row into its confirm (the primary action), so a
    /// recent press tells `confirm` the click belonged to the chip instead.
    action_press: std::rc::Rc<std::cell::Cell<Option<std::time::Instant>>>,
}

impl PluginListDelegate {
    /// Create the delegate and its state. The state is created here because
    /// `ListState::new` needs a `&mut Window`, which only the view's render
    /// path has.
    pub fn new(
        view: WeakEntity<crate::plugin_window::PluginWindowView>,
        window: &mut Window,
        cx: &mut Context<crate::plugin_window::PluginWindowView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    rows: Vec::new(),
                    action_slots: 0,
                    theme: Theme::dark(),
                    action_press: std::rc::Rc::new(std::cell::Cell::new(None)),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view's current `View`. Called after
    /// every plugin answer and once at startup.
    pub fn refresh(&mut self, view: &crate::plugin_window::PluginWindowView) {
        let Some(items) = view.list_items() else {
            self.rows.clear();
            return;
        };
        let theme = view.theme_snapshot();
        let mut rows = Vec::with_capacity(items.len());
        for item in items {
            rows.push(Row {
                id: item.id,
                title: item.title.clone(),
                subtitle: item.subtitle.clone(),
                caption: item.caption.clone(),
                primary: item.primary_action().map(|action| action.id.clone()),
                actions: item
                    .actions
                    .iter()
                    .filter(|action| !action.primary)
                    .cloned()
                    .collect(),
                icon: match &item.icon {
                    flint_protocol::Icon::Blob { key } => view.blob_icon(key).cloned(),
                    _ => None,
                },
                symbol: match &item.icon {
                    flint_protocol::Icon::Symbol { name } => Some(name.clone()),
                    _ => None,
                },
            });
        }
        self.action_slots = rows.iter().map(|row| row.actions.len()).max().unwrap_or(0);
        self.rows = rows;
        self.theme = theme;
    }

    fn row(&self, ix: gpui_component::IndexPath) -> Option<&Row> {
        self.rows.get(ix.row)
    }
}

impl ListDelegate for PluginListDelegate {
    type Item = ListItem;

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.rows.len()
    }

    fn render_item(
        &mut self,
        ix: gpui_component::IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.row(ix)?;
        let theme = self.theme;
        let row_id = row.id;
        let action_press = self.action_press.clone();
        let view_weak = self.view.clone();
        // ListItem wraps its children in a block div, which stacks them
        // vertically. One row-direction child is what puts the icon, the text
        // and the row actions on a single line.
        let mut content = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .w_full()
            .min_w(px(0.0));

        if let Some(icon) = row.icon.clone() {
            // Image entries keep a 40px block thumbnail so the content is
            // recognizable at a glance. Every row shares one height (below):
            // the kit List measures a single sample row and lays out all rows
            // at that height, so a taller image row would overlap its
            // neighbours.
            content = content.child(
                gpui::img(icon)
                    .w(px(40.0))
                    .h(px(40.0))
                    .rounded(px(4.0))
                    .flex_shrink_0(),
            );
        } else if let Some(name) = &row.symbol
            && let Some(icon) = ui_icons::icon(name, color(theme.item_text))
        {
            content = content.child(icon.with_size(px(16.0)));
        }

        // Title and subtitle share one line: the title yields width to the
        // subtitle and ellipsises, the subtitle stays whole.
        let mut texts = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .flex_1()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_size(px(13.0))
                    .text_color(color(theme.item_text))
                    .text_ellipsis()
                    .child(row.title.clone()),
            );
        if let Some(caption) = &row.caption {
            texts = texts.child(
                div()
                    .flex_shrink_0()
                    .w(px(CAPTION_WIDTH))
                    .overflow_hidden()
                    .text_size(px(11.0))
                    .text_color(color(theme.item_subtitle))
                    .text_ellipsis()
                    .child(caption.clone()),
            );
            // The subtitle column is fixed too, and present even when this
            // row has no subtitle: both columns are measured from the same
            // right edge on every row, so the caption lines up.
            texts = texts.child(
                div()
                    .flex_shrink_0()
                    .w(px(SUBTITLE_WIDTH))
                    .overflow_hidden()
                    .text_size(px(11.0))
                    .text_color(color(theme.item_subtitle))
                    .text_ellipsis()
                    .child(row.subtitle.clone().unwrap_or_default()),
            );
        } else if let Some(subtitle) = &row.subtitle {
            texts = texts.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(11.0))
                    .text_color(color(theme.item_subtitle))
                    .child(subtitle.clone()),
            );
        }
        content = content.child(texts);

        // Reserve the same action width on every row. The action list is
        // variable (a service row adds 停止 / 重启), and without a fixed slot
        // its extra buttons squeezed the caption and subtitle columns left,
        // so PID/CPU no longer lined up with the other rows.
        if self.action_slots > 0 {
            let slots = self.action_slots as f32;
            let width = slots * ACTION_SLOT_WIDTH + (slots - 1.0) * ACTION_GAP;
            let mut actions_row = div()
                .flex()
                .flex_row()
                .items_center()
                .justify_end()
                .gap(px(ACTION_GAP))
                .w(px(width))
                .flex_shrink_0()
                .overflow_hidden();
            for action in &row.actions {
                let action_id = action.id.clone();
                let view = view_weak.clone();
                let press = action_press.clone();
                actions_row = actions_row.child(
                    Button::new(format!("plugin-list-action-{}-{}", row.id, action.id))
                        .ghost()
                        .xsmall()
                        .h(px(20.0))
                        .px(px(6.0))
                        .text_size(px(11.0))
                        .text_color(color(theme.accent))
                        .label(action.title.clone())
                        .on_mouse_down(gpui::MouseButton::Left, move |_event, _window, _cx| {
                            // Remember that this press belongs to the chip so the
                            // row's confirm (primary copy) is skipped on mouse-up.
                            press.set(Some(std::time::Instant::now()));
                        })
                        .on_click(move |_event, window, cx| {
                            if let Some(view) = view.upgrade() {
                                let action_id = action_id.clone();
                                let input = view.read(cx).search_input();
                                view.update(cx, |view, _cx| {
                                    view.send_action_silent(Some(action_id), Some(row_id));
                                });
                                if let Some(input) = input {
                                    input.update(cx, |state, cx| state.focus(window, cx));
                                }
                            }
                        }),
                );
            }
            content = content.child(actions_row);
        }
        Some(
            ListItem::new(format!("plugin-list-row-{}", row.id))
                .min_w(px(0.0))
                // One fixed height for every row: the kit List measures a
                // single sample row and uses that height for all of them
                // (40px thumbnail + 4px padding top and bottom).
                .h(px(48.0))
                .px(px(14.0))
                .py(px(4.0))
                .child(content),
        )
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_size(px(12.0))
            .text_color(color(self.theme.hint_text))
            .child("没有内容".to_string())
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        // The kit calls this before `confirm`; storing here lets confirm
        // read the selection without re-borrowing the state entity.
        self.selected = ix;
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        // Clicking the row or one of its chips moves focus off the kit search
        // input; put it back so the next keystroke keeps filtering.
        if let Some(input) = self
            .view
            .upgrade()
            .and_then(|view| view.read(cx).search_input())
        {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
        // A click on a row's own action chip (e.g. 删除) is the action, not
        // the row's primary confirm. The chip's press left a timestamp.
        if let Some(pressed) = self.action_press.replace(None)
            && pressed.elapsed() < std::time::Duration::from_millis(400)
        {
            return;
        }
        let Some(ix) = self.selected else {
            return;
        };
        let Some(row) = self.rows.get(ix.row) else {
            return;
        };
        let Some(view) = self.view.upgrade() else {
            return;
        };
        // Deferred: this runs inside the list's input handling, and
        // re-entering the view's update (send_action notifies it) from
        // there re-renders a window mid-event - GPUI panics on that.
        // Silent send: the tick loop drains the plugin's answer and
        // notifies on its own schedule.
        let action = row.primary.clone();
        let item = Some(row.id);
        cx.defer(move |cx| {
            view.update(cx, |view, _cx| view.send_action_silent(action, item));
        });
    }
}
