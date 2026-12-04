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

use crate::gpui_window::{color, page_input_row, view_pane};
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
    view: Option<View>,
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
        let WindowSpec {
            source,
            window,
            title,
            input_label,
            input,
            view,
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

        let view = Self {
            appearance,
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
        self.alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
        // The window is going away: let the plugin release its per-window state.
        self.engine.close_window(&self.source, self.window);
    }
}

impl Render for PluginWindowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
                // Close button: the only control this window needs.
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
pub fn open(
    cx: &mut App,
    engine: Arc<Engine>,
    spec: WindowSpec,
) -> anyhow::Result<gpui::AnyWindowHandle> {
    let bounds = gpui::Bounds::centered(None, gpui::size(px(WINDOW_WIDTH), px(360.0)), cx);
    let spec_for_view = spec.clone();
    cx.open_window(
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
            window.focus(&handle);
            view
        },
    )
    .map(gpui::AnyWindowHandle::from)
    .map_err(|error| anyhow::anyhow!("{error:?}"))
}
