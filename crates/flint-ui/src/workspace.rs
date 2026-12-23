//! The shared plugin workspace: one OS window with a tab per plugin.
//!
//! Detached plugins (ports, dependency check, …) still get their own state,
//! worker thread and plugin window id, but by default they are rendered as
//! tabs in this single window instead of a scatter of OS windows. Plugins
//! that need to sit beside another app (a standalone Dock window, or one that
//! pins itself on top) keep their own window.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use flint_host::Engine;
use gpui::{
    App, Context, Entity, FocusHandle, ImageSource, IntoElement, KeyDownEvent, MouseButton,
    ParentElement, Render, SharedString, Styled, WeakEntity, Window, div, img, prelude::*, px,
};
use gpui_component::button::{Button, ButtonVariants};
use gpui_component::{IconName, Sizable};

use crate::gpui_window::{color, platform_panel_radius};
use crate::plugin_window::{PluginWindowView, WindowSpec};
use crate::theme::Theme;

const DEFAULT_WIDTH: f32 = 1040.0;
const DEFAULT_HEIGHT: f32 = 680.0;

struct WorkspaceTab {
    /// The plugin window id this tab was handed by the launcher.
    window: u64,
    title: String,
    icon: Option<ImageSource>,
    view: Entity<PluginWindowView>,
}

pub struct WorkspaceView {
    /// Generation id, so a closing workspace cannot clear the ACTIVE slot of a
    /// newer one opened right after it.
    id: u64,
    appearance: crate::theme::Appearance,
    native: crate::mac_window::NativeWindow,
    tabs: Vec<WorkspaceTab>,
    active: usize,
    focus_handle: FocusHandle,
    focus_pending: bool,
    /// Tab ids asked to close from outside the UI (a hotkey or the tray); the
    /// timer picks them up and closes them on the next turn.
    pending_close: Vec<u64>,
    /// The last tab is gone; close the OS window on the next frame, where a
    /// `&mut Window` is available without borrowing the App from a timer.
    close_window: bool,
}

static NEXT_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The live workspace view, if its window exists. Only touched on the UI
    /// thread: opening tabs and windows is a UI-thread operation.
    static ACTIVE: RefCell<Option<(u64, WeakEntity<WorkspaceView>)>> = const { RefCell::new(None) };
    /// Tabs queued before the workspace window finished opening.
    static PENDING_SPECS: RefCell<Vec<(Arc<Engine>, WindowSpec)>> = const { RefCell::new(Vec::new()) };
    /// True while an open-window task is in flight, so concurrent tab requests
    /// wait for it instead of creating a second workspace window.
    static OPENING: RefCell<bool> = const { RefCell::new(false) };
}

/// Focus requests from other threads (hotkey/tray callers cannot update GPUI
/// entities directly). Each entry is a plugin window id inside the workspace.
static PENDING_FOCUS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
/// Close requests from other threads, by plugin window id.
static PENDING_CLOSE: Mutex<Vec<u64>> = Mutex::new(Vec::new());

pub(crate) fn queue_focus(window: u64) {
    PENDING_FOCUS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(window);
}

pub(crate) fn queue_close(window: u64) {
    PENDING_CLOSE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .push(window);
}

fn take_pending_focus() -> Vec<u64> {
    std::mem::take(&mut *PENDING_FOCUS.lock().unwrap_or_else(|e| e.into_inner()))
}

