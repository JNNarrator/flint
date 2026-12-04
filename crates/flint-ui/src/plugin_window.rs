//! A plugin's window when it lives on its own.
//!
//! The attached mode reuses the launcher's page stack: the plugin's content sits
//! below the search box and the window strip switches between them. Detached
//! mode has none of that - it is a real OS window with its own title bar, its
//! own focus and its own lifetime.
//!
//! Both modes render the same `View` from the same plugin, which is the point:
//! where a window lives is a user preference, not a plugin concern.

use std::sync::Arc;
use std::time::Instant;

use flint_host::Engine;
use flint_protocol::{View, WindowEvent, WindowEventKind};
use gpui::{
    App, Context, FocusHandle, IntoElement, KeyDownEvent, ParentElement, Render, SharedString,
    Styled, Window, div, prelude::*, px,
};

use crate::gpui_window::{INPUT_PADDING_X, color, page_input_row, view_pane};
use crate::theme::Theme;

const DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(80);
const WINDOW_WIDTH: f32 = 560.0;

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
}

pub struct PluginWindowView {
    engine: Arc<Engine>,
    source: String,
    window: u64,
    title: String,
    input_label: String,
    input: String,
    view: Option<View>,
    focus_handle: FocusHandle,
    caret_on: bool,
    pending: Option<(Instant, String)>,
    tx: std::sync::mpsc::Sender<String>,
    rx: std::sync::mpsc::Receiver<View>,
    /// Set when the window should close: the controller below owns the window
    /// handle, the key handler only owns the intent.
    close_requested: bool,
}

impl PluginWindowView {
    pub fn new(engine: Arc<Engine>, spec: WindowSpec, cx: &mut Context<Self>) -> Self {
        let WindowSpec {
            source,
            window,
            title,
            input_label,
            input,
            view,
        } = spec;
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

        let view = Self {
            engine,
            source,
            window,
            title,
            input_label,
            input,
            view: Some(view),
            focus_handle: cx.focus_handle(),
            caret_on: true,
            pending: None,
            tx,
            rx,
            close_requested: false,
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
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        match key {
            "escape" => {
                self.close_requested = true;
                window.remove_window();
            }
            "backspace" => {
                self.input.pop();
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
                    for c in typed {
                        self.input.push(c);
                    }
                    self.queue();
                    cx.notify();
                }
            }
        }
    }
}

impl Drop for PluginWindowView {
    fn drop(&mut self) {
        // The window is going away: let the plugin release its per-window state.
        self.engine.close_window(&self.source, self.window);
    }
}

impl Render for PluginWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::dark();
        let input = div()
            .flex()
            .items_center()
            .h(px(44.0))
            .px(px(INPUT_PADDING_X))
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
            .bg(color(theme.panel))
            .child(input)
            .child(div().h(px(1.0)).bg(color(theme.separator)))
            .child(page_input_row(
                &self.input_label,
                &self.input,
                self.caret_on,
                theme,
            ))
            .child(div().h(px(1.0)).bg(color(theme.separator)))
            .child(view_pane(self.view.as_ref(), theme))
    }
}

/// Open a detached plugin window.
pub fn open(cx: &mut App, engine: Arc<Engine>, spec: WindowSpec) -> anyhow::Result<()> {
    let title = spec.title.clone();
    let bounds = gpui::Bounds::centered(None, gpui::size(px(WINDOW_WIDTH), px(360.0)), cx);
    let spec_for_view = spec.clone();
    cx.open_window(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(SharedString::from(title.clone())),
                appears_transparent: false,
                traffic_light_position: None,
            }),
            kind: gpui::WindowKind::Normal,
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            ..Default::default()
        },
        move |window, cx| {
            window.activate_window();
            let view = cx.new(|cx| PluginWindowView::new(engine, spec_for_view, cx));
            // A window you have to click into before typing is a window that
            // feels broken. Focus the input the moment it appears.
            let handle = view.read(cx).focus_handle.clone();
            window.focus(&handle);
            view
        },
    )
    .map(|_| ())
    .map_err(|error| anyhow::anyhow!("{error:?}"))
}
