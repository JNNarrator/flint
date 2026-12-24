//! The shared plugin workspace: one OS window with a tab per plugin.
//!
//! Every plugin window - JSON formatter, clipboard, ports, dependency check,
//! … - gets its own state, worker thread and plugin window id, and renders as
//! a tab in this single window instead of opening separate OS windows. The
//! tab bar owns pinning (`ui.pin`), which applies to the shared window.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
/// Height of the workspace tab bar. A tab dragged below it is being torn out
/// of the window rather than reordered or dropped on another window.
const TAB_BAR_HEIGHT: f32 = 38.0;

struct WorkspaceTab {
    /// The plugin window id this tab was handed by the launcher.
    window: u64,
    title: String,
    icon: Option<ImageSource>,
    view: Entity<PluginWindowView>,
}

/// What a dragged tab carries between windows. The window id is enough to find
/// the tab in the source workspace; the title is for the drag ghost.
#[derive(Clone)]
struct DraggedTab {
    workspace: u64,
    window: u64,
    title: String,
}

/// The small floating label GPUI draws under the pointer while a tab is being
/// dragged. Deliberately plain: the tab bar itself is still visible.
struct TabGhost {
    title: String,
    theme: Theme,
}

impl Render for TabGhost {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_center()
            .h(px(26.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .bg(color(self.theme.panel))
            .border_1()
            .border_color(color(self.theme.panel_border))
            .text_size(px(12.0))
            .text_color(color(self.theme.item_text))
            .child(self.title.clone())
    }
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
    /// Where the last frame is remembered.
    bounds_path: PathBuf,
    /// The frame observed on the last render, to notice a move or resize.
    last_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    /// When the frame was last written, so dragging the window does not write
    /// the file on every frame.
    bounds_saved_at: Option<Instant>,
}

static NEXT_WORKSPACE_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// The live workspace view, if its window exists. Only touched on the UI
    /// thread: opening tabs and windows is a UI-thread operation.
    static ACTIVE: RefCell<Option<(u64, WeakEntity<WorkspaceView>)>> = const { RefCell::new(None) };
    /// Every live workspace window, for dragging a tab from one to another.
    static WORKSPACES: RefCell<Vec<(u64, WeakEntity<WorkspaceView>)>> = const { RefCell::new(Vec::new()) };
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

/// Deliver a launcher result's custom action to the plugin tab that owns it.
///
/// The action id means nothing to the host; only the plugin's own window can
/// interpret it. Returns false when the plugin has no open tab, so the caller
/// can say so instead of pretending the action ran.
pub(crate) fn send_action_to_plugin(plugin: &str, action: &str, item: u64, cx: &mut App) -> bool {
    let workspaces: Vec<Entity<WorkspaceView>> = WORKSPACES.with(|list| {
        list.borrow()
            .iter()
            .filter_map(|(_, workspace)| workspace.upgrade())
            .collect()
    });
    for workspace in workspaces {
        let sent = workspace.update(cx, |workspace, cx| {
            let Some(index) = workspace
                .tabs
                .iter()
                .position(|tab| tab.view.read(cx).plugin_id() == plugin)
            else {
                return false;
            };
            let view = workspace.tabs[index].view.clone();
            view.update(cx, |view, cx| {
                view.send_action_silent(Some(action.to_string()), Some(item));
                cx.notify();
            });
            workspace.activate(index, cx);
            workspace.focus_pending = true;
            let native = workspace.native;
            cx.foreground_executor()
                .spawn(async move {
                    crate::mac_window::move_to_active_space_raw(native);
                    crate::mac_window::show_activated_raw(native);
                })
                .detach();
            true
        });
        if sent {
            return true;
        }
    }
    false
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
    let displays: Vec<crate::workspace_store::Bounds> = cx
        .displays()
        .iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            crate::workspace_store::Bounds {
                x: f32::from(bounds.origin.x),
                y: f32::from(bounds.origin.y),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            }
        })
        .collect();
    let bounds_path = crate::workspace_store::path_in(&flint_platform::data_dir());
    let bounds = crate::workspace_store::load(&bounds_path)
        .map(|saved| crate::workspace_store::clamp_to_displays(saved, &displays))
        .map(|saved| {
            gpui::Bounds::new(
                gpui::point(px(saved.x), px(saved.y)),
                gpui::size(px(saved.width), px(saved.height)),
            )
        })
        .unwrap_or_else(|| gpui::Bounds::centered(None, gpui::size(px(width), px(height)), cx));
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
            let view = cx.new(|cx| WorkspaceView::new(id, appearance, native, bounds_path, cx));
            ACTIVE.with(|slot| {
                *slot.borrow_mut() = Some((id, view.downgrade()));
            });
            WORKSPACES.with(|list| list.borrow_mut().push((id, view.downgrade())));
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