fn take_pending_close() -> Vec<u64> {
    std::mem::take(&mut *PENDING_CLOSE.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Open a plugin window as a workspace tab, creating the workspace window if
/// it does not exist yet.
pub fn open_tab(cx: &mut App, engine: Arc<Engine>, spec: WindowSpec) {
    let existing = ACTIVE.with(|slot| {
        slot.borrow()
            .as_ref()
            .and_then(|(_, workspace)| workspace.upgrade())
    });
    if let Some(workspace) = existing {
        workspace.update(cx, |workspace, cx| workspace.add_spec(engine, spec, cx));
        return;
    }

    PENDING_SPECS.with(|queue| queue.borrow_mut().push((engine.clone(), spec)));
    let start = OPENING.with(|opening| {
        let mut opening = opening.borrow_mut();
        if *opening {
            false
        } else {
            *opening = true;
            true
        }
    });
    if start {
        open_workspace_window(cx);
    }
}

fn open_workspace_window(cx: &mut App) {
    let (appearance, width, height) = PENDING_SPECS.with(|queue| {
        queue
            .borrow()
            .first()
            .map(|(_, spec)| {
                let (w, h) = spec
                    .size_hint
                    .unwrap_or((DEFAULT_WIDTH as u32, DEFAULT_HEIGHT as u32));
                (spec.appearance, w as f32, h as f32)
            })
            .unwrap_or((
                crate::theme::Appearance::Dark,
                DEFAULT_WIDTH,
                DEFAULT_HEIGHT,
            ))
    });
    let bounds = gpui::Bounds::centered(None, gpui::size(px(width), px(height)), cx);
    let open_result = cx.open_window::<gpui_component::Root>(
        gpui::WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            titlebar: None,
            kind: gpui::WindowKind::Normal,
            focus: true,
            show: true,
            is_movable: true,
            is_resizable: true,
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            ..Default::default()
        },
        move |window, cx| {
            window.activate_window();
            crate::mac_window::move_to_active_space(window);
            crate::mac_window::ensure_resizable(window);
            crate::mac_window::hide_traffic_lights(window);
            crate::mac_window::disable_touch_bar();
            crate::mac_window::disable_touch_bar_for_window(window);
            let native = crate::mac_window::native_handle(window);
            let id = NEXT_WORKSPACE_ID.fetch_add(1, Ordering::Relaxed);
            let view = cx.new(|cx| WorkspaceView::new(id, appearance, native, cx));
            ACTIVE.with(|slot| {
                *slot.borrow_mut() = Some((id, view.downgrade()));
            });
            let pending: Vec<(Arc<Engine>, WindowSpec)> =
                PENDING_SPECS.with(|queue| std::mem::take(&mut *queue.borrow_mut()));
            OPENING.with(|opening| *opening.borrow_mut() = false);
            view.update(cx, |workspace, cx| {
                for (engine, spec) in pending {
                    workspace.add_spec(engine, spec, cx);
                }
            });
            let handle = view.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
            cx.new(|cx| gpui_component::Root::new(view, window, cx).bg(gpui::transparent_black()))
        },
    );
    cx.spawn(async move |cx| match open_result.await {
        Ok(handle) => {
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                crate::mac_window::move_to_active_space(window);
                crate::mac_window::disable_touch_bar();
                crate::mac_window::disable_touch_bar_for_window(window);
                cx.activate(true);
            });
        }
        Err(error) => {
            tracing::warn!(target: "flint", %error, "could not open the plugin workspace");
            OPENING.with(|opening| *opening.borrow_mut() = false);
            PENDING_SPECS.with(|queue| {
                for (_, spec) in std::mem::take(&mut *queue.borrow_mut()) {
                    spec.alive.store(false, Ordering::Relaxed);
                }
            });
        }
    })
    .detach();
}

impl WorkspaceView {
    fn new(
        id: u64,
        appearance: crate::theme::Appearance,
        native: crate::mac_window::NativeWindow,
        cx: &mut Context<Self>,
    ) -> Self {
        let view = Self {
            id,
            appearance,
            native,
            tabs: Vec::new(),
            active: 0,
            focus_handle: cx.focus_handle(),
            focus_pending: true,
            pending_close: Vec::new(),
            close_window: false,
        };
        view.start_timers(cx);
        view
    }

    fn add_spec(&mut self, engine: Arc<Engine>, spec: WindowSpec, cx: &mut Context<Self>) {
        let window_id = spec.window;
        let plugin = spec.source.clone();
        let title = spec.title.clone();
        let alive = spec.alive.clone();
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| PluginWindowView::new_embedded(engine, spec, workspace, cx));
        let icon = view.read(cx).icon_source();
        crate::plugin_windows::register_embedded(&plugin, window_id, &title, self.native, alive);
        self.tabs.push(WorkspaceTab {
            window: window_id,
            title,
            icon,
            view,
        });
        self.active = self.tabs.len() - 1;
        self.focus_pending = true;
        // Bring the workspace to the active Space/front, even if it was hidden
        // by "全部收起" or buried behind other windows. Scheduled rather than
        // called inline: `add_spec` runs inside the controller's frame
        // callback, and AppKit's activation can request a frame re-entrantly,
        // which collides with the App borrow already held there.
        let native = self.native;
        cx.foreground_executor()
            .spawn(async move {
                crate::mac_window::move_to_active_space_raw(native);
                crate::mac_window::show_activated_raw(native);
            })
            .detach();
        cx.notify();
    }

    fn activate(&mut self, index: usize, cx: &mut Context<Self>) {
        if index < self.tabs.len() && self.active != index {
            self.active = index;
            self.focus_pending = true;
            cx.notify();
        }
    }

    fn activate_by_window_ids(&mut self, ids: &[u64], cx: &mut Context<Self>) {
        for id in ids.iter().rev() {
            if let Some(index) = self.tabs.iter().position(|tab| tab.window == *id) {
                if self.active != index {
                    self.active = index;
                    cx.notify();
                }
                self.focus_pending = true;
                cx.notify();
                break;
            }
        }
    }

    /// Close the tab whose plugin window id is `window_id`. Called from the
    /// embedded plugin view's Escape / close requests and from the tab bar.
    pub(crate) fn close_plugin(&mut self, window_id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|tab| tab.window == window_id) {
            self.close_index(index, cx);
        }
    }

    fn close_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if index >= self.tabs.len() {
            return;
        }
        let tab = self.tabs.remove(index);
        // Drop the entity before deciding what to do next: its Drop
        // unregisters the window and tells the plugin to release state.
        drop(tab);
        if self.tabs.is_empty() {
            self.active = 0;
            // Let the next request open a fresh workspace rather than racing
            // the window teardown.
            ACTIVE.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
                    *slot = None;
                }
            });
            self.close_window = true;
            cx.notify();
            return;
        }
        if index < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.focus_pending = true;
        cx.notify();
    }

    fn flush_pending_close(&mut self, cx: &mut Context<Self>) {
        let ids = std::mem::take(&mut self.pending_close);
        for id in ids {
            if let Some(index) = self.tabs.iter().position(|tab| tab.window == id) {
                self.close_index(index, cx);
                if self.tabs.is_empty() {
                    break;
                }
            }
        }
    }

    fn start_timers(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(60))
                    .await;
                // Only touch the view from the background timer. Taking a
                // `&mut Window` here re-entered GPUI's frame borrow (the App
                // was already borrowed by the frame callback) and aborted the
                // process; closing the last tab now happens from render, via
                // `window.defer`.
                if this
                    .update(cx, |view, cx| {
                        let focus = take_pending_focus();
                        if !focus.is_empty() {
                            view.activate_by_window_ids(&focus, cx);
                        }
                        let close = take_pending_close();
                        if !close.is_empty() {
                            view.pending_close.extend(close);
                            view.flush_pending_close(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        if modifiers.platform && !modifiers.control && !modifiers.alt {
            if key.len() == 1
                && let Some(digit) = key.chars().next().and_then(|c| c.to_digit(10))
                && digit > 0
            {
                let index = digit as usize - 1;
                if index < self.tabs.len() {
                    self.activate(index, cx);
                    return;
                }
            }
            if key == "w"
                && let Some(tab) = self.tabs.get(self.active)
            {
                let id = tab.window;
                self.close_plugin(id, cx);
            }
        }
    }

    fn render_tab_bar(&mut self, theme: Theme, cx: &mut Context<Self>) -> gpui::Div {
        let weak = cx.weak_entity();
        let mut tabs_row = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .overflow_hidden();

        for (index, tab) in self.tabs.iter().enumerate() {
            let active = index == self.active;
            let title = tab.title.clone();
            let icon = tab.icon.clone();
            let window_id = tab.window;
            let text_color = if active {
                theme.item_selected_text
            } else {
                theme.item_text
            };
            let click_weak = weak.clone();
            let close_weak = weak.clone();
            let tab_el = div()
                .id(("workspace-tab", index))
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(28.0))
                .px(px(10.0))
                .rounded(px(6.0))
                .when(active, |el| el.bg(color(theme.item_selected_bg)))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                    cx.stop_propagation();
                    if let Some(workspace) = click_weak.upgrade() {
                        workspace.update(cx, |workspace, cx| workspace.activate(index, cx));
                    }
                })
                .when_some(icon, |el, icon| {
                    el.child(img(icon).w(px(14.0)).h(px(14.0)).flex_shrink_0())
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(color(text_color))
                        .max_w(px(180.0))
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(SharedString::from(title)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(18.0))
                        .h(px(18.0))
                        .rounded(px(4.0))
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .on_mouse_down(MouseButton::Left, move |_event, _window, cx| {
                            cx.stop_propagation();
                            if let Some(workspace) = close_weak.upgrade() {
                                workspace.update(cx, |workspace, cx| {
                                    workspace.close_plugin(window_id, cx);
                                });
                            }
                        })
                        .child(SharedString::from("×")),
                );
            tabs_row = tabs_row.child(tab_el);
        }

        let active_index = self.active;
        let active_window = self.tabs.get(active_index).map(|tab| tab.window);
        let pin_prompt = self
            .tabs
            .get(active_index)
            .and_then(|tab| tab.view.read(cx).pin_prompt());

        let mut controls = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .flex_none();

        if let Some(pinned) = pin_prompt {
            let pin_weak = weak.clone();
            controls = controls.child(
                Button::new(format!("workspace-pin-{}", active_window.unwrap_or(0)))
                    .ghost()
                    .with_size(px(20.0))
                    .icon(if pinned {
                        gpui_kit_assets::IconName::Pin
                    } else {
                        gpui_kit_assets::IconName::PinOff
                    })
                    .accessibility_label(if pinned { "取消置顶" } else { "置顶" })
                    .tooltip(if pinned { "取消置顶" } else { "置顶" })
                    .when(pinned, |el| {
                        el.rounded(px(5.0)).bg(color(theme.accent_soft))
                    })
                    .text_color(color(if pinned {
                        theme.accent
                    } else {
                        theme.hint_text
                    }))
                    .on_click(move |_event, _window, cx| {
                        cx.stop_propagation();
                        if let Some(workspace) = pin_weak.upgrade() {
                            workspace.update(cx, |workspace, cx| {
                                let view = workspace
                                    .tabs
                                    .get(workspace.active)
                                    .map(|tab| tab.view.clone());
                                if let Some(view) = view {
                                    view.update(cx, |view, cx| view.trigger_pin(cx));
                                }
                            });
                        }
                    }),
            );
        }

        controls = controls
            .child(
                Button::new("workspace-minimize")
                    .ghost()
                    .with_size(px(20.0))
                    .icon(IconName::Minus)
                    .accessibility_label("最小化")
                    .tooltip("最小化")
                    .on_click(|_event, window, _cx| window.minimize_window()),
            )
            .child({
                let close_weak = weak.clone();
                Button::new("workspace-close-tab")
                    .ghost()
                    .with_size(px(20.0))
                    .icon(IconName::Close)
                    .accessibility_label("关闭标签")
                    .tooltip("关闭标签")
                    .on_click(move |_event, _window, cx| {
                        if let Some(id) = active_window
                            && let Some(workspace) = close_weak.upgrade()
                        {
                            workspace.update(cx, |workspace, cx| {
                                workspace.close_plugin(id, cx);
                            });
                        }
                    })
            });

        div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .h(px(38.0))
            .px(px(8.0))
            .bg(color(theme.panel))
            .child(tabs_row)
            .child(controls)
    }
}