/// Open a workspace window that already owns one tab, after the tab was
/// dragged out of another workspace. The entity is moved in, not recreated, so
/// the plugin's state and worker survive the drag.
fn open_workspace_window_with_tab(
    cx: &mut App,
    tab: WorkspaceTab,
    appearance: crate::theme::Appearance,
) {
    let bounds =
        gpui::Bounds::centered(None, gpui::size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT)), cx);
    let bounds_path = crate::workspace_store::path_in(&flint_platform::data_dir());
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
            let view = cx.new(|cx| WorkspaceView::new(id, appearance, native, bounds_path, cx));
            ACTIVE.with(|slot| {
                *slot.borrow_mut() = Some((id, view.downgrade()));
            });
            WORKSPACES.with(|list| list.borrow_mut().push((id, view.downgrade())));
            view.update(cx, |workspace, cx| {
                workspace.add_existing_tab(tab, None, cx);
            });
            let handle = view.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
            cx.new(|cx| gpui_component::Root::new(view, window, cx).bg(gpui::transparent_black()))
        },
    );
    cx.spawn(async move |cx| {
        if let Ok(handle) = open_result.await {
            let _ = handle.update(cx, |_, window, cx| {
                window.activate_window();
                crate::mac_window::move_to_active_space(window);
                crate::mac_window::disable_touch_bar();
                crate::mac_window::disable_touch_bar_for_window(window);
                cx.activate(true);
            });
        }
    })
    .detach();
}

/// Insertion index after removing `from` when a tab is dropped on `to`.
/// `None` means the drop changes nothing.
fn reorder_position(from: usize, to: usize, len: usize) -> Option<usize> {
    if from == to || len == 0 {
        return None;
    }
    let insert = if from < to { to - 1 } else { to };
    Some(insert.min(len - 1))
}