impl Drop for WorkspaceView {
    fn drop(&mut self) {
        ACTIVE.with(|slot| {
            let mut slot = slot.borrow_mut();
            if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
                *slot = None;
            }
        });
        // The workspace window may close while tabs are still alive. The
        // tabs' own Drop unregisters them and tells their plugins.
        let _ = &self.tabs;
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::build(self.appearance, crate::theme::GlassMode::Solid);
        crate::theme_bridge::sync_if_changed(cx, &theme);

        if self.tabs.is_empty() {
            if self.close_window {
                self.close_window = false;
                window.defer(cx, |window, _cx| window.remove_window());
            }
            return div().size_full().bg(color(theme.panel)).into_any_element();
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        if self.focus_pending {
            self.focus_pending = false;
            if let Some(tab) = self.tabs.get(self.active) {
                let handle = tab.view.read(cx).focus_handle();
                window.focus(&handle, cx);
            }
        }

        let active_view = self.tabs[self.active].view.clone();
        let tab_bar = self.render_tab_bar(theme, cx);

        div()
            .id("plugin-workspace")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key))
            .flex()
            .flex_col()
            .size_full()
            .rounded(px(platform_panel_radius(12.0)))
            .overflow_hidden()
            .border_1()
            .border_color(color(theme.panel_border))
            .bg(color(theme.panel))
            .child(tab_bar)
            .child(div().h(px(1.0)).bg(color(theme.separator)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_hidden()
                    .child(active_view),
            )
            .into_any_element()
    }
}