impl WorkspaceView {
    fn new(
        id: u64,
        appearance: crate::theme::Appearance,
        native: crate::mac_window::NativeWindow,
        bounds_path: PathBuf,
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
            bounds_path,
            last_bounds: None,
            bounds_saved_at: None,
        };
        view.start_timers(cx);
        view
    }

    /// Remember the window's frame. Called at the top of every render: a move
    /// or resize produces frames, and comparing two `Bounds` is cheap.
    fn observe_bounds(&mut self, window: &gpui::Window) {
        let bounds = window.bounds();
        if self.last_bounds == Some(bounds) {
            return;
        }
        let known = self.last_bounds.is_some();
        self.last_bounds = Some(bounds);
        // The first frame is the one we just opened at, not a change worth
        // writing. After that, a drag writes at most twice a second.
        let due = self
            .bounds_saved_at
            .is_none_or(|at| at.elapsed() >= Duration::from_millis(600));
        if !known || !due {
            return;
        }
        self.bounds_saved_at = Some(Instant::now());
        self.write_bounds();
    }

    fn write_bounds(&self) {
        let Some(bounds) = self.last_bounds else {
            return;
        };
        let saved = crate::workspace_store::Bounds {
            x: f32::from(bounds.origin.x),
            y: f32::from(bounds.origin.y),
            width: f32::from(bounds.size.width),
            height: f32::from(bounds.size.height),
        };
        if let Err(error) = crate::workspace_store::save(&self.bounds_path, saved) {
            tracing::warn!(target: "flint", %error, "could not remember the workspace frame");
        }
    }

    fn add_spec(&mut self, engine: Arc<Engine>, spec: WindowSpec, cx: &mut Context<Self>) {
        let window_id = spec.window;
        let plugin = spec.source.clone();
        let title = spec.title.clone();
        let alive = spec.alive.clone();
        let workspace = cx.weak_entity();
        let view = cx.new(|cx| PluginWindowView::new_embedded(engine, spec, workspace, cx));
        let icon = view.read(cx).icon_source();
        crate::plugin_windows::register(&plugin, window_id, &title, self.native, alive);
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

    /// Put an existing tab into this workspace, after a drag between windows.
    /// The view entity is not recreated: the plugin keeps its state, input and
    /// worker thread.
    fn add_existing_tab(
        &mut self,
        tab: WorkspaceTab,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let plugin = tab.view.read(cx).plugin_id().to_string();
        let alive = tab.view.read(cx).alive_flag();
        let workspace = cx.weak_entity();
        tab.view
            .update(cx, |view, cx| view.set_embed(workspace, cx));
        crate::plugin_windows::register(&plugin, tab.window, &tab.title, self.native, alive);
        let at = index.unwrap_or(self.tabs.len()).min(self.tabs.len());
        self.tabs.insert(at, tab);
        self.active = at;
        self.focus_pending = true;
        cx.notify();
    }

    /// Remove a tab without dropping its view, for a move to another workspace.
    fn take_tab(&mut self, window_id: u64, cx: &mut Context<Self>) -> Option<WorkspaceTab> {
        let index = self.tabs.iter().position(|tab| tab.window == window_id)?;
        let tab = self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.active = 0;
            self.close_window = true;
            ACTIVE.with(|slot| {
                let mut slot = slot.borrow_mut();
                if slot.as_ref().is_some_and(|(id, _)| *id == self.id) {
                    *slot = None;
                }
            });
        } else {
            if index < self.active {
                self.active -= 1;
            } else if self.active >= self.tabs.len() {
                self.active = self.tabs.len() - 1;
            }
            self.focus_pending = true;
        }
        cx.notify();
        Some(tab)
    }

    /// A tab was dropped on this workspace's tab bar.
    fn accept_drop(&mut self, dragged: &DraggedTab, index: usize, cx: &mut Context<Self>) {
        if dragged.workspace == self.id {
            let Some(from) = self
                .tabs
                .iter()
                .position(|tab| tab.window == dragged.window)
            else {
                return;
            };
            let Some(insert) = reorder_position(from, index, self.tabs.len()) else {
                return;
            };
            let tab = self.tabs.remove(from);
            self.tabs.insert(insert, tab);
            self.active = insert;
            self.focus_pending = true;
            cx.notify();
            return;
        }

        let source = WORKSPACES.with(|list| {
            list.borrow()
                .iter()
                .find(|(id, _)| *id == dragged.workspace)
                .and_then(|(_, workspace)| workspace.upgrade())
        });
        let Some(source) = source else {
            return;
        };
        let tab = source.update(cx, |source, cx| source.take_tab(dragged.window, cx));
        if let Some(tab) = tab {
            self.add_existing_tab(tab, Some(index), cx);
        }
    }

    /// Drag a tab out of the window: move it into a workspace of its own.
    fn detach_tab(&mut self, window_id: u64, cx: &mut Context<Self>) {
        // A single tab is the window; tearing it out would just move the
        // window and leave an empty shell behind.
        if self.tabs.len() <= 1 {
            return;
        }
        let Some(index) = self.tabs.iter().position(|tab| tab.window == window_id) else {
            return;
        };
        let tab = self.tabs.remove(index);
        if index < self.active {
            self.active -= 1;
        } else if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        }
        self.focus_pending = true;
        let appearance = self.appearance;
        open_workspace_window_with_tab(cx, tab, appearance);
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
            let drop_weak = weak.clone();
            let drag_weak = weak.clone();
            let dragged = DraggedTab {
                workspace: self.id,
                window: window_id,
                title: title.clone(),
            };
            let dragged_for_ghost = dragged.clone();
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
                .on_drag(dragged.clone(), move |_dragged, _offset, _window, cx| {
                    let title = dragged_for_ghost.title.clone();
                    cx.new(|_| TabGhost {
                        title,
                        theme: Theme::dark(),
                    })
                })
                .on_drop::<DraggedTab>(move |dragged, _window, cx| {
                    if let Some(workspace) = drop_weak.upgrade() {
                        let dragged = dragged.clone();
                        workspace.update(cx, |workspace, cx| {
                            workspace.accept_drop(&dragged, index, cx)
                        });
                    }
                })
                .on_drag_move::<DraggedTab>(move |event, window, cx| {
                    // Below the tab bar but still inside the window: the user
                    // is tearing the tab out, not dropping it on another
                    // window (that gesture leaves this window entirely).
                    let viewport = window.viewport_size();
                    let position = event.event.position;
                    let x = f32::from(position.x);
                    let y = f32::from(position.y);
                    let inside = x >= 0.0
                        && y >= 0.0
                        && x <= f32::from(viewport.width)
                        && y <= f32::from(viewport.height);
                    if inside
                        && y > TAB_BAR_HEIGHT + 60.0
                        && let Some(workspace) = drag_weak.upgrade()
                    {
                        workspace.update(cx, |workspace, cx| workspace.detach_tab(window_id, cx));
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
            .h(px(TAB_BAR_HEIGHT))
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
        WORKSPACES.with(|list| {
            let mut list = list.borrow_mut();
            list.retain(|(id, workspace)| *id != self.id && workspace.upgrade().is_some());
            // Another workspace may still be alive; opening a tab should go
            // there rather than create a third window.
            if ACTIVE.with(|slot| slot.borrow().is_none())
                && let Some((id, workspace)) = list.last()
            {
                ACTIVE.with(|slot| *slot.borrow_mut() = Some((*id, workspace.clone())));
            }
        });
        // The workspace window may close while tabs are still alive. The
        // tabs' own Drop unregisters them and tells their plugins.
        self.write_bounds();
        let _ = &self.tabs;
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.observe_bounds(window);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropping_a_tab_before_another_reorders_it() {
        // [A, B, C]: drag A onto C -> [B, A, C].
        assert_eq!(reorder_position(0, 2, 3), Some(1));
        // Drag C onto A -> [C, A, B].
        assert_eq!(reorder_position(2, 0, 3), Some(0));
        // Dropping on itself changes nothing.
        assert_eq!(reorder_position(1, 1, 3), None);
        // Dropping on the next tab would be a no-op, not an invalid index.
        assert_eq!(reorder_position(0, 1, 3), Some(0));
        // A single tab has nowhere to go.
        assert_eq!(reorder_position(0, 0, 1), None);
    }
}
