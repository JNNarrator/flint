//! The launcher window.
//!
//! Everything here is presentation: the query, selection and scrolling logic
//! live in `state`, the palette lives in `theme`. This file only turns those
//! into elements and forwards keystrokes.

use std::sync::{Arc, Mutex};

use flint_config::{Action, Keymap};
use flint_core::SlabIndex;
use flint_host::{Engine, Host};
use flint_plugin_content::ContentPlugin;
use flint_plugin_files::FilesPlugin;
use flint_protocol::ActionKind;
use gpui::{
    App, AppContext, Application, Bounds, Context, Entity, FocusHandle, Focusable, Image,
    ImageSource, KeyBinding, KeyDownEvent, Keystroke, ParentElement, Render, SharedString,
    TitlebarOptions, WeakEntity, Window, WindowBackgroundAppearance, WindowBounds,
    WindowControlArea, WindowKind, WindowOptions, div, img, point, prelude::*, px, size,
};

use crate::state::{LauncherState, WINDOW_ROWS};
use crate::theme::{Theme, rgba};
use gpui_component::WindowExt as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::description_list::{DescriptionList, DescriptionText};
use gpui_component::dialog::{AlertDialog, DialogFooter};
use gpui_component::input::{Input, InputEvent, InputState};
use gpui_component::kbd::Kbd;
use gpui_component::list::{List, ListDelegate, ListItem, ListState};
use gpui_component::switch::Switch;
use gpui_component::tab::{Tab, TabBar};
use gpui_component::{Disableable as _, IconName, Sizable};

// The launcher's plugin manager keeps its row-removal key even though the
// search box is now a kit Input whose own Delete / ⌘⌫ bindings would otherwise
// win (the Input context is the deepest one). A later binding with the same
// context depth takes precedence, and the "LauncherPlugins > Input" predicate
// only matches while the plugin manager's root carries that context.
gpui::actions!(flint_launcher, [RemoveSelectedPlugin, ToggleLauncherTheme]);

/// What a launcher row's icon slot shows: a system application icon (a
/// rendered image) or a Lucide symbol for files and plugin-declared symbols.
#[derive(Clone)]
enum RowIcon {
    Image(ImageSource),
    Symbol(gpui_kit_assets::IconName),
}

const PANEL_WIDTH: f32 = 720.0;
/// The panel's resting height, before the result list settles it.
const PANEL_HEIGHT: f32 = 227.0;
const ROW_HEIGHT: f32 = 48.0;
/// One action row in the panel opened with ⌘K.
const ACTION_PANEL_ROW_HEIGHT: f32 = 30.0;
/// Vertical padding of the action panel.
const ACTION_PANEL_PADDING: f32 = 8.0;
/// The caption column. Fixed width, reserved on every row when any row has a
/// caption, so the labels line up down the list instead of drifting with the
/// title's length.
const LAUNCHER_CAPTION_WIDTH: f32 = 112.0;
/// Corner radius for a window's root panel. Windows 11 clips top-level
/// windows with its own ~8pt rounded frame; a larger panel radius leaves a
/// transparent sliver between that clip and the panel's rounded edge, through
/// which the window backdrop shows as bright corner strips. Staying just
/// inside the OS radius lets the panel fill the clipped window there, while
/// Windows 10 (no OS rounding) still keeps a rounded panel. Other platforms
/// have no clip to work around.
pub(crate) const fn platform_panel_radius(base: f32) -> f32 {
    if cfg!(target_os = "windows") {
        6.0
    } else {
        base
    }
}
pub(crate) const PANEL_RADIUS: f32 = platform_panel_radius(14.0);

/// The root panel's edge. Frosted skips the top edge: over its translucent
/// fill the 1px top border read as a stray white-gray bar across the top of
/// the window; solid keeps its subtle closed edge and liquid glass draws its
/// own bright top highlight.
trait PanelEdge: Sized {
    fn panel_edge(self, theme: Theme) -> Self;
}

impl<T: gpui::Styled> PanelEdge for T {
    fn panel_edge(self, theme: Theme) -> Self {
        let edge = self.border_l_1().border_r_1().border_b_1();
        if theme.glass == crate::theme::GlassMode::Frosted {
            edge
        } else {
            edge.border_t_1()
        }
    }
}
/// Interface glyphs are drawn on a 24pt grid; 18pt reads at the same weight as
/// the 15pt text beside them without crowding the row.
const UI_ICON_SIZE: f32 = 18.0;
const INPUT_HEIGHT: f32 = 66.0;
pub(crate) const INPUT_PADDING_X: f32 = 20.0;
/// The buttons are hidden (see `mac_window::hide_traffic_lights`), but GPUI
/// still parks them at this position. Keeping the value here documents the fact
/// and lets a future "show them again" toggle work without re-deriving it.
const TRAFFIC_LIGHTS: (f32, f32) = (18.0, 18.0);
const FOOTER_HEIGHT: f32 = 34.0;
/// Room for the empty-state prompt. An idle launcher sized to its input row
/// reads as broken rather than as "waiting".
const IDLE_BODY_HEIGHT: f32 = 132.0;
const ICON_SIZE: f32 = 26.0;
const DETAIL_WIDTH: f32 = 360.0;
const SCOPE_ROW_HEIGHT: f32 = 24.0;
/// As thin as the 11px label allows while still being comfortably clickable.
const PAGE_STRIP_HEIGHT: f32 = 28.0;
/// Section headers need a little air above them, or they read as part of the
/// band above rather than as the start of a new group.
const SECTION_HEADER_HEIGHT: f32 = 30.0;
/// One line of feedback under the window strip.
const NOTICE_HEIGHT: f32 = 26.0;
/// A plugin row: name, version, state, permissions.
const PLUGIN_ROW_HEIGHT: f32 = 58.0;
/// Most rows the plugin manager shows at once. The rest scrolls: the registry
/// can grow without the panel growing off the screen.
const MAX_PLUGIN_VISIBLE_ROWS: usize = 9;
/// Most plugin-shortcut rows the settings sub-page shows at once.
const MAX_HOTKEY_VISIBLE_ROWS: usize = 9;
/// How many quarantine rows the panel shows before scrolling.
const MAX_QUARANTINE_VISIBLE_ROWS: usize = 6;
/// How long a registry refresh is considered fresh. Opening the plugin page
/// triggers a fetch, but flipping between pages should not hammer GitHub.
const REGISTRY_REFRESH_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
/// Install-confirmation panel: chrome plus one line per capability.
const INSTALL_PROMPT_BASE_HEIGHT: f32 = 150.0;
const INSTALL_PROMPT_LINE_HEIGHT: f32 = 34.0;
/// How long a notice stays before the controller loop clears it.
const NOTICE_TTL: std::time::Duration = std::time::Duration::from_millis(2500);
/// Autostart, appearance, glass, updates, font sizes, plugin shortcuts.
const SETTINGS_ROWS: usize = 11;

/// What the launcher starts with, read from `config.toml`.
#[derive(Debug, Clone)]
pub struct InitialSettings {
    pub appearance: crate::theme::Appearance,
    pub glass: crate::theme::GlassMode,
    /// Whether the launcher may ask GitHub for a newer release on its own.
    pub check_updates: bool,
    /// Font size for the editor pane in plugin tabs.
    pub editor_font_size: u32,
    /// Font size for the tree pane in plugin tabs.
    pub tree_font_size: u32,
    /// Extra directories the `c ` content search indexes, as configured
    /// (raw strings; `~` expands when used). Empty keeps the default
    /// Documents / Desktop / Downloads.
    pub content_roots: Vec<String>,
    /// Extra search roots for the name index (`config.roots`), raw strings.
    pub index_roots: Vec<String>,
    /// OCR scanned PDFs (image-only) so their text is searchable.
    pub ocr_scanned_pdf: bool,
}
/// Source id for the idle "recently opened" rows.
const RECENTS_SOURCE: &str = "dev.flint.recents";
/// Source id for the idle "recently searched" rows.
const HISTORY_SOURCE: &str = "dev.flint.history";

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// The screens' usable areas, in the coordinate space windows use.
fn display_frames(cx: &App) -> Vec<crate::panel_store::DisplayFrame> {
    cx.displays()
        .iter()
        .map(|display| {
            let bounds = display.visible_bounds();
            crate::panel_store::DisplayFrame {
                id: u64::from(display.id()),
                x: f32::from(bounds.origin.x),
                y: f32::from(bounds.origin.y),
                width: f32::from(bounds.size.width),
                height: f32::from(bounds.size.height),
            }
        })
        .collect()
}

/// The display the mouse is on, if it can be determined. macOS only for now:
/// GPUI 0.3 has no global mouse API, so this asks AppKit; other platforms fall
/// back to the remembered display.
fn display_under_mouse(displays: &[crate::panel_store::DisplayFrame]) -> Option<u64> {
    #[cfg(target_os = "macos")]
    {
        crate::mac_window::mouse_in_gpui_space()
            .and_then(|(x, y)| crate::panel_store::display_at(displays, x as f32, y as f32))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = displays;
        None
    }
}

/// The font sizes the settings page steps through: the common readable sizes.
/// Left/Right (or `-`/`=`) walk them one step at a time; a typed number lands
/// anywhere in their range.
const FONT_STEPS: &[u32] = &[11, 12, 13, 14, 15, 16, 18, 20];

/// The settings rows whose value is one of the two font sizes: the editor's
/// and the tree's, in that order.
fn is_font_row(index: usize) -> bool {
    matches!(index, 4 | 5)
}

/// One step up or down the ladder. The ends are hard stops: stepping past the
/// largest size used to wrap around to the smallest, which turned "a little
/// bigger" into "tiny".
fn stepped_font_size(current: u32, up: bool) -> u32 {
    let mut steps = FONT_STEPS.iter().copied();
    let found = if up {
        steps.find(|size| *size > current)
    } else {
        steps.rev().find(|size| *size < current)
    };
    found.unwrap_or(current)
}

/// A typed size, held to the ladder's range.
fn typed_font_size(raw: u32) -> u32 {
    raw.clamp(FONT_STEPS[0], FONT_STEPS[FONT_STEPS.len() - 1])
}

/// Should an active IME composition be committed before the Input is reused?
///
/// Two cases: the page changed (the Input must show the new page's text), or
/// the surface stopped being editable (the switcher replaced the search box).
/// While the user is simply typing on the same field, the composition belongs
/// to them and must not be touched.
fn ime_needs_settle(composing: bool, page_changed: bool, editable: bool) -> bool {
    composing && (page_changed || !editable)
}

pub struct LauncherView {
    state: LauncherState,
    engine: Arc<Engine>,
    /// Queries run on their own thread. The frame thread only submits and
    /// drains; a slow plugin no longer freezes typing.
    query_worker: flint_host::QueryWorker,
    /// A query has been submitted and its answer has not landed yet. Drives the
    /// "正在搜索…" hint, so a slow provider does not read as "no results".
    query_in_flight: bool,
    /// What the user has opened, shared with the files provider: the ranking
    /// table and the record of an open are the same table, so a row can be
    /// nudged up the moment it is chosen.
    frecency: Arc<Mutex<flint_host::FrecencyStore>>,
    /// Where the panel sits on each screen. The panel is a floating bar; a
    /// single position for the whole machine would forget the second monitor.
    panel_positions: crate::panel_store::PanelPositions,
    panel_positions_path: std::path::PathBuf,
    /// The corner last written (or, before the first move, the one the panel
    /// opened at). Only a change is worth a write.
    last_panel_corner: Option<(f32, f32)>,
    /// Held only to keep the plugin watcher alive: the watcher keeps a weak
    /// reference and exits when the host is dropped, which would silently
    /// disable hot-plug. Never read directly, hence the allow.
    #[allow(dead_code)]
    host: Arc<Host>,
    /// Same idea for the index watcher: dropping the handle stops watching, so
    /// it lives as long as the window does.
    #[allow(dead_code)]
    index_watcher: Option<flint_platform::index_watch::WatcherHandle>,
    focus_handle: FocusHandle,
    /// Every key the shell reacts to is looked up here. Nothing in this file
    /// names a key directly, which is what makes a settings panel possible
    /// without touching input handling.
    keymap: Keymap,
    /// System icons, extracted once per path.
    ///
    /// Resolved during `run_query`, never during `render`: the AppKit call
    /// behind it re-enters the run loop, and GPUI panics with "RefCell already
    /// borrowed" if that happens inside a render pass.
    /// Shared with the Windows icon worker, which answers into it.
    icons: std::sync::Arc<crate::icons::IconCache>,
    /// The Windows icon worker: requests go out on it, wake-ups come back.
    icon_worker: Option<crate::icons::IconWorker>,
    /// Icons aligned with `state.results`, so rendering is a plain lookup.
    row_icons: Vec<Option<RowIcon>>,
    /// How many plugins contributed to the current results. Section headers
    /// are pointless with one source, so this decides whether to draw them.
    source_count: usize,
    /// The plugin the query is currently narrowed to, if any.
    scope: Option<flint_host::Scope>,
    /// The window is hidden until it has been active at least once. Without
    /// this, the activation observer fires during startup (the window is not
    /// yet active) and the launcher hides itself before the user sees it.
    has_been_active: bool,
    /// Suppresses hide-on-blur for a moment after the hotkey asks for the
    /// window. Activation is not atomic: the window can report "inactive"
    /// between `orderFront` and the app becoming active, and the observer would
    /// hide it again - a race that made the launcher vanish intermittently.
    suppress_hide_until: Option<std::time::Instant>,
    /// Native window work is requested here and performed by the controller
    /// loop, outside any GPUI borrow. Calling AppKit from inside a render or an
    /// event listener re-enters the app state and panics.
    pending_hide: bool,
    pending_show: bool,
    /// Cached autostart state.
    ///
    /// Reading it runs `launchctl list` on macOS, which is a process spawn -
    /// far too expensive to do per frame. It is refreshed when the settings
    /// page opens and after a toggle, which are the only moments it can
    /// change while the launcher is on screen.
    autostart: flint_platform::autostart::AutostartState,
    /// Recently opened pages, shown when the query is empty.
    recents: crate::recents::Recents,
    /// Recently acted-on queries, shown below the pages when the query is empty.
    query_history: crate::query_history::QueryHistory,
    /// Where open pages are saved.
    pages_path: std::path::PathBuf,
    /// Caret blink phase. Toggled by the controller loop; there is no real text
    /// input widget here, so the cursor is drawn by hand.
    caret_on: bool,
    /// Where plugin windows appear: inside this window or on their own.
    /// Whether the launcher may ask GitHub for a newer release on its own.
    check_updates: bool,
    /// Font size for the editor pane in plugin tabs.
    editor_font_size: u32,
    /// Font size for the tree pane in plugin tabs.
    tree_font_size: u32,
    /// OCR scanned PDFs (settings page toggle).
    ocr_scanned_pdf: bool,
    /// Raw `content_roots` and `roots` from config, editable on the settings
    /// page. `content_roots` is applied on the next launch; `roots` too (the
    /// name index is built at startup).
    content_roots: Vec<String>,
    index_roots: Vec<String>,
    /// Ids for plugin tabs. Separate from page ids so a plugin cannot tell
    /// the two modes apart by looking at the number it is handed.
    next_detached_id: u64,
    /// Detached-window opens requested by plugins, deferred to the next
    /// controller tick (opening from an event callback spawns a task that
    /// never runs in this gpui build).
    pending_plugin_open: Vec<crate::plugin_window::WindowSpec>,
    /// The registry index, fetched when the user asks for updates. `None`
    /// means "not fetched yet" or "fetch failed".
    registry_index: Option<flint_host::registry::Index>,
    /// A registry fetch running off the main thread. `manual` marks a `U`
    /// press, which reports success; an automatic refresh stays quiet.
    registry_rx: Option<std::sync::mpsc::Receiver<RegistryFetch>>,
    /// When the last registry fetch finished, for the refresh throttle.
    registry_fetched_at: Option<std::time::Instant>,
    /// Message from the last failed registry refresh. Kept on the page (not
    /// only as a transient notice) so a stale list is visible and U can retry.
    registry_error: Option<String>,
    /// An install or update running off the main thread.
    install_rx: Option<std::sync::mpsc::Receiver<InstallOutcome>>,
    /// Id of the plugin currently being downloaded, shown as "安装中…".
    installing: Option<String>,
    /// A plugin whose permissions are on screen waiting for a yes.
    install_prompt: Option<InstallPrompt>,
    /// Whether the plugin manager was the active page on the previous tick,
    /// so entering it can refresh the registry.
    plugins_page_active: bool,
    /// Outcome of the background release check, drained by the controller.
    update_rx: Option<std::sync::mpsc::Receiver<flint_host::update::Outcome>>,
    /// A newer Flint release asking whether to install its update.
    update_prompt: Option<UpdatePrompt>,
    /// A self-update being downloaded, staged and handed to the restart
    /// helper off the main thread.
    update_download_rx: Option<std::sync::mpsc::Receiver<Result<(), String>>>,
    /// When the current notice stops being useful.
    notice_until: Option<std::time::Instant>,
    /// A font size being typed on the settings page: the row and the digits
    /// so far. Committed by Enter, dropped by anything else that moves on.
    font_edit: Option<(usize, String)>,
    /// A comma-separated path list being typed on a settings row: the row and
    /// the text so far. Enter commits, Esc drops it.
    path_edit: Option<(usize, String)>,
    /// Cached preview for the open detail: the file path it was built for, and
    /// what to draw (image / text / nothing).
    detail_preview: Option<(String, DetailPreview)>,
    /// Plugin windows living as tabs in the shared workspace.
    ///
    /// They are not pages: their content is not rendered here, and the strip
    /// only needs enough to list and focus them.
    detached: Vec<DetachedWindow>,
    /// Registered plugin shortcuts and the `hotkey` capability hook. Shared
    /// with the watcher thread so a shortcut works while the launcher is
    /// hidden, and with the settings page so overrides apply immediately.
    plugin_hotkeys: Arc<crate::plugin_hotkeys::PluginHotkeys>,
    /// The plugin-shortcut list, when the settings page is showing it
    /// instead of the settings rows. `None` is the normal settings page.
    hotkey_panel: Option<HotkeyPanel>,
    /// The plugin-shortcut rows as a gpui-kit List: hover, selection and
    /// scrolling come from the component instead of a hand-drawn row loop.
    hotkey_list: Option<Entity<ListState<HotkeyListDelegate>>>,
    /// Set when the shortcut sub-page opens, so the next render scrolls the
    /// kit List back to the top.
    hotkey_scroll_to_top: bool,
    /// The quarantine manager opened from a settings row; same swap-in-place
    /// pattern as the shortcut list.
    quarantine_panel: Option<QuarantinePanel>,
    /// Entries held in the quarantine, snapshotted when the page opens or after
    /// a restore/purge so render never reads disk.
    quarantine_entries: Vec<flint_host::quarantine::Quarantined>,
    /// The quarantine list as a gpui-kit List.
    quarantine_list: Option<Entity<ListState<QuarantineDelegate>>>,
    /// The settings rows as a gpui-kit List (wave 2b): selection highlight
    /// and keyboard navigation come from the component; clicking a row
    /// triggers the setting directly. Created lazily on the page's first
    /// render - `ListState::new` needs a `&mut Window`.
    settings_list: Option<Entity<ListState<SettingsDelegate>>>,
    /// The plugin manager list as a gpui-kit List (wave 3): two sections
    /// (installed / available), virtual scrolling and selection highlight
    /// from the component. Row rendering calls the existing functions
    /// through the view so their callbacks bind to the launcher.
    plugins_list: Option<Entity<ListState<PluginManagerDelegate>>>,
    /// The home result list as a gpui-kit List (wave 7): virtual scrolling,
    /// hover and selection chrome come from the component; the delegate
    /// snapshots the rows and sections on every render.
    launcher_list: Option<Entity<ListState<LauncherListDelegate>>>,
    /// Set when the results were replaced (new query or idle list), so the
    /// next render scrolls the kit List back to the top.
    launcher_scroll_to_top: bool,
    /// The window switcher rows as a gpui-kit List: hover and selection come
    /// from the component; the modal navigation stays in `on_key`.
    switcher_list: Option<Entity<ListState<SwitcherDelegate>>>,
    /// The kit List owns arrow selection while the switcher is open. The
    /// delegate writes the row here; the launcher reads it for ⌘⌫ without
    /// updating its own entity from inside a list callback.
    switcher_selection: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    /// When a native Quick Look panel is showing (opened via Space). Toggles
    /// off when Space or Esc closes it; we also poll the FFI function so a
    /// system-wide dismissal via Esc is caught.
    quicklook_open: bool,
    /// When the last open was requested. The panel appears on the next
    /// foreground turn (the FFI call is spawned out of the key handler), so
    /// the tick's visibility sync waits this grace period before concluding
    /// the panel failed to open.
    quicklook_opened_at: Option<std::time::Instant>,
    /// True once the user has moved the selection with ↑/↓ since the last
    /// text edit. It separates "browsing results: Space previews" from
    /// "still typing: Space types": with a Chinese input method active GPUI
    /// hands Space to the IME and `on_key` never sees it, so the input-change
    /// path needs the same distinction.
    selection_browsed: bool,
    /// The launcher search box, rendered with the kit Input (wave 6): the kit
    /// engine owns caret, selection, undo and IME. Created lazily on the first
    /// render of an editable search surface (`InputState::new` needs a window).
    search_input: Option<Entity<InputState>>,
    /// Keeps the `InputEvent::Change` subscription alive.
    _search_input_sub: Option<gpui::Subscription>,
    /// Placeholder last pushed to the kit Input, so a page switch only calls
    /// `set_placeholder` when the text actually changes.
    search_placeholder: Option<&'static str>,
    /// The page the search Input was last synced with. A page switch replaces
    /// `state.input`; if an IME composition is in progress the Input would
    /// otherwise keep the old page's text (and its marked range) because
    /// `sync_search_input` deliberately leaves a composition alone.
    synced_page: Option<crate::page::PageBody>,
    /// Which surface owned the keyboard on the last render. Focus only moves
    /// when this changes, so ordinary re-renders never steal it from a dialog.
    focus_surface: Option<FocusSurface>,
    /// Prompts the host is waiting on. The host has no idea what a window is,
    /// so it hands them here and the controller loop picks them up.
    prompts: std::sync::Arc<std::sync::Mutex<Vec<flint_host::ConfirmationRequest>>>,
    /// Set when a prompt is queued. The launcher's frame source stops while
    /// it is hidden, so the watcher thread watches this and summons the
    /// window: a plugin's own window can ask for a capability while the
    /// launcher is not on screen, and an invisible dialog would leave the
    /// plugin waiting for an answer nobody can give.
    prompt_wake: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Set when a prompt just appeared: the tick applies the window size
    /// the prompt needs (the modal panel is taller than the search row).
    focus_prompt: bool,
}

/// A plugin window that lives on its own.
struct DetachedWindow {
    /// The plugin that owns this window. One live window per plugin: the
    /// strip lists two identical entries otherwise.
    source: String,
    title: String,
    /// Registry id shared with `plugin_windows`: focusing or closing the
    /// window goes through the registry, so it works for both an independent
    /// window and a tab in the shared workspace.
    window: u64,
    /// Flipped off by the window itself when it goes away.
    alive: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

/// One entry in the window strip.
///
/// Pages and plugin tabs sit in the same row because to the user they are the
/// same thing - "something I opened" - even though only one of them lives
/// inside the launcher's window.
#[derive(Debug, Clone)]
enum StripEntry {
    Page { title: String },
    Detached { title: String },
}

/// One row in the plugin manager: installed plugins first, then what the
/// registry offers but is not installed yet.
#[derive(Debug, Clone)]
#[allow(dead_code)] // Header field read by merge_plugin_rows; rendered by kit section header.
enum PluginListRow {
    Header(&'static str),
    Installed(flint_host::PluginInfo),
    Available(flint_host::registry::Entry),
}

/// A plugin waiting for the user to accept its permissions before download.
struct InstallPrompt {
    entry: flint_host::registry::Entry,
    /// Updating an installed plugin rather than installing a new one.
    is_update: bool,
}

/// Which surface should own keyboard focus right now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusSurface {
    /// Home / plugin manager: the kit search Input.
    Search,
    /// Settings, switcher: the launcher root.
    Root,
}

/// A published Flint release asking the user whether to download its installer.
struct UpdatePrompt {
    current: flint_host::update::Version,
    latest: flint_host::update::Version,
    release: flint_host::update::Release,
}

/// Identifies the prompt a kit dialog is showing, so a change in the view's
/// prompt state replaces the dialog instead of stacking another.
#[derive(Clone, PartialEq, Eq)]
enum PromptDialogKey {
    Permission {
        plugin: String,
        capability: String,
        headline: String,
    },
    Update {
        latest: String,
    },
    Install {
        id: String,
        version: String,
        is_update: bool,
    },
}

/// A snapshot of the modal prompt currently due, cloned out of the view so
/// the kit dialog builder can be a `'static` closure.
#[derive(Clone)]
enum PromptSnapshot {
    Permission {
        plugin: String,
        capability: String,
        risk: &'static str,
        headline: String,
        details: Vec<String>,
        consequence: String,
    },
    Update {
        current: String,
        latest: String,
        notes: Vec<String>,
    },
    Install {
        entry: flint_host::registry::Entry,
        is_update: bool,
    },
}

impl PromptSnapshot {
    fn key(&self) -> PromptDialogKey {
        match self {
            PromptSnapshot::Permission {
                plugin,
                capability,
                headline,
                ..
            } => PromptDialogKey::Permission {
                plugin: plugin.clone(),
                capability: capability.clone(),
                headline: headline.clone(),
            },
            PromptSnapshot::Update { latest, .. } => PromptDialogKey::Update {
                latest: latest.clone(),
            },
            PromptSnapshot::Install { entry, is_update } => PromptDialogKey::Install {
                id: entry.id.clone(),
                version: entry.version.clone(),
                is_update: *is_update,
            },
        }
    }
}

/// The plugin-shortcut list opened from a settings row.
///
/// The settings page swaps its own rows for this list in place: the selection
/// is a row index, and `capturing` means the next chord keystroke is spent
/// binding the selected action instead of navigating.
struct HotkeyPanel {
    selected: usize,
    capturing: bool,
    /// Capture prompt, conflict, or confirmation line under the list.
    message: Option<String>,
}

/// The quarantine list opened from a settings row: files that were deleted or
/// uninstalled and can still be put back. Swaps in place of the settings rows,
/// like the shortcut list.
struct QuarantinePanel {
    selected: usize,
    /// Status line under the list (restored, purged, or a failure reason).
    message: Option<String>,
    /// Id awaiting a second Delete press before being purged for good.
    pending_purge: Option<String>,
}

/// The result of a background install or update.
struct InstallOutcome {
    name: String,
    version: String,
    is_update: bool,
    result: Result<(), String>,
}

impl LauncherView {
    pub fn new(
        index: Arc<std::sync::RwLock<SlabIndex>>,
        keymap: Keymap,
        index_watcher: Option<flint_platform::index_watch::WatcherHandle>,
        settings: InitialSettings,
        host: Arc<Host>,
        plugin_hotkeys: Arc<crate::plugin_hotkeys::PluginHotkeys>,
        cx: &mut Context<Self>,
    ) -> Self {
        // The host asks through this queue; the controller loop turns it into a
        // prompt. Nothing in the host crate knows this window exists.
        let prompts: std::sync::Arc<std::sync::Mutex<Vec<flint_host::ConfirmationRequest>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let prompt_wake = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        {
            let queue = prompts.clone();
            let wake = prompt_wake.clone();
            host.set_confirmer(std::sync::Arc::new(
                move |request: flint_host::ConfirmationRequest| {
                    queue
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .push(request);
                    // The launcher may be hidden with a plugin window on
                    // screen; its frame source is stopped, so the watcher
                    // thread has to bring the window up before the tick can
                    // show the dialog.
                    wake.store(true, std::sync::atomic::Ordering::Relaxed);
                },
            ));
        }
        // At most once a day, off the main thread. A launcher must open fast
        // even when the network is slow or absent, so this never blocks. An
        // available update is handed to the controller, which asks the user
        // whether to download the installer.
        let (update_tx, update_rx) = std::sync::mpsc::channel();
        if settings.check_updates {
            let data_dir = flint_platform::data_dir();
            std::thread::spawn(move || {
                if !flint_host::update::is_due(&data_dir) {
                    return;
                }
                if let Ok(release) = flint_host::update::fetch_latest() {
                    // Verification before the check is recorded: a rejected
                    // release should be retried next launch, not forgotten
                    // for a day.
                    let release = match flint_host::update::check_release(release, &data_dir) {
                        Ok(release) => release,
                        Err(error) => {
                            tracing::warn!(target: "flint", %error, "update check failed");
                            return;
                        }
                    };
                    let _ = flint_host::update::record_check(&data_dir);
                    match flint_host::update::compare(env!("CARGO_PKG_VERSION"), &release) {
                        Ok(outcome) => {
                            if let flint_host::update::Outcome::Available { latest, .. } = &outcome
                            {
                                tracing::info!(target: "flint", %latest, "update available");
                            }
                            let _ = update_tx.send(outcome);
                        }
                        Err(error) => {
                            tracing::warn!(target: "flint", %error, "update check failed");
                        }
                    }
                }
            });
        }

        // The host was created outside this constructor (see `run`): its
        // clipboard monitor and the plugin hotkey manager both need main-
        // thread objects, and creating a second GlobalHotKeyManager from
        // inside a window build callback made Carbon's InstallEventHandler
        // fail on this system. Everything the host needs is wired here,
        // before discovery: a plugin may register its shortcut or watch the
        // clipboard from its startup thread, and an unwired handler refuses
        // everything.
        let engine = host.engine();
        host.set_pin_service(crate::plugin_windows::pin_service());
        host.set_hotkey_service(plugin_hotkeys.service());

        let frecency = Arc::new(Mutex::new(flint_host::FrecencyStore::load(
            flint_platform::frecency_path(),
        )));
        host.registry()
            .register(Arc::new(FilesPlugin::new(index, frecency.clone())));
        // Content search reads the usual document folders (plus any the user
        // configured) in the background. It answers only under `c `, so this
        // does not touch global queries.
        let content_roots = if settings.content_roots.is_empty() {
            ContentPlugin::default_roots()
        } else {
            settings
                .content_roots
                .iter()
                .map(|root| expand_home_path(root))
                .filter(|path| path.is_dir())
                .collect()
        };
        host.registry().register(Arc::new(ContentPlugin::new(
            content_roots,
            flint_platform::data_dir().join("content-index.bin"),
            settings.ocr_scanned_pdf,
        )));
        // Store (UWP) apps have no file on disk, so the index cannot see
        // them; the provider asks the shell for their names in the background.
        // Registered everywhere: the list is simply empty off Windows.
        host.registry()
            .register(Arc::new(crate::apps_provider::AppsProvider::new(
                frecency.clone(),
            )));
        host.registry()
            .register(Arc::new(crate::settings_provider::SettingsProvider));
        host.registry()
            .register(Arc::new(crate::plugins_provider::PluginsProvider));
        host.registry()
            .register(Arc::new(crate::system_provider::SystemProvider::new()));
        host.discover();
        host.start_watcher();
        tracing::info!(
            target: "flint",
            plugins = host.plugins().len(),
            "host ready"
        );

        // The file is the source of truth on startup; the in-memory defaults
        // only fill in for a first run.
        let state = LauncherState {
            appearance: settings.appearance,
            glass: settings.glass,
            ..LauncherState::default()
        };

        let panel_positions_path = crate::panel_store::path_in(&flint_platform::data_dir());
        let mut view = Self {
            state,
            query_worker: flint_host::QueryWorker::spawn(engine.clone()),
            query_in_flight: false,
            frecency,
            panel_positions: crate::panel_store::load(&panel_positions_path),
            panel_positions_path,
            last_panel_corner: None,
            engine,
            host,
            focus_handle: cx.focus_handle(),
            keymap,
            index_watcher,
            icons: std::sync::Arc::new(crate::icons::IconCache::new()),
            icon_worker: None,
            row_icons: Vec::new(),
            source_count: 0,
            scope: None,
            has_been_active: false,
            suppress_hide_until: None,
            pending_hide: false,
            pending_show: false,
            autostart: flint_platform::autostart::AutostartState::Disabled,
            recents: crate::recents::Recents::load(crate::recents::path_in(
                &flint_platform::data_dir(),
            )),
            query_history: crate::query_history::QueryHistory::load(crate::query_history::path_in(
                &flint_platform::data_dir(),
            )),
            pages_path: crate::page_store::path_in(&flint_platform::data_dir()),
            caret_on: true,
            check_updates: settings.check_updates,
            editor_font_size: settings.editor_font_size,
            tree_font_size: settings.tree_font_size,
            ocr_scanned_pdf: settings.ocr_scanned_pdf,
            content_roots: settings.content_roots.clone(),
            index_roots: settings.index_roots.clone(),
            next_detached_id: 1000,
            pending_plugin_open: Vec::new(),
            registry_index: None,
            registry_rx: None,
            registry_fetched_at: None,
            registry_error: None,
            install_rx: None,
            installing: None,
            install_prompt: None,
            plugins_page_active: false,
            update_rx: Some(update_rx),
            update_prompt: None,
            update_download_rx: None,
            notice_until: None,
            font_edit: None,
            path_edit: None,
            detail_preview: None,
            focus_prompt: false,
            prompts,
            prompt_wake,
            detached: Vec::new(),
            plugin_hotkeys,
            hotkey_panel: None,
            hotkey_list: None,
            hotkey_scroll_to_top: false,
            quarantine_panel: None,
            quarantine_entries: flint_host::quarantine::Quarantine::new(
                flint_host::executor::executor_paths(&flint_platform::data_dir()).0,
            )
            .list(),
            quarantine_list: None,
            settings_list: None,
            plugins_list: None,
            launcher_list: None,
            launcher_scroll_to_top: false,
            switcher_list: None,
            switcher_selection: std::rc::Rc::new(std::cell::Cell::new(None)),
            quicklook_open: false,
            quicklook_opened_at: None,
            selection_browsed: false,
            search_input: None,
            _search_input_sub: None,
            search_placeholder: None,
            synced_page: None,
            focus_surface: None,
        };

        // Windows: the shell extracts program icons on this thread (see
        // `icons::start_worker`); elsewhere there is nothing for it to do.
        view.icon_worker = crate::icons::start_worker(view.icons.clone());

        // Pages left open last time come back as tabs, with home active.
        let snapshot = crate::page_store::load(&view.pages_path);
        view.state.pages.restore(snapshot.pages);

        // The idle list is the first thing a user sees, so it has to be built
        // before the first render rather than waiting for a keystroke.
        view.refresh_idle();
        view
    }

    fn run_query(&mut self, cx: &mut Context<Self>) {
        // The scope hint follows the text box immediately; only the list waits
        // for the plugins to answer.
        self.scope = self.engine.scope_for(&self.state.input);
        match self.state.begin_query() {
            Some(query) => {
                self.query_worker.submit(query);
                self.query_in_flight = true;
            }
            None => {
                self.refresh_idle();
                self.query_in_flight = false;
            }
        }
        cx.notify();
    }

    /// Put the newest answer on screen, if one has arrived.
    ///
    /// Answers for an older generation are dropped: the user typed again while
    /// the plugins were thinking, and the list must follow the text box rather
    /// than the slowest provider.
    fn drain_query(&mut self) -> bool {
        let mut latest = None;
        while let Some(outcome) = self.query_worker.try_recv() {
            latest = Some(outcome);
        }
        let Some(outcome) = latest else {
            return false;
        };
        if !self.state.apply_for(outcome.generation, outcome.result) {
            return false;
        }
        self.query_in_flight = false;
        self.source_count = self.engine.source_count(&self.state.results);
        self.launcher_scroll_to_top = true;
        self.refresh_icons();
        true
    }

    /// The plugin manager uses the search box as a filter for its own list.
    /// Returns true (and resets the selection) when that page is active, so
    /// callers skip the file query and start from the first row again.
    fn reset_plugin_filter(&mut self) -> bool {
        if self.state.active_body() == &crate::page::PageBody::Plugins {
            self.state.pages.active_mut().state.selection = 0;
            self.state.pages.active_mut().state.scroll = 0;
            true
        } else {
            false
        }
    }

    /// Whether the search row is a live text field: home and the plugin
    /// manager. Settings shows its title instead.
    fn search_box_editable(&self) -> bool {
        // The switcher replaces the search UI: leaving focus in the hidden
        // Input swallowed ↑↓/Enter, so the switcher looked keyboard-dead.
        !self.state.switcher_open()
            && (self.state.is_home() || self.state.active_body() == &crate::page::PageBody::Plugins)
            // When a Quick Look preview is open, steal focus away from the Input
            // so Space goes to the launcher, not the text cursor.
            && !self.quicklook_open
    }

    fn search_placeholder(&self) -> &'static str {
        if self.state.active_body() == &crate::page::PageBody::Plugins {
            "搜索插件…"
        } else {
            "搜索应用与文件…"
        }
    }

    /// The focus handle of the surface that owns the keyboard right now.
    fn active_focus_handle(&self, cx: &App) -> FocusHandle {
        if self.search_box_editable()
            && let Some(input) = self.search_input.as_ref()
        {
            return input.read(cx).focus_handle(cx);
        }
        self.focus_handle.clone()
    }

    /// Create and keep the kit Input in step with `state.input`.
    ///
    /// `state.input` stays the single source of truth: page switches swap
    /// buffers through it. The kit field mirrors it and, unlike the old
    /// hand-drawn field, owns caret, selection, undo and IME. `set_value` is
    /// only called when the two actually differ so it never resets the caret
    /// or undo history while the user is typing; an active IME composition is
    /// left alone until the kit commits it.
    fn sync_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let placeholder = self.search_placeholder();
        let page = self.state.active_body().clone();
        let page_changed = self.synced_page.as_ref() != Some(&page);
        self.synced_page = Some(page);
        if self.search_input.is_none() {
            let initial = self.state.input.clone();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(initial)
            });
            let sub = cx.subscribe(&input, |view: &mut Self, input, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    view.search_input_changed(&input, cx);
                }
            });
            self.search_input = Some(input);
            self._search_input_sub = Some(sub);
            self.search_placeholder = Some(placeholder);
            return;
        }
        let input = self.search_input.as_ref().expect("checked above").clone();
        if self.search_placeholder != Some(placeholder) {
            self.search_placeholder = Some(placeholder);
            input.update(cx, |state, cx| {
                state.set_placeholder(placeholder, window, cx);
            });
        }
        let composing = input.read(cx).is_composing();
        if ime_needs_settle(composing, page_changed, self.search_box_editable()) {
            // Commit the old surface by discarding its uncommitted composition:
            // `state.input` holds only the text that was actually typed, so the
            // new page opens without a preedit from the previous one.
            let value = self.state.input.clone();
            input.update(cx, |state, cx| state.set_value(value, window, cx));
        } else if !composing {
            let stale_value = input.read(cx).value().as_ref() != self.state.input;
            if stale_value {
                let value = self.state.input.clone();
                input.update(cx, |state, cx| state.set_value(value, window, cx));
            }
        }
    }

    /// Drop an in-progress IME composition before the window disappears.
    ///
    /// The kit's `on_blur` commits a composition, but hiding an `NSPanel`
    /// does not necessarily resign its first responder, so the marked range
    /// survives the hide and is still there on the next summon. Committing
    /// only the text that was actually typed (not the preedit) leaves the
    /// query clean and the next keystroke starts a new composition.
    fn settle_ime(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.search_input.clone() else {
            return;
        };
        if !input.read(cx).is_composing() {
            return;
        }
        let value = self.state.input.clone();
        input.update(cx, |state, cx| state.set_value(value, window, cx));
    }

    /// The kit Input is the edit surface now: mirror its whole value back into
    /// the launcher state and re-run the search or plugin filter. The window
    /// height follows on the next render, which calls `sync_window_size`.
    fn search_input_changed(&mut self, input: &Entity<InputState>, cx: &mut Context<Self>) {
        let text = input.read(cx).value().to_string();
        if self.state.input == text {
            return;
        }
        // With a Chinese input method active GPUI hands printable keys
        // (Space included) to the IME before the key handler, so a Space
        // pressed while browsing results arrives here as a typed character
        // instead of reaching `on_key`. Treat one trailing space on a
        // browsed list as the Quick Look trigger: leave `state.input`
        // unchanged so the next render's sync puts the un-spaced query back.
        let appended_space =
            self.selection_browsed && text.strip_suffix(' ') == Some(self.state.input.as_str());
        if appended_space && self.preview_selected_path(cx) {
            return;
        }
        self.selection_browsed = false;
        self.state.input = text;
        if !self.reset_plugin_filter() {
            self.run_query(cx);
        }
        cx.notify();
    }

    /// Open the Quick Look panel for the currently selected result, when it
    /// has a path (files; folders and pathless plugin rows are skipped).
    /// Returns whether a preview was requested. The panel call is spawned
    /// out of the current event handler: driving AppKit inside GPUI's input
    /// dispatch re-enters the frame loop while the App borrow is held.
    fn preview_selected_path(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.state.is_home() {
            return false;
        }
        let Some(path_str) = self
            .state
            .results
            .get(self.state.selected)
            .and_then(|item| item.path.clone())
        else {
            return false;
        };
        let path = std::path::PathBuf::from(path_str);
        self.quicklook_open = true;
        self.quicklook_opened_at = Some(std::time::Instant::now());
        cx.foreground_executor()
            .spawn(async move { crate::quicklook::open(&path) })
            .detach();
        cx.notify();
        true
    }

    /// Put focus back in the search box. Clicking result rows or the kit List
    /// moves focus off it; the next keystroke should keep editing the query.
    fn refocus_search_input(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.search_input.clone() {
            input.update(cx, |state, cx| state.focus(window, cx));
        }
    }

    /// Keep keyboard focus on the live surface: the search box on home and
    /// the plugin manager, the launcher root everywhere else. Only a change
    /// moves focus, so a re-render never steals it back from a dialog.
    ///
    /// Called from the controller tick, not from `render`: moving focus
    /// inside a render pass re-enters GPUI's draw cycle and aborts.
    fn take_focus_change(&mut self, cx: &App) -> Option<FocusHandle> {
        let desired = if self.search_box_editable() && self.search_input.is_some() {
            FocusSurface::Search
        } else {
            FocusSurface::Root
        };
        if self.focus_surface == Some(desired) {
            return None;
        }
        self.focus_surface = Some(desired);
        Some(match desired {
            FocusSurface::Search => self
                .search_input
                .as_ref()
                .expect("search surface needs an input")
                .read(cx)
                .focus_handle(cx),
            FocusSurface::Root => self.focus_handle.clone(),
        })
    }

    /// Rows of the plugin manager: installed plugins, then registry entries
    /// that are not installed, both filtered by the search box.
    fn plugin_rows(&self) -> Vec<PluginListRow> {
        let installed = self.host.plugins();
        merge_plugin_rows(
            &installed,
            self.registry_index.as_ref(),
            self.state.search_text(),
        )
    }

    /// The active scope's own status line, when it has one.
    fn scope_status(&self) -> Option<String> {
        self.scope
            .as_ref()
            .and_then(|scope| self.host.plugin_status(&scope.provider))
    }

    /// Entering the plugin manager: show the cached registry at once, then
    /// refresh it from GitHub in the background.
    fn enter_plugins_page(&mut self) {
        if self.registry_index.is_none()
            && let Ok(index) =
                flint_host::registry_client::index(&flint_platform::data_dir(), false)
        {
            self.registry_index = Some(index);
        }
        self.refresh_registry(false);
    }

    /// Fetch the registry index off the main thread. Automatic refreshes are
    /// throttled so flipping between pages does not hammer GitHub; `manual`
    /// (the `U` key) always goes out.
    fn refresh_registry(&mut self, manual: bool) {
        if self.registry_rx.is_some() {
            return;
        }
        if !manual
            && self
                .registry_fetched_at
                .is_some_and(|at| at.elapsed() < REGISTRY_REFRESH_INTERVAL)
        {
            return;
        }
        let data_dir = flint_platform::data_dir();
        let (tx, rx) = std::sync::mpsc::channel();
        self.registry_rx = Some(rx);
        std::thread::spawn(move || {
            // A failed fetch still answers with the cached list, and says so:
            // a 503 should not empty the plugin manager.
            let result = flint_host::registry_client::index_or_cached(&data_dir)
                .map_err(|error| error.to_string());
            let _ = tx.send((manual, result));
        });
    }

    /// Show the install/update confirmation: the permissions are read before
    /// anything is downloaded, not after.
    fn prompt_install(&mut self, entry: flint_host::registry::Entry, is_update: bool) {
        self.install_prompt = Some(InstallPrompt { entry, is_update });
    }

    /// A snapshot of the modal prompt currently due, if any. The controller
    /// tick mirrors this into a kit alert dialog (permission > update >
    /// install, the same priority the old full-panel prompts used).
    fn prompt_snapshot(&self) -> Option<PromptSnapshot> {
        if let Some(prompt) = &self.state.prompt {
            let risk = match prompt.risk {
                flint_protocol::Risk::Low => "低风险",
                flint_protocol::Risk::Medium => "中风险",
                flint_protocol::Risk::High => "高风险",
                flint_protocol::Risk::Critical => "极高风险",
            };
            return Some(PromptSnapshot::Permission {
                plugin: prompt.plugin_name.clone(),
                capability: prompt.capability.as_str().to_string(),
                risk,
                headline: prompt.headline.clone(),
                details: prompt.details.clone(),
                consequence: prompt.consequence.clone(),
            });
        }
        if let Some(prompt) = &self.update_prompt {
            return Some(PromptSnapshot::Update {
                current: prompt.current.to_string(),
                latest: prompt.latest.to_string(),
                notes: update_notes(&prompt.release),
            });
        }
        self.install_prompt
            .as_ref()
            .map(|prompt| PromptSnapshot::Install {
                entry: prompt.entry.clone(),
                is_update: prompt.is_update,
            })
    }

    /// Install the plugin the user just confirmed, off the main thread: a
    /// release asset is megabytes, and a frozen panel while it downloads is
    /// worse than a short wait.
    fn start_install(&mut self, prompt: InstallPrompt) {
        if self.installing.is_some() {
            self.notify("有插件正在安装，请稍候");
            return;
        }
        let InstallPrompt { entry, is_update } = prompt;
        self.installing = Some(entry.id.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        self.install_rx = Some(rx);
        let plugins_dir = flint_platform::plugins_dir();
        let staging = data_dir_tmp();
        let platform = flint_platform::platform_key();
        std::thread::spawn(move || {
            let result = flint_host::registry_client::install(
                &entry,
                platform,
                &plugins_dir,
                &staging,
                true,
            )
            .map(|_| ())
            .map_err(|error| error.to_string());
            let _ = tx.send(InstallOutcome {
                name: entry.name,
                version: entry.version,
                is_update,
                result,
            });
        });
    }

    fn confirm_install(&mut self) {
        let Some(prompt) = self.install_prompt.take() else {
            return;
        };
        self.start_install(prompt);
    }

    /// The registry entry to update to, when the installed copy is behind.
    fn update_entry_for(
        &self,
        info: &flint_host::PluginInfo,
    ) -> Option<flint_host::registry::Entry> {
        let index = self.registry_index.as_ref()?;
        let entry = index.get(&info.id)?;
        version_is_newer(&entry.version, &info.version).then(|| entry.clone())
    }

    /// Download and verify the new release, stage it beside the current
    /// installation and launch the helper that swaps it in after this process
    /// exits. The controller quits when the worker reports success.
    fn start_update_download(&mut self, cx: &mut Context<Self>) {
        let Some(prompt) = self.update_prompt.take() else {
            return;
        };
        if self.update_download_rx.is_some() {
            self.notify("更新正在下载…");
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        self.update_download_rx = Some(rx);
        self.notify(format!("正在下载并准备 Flint {}…", prompt.latest));
        let platform = flint_platform::platform_key();
        let release = prompt.release;
        // Keep the way Flint was started (`gui`, or `gui --autostart` when it
        // was launched at login) so the new process behaves the same way.
        let mut launch_args: Vec<String> = std::env::args().skip(1).collect();
        if launch_args.is_empty() {
            launch_args.push("gui".to_string());
        }
        std::thread::spawn(move || {
            let result = flint_host::self_update::install(
                &release,
                platform,
                &flint_platform::data_dir(),
                &launch_args,
            )
            .map_err(|error| error.to_string());
            let _ = tx.send(result);
        });
        cx.notify();
    }

    /// Ask for confirmation to update an installed plugin. Shared by the
    /// keyboard and the row's "更新" button.
    fn request_update(&mut self, id: &str) {
        let Some(info) = self.host.plugins().into_iter().find(|info| info.id == id) else {
            return;
        };
        if self.installing.as_deref() == Some(info.id.as_str()) {
            self.notify("正在更新…");
            return;
        }
        match self.update_entry_for(&info) {
            Some(entry) => self.prompt_install(entry, true),
            None => self.notify(format!("{} 已是最新", info.name)),
        }
    }

    fn source_label(&self, source: &str) -> String {
        self.engine
            .source_name(source)
            .unwrap_or_else(|| source.to_string())
            .to_string()
    }

    /// Resolve the icon for every result row.
    ///
    /// The kit List virtualizes rows and may draw any of them after the user
    /// scrolls, so the whole result set is resolved here. Extracting an icon
    /// per row is cheap once cached; doing it lazily inside `render` is not
    /// allowed because the Windows worker request can stall a frame.
    fn refresh_icons(&mut self) {
        // Reading a bundle's .icns is plain file IO of a few kilobytes, so on
        // macOS this runs inline. On Windows the shell extracts the icon of a
        // program on a worker thread; until it answers the row shows the
        // generic glyph. Nothing here may happen during `render` (a read there
        // can stall a frame), which is why results resolve icons here.
        let worker = self.icon_worker.as_ref();
        self.row_icons = self
            .state
            .results
            .iter()
            .map(|item| {
                // Three sources, in order of how much they know:
                //
                // 1. the system, when it knows the object better than a glyph
                //    does - every path on Windows (the shell draws the icon of
                //    every file type), an app bundle on macOS;
                // 2. the glyph for the kind, which is what shows until that
                //    answer arrives (a blank slot reads as "broken" rather
                //    than "no artwork");
                // 3. a symbol a plugin named.
                let Some(path) = item.path.as_deref() else {
                    return match &item.icon {
                        flint_protocol::Icon::Symbol { name } => {
                            crate::ui_icons::lucide(name).map(RowIcon::Symbol)
                        }
                        _ => None,
                    };
                };
                let path = std::path::Path::new(path);
                let stand_in = || {
                    crate::ui_icons::lucide(crate::file_icons::kind_glyph(path))
                        .map(RowIcon::Symbol)
                };
                if !crate::file_icons::wants_system_icon(path) {
                    return stand_in();
                }
                // Cached per file type unless the file carries its own
                // artwork, so a page of documents does not empty the cache.
                let key = crate::file_icons::shell_icon_key(path);
                let image = match worker {
                    Some(worker) => self.icons.get_or_request(&key, path, &worker.requests),
                    None => self.icons.get(&key),
                };
                image
                    .map(|image| RowIcon::Image(ImageSource::Image(image)))
                    .or_else(stand_in)
            })
            .collect();
    }

    /// Keep the window exactly as tall as the panel. Without this the system
    /// window keeps the size it was opened at and the content is clipped.
    /// Height only. Resizing the *width* from inside `render` re-enters layout
    /// and GPUI panics with "RefCell already borrowed", so width is applied
    /// from the key handler instead (see `sync_width`).
    fn sync_window_size(&self, window: &mut Window) {
        let height = px(self.panel_height());
        let current = window.viewport_size();
        if (current.height - height).abs() > px(1.0) {
            window.resize(size(px(self.panel_width()), height));
        }
    }

    /// Apply the width change that the detail pane implies. Called after the
    /// pane opens or closes, never during render.
    fn sync_width(&self, window: &mut Window) {
        let width = px(self.panel_width());
        let current = window.viewport_size();
        if (current.width - width).abs() > px(1.0) {
            window.resize(size(width, current.height));
        }
    }

    /// The detail pane widens the window instead of shrinking the list: a list
    /// that reflows every time the pane opens is disorienting.
    fn panel_width(&self) -> f32 {
        if self.state.detail_open() {
            PANEL_WIDTH + DETAIL_WIDTH
        } else {
            PANEL_WIDTH
        }
    }

    /// Height of the result area, section header included.
    ///
    /// Both the renderer and the window sizing go through here. Computing it
    /// twice is what clipped the last row: the renderer sized the list for its
    /// rows only, while the window had already reserved space for the header.
    fn list_body_height(&self) -> f32 {
        let rows = self.state.results.len().min(WINDOW_ROWS);
        if rows == 0 {
            return IDLE_BODY_HEIGHT;
        }
        let headers = launcher_header_count(
            &self.state.results,
            self.source_count,
            self.showing_recents(),
            rows,
        );
        rows as f32 * ROW_HEIGHT + headers as f32 * SECTION_HEADER_HEIGHT
    }

    /// Height of the action panel under the result list, or zero when closed.
    fn action_panel_height(&self) -> f32 {
        if !self.state.actions_open {
            return 0.0;
        }
        ACTION_PANEL_PADDING + self.state.actions().len() as f32 * ACTION_PANEL_ROW_HEIGHT
    }

    /// Plugins page height: input, strip, the visible rows (group headers
    /// included), footer. When the install confirmation is open, its own
    /// content replaces the list.
    fn plugins_height(&self) -> f32 {
        let strip = if self.state.strip_pages().is_empty() {
            0.0
        } else {
            PAGE_STRIP_HEIGHT
        };
        if let Some(prompt) = &self.install_prompt {
            let lines = prompt.entry.capabilities.len() as f32;
            return INPUT_HEIGHT
                + 1.0
                + strip
                + 12.0
                + INSTALL_PROMPT_BASE_HEIGHT
                + lines * INSTALL_PROMPT_LINE_HEIGHT
                + FOOTER_HEIGHT;
        }
        let rows = self.plugin_rows();
        let selection = self.state.pages.active().state.selection;
        let scroll = self.state.pages.active().state.scroll;
        let (start, end) = plugin_window(&rows, selection, scroll);
        let body = if rows.is_empty() {
            ROW_HEIGHT
        } else {
            rows[start..end].iter().map(plugin_row_height).sum()
        };
        let error_line = if self.registry_error.is_some() {
            NOTICE_HEIGHT
        } else {
            0.0
        };
        INPUT_HEIGHT + 1.0 + strip + 12.0 + body + error_line + FOOTER_HEIGHT
    }

    /// Settings page height: input, separator, one row per setting, footer.
    fn settings_height(&self, rows: usize) -> f32 {
        let strip = if self.state.strip_pages().is_empty() {
            0.0
        } else {
            // The strip and its hairline.
            PAGE_STRIP_HEIGHT
        };
        let notice = if self.state.notice.is_some() {
            NOTICE_HEIGHT
        } else {
            0.0
        };
        INPUT_HEIGHT + 1.0 + strip + 12.0 + rows as f32 * ROW_HEIGHT + notice + FOOTER_HEIGHT
    }

    /// Height of the plugin-shortcut list inside settings: input, strip, the
    /// visible rows, an optional message line, footer.
    fn hotkey_panel_height(&self) -> f32 {
        let rows = self
            .plugin_hotkeys
            .records()
            .len()
            .clamp(1, MAX_HOTKEY_VISIBLE_ROWS);
        let strip = if self.state.strip_pages().is_empty() {
            0.0
        } else {
            PAGE_STRIP_HEIGHT
        };
        let message = if self
            .hotkey_panel
            .as_ref()
            .is_some_and(|panel| panel.message.is_some())
        {
            NOTICE_HEIGHT
        } else {
            0.0
        };
        INPUT_HEIGHT + 1.0 + strip + 12.0 + rows as f32 * ROW_HEIGHT + message + FOOTER_HEIGHT
    }

    /// The panel grows and shrinks with the result count instead of leaving a
    /// block of dead space under three matches.
    fn panel_height(&self) -> f32 {
        // Prompts render as kit alert dialogs over the panel: while one is
        // open, give the dialog a comfortable window to sit in.
        if self.state.prompt_open() || self.update_prompt.is_some() || self.install_prompt.is_some()
        {
            return 440.0;
        }
        // Settings has a fixed row count; the result list does not.
        if self.state.active_body() == &crate::page::PageBody::Settings {
            if self.hotkey_panel.is_some() {
                return self.hotkey_panel_height();
            }
            if self.quarantine_panel.is_some() {
                return self.quarantine_panel_height();
            }
            return self.settings_height(SETTINGS_ROWS);
        }
        if self.state.active_body() == &crate::page::PageBody::Plugins {
            return self.plugins_height();
        }
        let body = self.list_body_height();
        let notice = if self.state.notice.is_some() {
            NOTICE_HEIGHT
        } else {
            0.0
        };
        let scope = if self.scope.is_some() {
            SCOPE_ROW_HEIGHT
        } else {
            0.0
        };
        let status = if self.scope_status().is_some() {
            SCOPE_ROW_HEIGHT
        } else {
            0.0
        };
        let strip = if self.state.strip_pages().is_empty() {
            0.0
        } else {
            // The strip and its hairline.
            PAGE_STRIP_HEIGHT
        };
        INPUT_HEIGHT
            + 1.0
            + strip
            + notice
            + scope
            + status
            + body
            + self.action_panel_height()
            + FOOTER_HEIGHT
    }
}

impl Focusable for LauncherView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LauncherView {
    /// Returns `impl IntoElement` rather than `AnyElement` so the signature
    /// matches the trait; both paths box into `AnyElement` so the early return
    /// for the settings page type-checks.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.state.theme();
        // Keep gpui-kit's global theme in step with Flint's palette. Cheap
        // when nothing changed (one compare), so it is fine to ask per frame.
        crate::theme_bridge::sync_if_changed(cx, &theme);
        // Leaving the settings page drops its shortcut sub-page: returning
        // later starts at the settings rows, not wherever the list was left.
        if self.hotkey_panel.is_some()
            && self.state.active_body() != &crate::page::PageBody::Settings
        {
            self.hotkey_panel = None;
        }
        if self.search_box_editable() {
            self.sync_search_input(window, cx);
        }
        self.sync_window_size(window);

        // The search row is now the topmost element of the panel - there is no
        // titlebar above it any more - so it carries the visual weight: more
        // vertical room, a larger type ramp, and even gutters. The timing readout
        // only appears once a query has actually run, otherwise it is a "0.00 ms"
        // sitting in the corner looking broken.
        //
        // On home and the plugin manager it is a real gpui-kit Input (wave 6):
        // the kit owns the editing surface - caret, selection, undo, IME - and
        // the view mirrors its value into `state.input`. Settings keeps the
        // static header row, since typing there is not for the search box.
        let input = if self.search_box_editable() {
            let search_input = self
                .search_input
                .as_ref()
                .expect("search input synced above")
                .clone();
            // The row doubles as the title bar, so it is the drag surface.
            // Windows moves a window only through a registered drag area
            // (macOS drags from its transparent title bar on its own); the
            // Input on top blocks the area under itself, so a click there
            // still places the caret.
            div()
                .id("search-row")
                .window_control_area(WindowControlArea::Drag)
                .flex()
                .items_center()
                .h(px(INPUT_HEIGHT))
                .pl(px(INPUT_PADDING_X))
                .pr(px(INPUT_PADDING_X))
                .gap_3()
                .child(
                    // The flame mark rather than the character: it is the same
                    // artwork as the app icon, and it picks the light or dark
                    // variant so it reads on either panel.
                    gpui::img(crate::brand::mark(crate::brand::Artwork::for_appearance(
                        theme.appearance,
                    )))
                    .w(px(19.0))
                    .h(px(19.0))
                    .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_1()
                        .min_w(px(0.0))
                        .h(px(INPUT_HEIGHT))
                        .child(
                            Input::new(&search_input)
                                .appearance(false)
                                .focus_bordered(false)
                                .p_0()
                                .text_size(px(19.0)),
                        ),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(color(theme.hint_text))
                        .child(
                            if self.state.took_us == 0 {
                                String::new()
                            } else {
                                format!("{:.1} ms", self.state.took_us as f64 / 1000.0)
                            }
                            .to_string(),
                        ),
                )
        } else {
            div()
                .id("search-row-static")
                .window_control_area(WindowControlArea::Drag)
                .flex()
                .items_center()
                .h(px(INPUT_HEIGHT))
                .pl(px(INPUT_PADDING_X))
                .pr(px(INPUT_PADDING_X))
                .gap_3()
                .child(
                    // The flame mark rather than the character: it is the same
                    // artwork as the app icon, and it picks the light or dark
                    // variant so it reads on either panel.
                    gpui::img(crate::brand::mark(crate::brand::Artwork::for_appearance(
                        theme.appearance,
                    )))
                    .w(px(19.0))
                    .h(px(19.0))
                    .flex_shrink_0(),
                )
                .child({
                    // The search box's static label: the saved home query.
                    let search = self.state.search_text().to_string();
                    let empty = search.is_empty();
                    // The caret always occupies its 2px of layout and only its
                    // colour changes. Appearing and disappearing would shove the
                    // text sideways twice a second, which is far more distracting
                    // than the blink itself.
                    // Only the search box takes typing; a caret on a page label
                    // would advertise an editable field that does not exist.
                    let on_home = self.state.is_home()
                        || self.state.active_body() == &crate::page::PageBody::Plugins;
                    let caret_color = if self.caret_on && on_home {
                        color(theme.input_text)
                    } else {
                        gpui::rgba(0x00000000)
                    };
                    let caret = || {
                        div()
                            .w(px(1.5))
                            .h(px(21.0))
                            .mx(px(0.5))
                            .rounded(px(1.0))
                            .bg(caret_color)
                    };

                    let label = div()
                        .text_size(px(19.0))
                        .text_color(color(if empty {
                            theme.input_placeholder
                        } else {
                            theme.input_text
                        }))
                        .child(
                            if self.state.active_body() == &crate::page::PageBody::Settings {
                                if self.hotkey_panel.is_some() {
                                    "插件快捷键".to_string()
                                } else if self.quarantine_panel.is_some() {
                                    "隔离区".to_string()
                                } else {
                                    "设置".to_string()
                                }
                            } else if empty
                                && self.state.active_body() == &crate::page::PageBody::Plugins
                            {
                                "搜索插件…".to_string()
                            } else if empty {
                                "搜索应用与文件…".to_string()
                            } else {
                                search.clone()
                            }
                            .to_string(),
                        );

                    // The text hugs its content so the caret can sit immediately
                    // beside it; the outer row still takes the remaining width.
                    //
                    // An empty box puts the caret *before* the placeholder: the
                    // caret marks where typing lands, and typing lands at the start.
                    let mut row = div().flex_1().flex().items_center();
                    if empty {
                        row = row.child(caret()).child(label);
                    } else {
                        row = row.child(label).child(caret());
                    }
                    row
                })
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(color(theme.hint_text))
                        .child(
                            if self.state.took_us == 0 {
                                String::new()
                            } else {
                                format!("{:.1} ms", self.state.took_us as f64 / 1000.0)
                            }
                            .to_string(),
                        ),
                )
        };

        let body = self.list_body_height();
        // The home result list renders through gpui-kit's List (wave 7):
        // virtual scrolling, section headers and row hover/selection come
        // from the component. The view still owns `selected`; the delegate is
        // a snapshot refreshed before every render. Created lazily -
        // `ListState::new` needs a `&mut Window`, which only the render path
        // has.
        if self.launcher_list.is_none() {
            let state = LauncherListDelegate::new(cx.weak_entity(), window, cx);
            self.launcher_list = Some(state);
        }
        let list_state = self
            .launcher_list
            .as_ref()
            .expect("launcher list just created")
            .clone();
        let scroll_to_top = std::mem::take(&mut self.launcher_scroll_to_top);
        list_state.update(cx, |list, cx| {
            let selected = list.delegate_mut().refresh(self);
            list.set_selected_index(selected, window, cx);
        });
        if scroll_to_top {
            // Reset the scroll off-render: `scroll_to_item` notifies the list
            // state, which must not happen while the launcher is drawing.
            let scroll_state = list_state.clone();
            window.defer(cx, move |window, cx| {
                scroll_state.update(cx, |list, cx| {
                    list.scroll_to_item(
                        gpui_component::IndexPath::default(),
                        gpui::ScrollStrategy::Top,
                        window,
                        cx,
                    );
                });
            });
        }
        let list = div()
            .flex()
            .flex_col()
            .h(px(body))
            .child(List::new(&list_state));

        // The plugin manager: installed plugins, what the registry offers, and
        // what each one was allowed to do.
        if self.state.active_body() == &crate::page::PageBody::Plugins {
            let body: gpui::AnyElement = {
                // The plugin manager renders through gpui-kit's List (wave 3):
                // two sections (installed / available), virtual scrolling and
                // selection highlight from the component. Row rendering calls
                // the existing `plugin_row` / `available_plugin_row` through
                // the view so their `cx.listener` callbacks bind to the
                // launcher. Created lazily - `ListState::new` needs a
                // `&mut Window`, which only the render path has.
                if self.plugins_list.is_none() {
                    let state = PluginManagerDelegate::new(cx.weak_entity(), window, cx);
                    self.plugins_list = Some(state.clone());
                    state.update(cx, |state, _cx| state.delegate_mut().refresh(self));
                }
                let state = self
                    .plugins_list
                    .as_ref()
                    .expect("plugins list just created");
                state.update(cx, |state, _cx| state.delegate_mut().refresh(self));

                let mut body = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(div().flex_1().min_h(px(0.0)).child(List::new(state)));
                if let Some(error) = &self.registry_error {
                    let shown: String = error.chars().take(60).collect();
                    let ellipsis = if error.chars().count() > 60 {
                        "…"
                    } else {
                        ""
                    };
                    // Say which list is on screen: the cached one is still
                    // usable, and pretending the fetch worked would be worse
                    // than the 503 itself.
                    let rest = if self.registry_index.is_some() {
                        "（显示的是缓存）· 按 U 重试"
                    } else {
                        " · 按 U 重试"
                    };
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(NOTICE_HEIGHT))
                            .px(px(INPUT_PADDING_X))
                            .text_size(px(10.5))
                            .text_color(color(theme.accent))
                            .child(format!("无法获取最新列表：{shown}{ellipsis}{rest}")),
                    );
                }
                body.into_any_element()
            };

            return div()
                .id("plugins")
                .key_context("Launcher LauncherPlugins")
                .on_action(cx.listener(Self::on_toggle_theme))
                .track_focus(&self.focus_handle)
                .on_key_down(
                    cx.listener(|view: &mut Self, event: &KeyDownEvent, window, cx| {
                        view.on_key(&event.keystroke, window, cx);
                    }),
                )
                // Delete / ⌘⌫ remove the selected plugin instead of editing
                // the filter: the search Input's own binding would win at the
                // same context depth without this later, more specific
                // binding (see `RemoveSelectedPlugin`).
                .on_action(cx.listener(
                    |view: &mut Self,
                     _: &RemoveSelectedPlugin,
                     window: &mut Window,
                     cx: &mut Context<Self>| {
                        let rows = view.plugin_rows();
                        let selected = view.state.pages.active().state.selection;
                        if let Some(PluginListRow::Installed(info)) = plugin_row_at(&rows, selected)
                        {
                            view.remove_plugin(&info.id);
                            view.sync_window_size(window);
                        }
                        cx.notify();
                    },
                ))
                // A click on a row or blank space moves focus off the Input;
                // the next keystroke should keep filtering.
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|view: &mut Self, _event, window, cx| {
                        if view.search_box_editable() {
                            view.refocus_search_input(window, cx);
                        }
                    }),
                )
                .flex()
                .flex_col()
                .w(px(PANEL_WIDTH))
                .h(px(self.plugins_height()))
                .bg(color(theme.panel))
                .rounded(px(PANEL_RADIUS))
                .panel_edge(theme)
                .border_color(color(theme.panel_border))
                .shadow_2xl()
                .overflow_hidden()
                .child(input)
                .child(div().h(px(1.0)).bg(color(theme.separator)))
                .child(page_strip(
                    &self.strip_entries(),
                    self.state.active_strip_slot(),
                    theme,
                    cx,
                ))
                .child(body)
                .child(footer(theme, &self.keymap, true, false, true, false, false))
                .into_any_element();
        }

        // The window switcher: every open surface in one list, including home.
        if self.state.switcher_open() {
            let page_count = 1 + self.strip_entries().len();
            if self.switcher_list.is_none() {
                let state = SwitcherDelegate::new(
                    cx.weak_entity(),
                    self.switcher_selection.clone(),
                    window,
                    cx,
                );
                self.switcher_list = Some(state);
            }
            let state = self
                .switcher_list
                .as_ref()
                .expect("switcher list just created")
                .clone();
            state.update(cx, |list, cx| {
                let selected = list.delegate_mut().refresh(self);
                list.set_selected_index(selected, window, cx);
            });
            // The kit List is size_full(); bound it to the space between the
            // modal header and footer so the hand-drawn chrome keeps its height.
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .py(px(6.0))
                .child(div().flex_1().min_h(px(0.0)).child(List::new(&state)));

            return div()
                .id("switcher")
                .key_context("Launcher")
                .on_action(cx.listener(Self::on_toggle_theme))
                .track_focus(&self.focus_handle)
                .on_key_down(
                    cx.listener(|view: &mut Self, event: &KeyDownEvent, window, cx| {
                        view.on_key(&event.keystroke, window, cx);
                    }),
                )
                .flex()
                .flex_col()
                .w(px(PANEL_WIDTH))
                .h(px(INPUT_HEIGHT
                    + 1.0
                    + page_count as f32 * ROW_HEIGHT
                    + 12.0
                    + FOOTER_HEIGHT))
                .bg(color(theme.panel))
                .rounded(px(PANEL_RADIUS))
                .panel_edge(theme)
                .border_color(color(theme.panel_border))
                .shadow_2xl()
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .h(px(INPUT_HEIGHT))
                        .px(px(INPUT_PADDING_X))
                        .child(
                            div()
                                .text_size(px(17.0))
                                .text_color(color(theme.input_text))
                                .child("切换窗口".to_string()),
                        ),
                )
                .child(div().h(px(1.0)).bg(color(theme.separator)))
                .child(body)
                .child({
                    let mut column = div().flex().flex_col();
                    if let Some(notice) = &self.state.notice {
                        column = column.child(notice_row(notice, theme));
                    }
                    column
                })
                .child(footer(
                    theme,
                    &self.keymap,
                    true,
                    false,
                    false,
                    false,
                    false,
                ))
                .into_any_element();
        }

        // Settings replaces the list rather than floating over it: a modal over
        // the results would need its own focus rules, and there is nothing
        // behind it worth reading.
        if self.state.active_body() == &crate::page::PageBody::Settings {
            // The shortcut list is a sub-page of settings: same chrome, the
            // rows swapped for the registered actions. It shares the settings
            // page's one-way transitions so leaving settings drops it (see the
            // guard at the top of render).
            if self.hotkey_panel.is_some() {
                let message = self
                    .hotkey_panel
                    .as_ref()
                    .and_then(|panel| panel.message.clone());
                if self.hotkey_list.is_none() {
                    let state = HotkeyListDelegate::new(cx.weak_entity(), window, cx);
                    self.hotkey_list = Some(state);
                }
                let state = self
                    .hotkey_list
                    .as_ref()
                    .expect("hotkey list just created")
                    .clone();
                let scroll_to_top = std::mem::take(&mut self.hotkey_scroll_to_top);
                state.update(cx, |list, cx| {
                    let selected = list.delegate_mut().refresh(self);
                    list.set_selected_index(selected, window, cx);
                });
                if scroll_to_top {
                    let scroll_state = state.clone();
                    window.defer(cx, move |window, cx| {
                        scroll_state.update(cx, |list, cx| {
                            list.scroll_to_item(
                                gpui_component::IndexPath::default(),
                                gpui::ScrollStrategy::Top,
                                window,
                                cx,
                            );
                        });
                    });
                }
                let body = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .py(px(6.0))
                    .child(div().flex_1().min_h(px(0.0)).child(List::new(&state)));

                return div()
                    .id("settings-hotkeys")
                    .key_context("Launcher")
                    .on_action(cx.listener(Self::on_toggle_theme))
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(
                        |view: &mut Self, event: &KeyDownEvent, window, cx| {
                            view.on_key(&event.keystroke, window, cx);
                        },
                    ))
                    .flex()
                    .flex_col()
                    .w(px(PANEL_WIDTH))
                    .h(px(self.hotkey_panel_height()))
                    .bg(color(theme.panel))
                    .rounded(px(PANEL_RADIUS))
                    .panel_edge(theme)
                    .border_color(color(theme.panel_border))
                    .shadow_2xl()
                    .overflow_hidden()
                    .child(input)
                    .child(div().h(px(1.0)).bg(color(theme.separator)))
                    .child(page_strip(
                        &self.strip_entries(),
                        self.state.active_strip_slot(),
                        theme,
                        cx,
                    ))
                    .child(body)
                    .child({
                        let mut column = div().flex().flex_col();
                        if let Some(message) = &message {
                            column = column.child(notice_row(message, theme));
                        }
                        column
                    })
                    .child(footer(
                        theme,
                        &self.keymap,
                        false,
                        false,
                        false,
                        true,
                        false,
                    ))
                    .into_any_element();
            }
            // The quarantine list: the same swap-in-place chrome as the
            // shortcut list, with the rows replaced by what is being held.
            if self.quarantine_panel.is_some() {
                let message = self
                    .quarantine_panel
                    .as_ref()
                    .and_then(|panel| panel.message.clone());
                if self.quarantine_list.is_none() {
                    let state = QuarantineDelegate::new(cx.weak_entity(), window, cx);
                    self.quarantine_list = Some(state);
                }
                let state = self
                    .quarantine_list
                    .as_ref()
                    .expect("quarantine list just created")
                    .clone();
                state.update(cx, |list, cx| {
                    let selected = list.delegate_mut().refresh(self);
                    list.set_selected_index(selected, window, cx);
                });
                let body = div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .py(px(6.0))
                    .child(div().flex_1().min_h(px(0.0)).child(List::new(&state)));
                return div()
                    .id("settings-quarantine")
                    .key_context("Launcher")
                    .on_action(cx.listener(Self::on_toggle_theme))
                    .track_focus(&self.focus_handle)
                    .on_key_down(cx.listener(
                        |view: &mut Self, event: &KeyDownEvent, window, cx| {
                            view.on_key(&event.keystroke, window, cx);
                        },
                    ))
                    .flex()
                    .flex_col()
                    .w(px(PANEL_WIDTH))
                    .h(px(self.quarantine_panel_height()))
                    .bg(color(theme.panel))
                    .rounded(px(PANEL_RADIUS))
                    .panel_edge(theme)
                    .border_color(color(theme.panel_border))
                    .shadow_2xl()
                    .overflow_hidden()
                    .child(input)
                    .child(div().h(px(1.0)).bg(color(theme.separator)))
                    .child(page_strip(
                        &self.strip_entries(),
                        self.state.active_strip_slot(),
                        theme,
                        cx,
                    ))
                    .child(body)
                    .child({
                        let mut column = div().flex().flex_col();
                        if let Some(message) = &message {
                            column = column.child(notice_row(message, theme));
                        }
                        column
                    })
                    .child(footer(
                        theme,
                        &self.keymap,
                        true,
                        false,
                        false,
                        false,
                        false,
                    ))
                    .into_any_element();
            }
            // The settings rows render through gpui-kit's List (wave 2b):
            // selection highlight and keyboard navigation come from the
            // component; clicking a row triggers the setting directly. The
            // state is created lazily - `ListState::new` needs a `&mut
            // Window`, which only the render path has.
            let rows = self.settings_rows();
            if self.settings_list.is_none() {
                let state = SettingsDelegate::new(cx.weak_entity(), window, cx);
                self.settings_list = Some(state.clone());
                state.update(cx, |state, _cx| state.delegate_mut().refresh(self));
            }
            let state = self
                .settings_list
                .as_ref()
                .expect("settings list just created");
            state.update(cx, |state, _cx| state.delegate_mut().refresh(self));
            // Same bounded flex wrapper as the plugin manager list: a bare
            // `List` is `size_full()`, and as a direct child of the fixed-height
            // page column it would claim the whole panel height and force the
            // header, page strip and footer to shrink (the strip then clipped
            // the TabBar underline). `flex_1` lets the list take only the
            // space left between the chrome rows.
            let body = div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.0))
                .child(div().flex_1().min_h(px(0.0)).child(List::new(state)));

            return div()
                .id("settings")
                .key_context("Launcher")
                .on_action(cx.listener(Self::on_toggle_theme))
                .track_focus(&self.focus_handle)
                .on_key_down(
                    cx.listener(|view: &mut Self, event: &KeyDownEvent, window, cx| {
                        view.on_key(&event.keystroke, window, cx);
                    }),
                )
                .flex()
                .flex_col()
                .w(px(PANEL_WIDTH))
                .h(px(self.settings_height(rows.len())))
                .bg(color(theme.panel))
                .rounded(px(PANEL_RADIUS))
                .panel_edge(theme)
                .border_color(color(theme.panel_border))
                .shadow_2xl()
                .overflow_hidden()
                .child(input)
                .child(div().h(px(1.0)).bg(color(theme.separator)))
                .child(page_strip(
                    &self.strip_entries(),
                    self.state.active_strip_slot(),
                    theme,
                    cx,
                ))
                .child(body)
                .child({
                    let mut column = div().flex().flex_col();
                    if let Some(notice) = &self.state.notice {
                        column = column.child(notice_row(notice, theme));
                    }
                    column
                })
                .child(footer(
                    theme,
                    &self.keymap,
                    self.state.active_body() == &crate::page::PageBody::Settings,
                    false,
                    false,
                    false,
                    false,
                ))
                .into_any_element();
        }

        // The list keeps a fixed width whether or not the detail pane is open,
        // so opening a detail never reflows the rows the user is looking at.
        // Scope hint: which plugin the keyword narrowed to. One line, only
        // while a keyword is active - it is orientation, not chrome.
        let scope_row = self.scope.clone().map(|scope| {
            div()
                .flex()
                .items_center()
                .h(px(24.0))
                .px(px(INPUT_PADDING_X))
                .gap_2()
                .text_size(px(10.5))
                .text_color(color(theme.hint_text))
                .child(
                    div()
                        .text_color(color(theme.accent))
                        .child(scope.display.to_string().to_string()),
                )
                .child(format!("› {} · Esc 退出", scope.text).to_string())
        });

        let mut list_column = div()
            .flex()
            .flex_col()
            .flex_none()
            .w(px(PANEL_WIDTH))
            .child(input)
            .child(div().h(px(1.0)).bg(color(theme.separator)));

        // Only when something is open: an empty strip would be a permanent
        // band of nothing under the search box.
        let entries = self.strip_entries();
        let active_slot = self.state.active_strip_slot();
        if !entries.is_empty() {
            list_column = list_column.child(page_strip(&entries, active_slot, theme, cx));
        }

        if let Some(notice) = &self.state.notice {
            list_column = list_column.child(notice_row(notice, theme));
        }
        if let Some(scope_row) = scope_row {
            list_column = list_column.child(scope_row);
        }
        // A scope that is still working says so. The content index takes a few
        // seconds on a launch, and an empty list during that window reads as
        // "that phrase is in no document".
        if let Some(status) = self.scope_status() {
            list_column = list_column.child(
                div()
                    .flex()
                    .items_center()
                    .h(px(SCOPE_ROW_HEIGHT))
                    .px(px(INPUT_PADDING_X))
                    .text_size(px(10.5))
                    .text_color(color(theme.hint_text))
                    .child(status),
            );
        }
        // A query is out but no answer yet: say so, instead of letting the old
        // list (or an empty one) read as final.
        if self.query_in_flight
            && self.scope_status().is_none()
            && !self.state.input.trim().is_empty()
        {
            list_column = list_column.child(
                div()
                    .flex()
                    .items_center()
                    .h(px(SCOPE_ROW_HEIGHT))
                    .px(px(INPUT_PADDING_X))
                    .text_size(px(10.5))
                    .text_color(color(theme.hint_text))
                    .child("正在搜索…"),
            );
        }
        let list_column = list_column.child(list);

        self.ensure_detail_preview();
        let detail_pane = self.state.detail.clone().map(|detail| {
            let icon = detail.path.as_deref().and_then(|path| {
                let path = std::path::Path::new(path);
                self.icons.peek(&crate::file_icons::shell_icon_key(path))
            });
            let preview = self
                .detail_preview
                .as_ref()
                .map(|(_, preview)| preview.clone())
                .unwrap_or(DetailPreview::Empty);
            detail_pane(detail, icon, preview, theme)
        });

        let body_row = match detail_pane {
            Some(pane) => div().flex().flex_row().child(list_column).child(pane),
            None => div().flex().flex_row().child(list_column),
        };

        div()
            .id("launcher")
            .key_context("Launcher")
            .on_action(cx.listener(Self::on_toggle_theme))
            .track_focus(&self.focus_handle)
            .on_key_down(
                cx.listener(|view: &mut Self, event: &KeyDownEvent, window, cx| {
                    view.on_key(&event.keystroke, window, cx);
                }),
            )
            // Clicking a result row should not leave focus off the search box.
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|view: &mut Self, _event, window, cx| {
                    if view.search_box_editable() {
                        view.refocus_search_input(window, cx);
                    }
                }),
            )
            .flex()
            .flex_col()
            .w(px(self.panel_width()))
            .h(px(self.panel_height()))
            .bg(color(theme.panel))
            .rounded(px(PANEL_RADIUS))
            .panel_edge(theme)
            .border_color(color(theme.panel_border))
            .shadow_2xl()
            .overflow_hidden()
            .child(glass_overlay(theme))
            .child(body_row)
            .when(self.state.actions_open, |el| {
                el.child(action_panel(self, theme, cx))
            })
            .child(footer(
                theme,
                &self.keymap,
                self.state.active_body() == &crate::page::PageBody::Settings,
                self.state
                    .selected_item()
                    .is_some_and(|item| item.path.is_some()),
                false,
                false,
                !self.state.actions().is_empty(),
            ))
            .into_any_element()
    }
}

/// L3 liquid-glass overlay: layered semi-transparent divs that simulate the
/// visual cues of real glass without a shader.
///
/// Real refraction needs a custom shader, which GPUI's paint pipeline does not
/// expose. What this does instead is stack the cues that make glass *read* as
/// glass:
///
/// 1. **Top light gradient** — a white wash fading downward (5 steps), as if
///    light is hitting the glass surface from above.
/// 2. **Bottom shadow gradient** — a dark wash rising from the bottom edge
///    (5 steps), simulating the refraction shadow glass casts on itself.
/// 3. **Inner glow** — a subtle bright border on the left and right edges,
///    catching light that passes through the glass side.
/// 4. **Thick highlight** — a 2px bright line at the very top (thicker than
///    L2's 1px), the strongest single cue.
///
/// The overlay is absolutely positioned to cover the full panel, rendered
/// behind the content (it is the first child), and clipped by the panel's
/// `overflow_hidden` + `rounded` corners.
fn glass_overlay(theme: Theme) -> impl IntoElement {
    if theme.glass != crate::theme::GlassMode::Glass {
        return div();
    }

    let top_glow = theme.glass_top_glow;
    let bottom_shadow = theme.glass_bottom_shadow;
    let inner_glow = theme.glass_inner_glow;
    let highlight = theme.panel_highlight;

    // Top glow gradient: 5 thin horizontal bands, each 4px tall, fading
    // downward from ~30% to ~0% of the base glow colour.
    let top_bands: Vec<gpui::Div> = (0..5u32)
        .map(|i| {
            let opacity = 1.0 - (i as f32 / 5.0) * 0.85;
            let alpha = ((top_glow & 0xFF) as f32 * opacity / 255.0) as u8;
            let c = (top_glow & 0xFFFFFF00) | alpha as u32;
            div()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .w_full()
                .h(px(4.0))
                .bg(color(c))
        })
        .collect();

    // Bottom shadow gradient: 5 thin horizontal bands, each 4px tall, rising
    // from ~0% to ~100% of the base shadow colour.
    let bottom_bands: Vec<gpui::Div> = (0..5u32)
        .map(|i| {
            let opacity = (i as f32 / 5.0) * 0.85;
            let alpha = ((bottom_shadow & 0xFF) as f32 * opacity / 255.0) as u8;
            let c = (bottom_shadow & 0xFFFFFF00) | alpha as u32;
            div()
                .absolute()
                .bottom(px(0.0))
                .left(px(0.0))
                .w_full()
                .h(px(4.0))
                .bg(color(c))
        })
        .collect();

    // Inner glow: 1px bright strips on left and right edges.
    let left_glow = div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .h_full()
        .w(px(1.0))
        .bg(color(inner_glow));
    let right_glow = div()
        .absolute()
        .top(px(0.0))
        .right(px(0.0))
        .h_full()
        .w(px(1.0))
        .bg(color(inner_glow));

    // Thick highlight: 2px bright line at the very top.
    let top_highlight = div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h(px(2.0))
        .bg(color(highlight));

    let mut overlay = div()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .w_full()
        .h_full()
        .overflow_hidden();
    for band in top_bands {
        overlay = overlay.child(band);
    }
    for band in bottom_bands {
        overlay = overlay.child(band);
    }
    overlay
        .child(left_glow)
        .child(right_glow)
        .child(top_highlight)
}

/// A staging directory for plugin downloads, cleaned up on next launch.
fn data_dir_tmp() -> std::path::PathBuf {
    let dir = flint_platform::data_dir().join("staging");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The caption a result row shows in its own column, if any.
///
/// The protocol treats `caption` as optional and plugins occasionally send an
/// empty string to mean "no caption". Both mean the column is blank.
fn launcher_caption(item: &flint_protocol::LauncherItem) -> Option<String> {
    item.caption
        .as_deref()
        .map(str::trim)
        .filter(|caption| !caption.is_empty())
        .map(str::to_string)
}

/// Split result rows into contiguous source groups.
///
/// The idle recents are one labelled section, and a single-source list is
/// one headerless section: a header there would be a line of chrome that
/// says nothing. Only a list that genuinely mixes sources opens each
/// contiguous source run with a header.
fn launcher_section_groups(
    results: &[flint_protocol::LauncherItem],
    source_count: usize,
    showing_recents: bool,
) -> Vec<(Option<&str>, Vec<usize>)> {
    if showing_recents {
        // Idle rows are pages ("最近") then past queries ("最近搜索"); each run
        // carries its own header, so the two kinds never blend into one list.
        let mut groups: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
        let mut current: Option<Option<&str>> = None;
        for (index, item) in results.iter().enumerate() {
            let source = item.source.as_deref();
            if current != Some(source) {
                groups.push((source, Vec::new()));
                current = Some(source);
            }
            groups
                .last_mut()
                .expect("a group was just pushed")
                .1
                .push(index);
        }
        return groups;
    }
    if source_count <= 1 {
        return vec![(None, (0..results.len()).collect())];
    }
    let mut groups: Vec<(Option<&str>, Vec<usize>)> = Vec::new();
    let mut current: Option<Option<&str>> = None;
    for (index, item) in results.iter().enumerate() {
        let source = item.source.as_deref();
        if current != Some(source) {
            groups.push((source, Vec::new()));
            current = Some(source);
        }
        groups
            .last_mut()
            .expect("a group was just pushed")
            .1
            .push(index);
    }
    groups
}

/// How many section headers fall inside the top `rows` result rows.
///
/// The panel reserves exactly these headers: they are drawn with the first
/// screen's rows, so those rows cannot be pushed out of the panel. Headers
/// further down come into view through the kit List's own scrolling.
fn launcher_header_count(
    results: &[flint_protocol::LauncherItem],
    source_count: usize,
    showing_recents: bool,
    rows: usize,
) -> usize {
    let rows = rows.min(results.len());
    if rows == 0 {
        return 0;
    }
    launcher_section_groups(&results[..rows], source_count, showing_recents)
        .iter()
        .filter(|(header, _)| header.is_some())
        .count()
}

/// The strip of open pages under the search box.
///
/// Deliberately thin: it is orientation, not content. Only the pages other than
/// home appear, because home is where you already are.
/// First few non-empty lines of the release notes, shortened so the prompt
/// stays a fixed, readable height.
fn update_notes(release: &flint_host::update::Release) -> Vec<String> {
    release
        .body
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .map(|line| {
            let mut short: String = line.chars().take(56).collect();
            if line.chars().count() > 56 {
                short.push('…');
            }
            short
        })
        .collect()
}

/// Whether the registry version is a newer plugin than the installed one.
///
/// Uses real version ordering so a newer local/dev build is never told to
/// "update" backwards; unparseable versions fall back to plain inequality.
fn version_is_newer(candidate: &str, installed: &str) -> bool {
    match (
        flint_host::update::Version::parse(candidate),
        flint_host::update::Version::parse(installed),
    ) {
        (Some(candidate), Some(installed)) => candidate > installed,
        _ => candidate != installed,
    }
}

fn page_strip(
    entries: &[StripEntry],
    active_slot: Option<usize>,
    theme: Theme,
    cx: &mut Context<LauncherView>,
) -> impl IntoElement {
    // The page strip is gpui-kit's TabBar (underline variant): selection,
    // hover, the sliding accent underline and horizontal overflow scrolling
    // come from the component. `selected_index` takes a usize, so a slot no
    // tab owns (home, or no active page) uses `entries.len()` and draws none.
    let selected = active_slot
        .filter(|slot| *slot < entries.len())
        .unwrap_or(entries.len());
    let weak = cx.weak_entity();
    let mut bar = TabBar::new("page-strip")
        .underline()
        .xsmall()
        .h(px(PAGE_STRIP_HEIGHT))
        .px(px(INPUT_PADDING_X))
        .selected_index(selected)
        .on_click(move |slot, window, cx| {
            if let Some(view) = weak.upgrade() {
                view.update(cx, |view, cx| {
                    if view.activate_strip_slot(*slot, cx) {
                        view.refresh_idle();
                        view.sync_window_size(window);
                    }
                    cx.notify();
                });
            }
        });

    for (slot, entry) in entries.iter().enumerate() {
        let active = active_slot == Some(slot);
        let title = match entry {
            StripEntry::Page { title } | StripEntry::Detached { title } => title.clone(),
        };
        // Everything in the strip is a page or plugin window the host opened,
        // so the window glyph fits both cases.
        let glyph = "window";
        let ink = if active {
            theme.item_text
        } else {
            theme.item_subtitle
        };
        let mut tab = Tab::new().label(title);
        if let Some(icon) = crate::ui_icons::icon(glyph, color(ink)) {
            tab = tab.prefix(icon.with_size(px(12.0)));
        }
        bar = bar.child(tab);
    }
    div().h(px(PAGE_STRIP_HEIGHT)).overflow_hidden().child(bar)
}

/// The input area a plugin page owns.
///
/// Deliberately separate from the launcher's search box: one box cannot be both
/// a search field and a JSON editor without making "what am I typing into"
/// One plugin: name and state on top, permissions underneath.
///
/// Permissions are listed with their risk because "what can this thing do to my
/// machine" is the question the page exists to answer.
fn plugin_row(
    info: &flint_host::PluginInfo,
    permanent: &[flint_protocol::Capability],
    selected: bool,
    theme: Theme,
    new_version: Option<String>,
    busy: bool,
    cx: &mut Context<LauncherView>,
) -> gpui::Div {
    let state = match &info.state {
        flint_host::PluginState::Enabled => ("已启用", theme.accent),
        flint_host::PluginState::Disabled => ("已禁用", theme.hint_text),
        flint_host::PluginState::Failed(_) => ("加载失败", theme.accent),
    };

    let permissions = if info.capabilities.is_empty() {
        "无权限".to_string()
    } else {
        info.capabilities
            .iter()
            .map(|capability| {
                // A permission the user said "always allow" to is worth showing
                // as such: it is the difference between "will ask" and "will not".
                let always = permanent.contains(capability);
                format!(
                    "{} ({:?}{})",
                    capability.as_str(),
                    capability.risk(),
                    if always { ", 永久" } else { "" }
                )
            })
            .collect::<Vec<_>>()
            .join(" · ")
    };
    // A plugin that failed to load says why: "加载失败" alone leaves the user
    // with a row that looks on but is useless and no way to act on it.
    let subtitle = match &info.state {
        flint_host::PluginState::Failed(reason) if !reason.is_empty() => {
            format!("加载失败：{reason} · {permissions}")
        }
        _ => permissions,
    };

    // The main area is the toggle target; the action buttons sit beside it so
    // a click on "移除" cannot also toggle the plugin it is acting on.
    let toggle_id = info.id.clone();
    let remove_id = info.id.clone();
    let update_id = info.id.clone();
    let installing = new_version.is_some() && busy;
    let mut actions = div().flex().items_center().gap_2();
    if new_version.is_some() {
        // An update is the more urgent action, so it gets its own button:
        // the keyboard already prefers it, and a row that only answers to
        // Enter hides that from pointer users.
        actions = actions.child(
            div()
                .flex()
                .items_center()
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(6.0))
                .cursor_pointer()
                .text_size(px(11.0))
                .text_color(color(theme.accent))
                .hover(move |style| style.bg(color(theme.item_selected_bg)))
                .child(if installing { "更新中…" } else { "更新" }.to_string())
                .on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(move |view: &mut LauncherView, _event, window, cx| {
                        view.request_update(&update_id);
                        view.sync_window_size(window);
                        cx.notify();
                    }),
                ),
        );
    }
    actions = actions.child(
        // Removal. Destructive but explicit: a plugin the user wants gone
        // must be removable from the page that lists it, not only from the
        // CLI.
        div()
            .flex()
            .items_center()
            .px(px(8.0))
            .py(px(2.0))
            .rounded(px(6.0))
            .cursor_pointer()
            .text_size(px(11.0))
            .text_color(color(theme.accent))
            .hover(move |style| style.bg(color(theme.item_selected_bg)))
            .child("移除".to_string())
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(move |view: &mut LauncherView, _event, window, cx| {
                    view.remove_plugin(&remove_id);
                    view.sync_window_size(window);
                    cx.notify();
                }),
            ),
    );
    div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .h(px(PLUGIN_ROW_HEIGHT))
        .px(px(INPUT_PADDING_X))
        .when(selected, |el| el.bg(color(theme.item_selected_bg)))
        .when(!selected, |el| {
            el.hover(move |style| style.bg(color(theme.item_selected_bg)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        // The whole main area toggles: pointer users get the same
                        // action as arrows + Enter.
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut LauncherView, _event, window, cx| {
                                view.toggle_plugin(&toggle_id);
                                view.sync_window_size(window);
                                cx.notify();
                            }),
                        )
                        .when_some(
                            crate::ui_icons::icon("plugin", color(theme.item_text)),
                            |el, icon| el.child(icon.with_size(px(16.0))),
                        )
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(color(if selected {
                                    theme.item_selected_text
                                } else {
                                    theme.item_text
                                }))
                                .child(if let Some(new_ver) = &new_version {
                                    format!("{}  {} → {}", info.name, info.version, new_ver)
                                        .to_string()
                                } else {
                                    format!("{}  {}", info.name, info.version).to_string()
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(color(state.1))
                                .child(state.0.to_string()),
                        ),
                )
                .child(actions),
        )
        .child(
            div()
                .text_size(px(10.5))
                .text_color(color(theme.item_subtitle))
                .child(subtitle.to_string()),
        )
}

/// Merge installed plugins with the registry index into one filtered list.
///
/// Installed plugins come first: what is on the machine is what the user
/// came to manage. Registry entries that are already installed are not
/// repeated in the second group.
fn merge_plugin_rows(
    installed: &[flint_host::PluginInfo],
    registry: Option<&flint_host::registry::Index>,
    filter: &str,
) -> Vec<PluginListRow> {
    let filter = filter.trim().to_lowercase();
    let matches = |text: &str| filter.is_empty() || text.to_lowercase().contains(&filter);

    let installed_rows: Vec<PluginListRow> = installed
        .iter()
        .filter(|info| matches(&info.name) || matches(&info.id) || matches(&info.description))
        .cloned()
        .map(PluginListRow::Installed)
        .collect();

    let installed_ids: std::collections::HashSet<&str> =
        installed.iter().map(|info| info.id.as_str()).collect();
    let mut available: Vec<flint_host::registry::Entry> = registry
        .map(|index| {
            index
                .entries
                .iter()
                .filter(|entry| !installed_ids.contains(entry.id.as_str()))
                .filter(|entry| entry.matches(&filter))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    available.sort_by(|a, b| a.name.cmp(&b.name));

    let mut rows = Vec::new();
    if !installed_rows.is_empty() {
        rows.push(PluginListRow::Header("已安装"));
        rows.extend(installed_rows);
    }
    if !available.is_empty() {
        rows.push(PluginListRow::Header("可安装"));
        rows.extend(available.into_iter().map(PluginListRow::Available));
    }
    rows
}

/// A row's height in the plugin manager.
fn plugin_row_height(row: &PluginListRow) -> f32 {
    match row {
        PluginListRow::Header(_) => SECTION_HEADER_HEIGHT,
        _ => PLUGIN_ROW_HEIGHT,
    }
}

/// The selectable (non-header) row at `selection`.
fn plugin_row_at(rows: &[PluginListRow], selection: usize) -> Option<&PluginListRow> {
    rows.iter()
        .filter(|row| !matches!(row, PluginListRow::Header(_)))
        .nth(selection)
}

/// How many selectable rows the list has.
fn plugin_selectable_count(rows: &[PluginListRow]) -> usize {
    rows.iter()
        .filter(|row| !matches!(row, PluginListRow::Header(_)))
        .count()
}

/// The visible slice of the plugin list, scrolled so the selected row stays in
/// view. Pure, so the window height and the renderer agree on the same rows.
fn plugin_window(rows: &[PluginListRow], selection: usize, scroll: usize) -> (usize, usize) {
    if rows.is_empty() {
        return (0, 0);
    }
    // Map the selection (a selectable-row index) to its row index, headers
    // included.
    let mut sel_row = rows.len() - 1;
    let mut seen = 0;
    for (index, row) in rows.iter().enumerate() {
        if matches!(row, PluginListRow::Header(_)) {
            continue;
        }
        if seen == selection {
            sel_row = index;
            break;
        }
        seen += 1;
    }
    let mut start = scroll.min(rows.len() - 1);
    if sel_row < start {
        start = sel_row;
        // Keep the group header above the selected row visible with it: a
        // row scrolled in alone loses the label that says what group it is.
        if start > 0 && matches!(rows[start - 1], PluginListRow::Header(_)) {
            start -= 1;
        }
    }
    if sel_row >= start + MAX_PLUGIN_VISIBLE_ROWS {
        start = sel_row + 1 - MAX_PLUGIN_VISIBLE_ROWS;
    }
    start = start.min(rows.len().saturating_sub(MAX_PLUGIN_VISIBLE_ROWS));
    let end = (start + MAX_PLUGIN_VISIBLE_ROWS).min(rows.len());
    (start, end)
}

/// A registry plugin that is not installed yet: name, summary and an install
/// action. Unsupported platforms are listed but cannot be installed.
fn available_plugin_row(
    entry: &flint_host::registry::Entry,
    selected: bool,
    installing: bool,
    theme: Theme,
    cx: &mut Context<LauncherView>,
) -> gpui::Div {
    let supported = entry.asset_for(flint_platform::platform_key()).is_some();
    let action_label = if installing {
        "安装中…"
    } else if supported {
        "安装"
    } else {
        "不支持此平台"
    };
    let action_color = if supported || installing {
        theme.accent
    } else {
        theme.hint_text
    };
    let entry_for_main = entry.clone();
    let entry_for_button = entry.clone();
    div()
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.0))
        .h(px(PLUGIN_ROW_HEIGHT))
        .px(px(INPUT_PADDING_X))
        .when(selected, |el| el.bg(color(theme.item_selected_bg)))
        .when(!selected, |el| {
            el.hover(move |style| style.bg(color(theme.item_selected_bg)))
        })
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut LauncherView, _event, window, cx| {
                                view.prompt_install(entry_for_main.clone(), false);
                                view.sync_window_size(window);
                                cx.notify();
                            }),
                        )
                        .when_some(
                            crate::ui_icons::icon("plugin", color(theme.item_text)),
                            |el, icon| el.child(icon.with_size(px(16.0))),
                        )
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(color(if selected {
                                    theme.item_selected_text
                                } else {
                                    theme.item_text
                                }))
                                .child(format!("{}  {}", entry.name, entry.version)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .text_size(px(11.0))
                        .text_color(color(action_color))
                        .hover(move |style| style.bg(color(theme.item_selected_bg)))
                        .child(action_label.to_string())
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |view: &mut LauncherView, _event, window, cx| {
                                view.prompt_install(entry_for_button.clone(), false);
                                view.sync_window_size(window);
                                cx.notify();
                            }),
                        ),
                ),
        )
        .child(
            div()
                .text_size(px(10.5))
                .text_color(color(theme.item_subtitle))
                .child(entry.summary.clone()),
        )
}

/// One line of feedback for an action that did not happen.
fn notice_row(message: &str, theme: Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .h(px(NOTICE_HEIGHT))
        .px(px(INPUT_PADDING_X))
        .text_size(px(11.5))
        .text_color(color(theme.accent))
        .child(message.to_string().to_string())
}

/// A font row's value with a step button on each side. The buttons stop their
/// own click: the row's click is "one step up", and a click on minus must not
/// count as one.
fn font_stepper(
    index: usize,
    value: String,
    view: WeakEntity<LauncherView>,
    theme: Theme,
    selected: bool,
) -> impl IntoElement {
    let step = |up: bool, glyph: IconName, label: &'static str| {
        let view = view.clone();
        Button::new(format!(
            "font-step-{index}-{}",
            if up { "up" } else { "down" }
        ))
        .ghost()
        .with_size(px(18.0))
        .icon(glyph)
        .accessibility_label(label)
        .tooltip(label)
        .on_click(move |_event, _window, cx| {
            cx.stop_propagation();
            view.update(cx, |view, cx| {
                view.step_font_size(index, up, cx);
                cx.notify();
            })
            .ok();
        })
    };
    div()
        .flex_none()
        .flex()
        .items_center()
        .gap(px(2.0))
        .child(step(false, IconName::Minus, "减小字号"))
        .child(
            div()
                // One fixed box for the number so it sits in the middle of
                // the two buttons whatever its width (12 vs 16.5).
                .w(px(46.0))
                .text_size(px(12.0))
                .text_center()
                .text_color(color(if selected {
                    theme.accent
                } else {
                    theme.item_subtitle
                }))
                .child(value),
        )
        .child(step(true, IconName::Plus, "增大字号"))
}

/// One plugin-shortcut row, snapshotted for the kit List.
struct HotkeyListRow {
    title: String,
    subtitle: String,
    value: String,
    error: bool,
    has_chord: bool,
}

/// The plugin-shortcut sub-page as a gpui-kit List (P1). Hover, selection and
/// scrolling come from the component; chord capture and the modal keys stay in
/// `on_hotkey_panel_key`.
struct HotkeyListDelegate {
    view: WeakEntity<LauncherView>,
    selected: Option<gpui_component::IndexPath>,
    rows: Vec<HotkeyListRow>,
    theme: Theme,
}

impl HotkeyListDelegate {
    pub fn new(
        view: WeakEntity<LauncherView>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    rows: Vec::new(),
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view and return the selected row path.
    pub fn refresh(&mut self, view: &LauncherView) -> Option<gpui_component::IndexPath> {
        self.theme = view.state.theme();
        let records = view.plugin_hotkeys.records();
        self.rows = records
            .iter()
            .map(|record| {
                let title = if record.title.is_empty() {
                    record.action.clone()
                } else {
                    record.title.clone()
                };
                let plugin_name = view
                    .engine
                    .registry()
                    .get(&record.plugin)
                    .map(|provider| provider.display_name().to_string())
                    .unwrap_or_else(|| record.plugin.clone());
                let (value, error, has_chord) = if let Some(error) = &record.error {
                    (error.clone(), true, false)
                } else {
                    match record
                        .key
                        .as_deref()
                        .and_then(|raw| raw.parse::<flint_config::Chord>().ok())
                        .map(|chord| chord.display())
                    {
                        Some(chord) => (
                            format!("{} · {}", chord, record.source.label()),
                            false,
                            true,
                        ),
                        None => ("未启用".to_string(), false, false),
                    }
                };
                HotkeyListRow {
                    title,
                    subtitle: format!("{plugin_name} · {}", record.action),
                    value,
                    error,
                    has_chord,
                }
            })
            .collect();
        let selected = view
            .hotkey_panel
            .as_ref()
            .map(|panel| panel.selected)
            .unwrap_or(0);
        self.selected = self.position_of(selected);
        self.selected
    }

    fn position_of(&self, index: usize) -> Option<gpui_component::IndexPath> {
        (index < self.rows.len()).then(|| gpui_component::IndexPath::new(index))
    }
}

impl ListDelegate for HotkeyListDelegate {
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
        let row = self.rows.get(ix.row)?;
        let theme = self.theme;
        let selected = self.selected == Some(ix);
        let value_color = if row.error || (row.has_chord && selected) {
            theme.accent
        } else {
            theme.item_subtitle
        };
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(color(if selected {
                                theme.item_selected_text
                            } else {
                                theme.item_text
                            }))
                            .text_ellipsis()
                            .child(row.title.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(color(theme.hint_text))
                            .text_ellipsis()
                            .child(row.subtitle.clone()),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(320.0))
                    .overflow_hidden()
                    .text_size(px(12.0))
                    .text_color(color(value_color))
                    .text_ellipsis()
                    .child(row.value.clone()),
            );
        Some(
            ListItem::new(format!("hotkey-{}", ix.row))
                .min_w(px(0.0))
                .h(px(ROW_HEIGHT))
                .px(px(INPUT_PADDING_X))
                .py(px(0.0))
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
            .child("还没有插件注册快捷键".to_string())
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        let Some(ix) = self.selected else {
            return;
        };
        let index = ix.row;
        let view = self.view.clone();
        // Deferred: this runs inside the List's click handling, and updating
        // the launcher there would re-render mid-event.
        window.defer(cx, move |window, cx| {
            view.update(cx, |view, cx| {
                if let Some(panel) = view.hotkey_panel.as_mut() {
                    panel.selected = index;
                }
                view.sync_window_size(window);
                cx.notify();
            })
            .ok();
        });
    }
}

/// The quarantine list as a gpui-kit List. Clicking a row restores it; Delete
/// (handled in `on_quarantine_key`) purges after a second-press confirmation.
struct QuarantineDelegate {
    view: WeakEntity<LauncherView>,
    selected: Option<gpui_component::IndexPath>,
    rows: Vec<flint_host::quarantine::Quarantined>,
    theme: Theme,
}

impl QuarantineDelegate {
    pub fn new(
        view: WeakEntity<LauncherView>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    rows: Vec::new(),
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    pub fn refresh(&mut self, view: &LauncherView) -> Option<gpui_component::IndexPath> {
        self.theme = view.state.theme();
        self.rows = view.quarantine_entries.clone();
        let selected = view
            .quarantine_panel
            .as_ref()
            .map(|panel| panel.selected)
            .unwrap_or(0);
        self.selected =
            (selected < self.rows.len()).then(|| gpui_component::IndexPath::new(selected));
        self.selected
    }
}

impl ListDelegate for QuarantineDelegate {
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
        let row = self.rows.get(ix.row)?;
        let theme = self.theme;
        let selected = self.selected == Some(ix);
        let name = quarantine_name(row);
        let parent = row
            .original
            .parent()
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        let value = format!(
            "{} · {}",
            human_size(row.bytes),
            crate::recents::relative_time(row.quarantined_at as i64 * 1000, now_ms())
        );
        let index = ix.row;
        let view = self.view.clone();
        let icon = div()
            .flex_none()
            .w(px(UI_ICON_SIZE))
            .h(px(UI_ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .when_some(
                crate::ui_icons::icon("archive", color(theme.item_text)),
                |el, icon| el.child(icon.with_size(px(UI_ICON_SIZE))),
            );
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .text_color(color(if selected {
                                theme.item_selected_text
                            } else {
                                theme.item_text
                            }))
                            .text_ellipsis()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(color(theme.hint_text))
                            .text_ellipsis()
                            .child(parent),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .max_w(px(200.0))
                    .overflow_hidden()
                    .text_size(px(12.0))
                    .text_color(color(if selected {
                        theme.accent
                    } else {
                        theme.item_subtitle
                    }))
                    .text_ellipsis()
                    .child(value),
            );
        Some(
            ListItem::new(format!("quarantine-{}", index))
                .min_w(px(0.0))
                .h(px(ROW_HEIGHT))
                .px(px(INPUT_PADDING_X))
                .py(px(0.0))
                .when(selected, |el| el.bg(color(theme.item_selected_bg)))
                .on_click(move |_event, _window, cx| {
                    view.update(cx, |view, cx| view.restore_quarantine(index, cx))
                        .ok();
                })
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
            .child("隔离区是空的".to_string())
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    /// Enter on the selected row restores it (the same as a click).
    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        let Some(ix) = self.selected else {
            return;
        };
        let index = ix.row;
        let view = self.view.clone();
        window.defer(cx, move |window, cx| {
            view.update(cx, |view, cx| {
                view.restore_quarantine(index, cx);
                view.sync_window_size(window);
                cx.notify();
            })
            .ok();
        });
    }
}

/// The file name an entry shows: the original basename, or its id if the
/// original path had none.
fn quarantine_name(entry: &flint_host::quarantine::Quarantined) -> String {
    entry
        .original
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| entry.id.clone())
}

/// A byte count in the shortest human unit: "512 B", "3.4 MB", "1.2 GB".
fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

/// One row of the window switcher, snapshotted for the kit List.
struct SwitcherRow {
    title: String,
    plugin: bool,
    /// Strip slot; `None` is home.
    slot: Option<usize>,
}

/// The window switcher as a gpui-kit List (P1). It is small and modal, so the
/// keyboard handling stays in `on_key`; the kit owns row hover/selection.
struct SwitcherDelegate {
    view: WeakEntity<LauncherView>,
    selection: std::rc::Rc<std::cell::Cell<Option<usize>>>,
    selected: Option<gpui_component::IndexPath>,
    rows: Vec<SwitcherRow>,
    theme: Theme,
}

impl SwitcherDelegate {
    pub fn new(
        view: WeakEntity<LauncherView>,
        selection: std::rc::Rc<std::cell::Cell<Option<usize>>>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selection,
                    selected: None,
                    rows: Vec::new(),
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view and return the selected row path.
    pub fn refresh(&mut self, view: &LauncherView) -> Option<gpui_component::IndexPath> {
        let home = view
            .state
            .pages
            .pages()
            .first()
            .map(|page| page.title.clone())
            .unwrap_or_else(|| "首页".to_string());
        self.rows = std::iter::once(SwitcherRow {
            title: home,
            plugin: false,
            slot: None,
        })
        .chain(
            view.strip_entries()
                .into_iter()
                .enumerate()
                .map(|(slot, entry)| match entry {
                    StripEntry::Page { title } => SwitcherRow {
                        title,
                        plugin: false,
                        slot: Some(slot),
                    },
                    StripEntry::Detached { title } => SwitcherRow {
                        title,
                        plugin: true,
                        slot: Some(slot),
                    },
                }),
        )
        .collect();
        self.theme = view.state.theme();
        let selected = self
            .selection
            .get()
            .or(view.state.switcher)
            .unwrap_or(0)
            .min(self.rows.len().saturating_sub(1));
        self.selected = (!self.rows.is_empty()).then(|| gpui_component::IndexPath::new(selected));
        self.selected
    }
}

impl ListDelegate for SwitcherDelegate {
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
        let row = self.rows.get(ix.row)?;
        let theme = self.theme;
        let selected = self.selected == Some(ix);
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .text_size(px(13.5))
                    .text_color(color(if selected {
                        theme.item_selected_text
                    } else {
                        theme.item_text
                    }))
                    .text_ellipsis()
                    .child(row.title.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_size(px(10.5))
                    .text_color(color(theme.hint_text))
                    .child(if row.plugin { "插件窗口" } else { "宿主" }.to_string()),
            );
        Some(
            ListItem::new(format!("switcher-{}", ix.row))
                .min_w(px(0.0))
                .h(px(ROW_HEIGHT))
                .px(px(INPUT_PADDING_X))
                .py(px(0.0))
                .child(content),
        )
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
        self.selection.set(ix.map(|ix| ix.row));
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        let Some(ix) = self.selected else {
            return;
        };
        let index = ix.row;
        let view = self.view.clone();
        window.defer(cx, move |window, cx| {
            view.update(cx, |view, cx| {
                let slot = view.switcher_rows().get(index).and_then(|row| row.slot);
                match slot {
                    None => {
                        view.state.activate_page(0);
                        view.refresh_active_page_metadata();
                        view.refresh_idle();
                        view.sync_window_size(window);
                    }
                    Some(slot) => {
                        view.activate_strip_slot(slot, cx);
                        view.refresh_idle();
                        view.sync_window_size(window);
                    }
                }
                view.state.close_switcher();
                cx.notify();
            })
            .ok();
        });
    }
}

/// One settings row snapshot for the kit List. Boolean rows carry a
/// [`SettingToggle`] so the renderer draws a controlled kit `Switch` and, for
/// states that cannot be expressed as plain on/off (e.g. autostart requires
/// approval), a small note beside it.
struct SettingRow {
    label: String,
    value: String,
    glyph: &'static str,
    toggle: Option<SettingToggle>,
}

struct SettingToggle {
    checked: bool,
    note: Option<String>,
    disabled: bool,
}

/// The settings rows as a gpui-kit List (wave 2b). Selection highlight and
/// keyboard navigation come from the component; clicking a row triggers the
/// setting directly - the settings page is "click to toggle", not
/// "select then confirm".
struct SettingsDelegate {
    view: WeakEntity<LauncherView>,
    selected: Option<gpui_component::IndexPath>,
    rows: Vec<SettingRow>,
    theme: Theme,
}

impl SettingsDelegate {
    /// Create the delegate and its state. `ListState::new` needs a
    /// `&mut Window`, which only the view's render path has.
    pub fn new(
        view: WeakEntity<LauncherView>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    rows: Vec::new(),
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view. Called before every render of
    /// the settings page.
    pub fn refresh(&mut self, view: &LauncherView) {
        self.rows = view.settings_rows();
        self.theme = view.state.theme();
        // Sync the kit's selection with the view's stored selection so
        // returning to the page keeps the cursor where it was.
        self.selected = Some(gpui_component::IndexPath::new(
            view.state.settings_selection(),
        ));
    }
}

impl ListDelegate for SettingsDelegate {
    type Item = ListItem;

    fn sections_count(&self, _cx: &App) -> usize {
        1
    }

    fn items_count(&self, _section: usize, _cx: &App) -> usize {
        self.rows.len()
    }

    fn render_item(
        &mut self,
        ix: gpui_component::IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.rows.get(ix.row)?;
        let label = &row.label;
        let value = &row.value;
        let glyph = row.glyph;
        let theme = self.theme;
        let selected = self.selected == Some(ix);
        let index = ix.row;
        let view = self.view.clone();
        // ListItem wraps its children in a block div, which stacks them
        // vertically. One row-direction child keeps the icon, label and value
        // on a single line.
        let icon = div()
            .flex_none()
            .w(px(UI_ICON_SIZE))
            .h(px(UI_ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .when_some(
                crate::ui_icons::icon(glyph, color(theme.item_text)),
                |el, icon| el.child(icon.with_size(px(UI_ICON_SIZE))),
            );
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(12.0))
            .w_full()
            .child(icon)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .text_size(px(13.5))
                    .text_color(color(if selected {
                        theme.item_selected_text
                    } else {
                        theme.item_text
                    }))
                    .child(label.clone()),
            )
            .child(if let Some(toggle) = &row.toggle {
                let weak = view.clone();
                let label = label.clone();
                let mut group = div().flex_none().flex().items_center().gap(px(8.0));
                if let Some(note) = &toggle.note {
                    group = group.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(color(if selected {
                                theme.accent
                            } else {
                                theme.item_subtitle
                            }))
                            .child(note.clone()),
                    );
                }
                group
                    .child(
                        Switch::new(format!("setting-switch-{index}"))
                            .small()
                            .checked(toggle.checked)
                            .disabled(toggle.disabled)
                            .accessibility_label(label)
                            .on_change(move |_next, _window, cx| {
                                // The switch sits inside the row's click
                                // handler; without this a switch click would
                                // toggle the setting twice.
                                cx.stop_propagation();
                                weak.update(cx, |v, cx| {
                                    v.activate_setting(index, cx);
                                    cx.notify();
                                })
                                .ok();
                            }),
                    )
                    .into_any_element()
            } else if is_font_row(index) {
                font_stepper(index, value.clone(), view.clone(), theme, selected).into_any_element()
            } else {
                div()
                    .flex_none()
                    .text_size(px(12.0))
                    .text_color(color(if selected {
                        theme.accent
                    } else {
                        theme.item_subtitle
                    }))
                    .child(value.clone())
                    .into_any_element()
            });
        let item = ListItem::new(format!("setting-{}", index))
            .min_w(px(0.0))
            .h(px(ROW_HEIGHT))
            .px(px(INPUT_PADDING_X))
            .when(selected, |el| el.bg(color(theme.item_selected_bg)))
            // ListItem registers its own hover style (list_hover). Adding a
            // second `.hover` here trips GPUI's "hover style already set"
            // debug assertion the moment the settings page renders.
            .on_click(move |_e, _window, cx| {
                view.update(cx, |v, cx| {
                    v.activate_setting(index, cx);
                    cx.notify();
                })
                .ok();
            })
            .child(content);
        Some(item)
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }

    /// Enter on a selected row triggers the same action as clicking it.
    fn confirm(
        &mut self,
        _secondary: bool,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        if let Some(ix) = self.selected {
            let view = self.view.clone();
            view.update(cx, |v, cx| {
                v.activate_setting(ix.row, cx);
                cx.notify();
            })
            .ok();
        }
    }
}

/// The plugin manager list as a gpui-kit List (wave 3). Two sections:
/// installed plugins first, then what the registry offers. Selection
/// highlight and virtual scrolling come from the component; the row
/// rendering (with toggle/remove/update buttons) comes from the existing
/// `plugin_row` / `available_plugin_row` functions, called through the
/// view so their `cx.listener` callbacks bind to the launcher.
struct PluginManagerDelegate {
    view: WeakEntity<LauncherView>,
    selected: Option<gpui_component::IndexPath>,
    /// Installed plugins, snapshotted from the view.
    installed: Vec<flint_host::PluginInfo>,
    /// Registry entries not yet installed, snapshotted from the view.
    available: Vec<flint_host::registry::Entry>,
    /// Permissions the user said "always allow" to, snapshotted from the gate.
    permanent: Vec<(String, Vec<flint_protocol::Capability>)>,
    theme: Theme,
}

impl PluginManagerDelegate {
    pub fn new(
        view: WeakEntity<LauncherView>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    installed: Vec::new(),
                    available: Vec::new(),
                    permanent: Vec::new(),
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view. Called before every render of
    /// the plugin page.
    pub fn refresh(&mut self, view: &LauncherView) {
        self.installed = view.host.plugins().to_vec();
        self.available = view
            .registry_index
            .as_ref()
            .map(|index| {
                let installed_ids: std::collections::HashSet<&str> =
                    self.installed.iter().map(|info| info.id.as_str()).collect();
                index
                    .entries
                    .iter()
                    .filter(|entry| !installed_ids.contains(entry.id.as_str()))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        self.permanent = view
            .host
            .gate()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .always_all();
        self.theme = view.state.theme();
        self.selected = Some(gpui_component::IndexPath::new(
            view.state.settings_selection(),
        ));
    }
}

impl ListDelegate for PluginManagerDelegate {
    type Item = ListItem;

    fn sections_count(&self, _cx: &App) -> usize {
        2
    }

    fn items_count(&self, section: usize, _cx: &App) -> usize {
        match section {
            0 => self.installed.len(),
            1 => self.available.len(),
            _ => 0,
        }
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let label = match section {
            0 => "已安装",
            _ => "可安装",
        };
        Some(section_header(label.to_string(), self.theme))
    }

    fn render_item(
        &mut self,
        ix: gpui_component::IndexPath,
        _window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let theme = self.theme;
        let selected = self.selected == Some(ix);
        let view = self.view.clone();
        if ix.section == 0 {
            let info = self.installed.get(ix.row)?;
            let permanent: Vec<flint_protocol::Capability> = self
                .permanent
                .iter()
                .find(|(id, _)| *id == info.id)
                .map(|(_, list)| list.clone())
                .unwrap_or_default();
            let new_version = None; // update_available is a view method; the
            // delegate reads the snapshot instead.
            let busy = false;
            let item = ListItem::new(format!("plugin-{}", info.id))
                .flex()
                .flex_col()
                .min_w(px(0.0))
                .child(
                    view.update(cx, |_v, cx| {
                        plugin_row(info, &permanent, selected, theme, new_version, busy, cx)
                    })
                    .ok()?,
                );
            Some(item)
        } else {
            let entry = self.available.get(ix.row)?;
            let installing = false;
            let item = ListItem::new(format!("available-{}", entry.id))
                .flex()
                .flex_col()
                .min_w(px(0.0))
                .child(
                    view.update(cx, |_v, cx| {
                        available_plugin_row(entry, selected, installing, theme, cx)
                    })
                    .ok()?,
                );
            Some(item)
        }
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        self.selected = ix;
    }
}

/// GPUI also delivers key-down events for modifier keys themselves; while a
/// chord is being captured those are not the chord's key half.
fn is_modifier_key(key: &str) -> bool {
    matches!(
        key,
        "shift"
            | "control"
            | "ctrl"
            | "alt"
            | "platform"
            | "cmd"
            | "meta"
            | "super"
            | "fn"
            | "function"
    )
}

/// Turn a captured keystroke into a chord the hotkey layer can register.
///
/// A global shortcut without Command / Control / Option would swallow an
/// ordinary typing key system-wide, so those are refused with a prompt rather
/// than saved. Whether the key itself is registrable is left to
/// `apply_override`, which runs the same translation the registration uses.
fn chord_from_keystroke(keystroke: &Keystroke) -> Result<flint_config::Chord, String> {
    chord_from_parts(
        &keystroke.key,
        flint_config::Modifiers {
            cmd: keystroke.modifiers.platform,
            ctrl: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
        },
    )
}

/// The framework-free half of chord capture, so the rules can be tested
/// without constructing a GPUI keystroke.
fn chord_from_parts(
    key: &str,
    modifiers: flint_config::Modifiers,
) -> Result<flint_config::Chord, String> {
    if !(modifiers.cmd || modifiers.ctrl || modifiers.alt) {
        return Err(if cfg!(target_os = "macos") {
            "请按下带修饰键的组合键（如 ⌘⌥V）".to_string()
        } else {
            "请按下带修饰键的组合键（如 Ctrl+Alt+V）".to_string()
        });
    }
    Ok(flint_config::Chord {
        modifiers,
        key: key.to_ascii_lowercase(),
    })
}

/// A plugin group header. Deliberately small and quiet: it marks where one
/// plugin's results begin without competing with the results themselves.
fn section_header(label: String, theme: Theme) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .h(px(SECTION_HEADER_HEIGHT))
        .px(px(18.0))
        .text_size(px(10.5))
        .text_color(color(theme.hint_text))
        .child(label.to_string())
}

/// The second-level pane: a plugin's `Detail` rendered as data.
///
/// The plugin supplies title, fields and actions; everything about how that
/// looks is decided here, which is what keeps a plugin from breaking the
/// launcher's visual language.
/// Takes the detail by value: under Rust 2024's `impl Trait` lifetime rules a
/// borrowed parameter would tie the returned element to a temporary.
/// A file preview for the detail pane: an image, the first lines of a text
/// file, or nothing. Built once per path and cached; render never reads disk.
#[derive(Clone)]
enum DetailPreview {
    /// An image, with a caption like "1024 × 768 · PNG" when the dimensions
    /// could be read from its header.
    Image {
        source: ImageSource,
        caption: Option<String>,
    },
    Text(String),
    Empty,
}

/// How many lines of a text file the detail pane shows. Enough to see the shape
/// of a source file or config without turning the pane into a viewer.
const DETAIL_TEXT_LINES: usize = 40;

fn detail_pane(
    detail: flint_protocol::Detail,
    icon: Option<Arc<Image>>,
    preview: DetailPreview,
    theme: Theme,
) -> impl IntoElement {
    let mut fields = DescriptionList::vertical()
        .columns(1)
        .bordered(false)
        .with_size(gpui_component::Size::Large);
    for field in &detail.fields {
        fields = fields.item(
            DescriptionText::AnyElement(
                div()
                    .text_size(px(10.5))
                    .text_color(color(theme.hint_text))
                    .child(field.label.clone())
                    .into_any_element(),
            ),
            DescriptionText::AnyElement(
                div()
                    .text_size(px(12.5))
                    .text_color(color(theme.item_text))
                    .text_ellipsis()
                    .child(field.value.clone())
                    .into_any_element(),
            ),
            1,
        );
    }
    let fields = div().mt(px(18.0)).child(fields);

    div()
        .flex()
        .flex_col()
        .flex_none()
        .w(px(DETAIL_WIDTH))
        .h_full()
        .px(px(20.0))
        .py(px(18.0))
        .border_l_1()
        .border_color(color(theme.separator))
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .flex_none()
                        .w(px(44.0))
                        .h(px(44.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when_some(icon, |el, image| {
                            el.child(img(image).w(px(44.0)).h(px(44.0)))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .overflow_hidden()
                        .child(
                            div()
                                .text_size(px(15.0))
                                .text_color(color(theme.item_selected_text))
                                .text_ellipsis()
                                .child(detail.title.clone().to_string()),
                        )
                        .when_some(detail.subtitle.clone(), |el, subtitle| {
                            el.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(color(theme.item_subtitle))
                                    .text_ellipsis()
                                    .child(subtitle.to_string()),
                            )
                        }),
                ),
        )
        .child(fields)
        .child(preview_block(preview, theme))
}

/// Draw a [`DetailPreview`] under the fields: an image, or a few lines of text.
fn preview_block(preview: DetailPreview, theme: Theme) -> gpui::Div {
    match preview {
        DetailPreview::Empty => div(),
        DetailPreview::Image { source, caption } => div()
            .mt(px(14.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(4.0))
            .child(img(source).max_w(px(DETAIL_WIDTH - 40.0)).max_h(px(220.0)))
            .when_some(caption, |el, caption| {
                el.child(
                    div()
                        .text_size(px(10.5))
                        .text_color(color(theme.hint_text))
                        .child(caption),
                )
            }),
        DetailPreview::Text(text) => {
            let mut column = div().mt(px(14.0)).flex().flex_col().gap(px(1.0)).child(
                div()
                    .text_size(px(10.5))
                    .text_color(color(theme.hint_text))
                    .child("预览"),
            );
            for line in text.lines().take(DETAIL_TEXT_LINES) {
                column = column.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.item_text))
                        .child(line.to_string()),
                );
            }
            column
        }
    }
}

/// Build the preview for a file: an image for the usual image types, the first
/// lines for text-ish files, nothing otherwise. Reads are bounded and happen
/// once per opened detail (cached by the caller).
fn build_detail_preview(path: &std::path::Path) -> DetailPreview {
    const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff"];
    const TEXT_EXT: &[&str] = &[
        "txt", "md", "markdown", "rs", "toml", "json", "yaml", "yml", "py", "js", "ts", "tsx",
        "jsx", "sh", "bash", "zsh", "html", "htm", "css", "c", "h", "cpp", "hpp", "go", "java",
        "kt", "swift", "rb", "php", "sql", "csv", "log", "ini", "cfg", "conf", "xml",
    ];
    let Ok(metadata) = std::fs::metadata(path) else {
        return DetailPreview::Empty;
    };
    if !metadata.is_file() {
        return DetailPreview::Empty;
    }
    let extension = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .unwrap_or_default();

    if IMAGE_EXT.contains(&extension.as_str()) {
        if metadata.len() > 16 * 1024 * 1024 {
            return DetailPreview::Empty;
        }
        return match std::fs::read(path) {
            Ok(bytes) => match crate::icons::image_from_png(&bytes) {
                Some(source) => {
                    let caption = image::image_dimensions(path).ok().map(|(width, height)| {
                        format!("{width} × {height} · {}", extension.to_ascii_uppercase())
                    });
                    DetailPreview::Image { source, caption }
                }
                None => DetailPreview::Empty,
            },
            Err(_) => DetailPreview::Empty,
        };
    }

    // Text: only for known text and small unknowns, and only if the head has
    // no NUL bytes (a binary sniff).
    let known_text = TEXT_EXT.contains(&extension.as_str());
    if metadata.len() > 256 * 1024 || (!known_text && metadata.len() > 64 * 1024) {
        return DetailPreview::Empty;
    }
    let Ok(bytes) = std::fs::read(path) else {
        return DetailPreview::Empty;
    };
    let head = &bytes[..bytes.len().min(4096)];
    if head.iter().take(512).any(|byte| *byte == 0) {
        return DetailPreview::Empty;
    }
    let text = String::from_utf8_lossy(head);
    let preview: String = text
        .lines()
        .take(DETAIL_TEXT_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    if preview.trim().is_empty() {
        DetailPreview::Empty
    } else {
        DetailPreview::Text(preview)
    }
}

impl LauncherView {
    /// Refresh the cached preview when the open detail's path changes, so
    /// render never touches disk.
    fn ensure_detail_preview(&mut self) {
        let path = self
            .state
            .detail
            .as_ref()
            .and_then(|detail| detail.path.clone());
        let Some(path) = path else {
            self.detail_preview = None;
            return;
        };
        if self
            .detail_preview
            .as_ref()
            .is_some_and(|(cached, _)| *cached == path)
        {
            return;
        }
        let preview = build_detail_preview(std::path::Path::new(&path));
        self.detail_preview = Some((path, preview));
    }

    /// Is the list currently showing the idle recents rather than results?
    fn showing_recents(&self) -> bool {
        self.state.is_home() && self.state.input.trim().is_empty() && !self.state.results.is_empty()
    }

    /// The words the query is actually asking for: scope keyword and
    /// `kind:` / `path:` filters removed, so they are not lit up in results.
    fn highlight_terms(&self) -> Vec<String> {
        let text = match &self.scope {
            Some(scope) => scope.text.as_str(),
            None => self.state.input.as_str(),
        };
        crate::highlight::terms(text)
    }

    /// Snapshot the result rows into sections for the kit List.
    fn launcher_sections(&self) -> Vec<LauncherSection> {
        let showing_recents = self.showing_recents();
        // Recents are not answers to anything, so there is nothing to mark.
        let terms = if showing_recents {
            Vec::new()
        } else {
            self.highlight_terms()
        };
        launcher_section_groups(&self.state.results, self.source_count, showing_recents)
            .into_iter()
            .map(|(header_source, indices)| LauncherSection {
                header: header_source.map(|source| {
                    if showing_recents {
                        if source == HISTORY_SOURCE {
                            "最近搜索".to_string()
                        } else {
                            "最近".to_string()
                        }
                    } else {
                        self.source_label(source)
                    }
                }),
                rows: indices
                    .into_iter()
                    .map(|index| {
                        let item = &self.state.results[index];
                        let subtitle = item.subtitle.clone();
                        let opens_window = item
                            .primary_action()
                            .is_some_and(|action| action.kind == ActionKind::OpenWindow);
                        let already_open = opens_window
                            && item.source.as_deref().is_some_and(|source| {
                                self.detached.iter().any(|window| {
                                    window.source == source
                                        && window.alive.load(std::sync::atomic::Ordering::Relaxed)
                                })
                            });
                        let subtitle = if already_open {
                            Some(match subtitle {
                                Some(text) if !text.trim().is_empty() => {
                                    format!("{text} · 已打开")
                                }
                                _ => "已打开".to_string(),
                            })
                        } else {
                            subtitle
                        };
                        LauncherRow {
                            index,
                            title_hits: crate::highlight::ranges(&item.title, &terms),
                            title: item.title.clone(),
                            subtitle_hits: subtitle
                                .as_deref()
                                .map(|text| crate::highlight::ranges(text, &terms))
                                .unwrap_or_default(),
                            subtitle,
                            caption: launcher_caption(item),
                            icon: self.row_icons.get(index).cloned().flatten(),
                        }
                    })
                    .collect(),
            })
            .collect()
    }

    /// Fill the list with recent pages, or empty it.
    ///
    /// Only on home: a page with an empty input shows its own content, not the
    /// launcher's recents.
    fn refresh_idle(&mut self) {
        // The list is about to be rebuilt from recents, not from a query: an
        // answer still in flight belongs to text that is no longer here.
        self.state.invalidate();
        if self.state.is_home() && self.state.input.trim().is_empty() {
            let mut results = self.recent_items();
            // Pages first, then freshly searched queries: "what I opened" is a
            // stronger cue than "what I typed", but both beat a blank box.
            results.extend(self.history_items());
            self.state.results = results;
            // Distinct sources decide whether section headers are drawn: pages
            // and past queries each open their own labelled run ("最近" /
            // "最近搜索"). One source stays a single headerless section.
            self.source_count = self
                .state
                .results
                .iter()
                .filter_map(|item| item.source.as_deref())
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                .max(1);
        } else {
            self.state.results.clear();
            self.source_count = 0;
        }
        self.state.selected = 0;
        self.launcher_scroll_to_top = true;
        // The list was just rebuilt (or emptied), so the icon table has to be
        // rebuilt with it. Skipping this left `row_icons` holding the previous
        // query's icons: idle rows drew a stale app icon, and the freshly
        // returned-home list showed blanks.
        self.refresh_icons();
    }

    /// Open a page and record it in recents.
    ///
    /// Every entry point goes through here - search, ⌘, and the idle list -
    /// so "recently opened" means the same thing however the page was reached.
    fn open_page(&mut self, body: crate::page::PageBody) {
        if !self.state.open_host_page(body.clone()) {
            self.notify(format!(
                "最多 {} 个窗口，先关掉一个",
                crate::page::MAX_PAGES
            ));
            return;
        }
        self.forget_page_feedback();
        self.recents.record(body.clone(), now_ms());
        if body == crate::page::PageBody::Settings {
            self.autostart = flint_platform::autostart::state();
        }
        self.save_pages();
    }

    /// Every strip entry, in display order: host pages, then plugin windows
    /// living in the shared workspace tabs.
    fn strip_entries(&self) -> Vec<StripEntry> {
        let mut entries: Vec<StripEntry> = self
            .state
            .strip_pages()
            .iter()
            .map(|page| StripEntry::Page {
                title: page.title.clone(),
            })
            .collect();
        entries.extend(self.detached.iter().map(|window| StripEntry::Detached {
            title: window.title.clone(),
        }));
        entries
    }

    /// The switcher's rows, matching what `SwitcherDelegate::refresh` builds.
    fn switcher_rows(&self) -> Vec<SwitcherRow> {
        let home = self
            .state
            .pages
            .pages()
            .first()
            .map(|page| page.title.clone())
            .unwrap_or_else(|| "首页".to_string());
        std::iter::once(SwitcherRow {
            title: home,
            plugin: false,
            slot: None,
        })
        .chain(
            self.strip_entries()
                .into_iter()
                .enumerate()
                .map(|(slot, entry)| match entry {
                    StripEntry::Page { title } => SwitcherRow {
                        title,
                        plugin: false,
                        slot: Some(slot),
                    },
                    StripEntry::Detached { title } => SwitcherRow {
                        title,
                        plugin: true,
                        slot: Some(slot),
                    },
                }),
        )
        .collect()
    }

    /// Refresh page metadata that is read from the OS rather than per render.
    /// Called whenever a page becomes active (the autostart row's label asks
    /// the OS, which is a process spawn on macOS).
    fn refresh_active_page_metadata(&mut self) {
        if self.state.active_body() == &crate::page::PageBody::Settings {
            self.autostart = flint_platform::autostart::state();
            // The 隔离区 row's count is read from disk: refresh it when the
            // settings page becomes active so a deletion elsewhere shows up.
            if self.quarantine_panel.is_none() {
                self.reload_quarantine();
            }
        }
    }

    /// Switch to a strip slot, whichever kind of window it holds.
    fn activate_strip_slot(&mut self, slot: usize, cx: &mut Context<Self>) -> bool {
        let pages = self.state.strip_pages().len();
        if slot < pages {
            // +1: the strip excludes home, which is always index 0.
            let activated = self.state.activate_page(slot + 1);
            if activated {
                self.refresh_active_page_metadata();
            }
            return activated;
        }
        let Some(window) = self.detached.get(slot - pages) else {
            return false;
        };
        // Focusing a plugin tab is a window operation, not a page one: the
        // launcher does not own its content. The registry routes the request to
        // the shared workspace.
        crate::plugin_windows::focus_window_id(window.window);
        cx.notify();
        true
    }

    /// Close one switcher row: 0 is home (not closable), the rest map to
    /// strip entries in order.
    fn close_switcher_row(&mut self, row: usize) {
        if row == 0 {
            self.notify("首页不能关闭");
            return;
        }
        let slot = row - 1;
        let pages = self.state.strip_pages().len();
        if slot < pages {
            // Page indices include home at 0, so row == page index.
            self.close_page_at(row);
            return;
        }
        let index = slot - pages;
        if let Some(window) = self.detached.get(index) {
            let id = window.window;
            crate::plugin_windows::close_window_id(id);
        }
        if index < self.detached.len() {
            self.detached.remove(index);
        }
        self.save_pages();
    }

    /// Close every strip entry except `keep` (a switcher row; 0 means keep all
    /// plugin windows and close every host page).
    fn close_other_switcher_rows(&mut self, keep: usize) {
        let pages = self.state.strip_pages().len();
        // Detached first, from the end, so their row math stays simple.
        let mut detached_to_close: Vec<u64> = self
            .detached
            .iter()
            .enumerate()
            .filter_map(|(index, window)| {
                let row = 1 + pages + index;
                (row != keep).then_some(window.window)
            })
            .collect();
        for id in detached_to_close.drain(..) {
            crate::plugin_windows::close_window_id(id);
            if let Some(index) = self.detached.iter().position(|window| window.window == id) {
                self.detached.remove(index);
            }
        }
        for row in (1..=pages).rev() {
            if row != keep {
                self.close_page_at(row);
            }
        }
        self.save_pages();
    }

    /// Forget plugin tabs that have closed.
    fn prune_detached(&mut self) -> bool {
        let before = self.detached.len();
        self.detached
            .retain(|window| window.alive.load(std::sync::atomic::Ordering::Relaxed));
        self.detached.len() != before
    }

    /// Queue a plugin window tab in the shared workspace, or focus the tab
    /// already open.
    ///
    /// Shared by the launcher's item list and by hotkey presses, so "open"
    /// means the same thing however it was asked for. The tab is opened on the
    /// next controller tick: opening from an event callback spawns a task that
    /// never runs in this gpui build.
    fn open_detached_request(
        &mut self,
        owner: String,
        request: flint_protocol::WindowRequest,
        cx: &mut Context<Self>,
    ) {
        // One live window per plugin: pressing Enter on the same entry again
        // means "show me the one I have", not "open a second identical
        // window". Two entries with the same title in the strip read as a bug
        // because they are one.
        if let Some(existing) = self.detached.iter().find(|window| {
            window.source == owner && window.alive.load(std::sync::atomic::Ordering::Relaxed)
        }) {
            crate::plugin_windows::focus_window_id(existing.window);
            self.notify("已切换到已打开的窗口");
            cx.notify();
            return;
        }

        let icon = self
            .host
            .plugins()
            .into_iter()
            .find(|info| info.id == owner)
            .and_then(|info| info.icon);

        let window_id = self.next_detached_id;
        self.next_detached_id += 1;
        let alive = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true));
        let title = request.title.clone();
        self.pending_plugin_open
            .push(crate::plugin_window::WindowSpec {
                source: owner.clone(),
                window: window_id,
                title: request.title,
                input_label: request.input_label,
                input: request.input,
                view: request.view,
                size_hint: request.size_hint,
                appearance: self.state.appearance,
                editor_font_size: self.editor_font_size,
                tree_font_size: self.tree_font_size,
                alive: alive.clone(),
                icon,
                editor: request.editor,
            });
        // Listed in the same strip as pages: to the user it is one more thing
        // they opened. The handle, when it lands, is never dereferenced before
        // that, so a placeholder is safe.
        self.detached.push(DetachedWindow {
            source: owner,
            title,
            window: window_id,
            alive,
        });
        // No immediate hide: stepping aside before the plugin window has
        // taken key focus deactivates the app, and a Normal window of a
        // background app opens behind everything. The launcher stays visible
        // while the window opens - it resigns key to the plugin window, and
        // the controller hides it then.
    }

    /// Ask the item's plugin for a window and open it as a workspace tab.
    ///
    /// A plugin that does not answer gets a log line, not an empty window:
    /// a tab that never fills in is worse than one that never appears.
    fn open_plugin_page(&mut self, item: &flint_protocol::LauncherItem, cx: &mut Context<Self>) {
        // Through the host, not the engine: the host is where the capability
        // gate and the audit log live.
        let Some(request) = self.host.open_window(item) else {
            tracing::warn!(
                target: "flint",
                plugin = item.source.as_deref().unwrap_or("?"),
                "plugin did not provide a window"
            );
            return;
        };
        let owner = item.source.clone().unwrap_or_default();
        self.open_detached_request(owner, request, cx);
    }

    /// Close one host page.
    fn close_page_at(&mut self, index: usize) {
        if index == 0 {
            // Home is not closable; say so rather than doing nothing.
            self.notify("首页不能关闭");
            return;
        }
        self.state.pages.close(index);
    }

    /// Write one setting back to `config.toml`.
    ///
    /// Failure is logged, not surfaced: the change already took effect in this
    /// session, and a modal about a file the user did not ask about would be
    /// worse than the setting not surviving a restart.
    fn persist(&self, setting: flint_config::persist::Setting) {
        let path = flint_platform::config_path();
        if let Err(error) = flint_config::persist::save(&path, setting) {
            tracing::warn!(target: "flint", %error, path = %path.display(), "could not save the setting");
        }
    }

    /// Tab cycles light/dark in Flint. The kit Root binds Tab to focus
    /// traversal while the search Input binds it to an editing action that a
    /// single-line field ignores, so a launcher-level binding keeps the key
    /// reaching the pill instead of vanishing into focus traversal.
    fn on_toggle_theme(
        &mut self,
        _: &ToggleLauncherTheme,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.toggle_appearance();
        self.persist_look();
        cx.notify();
    }

    /// Persist the appearance and glass as they currently stand.
    fn persist_look(&self) {
        self.persist(flint_config::persist::Setting::Appearance(
            match self.state.appearance {
                crate::theme::Appearance::Light => flint_config::AppearancePref::Light,
                crate::theme::Appearance::Dark => flint_config::AppearancePref::Dark,
            },
        ));
        self.persist(flint_config::persist::Setting::Glass(
            match self.state.glass {
                crate::theme::GlassMode::Solid => flint_config::GlassPref::Solid,
                crate::theme::GlassMode::Frosted => flint_config::GlassPref::Frosted,
                crate::theme::GlassMode::Glass => flint_config::GlassPref::Glass,
            },
        ));
    }

    /// Say why something did not happen, for a moment.
    fn notify(&mut self, message: impl Into<String>) {
        self.state.set_notice(message);
        self.notice_until = Some(std::time::Instant::now() + NOTICE_TTL);
    }

    /// Write the persistent pages.
    ///
    /// Called on every structural change and on hide, so the file is never more
    /// than one interaction out of date. A crash costs at most the keystrokes
    /// since the last page switch.
    fn save_pages(&self) {
        crate::page_store::save(&self.pages_path, &self.state.pages);
    }

    /// The idle list: recent pages as ordinary result rows, so selection,
    /// Enter and the existing list renderer all work unchanged.
    fn recent_items(&self) -> Vec<flint_protocol::LauncherItem> {
        let now = now_ms();
        self.recents
            .list()
            .iter()
            .map(|entry| {
                let item = flint_protocol::LauncherItem::new(
                    entry.body.item_id(),
                    entry.body.static_title().unwrap_or("页面"),
                )
                .subtitle(crate::recents::relative_time(entry.opened_ms, now))
                .source(RECENTS_SOURCE);
                // The idle list is made of pages, not files: each entry shows
                // the glyph of the page it reopens, so a recent row is
                // recognisable without reading it. Without this the rows draw
                // blank (and, before the icon cache was kept in step with the
                // list, a stale app icon from the last query).
                let icon = match entry.body {
                    crate::page::PageBody::Settings => flint_protocol::Icon::Symbol {
                        name: "settings".into(),
                    },
                    crate::page::PageBody::Plugins => flint_protocol::Icon::Symbol {
                        name: "plugin".into(),
                    },
                    _ => flint_protocol::Icon::None,
                };
                let mut item = item.icon(icon);
                item.score = 0.0;
                item.actions.push(flint_protocol::Action::primary(
                    "open",
                    "打开",
                    flint_protocol::ActionKind::Open,
                ));
                item
            })
            .collect()
    }

    /// The idle "最近搜索" rows: past queries that led somewhere, newest first.
    /// Selecting one drops the query back into the box and runs it again.
    fn history_items(&self) -> Vec<flint_protocol::LauncherItem> {
        let now = now_ms();
        self.query_history
            .list()
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let mut item = flint_protocol::LauncherItem::new(index as u64, entry.text.clone())
                    .subtitle(format!(
                        "搜索 · {}",
                        crate::recents::relative_time(entry.at_ms, now)
                    ))
                    .source(HISTORY_SOURCE);
                item = item.icon(flint_protocol::Icon::Symbol {
                    name: "magnifyingglass".into(),
                });
                item.score = 0.0;
                item.actions.push(flint_protocol::Action::primary(
                    "search",
                    "搜索",
                    flint_protocol::ActionKind::Custom,
                ));
                item
            })
            .collect()
    }

    /// Turn the plugin on or off. Shared by the keyboard and the pointer so
    /// the two can never drift apart.
    fn toggle_plugin(&mut self, id: &str) {
        let Some(info) = self.host.plugins().into_iter().find(|info| info.id == id) else {
            return;
        };
        let wanted = !info.state.is_enabled();
        if self.host.set_plugin_enabled(&info.id, wanted) {
            self.notify(format!(
                "{} 已{}",
                info.name,
                if wanted { "启用" } else { "禁用" }
            ));
        } else {
            self.notify("切换失败，看日志");
        }
    }

    /// Remove the plugin entirely: its directory is deleted and it is unloaded,
    /// so it stays gone rather than coming back disabled. Shared by the
    /// pointer and the keyboard for the same reason as toggling.
    fn remove_plugin(&mut self, id: &str) {
        let Some(info) = self.host.plugins().into_iter().find(|info| info.id == id) else {
            return;
        };
        if self.host.remove_plugin(&info.id).is_ok() {
            self.notify(format!("{} 已移除", info.name));
        } else {
            self.notify("移除失败，看日志");
        }
    }

    /// Run one action from the action panel.
    ///
    /// Host actions reuse `activate_selected`, so the panel and the keyboard
    /// cannot drift. A plugin's own (`custom`) action is delivered to its open
    /// tab; without one there is no surface that knows what the id means.
    fn run_action(&mut self, action: flint_protocol::Action, cx: &mut Context<Self>) {
        let item = self.state.selected_item().cloned();
        self.state.close_actions();
        if action.kind == ActionKind::Custom {
            let routed = item.as_ref().is_some_and(|item| {
                item.source.as_deref().is_some_and(|source| {
                    crate::workspace::send_action_to_plugin(source, &action.id, item.id, cx)
                })
            });
            if !routed {
                self.notify("这个动作需要先打开插件窗口");
            } else {
                // The action is the reason to look at the plugin window.
                self.pending_hide = true;
            }
            return;
        }
        self.activate_selected(action.kind, cx);
    }

    /// Where to move the panel on summon so it follows the mouse to another
    /// display. `None` means "leave it": the mouse is on the same display the
    /// panel was last used on (so a single-screen setup never nudges), or the
    /// mouse position could not be read.
    ///
    /// The returned corner is in GPUI window space (top-left origin). Only
    /// macOS actually moves the panel, so on other platforms this would be dead
    /// code - gate it rather than let clippy fail the build.
    #[cfg(target_os = "macos")]
    fn summon_corner(
        &self,
        displays: &[crate::panel_store::DisplayFrame],
        mouse: Option<(f64, f64)>,
        width: f32,
        height: f32,
    ) -> Option<(f32, f32)> {
        let mouse_display = mouse
            .and_then(|(x, y)| crate::panel_store::display_at(displays, x as f32, y as f32))?;
        if self.panel_positions.last() == Some(mouse_display) {
            return None;
        }
        if let Some(corner) = self
            .panel_positions
            .corner_on(displays, mouse_display, width, height)
        {
            return Some((corner.x, corner.y));
        }
        // No saved corner on that display: centre it there.
        let display = displays
            .iter()
            .find(|display| display.id == mouse_display)?;
        let x = display.x + ((display.width - width) / 2.0).max(0.0);
        let y = display.y + ((display.height - height) / 2.5).max(0.0);
        Some((x, y))
    }

    /// Remember the panel's corner once the user has moved it.
    ///
    /// Called from the controller loop rather than from render: `bounds()` is
    /// a native read, and a drag produces frames anyway.
    fn observe_panel_corner(&mut self, window: &Window, cx: &App) {
        let bounds = window.bounds();
        let corner = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
        match self.last_panel_corner {
            // The first frame is where the panel opened, not a move.
            None => {
                self.last_panel_corner = Some(corner);
                return;
            }
            Some(known) if known == corner => return,
            Some(_) => {}
        }
        // Written on every change rather than throttled: a drag ends with a
        // mouse-up, which does not necessarily produce another frame, so a
        // throttled write can miss the position the user actually stopped at.
        // The file is a hundred bytes.
        self.last_panel_corner = Some(corner);
        self.panel_positions.remember(
            &display_frames(cx),
            crate::panel_store::Point {
                x: corner.0,
                y: corner.1,
            },
            f32::from(bounds.size.width),
            f32::from(bounds.size.height),
        );
        if let Err(error) =
            crate::panel_store::save(&self.panel_positions_path, &self.panel_positions)
        {
            tracing::warn!(target: "flint", %error, "could not remember the launcher position");
        }
    }

    /// Record an open for ranking. The path is hashed before it is stored.
    fn remember_open(&mut self, path: &std::path::Path) {
        let now = now_ms() / 1000;
        self.frecency
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .touch(path, now);
    }

    fn activate_selected(&mut self, requested: ActionKind, cx: &mut Context<Self>) {
        // The visible row may belong to the previous keystroke. Opening it
        // would open something the user is no longer looking at, so Enter
        // waits for the answer it would act on. The query is coalesced, so
        // this is one frame, not one plugin timeout.
        if !self.state.can_activate() {
            tracing::debug!(
                target: "flint",
                "ignoring activation while the current query is still in flight"
            );
            return;
        }
        // Cloned because opening a window mutates the page stack while the
        // item is still in use.
        let Some(item) = self.state.selected_item().cloned() else {
            return;
        };

        // Remember a query that led somewhere, so the idle list can offer it
        // again. Recents and history rows are not searches themselves.
        let typed = self.state.input.trim().to_string();
        if !typed.is_empty()
            && item.source.as_deref() != Some(RECENTS_SOURCE)
            && item.source.as_deref() != Some(HISTORY_SOURCE)
        {
            self.query_history.record(&typed, now_ms());
        }

        // A past query re-runs itself: put it back in the box and search again.
        if item.source.as_deref() == Some(HISTORY_SOURCE) {
            self.state.input = item.title.clone();
            self.run_query(cx);
            cx.notify();
            return;
        }

        // A settings entry opens a page rather than a file. Once the protocol
        // grows an `OpenPage` action this branch becomes generic; today there
        // is exactly one such provider.
        if item.source.as_deref() == Some(crate::settings_provider::PLUGIN_ID) {
            self.open_page(crate::page::PageBody::Settings);
            return;
        }
        if item.source.as_deref() == Some(crate::plugins_provider::PLUGIN_ID) {
            self.open_page(crate::page::PageBody::Plugins);
            return;
        }

        // A system place or tool opens through the shell, not as a file: what
        // the item carries in `path` is what `open` takes.
        if item.source.as_deref() == Some(crate::system_provider::PLUGIN_ID) {
            if let Some(target) = item.path.clone() {
                off_ui_thread("system-open", move || {
                    if let Err(error) = flint_platform::system::open(&target) {
                        tracing::error!(target: "flint", %error, %target, "system entry failed to open");
                    }
                });
            }
            self.pending_hide = true;
            return;
        }

        // The idle list is made of pages, not files.
        if item.source.as_deref() == Some(RECENTS_SOURCE) {
            if let Some(body) = crate::page::PageBody::host_pages()
                .iter()
                .find(|body| body.item_id() == item.id)
                .cloned()
            {
                self.open_page(body);
            }
            return;
        }

        // A plugin window has no path, so it must be resolved before the
        // filesystem actions below - otherwise every window request dies on
        // "this item has no path".
        let kind = if requested == ActionKind::Open {
            item.primary_action().map(|a| a.kind).unwrap_or(requested)
        } else {
            requested
        };
        if kind == ActionKind::OpenWindow {
            self.open_plugin_page(&item, cx);
            return;
        }

        let Some(path) = item.path.clone().map(std::path::PathBuf::from) else {
            tracing::warn!(target: "flint", "item {} has no path", item.title);
            return;
        };
        match kind {
            ActionKind::Open => {
                // Remember the choice before the open can fail: the user did
                // intend this file, and the next query should show it higher.
                self.remember_open(&path);
                off_ui_thread("open", move || {
                    if let Err(error) = flint_platform::open_path(&path) {
                        tracing::error!(target: "flint", %error, "open failed");
                    }
                });
                // Hide, never quit. A launcher that exits after opening one
                // file takes its hotkey with it, and the user has to start it
                // again to open a second thing.
                self.pending_hide = true;
            }
            ActionKind::Reveal => {
                off_ui_thread("reveal", move || {
                    if let Err(error) = flint_platform::reveal_path(&path) {
                        tracing::error!(target: "flint", %error, "reveal failed");
                    }
                });
                self.pending_hide = true;
            }
            ActionKind::CopyPath | ActionKind::Copy => {
                if let Err(error) = flint_platform::copy_to_clipboard(&path.display().to_string()) {
                    tracing::error!(target: "flint", %error, "copy failed");
                }
            }
            ActionKind::OpenWindow => {
                // Wired to the window manager in step 4.4. Until then a plugin
                // that asks for a window gets a log line rather than silence.
                tracing::warn!(
                    target: "flint",
                    plugin = item.source.as_deref().unwrap_or("?"),
                    "plugin windows are not wired up yet"
                );
            }
            ActionKind::Custom => {
                tracing::warn!(target: "flint", "custom action not implemented yet");
            }
        }
    }

    /// The settings page, as (label, value) pairs.
    ///
    /// Values are read live: the autostart row asks the OS every time, because
    /// the user can change it in System Settings without telling us.
    fn settings_rows(&self) -> Vec<SettingRow> {
        let autostart = &self.autostart;
        let autostart_note = match autostart {
            flint_platform::autostart::AutostartState::Enabled
            | flint_platform::autostart::AutostartState::Disabled => None,
            state => Some(state.label().to_string()),
        };
        let autostart_unsupported = matches!(
            autostart,
            flint_platform::autostart::AutostartState::Unsupported(_)
        );
        let row = |label: &str, value: String, glyph: &'static str| SettingRow {
            label: label.to_string(),
            value,
            glyph,
            toggle: None,
        };
        vec![
            SettingRow {
                label: "开机启动".to_string(),
                value: self.autostart.label().to_string(),
                glyph: "power",
                toggle: Some(SettingToggle {
                    checked: self.autostart.is_enabled(),
                    note: autostart_note,
                    disabled: autostart_unsupported,
                }),
            },
            row(
                "明暗主题",
                match self.state.appearance {
                    crate::theme::Appearance::Dark => "深色",
                    crate::theme::Appearance::Light => "浅色",
                }
                .to_string(),
                // The row's icon shows what you get, not what you have: a sun
                // means "switch to light", which is the action, not the state.
                match self.state.appearance {
                    crate::theme::Appearance::Dark => "sun",
                    crate::theme::Appearance::Light => "moon",
                },
            ),
            row("玻璃效果", self.state.glass.label().to_string(), "layers"),
            SettingRow {
                label: "检查更新".to_string(),
                value: if self.check_updates { "开" } else { "关" }.to_string(),
                glyph: "refresh",
                toggle: Some(SettingToggle {
                    checked: self.check_updates,
                    note: None,
                    disabled: false,
                }),
            },
            row("编辑器字号", self.font_row_value(4), "font"),
            row("树形字号", self.font_row_value(5), "font"),
            row(
                "插件快捷键",
                match self.plugin_hotkeys.records().len() {
                    0 => "无".to_string(),
                    count => format!("{count} 项"),
                },
                "keyboard",
            ),
            SettingRow {
                label: "OCR 扫描件".to_string(),
                value: if self.ocr_scanned_pdf { "开" } else { "关" }.to_string(),
                glyph: "search",
                toggle: Some(SettingToggle {
                    checked: self.ocr_scanned_pdf,
                    note: None,
                    disabled: false,
                }),
            },
            row("内容搜索目录", self.path_row_value(8, "默认"), "folder"),
            row("索引目录", self.path_row_value(9, "默认"), "folder"),
            row(
                "隔离区",
                match self.quarantine_entries.len() {
                    0 => "空".to_string(),
                    count => format!("{count} 项"),
                },
                "archive",
            ),
        ]
    }

    /// A path-list row's value: the text being typed (with a caret) while it is
    /// being edited, the configured count otherwise.
    fn path_row_value(&self, index: usize, empty: &str) -> String {
        if let Some((row, text)) = &self.path_edit
            && *row == index
        {
            return format!("{text}▏");
        }
        let list = if index == 8 {
            &self.content_roots
        } else {
            &self.index_roots
        };
        if list.is_empty() {
            empty.to_string()
        } else {
            format!("{} 个", list.len())
        }
    }

    /// Commit a comma-separated path list typed on a settings row.
    fn commit_path_edit(&mut self, cx: &mut Context<Self>) {
        let Some((row, text)) = self.path_edit.take() else {
            return;
        };
        let values: Vec<String> = text
            .split(',')
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty())
            .collect();
        match row {
            8 => {
                self.content_roots = values.clone();
                self.persist(flint_config::persist::Setting::ContentRoots(values));
                self.notify("内容搜索目录已保存（重启后生效）");
            }
            9 => {
                self.index_roots = values.clone();
                self.persist(flint_config::persist::Setting::Roots(values));
                self.notify("索引目录已保存（重启后生效）");
            }
            _ => {}
        }
        cx.notify();
    }

    /// Enter or a click on a settings row: toggle it, or step it.
    fn activate_setting(&mut self, index: usize, cx: &mut Context<Self>) {
        match index {
            0 => {
                // The label is the state read back from the OS, so a toggle
                // that changed nothing (a refusal, a policy) cannot look like
                // it worked, and a failure is said out loud instead of only
                // reaching the log.
                match flint_platform::autostart::toggle() {
                    Ok(state) => {
                        tracing::info!(target: "flint", state = state.label(), "autostart toggled");
                        self.notify(format!("开机启动：{}", state.label()));
                    }
                    Err(error) => {
                        tracing::warn!(target: "flint", %error, "autostart toggle failed");
                        self.notify(format!("开机启动设置失败：{error}"));
                    }
                }
                self.autostart = flint_platform::autostart::state();
            }
            1 => {
                self.state.toggle_appearance();
                self.persist_look();
            }
            2 => {
                self.state.cycle_glass();
                self.persist_look();
            }
            3 => {
                // Only the automatic check: the CLI command stays available
                // whatever this says, because that one was asked for.
                self.check_updates = !self.check_updates;
                self.persist(flint_config::persist::Setting::CheckUpdates(
                    self.check_updates,
                ));
                self.notify(if self.check_updates {
                    "启动时会检查更新"
                } else {
                    "不再自动检查更新"
                });
            }
            // A font row commits what was typed into it, or steps up when
            // nothing was: Enter was "bigger" before numbers could be typed.
            index if is_font_row(index) => {
                let typed = self
                    .font_edit
                    .take()
                    .filter(|(row, _)| *row == index)
                    .and_then(|(_, text)| text.parse::<u32>().ok());
                match typed {
                    Some(raw) => self.set_font_size(index, typed_font_size(raw), cx),
                    None => self.step_font_size(index, true, cx),
                }
            }
            6 => {
                self.hotkey_panel = Some(HotkeyPanel {
                    selected: 0,
                    capturing: false,
                    message: None,
                });
                self.hotkey_scroll_to_top = true;
            }
            7 => {
                self.ocr_scanned_pdf = !self.ocr_scanned_pdf;
                self.persist(flint_config::persist::Setting::OcrScannedPdf(
                    self.ocr_scanned_pdf,
                ));
                flint_plugin_content::set_ocr_enabled(self.ocr_scanned_pdf);
                self.notify(if self.ocr_scanned_pdf {
                    "OCR 已开启：扫描版 PDF 也能搜到"
                } else {
                    "OCR 已关闭"
                });
            }
            8 => {
                self.path_edit = Some((8, self.content_roots.join(", ")));
            }
            9 => {
                self.path_edit = Some((9, self.index_roots.join(", ")));
            }
            10 => {
                self.open_quarantine();
            }
            _ => {}
        }
        cx.notify();
    }

    /// The on-disk quarantine the executor writes to and this page reads from.
    fn quarantine_store() -> flint_host::quarantine::Quarantine {
        flint_host::quarantine::Quarantine::new(
            flint_host::executor::executor_paths(&flint_platform::data_dir()).0,
        )
    }

    fn reload_quarantine(&mut self) {
        self.quarantine_entries = Self::quarantine_store().list();
    }

    fn quarantine_panel_height(&self) -> f32 {
        let rows = self
            .quarantine_entries
            .len()
            .clamp(1, MAX_QUARANTINE_VISIBLE_ROWS);
        self.settings_height(rows)
    }

    /// Open the quarantine list from its settings row, reading the current
    /// holdings off disk first so the count and rows are live.
    fn open_quarantine(&mut self) {
        self.reload_quarantine();
        self.quarantine_panel = Some(QuarantinePanel {
            selected: 0,
            message: None,
            pending_purge: None,
        });
    }

    fn on_quarantine_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(panel) = self.quarantine_panel.as_ref() else {
            return false;
        };
        let count = self.quarantine_entries.len();
        let selected = panel.selected.min(count.saturating_sub(1));
        match keystroke.key.as_str() {
            "up" => {
                if let Some(panel) = self.quarantine_panel.as_mut() {
                    panel.selected = selected.saturating_sub(1);
                    panel.pending_purge = None;
                }
            }
            "down" => {
                if let Some(panel) = self.quarantine_panel.as_mut() {
                    panel.selected = (selected + 1).min(count.saturating_sub(1));
                    panel.pending_purge = None;
                }
            }
            "enter" => self.restore_quarantine(selected, cx),
            "escape" => {
                self.quarantine_panel = None;
                self.reload_quarantine();
                self.sync_window_size(window);
                cx.notify();
                return true;
            }
            "delete" => self.purge_quarantine(selected, cx),
            "backspace" if keystroke.modifiers.platform || keystroke.modifiers.control => {
                self.purge_quarantine(selected, cx)
            }
            _ => return false,
        }
        self.sync_window_size(window);
        cx.notify();
        true
    }

    /// Put a held entry back where it came from.
    fn restore_quarantine(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.quarantine_entries.get(index).cloned() else {
            return;
        };
        let name = quarantine_name(&entry);
        match Self::quarantine_store().restore(&entry) {
            Ok(()) => {
                self.reload_quarantine();
                self.clamp_quarantine_selection();
                self.set_quarantine_message(format!("已恢复：{name}"));
            }
            Err(error) => self.set_quarantine_message(format!("恢复失败：{error}")),
        }
        cx.notify();
    }

    /// Delete one entry for good. Requires a second press on the same row, so a
    /// stray key cannot destroy the only copy of a file.
    fn purge_quarantine(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.quarantine_entries.get(index).cloned() else {
            return;
        };
        let name = quarantine_name(&entry);
        let confirmed = self
            .quarantine_panel
            .as_ref()
            .is_some_and(|panel| panel.pending_purge.as_deref() == Some(entry.id.as_str()));
        if !confirmed {
            if let Some(panel) = self.quarantine_panel.as_mut() {
                panel.pending_purge = Some(entry.id.clone());
                panel.message = Some(format!("再按一次删除，永久删除「{name}」"));
            }
            cx.notify();
            return;
        }
        if let Some(panel) = self.quarantine_panel.as_mut() {
            panel.pending_purge = None;
        }
        match Self::quarantine_store().purge(&entry.id) {
            Ok(()) => {
                self.reload_quarantine();
                self.clamp_quarantine_selection();
                self.set_quarantine_message(format!("已永久删除：{name}"));
            }
            Err(error) => self.set_quarantine_message(format!("删除失败：{error}")),
        }
        cx.notify();
    }

    fn clamp_quarantine_selection(&mut self) {
        let count = self.quarantine_entries.len();
        if let Some(panel) = self.quarantine_panel.as_mut() {
            panel.selected = panel.selected.min(count.saturating_sub(1));
        }
    }

    fn set_quarantine_message(&mut self, message: String) {
        if let Some(panel) = self.quarantine_panel.as_mut() {
            panel.message = Some(message);
        }
    }

    fn font_size(&self, index: usize) -> u32 {
        if index == 4 {
            self.editor_font_size
        } else {
            self.tree_font_size
        }
    }

    /// Set one of the two font sizes and persist it. Windows that are already
    /// open keep the size they opened with.
    fn set_font_size(&mut self, index: usize, size: u32, cx: &mut Context<Self>) {
        if index == 4 {
            self.editor_font_size = size;
            self.persist(flint_config::persist::Setting::EditorFontSize(size));
        } else {
            self.tree_font_size = size;
            self.persist(flint_config::persist::Setting::TreeFontSize(size));
        }
        cx.notify();
    }

    /// One step up or down. Anything typed into the row is discarded: the
    /// arrows are an explicit "the next size", not "apply what I typed".
    fn step_font_size(&mut self, index: usize, up: bool, cx: &mut Context<Self>) {
        self.font_edit = None;
        let current = self.font_size(index);
        let next = stepped_font_size(current, up);
        if next != current {
            self.set_font_size(index, next, cx);
        }
    }

    /// A digit typed into a font row. Two digits is as much as the range has,
    /// and a lone leading zero is not a size anyone means.
    fn type_font_digit(&mut self, index: usize, digit: char, cx: &mut Context<Self>) {
        let (_, text) = self.font_edit.get_or_insert((index, String::new()));
        if text.len() < 2 && !(text.is_empty() && digit == '0') {
            text.push(digit);
        }
        cx.notify();
    }

    /// What a font row shows: its size, or the number being typed over it.
    fn font_row_value(&self, index: usize) -> String {
        match &self.font_edit {
            Some((row, text)) if *row == index => format!("{text}▏"),
            _ => format!("{} px", self.font_size(index)),
        }
    }

    /// Drop whatever the current page was saying. A notice belongs to the page
    /// that raised it and a half-typed size to its row; neither should follow
    /// the user to the next one.
    fn forget_page_feedback(&mut self) {
        self.state.clear_notice();
        self.notice_until = None;
        self.font_edit = None;
        self.path_edit = None;
    }

    /// Keys the settings page interprets itself.
    ///
    /// Everything else falls through to the normal keymap: swallowing every key
    /// here would make ⌘W, ⌘Q and ⌘1..9 stop working the moment settings is
    /// open, which is exactly what happened before.
    fn on_settings_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The shortcut list is a sub-page of settings: while it is open it
        // owns the keys, and Escape steps back to the settings rows.
        if self.hotkey_panel.is_some() {
            return self.on_hotkey_panel_key(keystroke, window, cx);
        }
        // The quarantine list is a sub-page too: it owns the keys while open.
        if self.quarantine_panel.is_some() {
            return self.on_quarantine_key(keystroke, window, cx);
        }
        // A path-list row being typed owns the keys: printable chars append,
        // Backspace pops, Enter commits, Esc drops it.
        let editing_row = self.state.settings_selection();
        if self
            .path_edit
            .as_ref()
            .is_some_and(|(row, _)| *row == editing_row)
        {
            match keystroke.key.as_str() {
                "enter" => self.commit_path_edit(cx),
                "escape" => self.path_edit = None,
                "up" | "down" => {}
                "backspace" => {
                    if let Some((_, text)) = &mut self.path_edit {
                        text.pop();
                    }
                }
                _ if !keystroke.modifiers.platform
                    && !keystroke.modifiers.control
                    && !keystroke.modifiers.alt =>
                {
                    match keystroke.key_char.as_deref() {
                        Some(ch) if !ch.is_empty() && !ch.chars().any(|c| c.is_control()) => {
                            if let Some((_, text)) = &mut self.path_edit {
                                text.push_str(ch);
                            }
                        }
                        _ => return false,
                    }
                }
                _ => return false,
            }
            self.sync_window_size(window);
            cx.notify();
            return true;
        }
        let rows = self.settings_rows().len();
        let before = self.state.settings_selection();
        match keystroke.key.as_str() {
            "up" => self.state.move_settings_selection(-1, rows),
            "down" => self.state.move_settings_selection(1, rows),
            "enter" => {
                let selected = self.state.settings_selection();
                self.activate_setting(selected, cx);
            }
            // A font row is a number: the arrows (and `-` / `=`) step it, the
            // digits replace it, Backspace edits what was typed.
            key if is_font_row(before)
                && !keystroke.modifiers.platform
                && !keystroke.modifiers.control
                && !keystroke.modifiers.alt =>
            {
                match key {
                    "left" | "-" => self.step_font_size(before, false, cx),
                    "right" | "=" | "+" => self.step_font_size(before, true, cx),
                    "backspace" => {
                        if let Some((_, text)) = &mut self.font_edit {
                            text.pop();
                            if text.is_empty() {
                                self.font_edit = None;
                            }
                        }
                    }
                    digit if digit.len() == 1 && digit.as_bytes()[0].is_ascii_digit() => {
                        self.type_font_digit(before, digit.chars().next().expect("one digit"), cx)
                    }
                    _ => return false,
                }
            }
            // Plain keys are not text on the settings page: there is nothing to
            // type into. Modifier combinations are left for the keymap.
            _ if keystroke.modifiers.platform
                || keystroke.modifiers.control
                || keystroke.modifiers.alt =>
            {
                return false;
            }
            _ => return false,
        }
        // A number being typed belongs to its row: moving off the row drops it.
        if self
            .font_edit
            .as_ref()
            .is_some_and(|(row, _)| *row != self.state.settings_selection())
        {
            self.font_edit = None;
        }
        if self
            .path_edit
            .as_ref()
            .is_some_and(|(row, _)| *row != self.state.settings_selection())
        {
            self.path_edit = None;
        }
        self.sync_window_size(window);
        cx.notify();
        true
    }

    /// Keys while the plugin-shortcut list is open.
    ///
    /// Not capturing: arrows move, Enter captures a new chord for the selected
    /// action, Delete restores its default, Escape returns to the settings
    /// rows. Capturing: Escape cancels, modifier-only presses wait, and the
    /// first real key completes the chord; a rejected chord keeps capture
    /// running so the user can just press another one.
    fn on_hotkey_panel_key(
        &mut self,
        keystroke: &Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let records = self.plugin_hotkeys.records();
        let Some(panel) = self.hotkey_panel.as_ref() else {
            return false;
        };
        let capturing = panel.capturing;
        let selected = panel.selected.min(records.len().saturating_sub(1));

        if capturing {
            let key = keystroke.key.as_str();
            if key == "escape" {
                if let Some(panel) = self.hotkey_panel.as_mut() {
                    panel.capturing = false;
                    panel.message = None;
                }
            } else if is_modifier_key(key) {
                // The modifier half arriving on its own: keep waiting for the
                // key that completes the chord.
            } else {
                let outcome = match chord_from_keystroke(keystroke) {
                    Err(reason) => Err(reason),
                    Ok(chord) => match records.get(selected) {
                        Some(record) => self
                            .plugin_hotkeys
                            .apply_override(&record.entry_key, Some(&chord.to_string()))
                            .map(|()| (record.title.clone(), chord.display())),
                        None => Err("没有这个插件快捷键".to_string()),
                    },
                };
                if let Some(panel) = self.hotkey_panel.as_mut() {
                    match outcome {
                        Ok((title, display)) => {
                            panel.capturing = false;
                            panel.message = Some(format!("已把「{title}」设为 {display}"));
                        }
                        Err(error) => panel.message = Some(error),
                    }
                }
            }
            self.sync_window_size(window);
            cx.notify();
            return true;
        }

        match keystroke.key.as_str() {
            "up" | "down" => {
                if !records.is_empty() {
                    let delta: i32 = if keystroke.key == "up" { -1 } else { 1 };
                    let next =
                        (selected as i32 + delta).clamp(0, records.len() as i32 - 1) as usize;
                    if let Some(panel) = self.hotkey_panel.as_mut() {
                        panel.selected = next;
                    }
                    self.sync_hotkey_selection(window, cx);
                }
            }
            "enter" => {
                if records.get(selected).is_some()
                    && let Some(panel) = self.hotkey_panel.as_mut()
                {
                    panel.capturing = true;
                    panel.message = Some("请按下新的组合键…".to_string());
                }
            }
            "escape" => {
                self.hotkey_panel = None;
            }
            "delete" | "backspace" => {
                if let Some(record) = records.get(selected) {
                    let outcome = self.plugin_hotkeys.apply_override(&record.entry_key, None);
                    if let Some(panel) = self.hotkey_panel.as_mut() {
                        match outcome {
                            Ok(()) => {
                                panel.message = Some(format!("「{}」已恢复默认", record.title));
                            }
                            Err(error) => panel.message = Some(error),
                        }
                    }
                }
            }
            _ => return false,
        }
        self.sync_window_size(window);
        cx.notify();
        true
    }

    /// Mirror a keyboard selection move into the hotkey kit List, scrolling
    /// just enough to bring the selected row into view.
    fn sync_hotkey_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.hotkey_list.clone() else {
            return;
        };
        let Some(selected) = self.hotkey_panel.as_ref().map(|panel| panel.selected) else {
            return;
        };
        list.update(cx, |list, cx| {
            let ix = list.delegate().position_of(selected);
            list.set_selected_index(ix, window, cx);
            if let Some(ix) = ix {
                list.scroll_to_item(ix, gpui::ScrollStrategy::Nearest, window, cx);
            }
        });
    }

    /// Mirror a keyboard selection move into the kit List, scrolling just
    /// enough to bring the selected row into view.
    fn sync_launcher_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(list) = self.launcher_list.clone() else {
            return;
        };
        let selected = self.state.selected;
        list.update(cx, |list, cx| {
            let ix = list.delegate().position_of(selected);
            list.set_selected_index(ix, window, cx);
            if let Some(ix) = ix {
                list.scroll_to_item(ix, gpui::ScrollStrategy::Nearest, window, cx);
            }
        });
    }

    fn on_key(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        // Prompts are kit alert dialogs now: their focus trap binds Enter/Esc
        // to Confirm/Cancel, and keys reaching the launcher underneath are
        // ignored while one is open.
        if self.state.prompt_open() || self.update_prompt.is_some() || self.install_prompt.is_some()
        {
            return;
        }

        // The switcher is modal: it takes the arrows, Enter and Escape, and
        // lets everything else fall through to the keymap.
        if self.state.switcher_open() {
            let modifiers = flint_config::Modifiers {
                cmd: keystroke.modifiers.platform,
                ctrl: keystroke.modifiers.control,
                alt: keystroke.modifiers.alt,
                shift: keystroke.modifiers.shift,
            };
            let rows = 1 + self.strip_entries().len();
            match keystroke.key.as_str() {
                "up" => {
                    self.state.move_switcher(-1, rows);
                    self.switcher_selection.set(self.state.switcher);
                    cx.notify();
                    return;
                }
                "down" => {
                    self.state.move_switcher(1, rows);
                    self.switcher_selection.set(self.state.switcher);
                    cx.notify();
                    return;
                }
                "enter" => {
                    if let Some(selected) = self.state.switcher {
                        if selected == 0 {
                            self.state.activate_page(0);
                            self.refresh_active_page_metadata();
                            self.refresh_idle();
                        } else {
                            self.activate_strip_slot(selected - 1, cx);
                            self.refresh_idle();
                        }
                        self.state.close_switcher();
                        self.sync_window_size(window);
                    }
                    cx.notify();
                    return;
                }
                // Cmd+Backspace closes the selected window, Cmd+Shift+Backspace
                // closes everything else. Both live here rather than in a
                // context menu: the list is already on screen, so a menu would
                // be a second way to do the same thing.
                "backspace" if modifiers.cmd => {
                    if let Some(selected) = self.switcher_selection.get().or(self.state.switcher) {
                        if keystroke.modifiers.shift {
                            self.close_other_switcher_rows(selected);
                        } else {
                            self.close_switcher_row(selected);
                        }
                        let remaining = 1 + self.strip_entries().len();
                        if remaining <= 1 {
                            self.state.close_switcher();
                        } else if let Some(current) =
                            self.switcher_selection.get().or(self.state.switcher)
                        {
                            let next = current.min(remaining - 1);
                            self.state.switcher = Some(next);
                            self.switcher_selection.set(Some(next));
                        }
                        self.save_pages();
                        self.sync_window_size(window);
                    }
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // The action panel for the selected result row. ⌘K opens it; while it
        // is open it owns the arrows, Enter and Escape. Any other key closes
        // it and falls through, so typing still edits the query.
        if self.state.is_home() {
            let modifiers = flint_config::Modifiers {
                cmd: keystroke.modifiers.platform,
                ctrl: keystroke.modifiers.control,
                alt: keystroke.modifiers.alt,
                shift: keystroke.modifiers.shift,
            };
            if modifiers.cmd
                && !modifiers.ctrl
                && !modifiers.alt
                && keystroke.key.eq_ignore_ascii_case("k")
            {
                self.state.toggle_actions();
                self.sync_window_size(window);
                cx.notify();
                return;
            }
            if self.state.actions_open {
                match keystroke.key.as_str() {
                    "escape" => {
                        self.state.close_actions();
                        self.sync_window_size(window);
                        cx.notify();
                        return;
                    }
                    "up" => {
                        self.state.move_action(-1);
                        cx.notify();
                        return;
                    }
                    "down" => {
                        self.state.move_action(1);
                        cx.notify();
                        return;
                    }
                    "enter" => {
                        if let Some(action) = self.state.selected_action().cloned() {
                            self.run_action(action, cx);
                            self.sync_window_size(window);
                        }
                        cx.notify();
                        return;
                    }
                    _ => {
                        self.state.close_actions();
                    }
                }
            }
        }

        // The plugin manager: arrows move, Enter installs/updates/toggles,
        // Delete removes, U refreshes the registry.
        if self.state.active_body() == &crate::page::PageBody::Plugins {
            let rows = self.plugin_rows();
            let count = plugin_selectable_count(&rows);
            match keystroke.key.as_str() {
                "up" => {
                    let current = self.state.pages.active().state.selection;
                    let next = current.saturating_sub(1);
                    self.state.pages.active_mut().state.selection = next;
                    self.sync_window_size(window);
                    cx.notify();
                    return;
                }
                "down" => {
                    let current = self.state.pages.active().state.selection;
                    let next = (current + 1).min(count.saturating_sub(1));
                    self.state.pages.active_mut().state.selection = next;
                    self.sync_window_size(window);
                    cx.notify();
                    return;
                }
                "delete" => {
                    let selected = self.state.pages.active().state.selection;
                    if let Some(PluginListRow::Installed(info)) = plugin_row_at(&rows, selected) {
                        self.remove_plugin(&info.id);
                        self.sync_window_size(window);
                    }
                    cx.notify();
                    return;
                }
                // On a Mac keyboard the Delete key reports as "backspace", and
                // backspace already edits the filter. ⌘⌫ is the removal key
                // there, and the same keystroke reads as ⌘Delete on Windows.
                "backspace" if keystroke.modifiers.platform || keystroke.modifiers.control => {
                    let selected = self.state.pages.active().state.selection;
                    if let Some(PluginListRow::Installed(info)) = plugin_row_at(&rows, selected) {
                        self.remove_plugin(&info.id);
                        self.sync_window_size(window);
                    }
                    cx.notify();
                    return;
                }
                "u" => {
                    self.refresh_registry(true);
                    cx.notify();
                    return;
                }
                "enter" => {
                    let selected = self.state.pages.active().state.selection;
                    match plugin_row_at(&rows, selected).cloned() {
                        Some(PluginListRow::Installed(info)) => {
                            if self.update_entry_for(&info).is_some() {
                                self.request_update(&info.id);
                            } else {
                                self.toggle_plugin(&info.id);
                            }
                        }
                        Some(PluginListRow::Available(entry)) => {
                            if entry.asset_for(flint_platform::platform_key()).is_none() {
                                self.notify("这个插件不支持这台机器");
                            } else if self.installing.as_deref() == Some(entry.id.as_str()) {
                                self.notify("正在安装…");
                            } else {
                                self.prompt_install(entry, false);
                            }
                        }
                        _ => {}
                    }
                    self.sync_window_size(window);
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }

        // Quick Look: toggles the native preview panel on the selected row.
        // The panel calls are deferred out of the key handler: driving AppKit
        // (makeKeyAndOrderFront) inside GPUI's input dispatch re-enters the
        // frame loop while the App borrow is still held ("RefCell already
        // borrowed"), which kills the controller tick and with it focus
        // restoration and click-away dismissal.
        if self.quicklook_open {
            if keystroke.key == "escape" || keystroke.key == "space" {
                self.quicklook_open = false;
                self.quicklook_opened_at = None;
                cx.foreground_executor()
                    .spawn(async move { crate::quicklook::close() })
                    .detach();
                cx.stop_propagation();
                cx.notify();
                return;
            }
        } else if keystroke.key == "space"
            && self.selection_browsed
            && self.state.is_home()
            && self.preview_selected_path(cx)
        {
            cx.stop_propagation();
            return;
        }

        // Settings interprets a few keys itself; the rest still go through the
        // keymap so ⌘W, ⌘Q and page switching keep working.
        if self.state.active_body() == &crate::page::PageBody::Settings
            && self.on_settings_key(keystroke, window, cx)
        {
            return;
        }

        // Text input is decided first: a printable character with no command
        // modifier is always text, even if some action happens to be bound to
        // that letter with a modifier.
        let modifiers = flint_config::Modifiers {
            cmd: keystroke.modifiers.platform,
            ctrl: keystroke.modifiers.control,
            alt: keystroke.modifiers.alt,
            shift: keystroke.modifiers.shift,
        };

        // ⌘1..⌘9 switch pages by position. This is a key family, not nine
        // separate bindings: putting them in the config file would mean nine
        // entries that must stay consistent with the page cap.
        if modifiers.cmd
            && !modifiers.ctrl
            && !modifiers.alt
            && keystroke.key.len() == 1
            && let Some(digit) = keystroke.key.chars().next().and_then(|c| c.to_digit(10))
            && digit > 0
            && self.activate_strip_slot(digit as usize - 1, cx)
        {
            self.sync_window_size(window);
            cx.notify();
            return;
        }

        match self.keymap.resolve(&keystroke.key, modifiers) {
            Some(Action::MoveUp) => {
                self.state.move_selection(-1);
                self.selection_browsed = true;
                // Moving past the bottom of the window scrolls, and the rows
                // that come into view have no icon resolved yet: they would
                // draw blank while the first screenful stayed populated.
                self.refresh_icons();
                self.sync_launcher_selection(window, cx);
            }
            Some(Action::MoveDown) => {
                self.state.move_selection(1);
                self.selection_browsed = true;
                self.refresh_icons();
                self.sync_launcher_selection(window, cx);
            }
            Some(Action::Dismiss) => {
                // Escape closes the innermost layer: detail, then query, then
                // the window itself. The hide is deferred to the controller
                // loop - calling AppKit from inside a key listener re-enters
                // the app state.
                if self.state.escape() {
                    self.pending_hide = true;
                    return;
                }
                // Leaving a page drops what it was saying; so does clearing the
                // query, which is a dismissal of everything on screen.
                self.forget_page_feedback();
                // Returning home shows the restored query's results again;
                // an empty home box falls back to recents. Clearing the list
                // regardless would leave the search box full of text above
                // "没有匹配项" after leaving a page.
                if self.state.is_home() && !self.state.input.trim().is_empty() {
                    self.run_query(cx);
                } else {
                    self.refresh_idle();
                }
                self.sync_width(window);
            }
            Some(Action::OpenSettings) => {
                self.open_page(crate::page::PageBody::Settings);
                self.sync_window_size(window);
            }
            Some(Action::SwitchWindow) => {
                if self.state.switcher_open() {
                    self.state.close_switcher();
                } else {
                    self.state.open_switcher();
                    self.switcher_selection.set(self.state.switcher);
                }
                self.sync_window_size(window);
            }
            Some(Action::ClosePage) => {
                if self.state.close_active_page() {
                    self.forget_page_feedback();
                    self.save_pages();
                    if self.state.is_home() && !self.state.input.trim().is_empty() {
                        self.run_query(cx);
                    } else {
                        self.refresh_idle();
                    }
                    self.sync_window_size(window);
                }
            }
            Some(Action::ToggleAppearance) => {
                self.state.toggle_appearance();
                self.persist_look();
            }
            Some(Action::CycleGlass) => {
                self.state.cycle_glass();
                self.persist_look();
            }
            Some(Action::Quit) => {
                cx.quit();
                return;
            }
            Some(Action::Open) => self.activate_selected(ActionKind::Open, cx),
            Some(Action::OpenSecondary) => {
                let detail = self
                    .state
                    .selected_item()
                    .and_then(|item| self.engine.detail(item));
                match detail {
                    Some(detail) => {
                        self.state.open_detail(detail);
                        self.sync_width(window);
                    }
                    None => tracing::info!(
                        target: "flint",
                        "selected item has no second-level page"
                    ),
                }
            }
            Some(Action::Reveal) => self.activate_selected(ActionKind::Reveal, cx),
            Some(Action::CopyPath) => self.activate_selected(ActionKind::CopyPath, cx),
            None => {
                // Text, clipboard and backspace are edited by the focused kit
                // Input (search box or settings/switcher); a keystroke that
                // is neither bound nor input is simply ignored.
                tracing::debug!(
                    target: "flint",
                    key = %keystroke.key,
                    "unhandled key"
                );
            }
        }
        cx.notify();
    }
}

/// What a background registry fetch sends back: whether `U` asked for it, and
/// either the index (plus a warning when it is the cached copy) or why the
/// fetch failed.
type RegistryFetch = (
    bool,
    Result<(flint_host::registry::Index, Option<String>), String>,
);

/// One launcher result row, snapshotted for the kit List so rendering never
/// has to read the launcher state back out of an entity.
#[derive(Clone)]
struct LauncherRow {
    /// Absolute index in `LauncherState::results`, for selection and the
    /// activation callback.
    index: usize,
    title: String,
    /// Where the query sits inside the title, for the accent colour.
    title_hits: Vec<std::ops::Range<usize>>,
    subtitle: Option<String>,
    subtitle_hits: Vec<std::ops::Range<usize>>,
    /// A short label with its own fixed-width column (a source app, a status).
    caption: Option<String>,
    icon: Option<RowIcon>,
}

/// One section of the home result list.
#[derive(Clone)]
struct LauncherSection {
    /// The section header text, or `None` when the list has no headers.
    header: Option<String>,
    rows: Vec<LauncherRow>,
}

/// The launcher result list as a gpui-kit List (wave 7).
///
/// The kit owns virtual scrolling, hover and selection chrome. The delegate
/// is a snapshot: the view refreshes it from `LauncherState` before every
/// render and after every keyboard selection move. Callbacks go back through
/// the weak view so a click confirms the same way Enter does.
struct LauncherListDelegate {
    view: WeakEntity<LauncherView>,
    /// Selection as the kit List knows it, kept in step with
    /// `LauncherState::selected`. Stored here rather than read from an entity
    /// inside a list callback, which would re-borrow the state's RefCell.
    selected: Option<gpui_component::IndexPath>,
    /// Result rows grouped into the sections the kit draws.
    sections: Vec<LauncherSection>,
    /// Map an absolute result index to its list path, for selection sync.
    positions: Vec<gpui_component::IndexPath>,
    /// Whether the search box is empty, so the empty state can say "start
    /// typing" instead of "no matches".
    input_empty: bool,
    /// The active scope's status line, if it has one. When it does, the list
    /// is empty *because* of that status, so the empty state says nothing.
    status: Option<String>,
    /// A query is in flight: the hint line already says "正在搜索…", so the
    /// empty state stays silent rather than claiming "没有匹配项".
    query_in_flight: bool,
    /// Whether any visible row has a caption. When none do, the column is not
    /// reserved at all, so a plain result list keeps the full width for its
    /// title.
    show_caption: bool,
    theme: Theme,
}

impl LauncherListDelegate {
    /// Create the delegate and its state. `ListState::new` needs a
    /// `&mut Window`, which only the view's render path has.
    pub fn new(
        view: WeakEntity<LauncherView>,
        window: &mut Window,
        cx: &mut Context<LauncherView>,
    ) -> Entity<ListState<Self>> {
        cx.new(|cx| {
            ListState::new(
                Self {
                    view,
                    selected: None,
                    sections: Vec::new(),
                    positions: Vec::new(),
                    input_empty: true,
                    status: None,
                    query_in_flight: false,
                    show_caption: false,
                    theme: Theme::dark(),
                },
                window,
                cx,
            )
        })
    }

    /// Refresh the snapshot from the view and return the list path for the
    /// view's current selection.
    pub fn refresh(&mut self, view: &LauncherView) -> Option<gpui_component::IndexPath> {
        self.sections = view.launcher_sections();
        self.show_caption = self
            .sections
            .iter()
            .flat_map(|section| section.rows.iter())
            .any(|row| row.caption.is_some());
        self.positions.clear();
        for (section_index, section) in self.sections.iter().enumerate() {
            for (row_index, row) in section.rows.iter().enumerate() {
                if self.positions.len() <= row.index {
                    self.positions
                        .resize(row.index + 1, gpui_component::IndexPath::default());
                }
                self.positions[row.index] =
                    gpui_component::IndexPath::new(row_index).section(section_index);
            }
        }
        self.input_empty = view.state.input.is_empty();
        self.status = view.scope_status();
        self.query_in_flight = view.query_in_flight;
        self.theme = view.state.theme();
        self.selected = self.position_of(view.state.selected);
        self.selected
    }

    /// The list path for an absolute result index, when that row exists.
    fn position_of(&self, index: usize) -> Option<gpui_component::IndexPath> {
        self.positions.get(index).copied().filter(|ix| {
            self.sections
                .get(ix.section)
                .is_some_and(|section| ix.row < section.rows.len())
        })
    }
}

/// One line of row text, with the query terms picked out.
///
/// A row is 48 px tall and the list is a snapshot of the results, so the text
/// stays on one line (see the `whitespace_nowrap` at the call site); the
/// highlight only changes colour, never the metrics, so the rows keep lining
/// up whatever matched.
fn highlighted_line(
    text: String,
    hits: &[std::ops::Range<usize>],
    accent: gpui::Rgba,
) -> gpui::AnyElement {
    if hits.is_empty() {
        return text.into_any_element();
    }
    let style = gpui::HighlightStyle {
        color: Some(gpui::Hsla::from(accent)),
        font_weight: Some(gpui::FontWeight::SEMIBOLD),
        ..Default::default()
    };
    gpui::StyledText::new(text)
        .with_highlights(hits.iter().map(|range| (range.clone(), style)))
        .into_any_element()
}

impl ListDelegate for LauncherListDelegate {
    type Item = ListItem;

    fn sections_count(&self, _cx: &App) -> usize {
        self.sections.len()
    }

    fn items_count(&self, section: usize, _cx: &App) -> usize {
        self.sections.get(section).map_or(0, |s| s.rows.len())
    }

    fn render_section_header(
        &mut self,
        section: usize,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<impl IntoElement> {
        let label = self.sections.get(section)?.header.clone()?;
        Some(section_header(label, self.theme))
    }

    fn render_item(
        &mut self,
        ix: gpui_component::IndexPath,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let row = self.sections.get(ix.section)?.rows.get(ix.row)?;
        let theme = self.theme;
        let show_caption = self.show_caption;
        let selected = self.selected == Some(ix);
        let text = if selected {
            theme.item_selected_text
        } else {
            theme.item_text
        };
        let icon = div()
            .flex_none()
            .w(px(ICON_SIZE))
            .h(px(ICON_SIZE))
            .flex()
            .items_center()
            .justify_center()
            .when_some(row.icon.clone(), |el, icon| match icon {
                RowIcon::Image(image) => el.child(img(image).w(px(ICON_SIZE)).h(px(ICON_SIZE))),
                RowIcon::Symbol(name) => el.child(
                    gpui_component::Icon::new(name)
                        .text_color(color(text))
                        .with_size(px(ICON_SIZE)),
                ),
            });
        // ListItem wraps its children in a block div, so one row-direction
        // child keeps the icon and the two text lines aligned on one row.
        // Its built-in hover/selected styles paint the background; adding a
        // second `.hover` here would trip GPUI's hover-style assertion.
        let content = div()
            .flex()
            .flex_row()
            .items_center()
            .gap_3()
            .w_full()
            .min_w(px(0.0))
            .overflow_hidden()
            .child(icon)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    // One line each, always: a row is a fixed 48 px tall, and
                    // a wrapped subtitle (a long content snippet has plenty
                    // of spaces to wrap at) would paint over the row below.
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(color(text))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(highlighted_line(
                                row.title.clone(),
                                &row.title_hits,
                                color(theme.accent),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(color(theme.item_subtitle))
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(highlighted_line(
                                row.subtitle.clone().unwrap_or_default(),
                                &row.subtitle_hits,
                                color(theme.accent),
                            )),
                    ),
            )
            .when(show_caption, |el| {
                // Reserved on every row so the captions line up; an empty
                // cell is what keeps a caption-less row from shifting the
                // column left.
                el.child(
                    div()
                        .flex_none()
                        .w(px(LAUNCHER_CAPTION_WIDTH))
                        .overflow_hidden()
                        .text_size(px(11.5))
                        .text_color(color(theme.item_subtitle))
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .child(row.caption.clone().unwrap_or_default()),
                )
            });
        Some(
            ListItem::new(format!("row-{}", row.index))
                .min_w(px(0.0))
                .h(px(ROW_HEIGHT))
                .px(px(18.0))
                .py(px(0.0))
                .child(content),
        )
    }

    fn render_empty(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let label = if self.input_empty {
            "输入以开始搜索"
        } else if self.status.is_some() || self.query_in_flight {
            // The line above already says why the list is empty ("正在搜索…" or
            // a scope status); "no matches" here would contradict it.
            ""
        } else {
            "没有匹配项"
        };
        div()
            .flex()
            .flex_1()
            .items_center()
            .justify_center()
            .text_size(px(13.0))
            .text_color(color(self.theme.hint_text))
            .child(label.to_string())
    }

    fn set_selected_index(
        &mut self,
        ix: Option<gpui_component::IndexPath>,
        _window: &mut Window,
        _cx: &mut Context<ListState<Self>>,
    ) {
        // The kit calls this before `confirm`; storing here lets the click
        // confirm read the row without re-borrowing the launcher state.
        self.selected = ix;
    }

    fn confirm(
        &mut self,
        _secondary: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        let Some(ix) = self.selected else {
            return;
        };
        let Some(row) = self
            .sections
            .get(ix.section)
            .and_then(|section| section.rows.get(ix.row))
        else {
            return;
        };
        let index = row.index;
        let view = self.view.clone();
        // Deferred: this runs inside the List's click/Enter handling, and
        // re-entering the launcher's update from there re-renders a window
        // mid-event, which GPUI panics on.
        window.defer(cx, move |window, cx| {
            let _ = view.update(cx, |view, cx| {
                view.state.selected = index;
                view.activate_selected(ActionKind::Open, cx);
                view.sync_window_size(window);
                cx.notify();
            });
        });
    }
}

/// The hint bar shows whatever is actually bound. A hardcoded "⌘G" here would
/// keep lying after the user edits their config.
/// The action panel: every action the selected row offers, with the one Enter
/// would run highlighted. A keyboard-first launcher should not hide its
/// secondary actions behind a mouse-only context menu.
fn action_panel(view: &LauncherView, theme: Theme, cx: &mut Context<LauncherView>) -> gpui::Div {
    let weak = cx.weak_entity();
    let mut rows = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .py(px(ACTION_PANEL_PADDING / 2.0))
        .px(px(12.0));
    for (index, action) in view.state.actions().iter().enumerate() {
        let selected = index == view.state.action_selected;
        let action = action.clone();
        let action_id = action.id.clone();
        let action_for_click = action.clone();
        let row_weak = weak.clone();
        rows = rows.child(
            div()
                .id(("launcher-action", index))
                .flex()
                .flex_row()
                .items_center()
                .justify_between()
                .h(px(ACTION_PANEL_ROW_HEIGHT))
                .px(px(10.0))
                .rounded(px(4.0))
                .when(selected, |el| el.bg(color(theme.item_selected_bg)))
                .cursor_pointer()
                .on_mouse_down(gpui::MouseButton::Left, move |_event, _window, cx| {
                    cx.stop_propagation();
                    if let Some(view) = row_weak.upgrade() {
                        let action = action_for_click.clone();
                        view.update(cx, |view, cx| {
                            view.run_action(action, cx);
                            cx.notify();
                        });
                    }
                })
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(color(if selected {
                            theme.item_selected_text
                        } else {
                            theme.item_text
                        }))
                        .child(action.title.clone()),
                )
                .child(
                    div()
                        .text_size(px(10.0))
                        .text_color(color(theme.hint_text))
                        .child(action_id),
                ),
        );
    }
    div()
        .flex()
        .flex_col()
        .border_t_1()
        .border_color(color(theme.separator))
        .child(rows)
}

fn footer(
    theme: Theme,
    keymap: &Keymap,
    settings: bool,
    file_selected: bool,
    plugins: bool,
    hotkeys: bool,
    actions: bool,
) -> impl IntoElement {
    let hint = |action: Action, fallback: &str| {
        keymap
            .chord_for(action)
            .map(|c| c.display())
            .unwrap_or_else(|| fallback.to_string())
    };
    let mut items: Vec<(String, String)> = Vec::new();
    if hotkeys {
        items.push((hint(Action::MoveDown, "↓"), "选择".into()));
        items.push((hint(Action::Open, "⏎"), "录制".into()));
        items.push(("⌫".into(), "恢复默认".into()));
        items.push((hint(Action::Dismiss, "Esc"), "取消/返回".into()));
    } else if plugins {
        items.push((hint(Action::MoveDown, "↓"), "选择".into()));
        items.push((hint(Action::Open, "⏎"), "安装/启停/更新".into()));
        items.push(("⌘⌫".into(), "移除".into()));
        items.push(("U".into(), "刷新列表".into()));
        items.push((hint(Action::Dismiss, "Esc"), "返回".into()));
    } else if settings {
        items.push((hint(Action::MoveDown, "↓"), "选择".into()));
        items.push((hint(Action::Open, "⏎"), "切换".into()));
        items.push((hint(Action::Dismiss, "Esc"), "返回".into()));
    } else if file_selected {
        // The secondary actions on a file exist but were invisible: nobody
        // discovers ⌥⏎ or ⌘⇧C from a footer that never mentions them.
        items.push((hint(Action::Open, "⏎"), "打开".into()));
        items.push((hint(Action::Reveal, "⌥⏎"), "显示".into()));
        items.push((hint(Action::CopyPath, "⌘⇧C"), "复制路径".into()));
        if actions {
            items.push(("⌘K".into(), "动作".into()));
        }
        items.push((hint(Action::ToggleAppearance, "Tab"), "明暗".into()));
        items.push((hint(Action::Dismiss, "Esc"), "隐藏".into()));
    } else {
        items.push((hint(Action::MoveDown, "↓"), "选择".into()));
        items.push((hint(Action::Open, "⏎"), "打开".into()));
        if actions {
            items.push(("⌘K".into(), "动作".into()));
        }
        items.push((hint(Action::ToggleAppearance, "Tab"), "明暗".into()));
        items.push((
            hint(Action::CycleGlass, "⌘G"),
            theme.glass.label().to_string(),
        ));
        items.push((hint(Action::Dismiss, "Esc"), "隐藏".into()));
    }

    let mut keys = div().flex().items_center().gap(px(8.0));
    for (key, label) in items {
        keys = keys.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.0))
                .child(Kbd::label(key))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child(label),
                ),
        );
    }

    div()
        .flex()
        .items_center()
        .justify_between()
        .h(px(FOOTER_HEIGHT))
        .px(px(18.0))
        .child(keys)
        // Stamped from the crate version so a release never ships a footer
        // that disagrees with `flint --version`.
        .child(
            div()
                .text_size(px(11.0))
                .text_color(color(theme.hint_text))
                .child(concat!("Flint ", env!("CARGO_PKG_VERSION")).to_string()),
        )
}

pub(crate) fn color(packed: u32) -> gpui::Rgba {
    let [r, g, b, a] = rgba(packed);
    gpui::rgba(
        ((r * 255.0) as u32) << 24
            | ((g * 255.0) as u32) << 16
            | ((b * 255.0) as u32) << 8
            | (a * 255.0) as u32,
    )
}

/// Expand a leading `~` in a configured path to the user's home directory.
fn expand_home_path(raw: &str) -> std::path::PathBuf {
    if let Some(rest) = raw.strip_prefix('~')
        && let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    {
        return std::path::PathBuf::from(home).join(rest.trim_start_matches('/'));
    }
    std::path::PathBuf::from(raw)
}

/// Open the launcher window. Blocks until the app quits.
///
/// `hidden` is the login launch: everything starts - index, hotkey, tray,
/// plugins - but the panel stays off screen until something summons it.
pub fn run(
    index: Arc<std::sync::RwLock<SlabIndex>>,
    config: flint_config::Config,
    needs_build: bool,
    hidden: bool,
) -> anyhow::Result<()> {
    let (keymap, problems) = config.keymap();
    let initial = InitialSettings {
        // "auto" follows the OS. Detecting it needs the window's appearance,
        // which does not exist yet at this point; dark is the current default
        // and the user can pin either value explicitly.
        appearance: match config.appearance {
            flint_config::AppearancePref::Auto | flint_config::AppearancePref::Dark => {
                crate::theme::Appearance::Dark
            }
            flint_config::AppearancePref::Light => crate::theme::Appearance::Light,
        },
        glass: match config.glass {
            flint_config::GlassPref::Solid => crate::theme::GlassMode::Solid,
            flint_config::GlassPref::Frosted => crate::theme::GlassMode::Frosted,
            flint_config::GlassPref::Glass => crate::theme::GlassMode::Glass,
        },
        check_updates: config.check_updates,
        editor_font_size: config.editor_font_size,
        tree_font_size: config.tree_font_size,
        content_roots: config.content_roots.clone(),
        index_roots: config.roots.clone(),
        ocr_scanned_pdf: config.ocr_scanned_pdf,
    };
    for problem in &problems {
        // Reported, not fatal: a launcher that refuses to open because one
        // binding is wrong is worse than a launcher with one dead key.
        tracing::warn!(target: "flint", "keybinding: {problem}");
    }

    let hotkey_chord = match config.hotkey.parse::<flint_config::Chord>() {
        Ok(chord) => chord,
        Err(error) => {
            tracing::warn!(target: "flint", %error, "bad hotkey, using default");
            crate::hotkey::default_chord()
        }
    };

    let platform = gpui_platform::current_platform(false);
    Application::with_platform(platform)
        .with_assets(crate::kit_assets::AppAssets)
        .run(move |cx: &mut App| {
        // The kit's globals (theme, input, ...) must exist before any kit
        // component renders. Flint's palette is pushed over the kit theme
        // later, on the first render, through `theme_bridge`.
        gpui_component::init(cx);
        // The plugin manager's search row is a kit Input, whose own Delete /
        // ⌘⌫ bindings would edit the filter. A later binding at the same
        // context depth restores row removal while the plugin manager's root
        // carries the LauncherPlugins context (RemoveSelectedPlugin).
        let remove_shortcut = if cfg!(target_os = "macos") {
            "cmd-backspace"
        } else {
            "ctrl-backspace"
        };
        cx.bind_keys([
            KeyBinding::new(
                "delete",
                RemoveSelectedPlugin,
                Some("LauncherPlugins > Input"),
            ),
            KeyBinding::new(
                remove_shortcut,
                RemoveSelectedPlugin,
                Some("LauncherPlugins > Input"),
            ),
            KeyBinding::new("tab", ToggleLauncherTheme, Some("Launcher")),
        ]);
        // The panel remembers a corner per screen; with no history it opens
        // centred on the screen it was last used on, or the first one.
        let panel_positions = crate::panel_store::load(&crate::panel_store::path_in(
            &flint_platform::data_dir(),
        ));
        let displays = display_frames(cx);
        // Open on the screen the mouse is on, if we can tell; else the last one
        // used. A launcher should appear under the pointer, not on a monitor the
        // user has walked away from.
        let preferred = display_under_mouse(&displays).or_else(|| panel_positions.preferred_display(&displays));
        let panel_size = size(px(PANEL_WIDTH), px(PANEL_HEIGHT));
        let corner = preferred
            .and_then(|id| panel_positions.corner_on(&displays, id, PANEL_WIDTH, PANEL_HEIGHT));
        let bounds = match corner {
            Some(corner) => Bounds::new(point(px(corner.x), px(corner.y)), panel_size),
            None => Bounds::centered(preferred.map(gpui::DisplayId::from), panel_size, cx),
        };

        // The menu bar icon. Created on the main thread, before the window, so a
        // failure is reported at startup rather than appearing as "no icon".
        // It is installed into the UI thread's tray slot, which outlives the
        // controller: a tab opening while the launcher is hidden still asks it
        // to refresh.
        match crate::tray::Tray::new() {
            Ok(tray) => crate::tray::install(tray),
            Err(error) => {
                tracing::warn!(target: "flint", %error, "tray icon unavailable");
            }
        }

        // Plugin hotkey registration arrives on sidecar threads but must run
        // on this one on Windows (see `plugin_hotkeys::on_ui_thread`).
        #[cfg(target_os = "windows")]
        crate::plugin_hotkeys::install_ui_executor(cx);

        // Registered before the window so a failure is visible in the log rather
        // than presenting as "the hotkey just doesn't work".
        // A refused hotkey must not leave the launcher unreachable: the first
        // Windows run bound Win+Shift+Space, lost it to the system, and had no
        // way to open at all. Registration walks a fallback list and reports
        // the combination that actually won.
        let hotkeys = match crate::hotkey::HotkeyManager::register(
            hotkey_chord.clone(),
            crate::hotkey::fallbacks(),
        ) {
            Ok(manager) => {
                if manager.chord() != &hotkey_chord {
                    tracing::warn!(
                        target: "flint",
                        requested = %hotkey_chord,
                        registered = %manager.chord(),
                        "configured hotkey was taken; using a fallback"
                    );
                }
                tracing::info!(target: "flint", "hotkey registered: {}", manager.chord());
                Some(manager)
            }
            Err(error) => {
                tracing::error!(target: "flint", %error, "hotkey registration failed");
                None
            }
        };

        // The host and the plugin hotkey manager are created here, before the
        // window: both own main-thread objects that must not be built inside
        // a window callback (the clipboard monitor starts Carbon timers, and
        // a second GlobalHotKeyManager created during `Window::new` made
        // Carbon's InstallEventHandler fail with a stale errno on this
        // system). The view wires the services and discovers plugins.
        let host = flint_host::Host::new(
            Some(flint_platform::plugins_dir()),
            Some(flint_platform::data_dir()),
        );
        // The plugin hotkey manager is created before the window (a second
        // Carbon manager cannot exist per process, so it shares the
        // launcher's) and passed into the view by value.
        let plugin_hotkeys = Arc::new(crate::plugin_hotkeys::PluginHotkeys::new(
            host.engine(),
            flint_platform::config_path(),
        ));
        // GPUI sets a Regular activation policy during startup, which puts the
        // launcher in the Dock. Re-apply the accessory policy afterwards.
        crate::mac_window::set_accessory_policy();
        // Keep AppKit's touch bar finder away: it crashes on window-activation
        // churn (macOS 27 bug). An accessory launcher has no touch bar.
        crate::mac_window::disable_touch_bar();
        // Belt and braces: even when the finder does run, a repeated
        // invalidation of its observation is ignored instead of aborting.
        if crate::mac_window::install_touch_bar_guard() {
            tracing::info!(target: "flint", "touch bar observation guard installed");
        }

        // Carries the NSWindow handle out of the window-creation closure, which
        // runs before the controller loop is set up.
        let native_slot = std::rc::Rc::new(std::cell::Cell::new(
            crate::mac_window::NativeWindow::invalid(),
        ));

        // Keep the index current for the life of the process. Created here so
        // the handle outlives the window closure and is dropped exactly once.
        //
        // The roots are resolved because change events carry resolved paths,
        // then put back in plain form: `canonicalize` on Windows returns
        // `\\?\C:\` verbatim paths, and whatever the scan stores is what a
        // result row shows.
        let mut watcher = {
            let roots: Vec<std::path::PathBuf> = flint_platform::full_disk_roots()
                .into_iter()
                .map(|root| {
                    flint_platform::plain_path(&root.path.canonicalize().unwrap_or(root.path))
                })
                .filter(|root| root.is_dir())
                .collect();

            // First launch with no index: build it now, in the background, and
            // let the panel open immediately. Doing it on the main thread would
            // freeze a window that does not exist yet - the user sees nothing
            // for however long a full disk takes.
            if needs_build {
                tracing::info!(target: "flint", "no index yet; building one in the background");
                let scan_roots: Vec<flint_platform::Root> = roots
                    .iter()
                    .map(|path| flint_platform::Root::new(path.clone(), usize::MAX))
                    .collect();
                flint_platform::index_watch::rescan_in_background(
                    index.clone(),
                    scan_roots,
                    flint_platform::index_path(),
                );
            }

            flint_platform::index_watch::IndexWatcher::new(index.clone(), roots)
                .start(flint_platform::index_path())
        };

        // Shared flag: the window visibility observer sets it, the controller
        // loop checks it.
        let hide_requested = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));

        let _hide_requested_for_window = hide_requested.clone();

        // "Show me" requests from a second launch arrive on this channel.
        // Created before the window: the controller (registered in the
        // window's build callback) captures them.
        let (show_tx, show_rx) = std::sync::mpsc::channel::<()>();

        // Double-tap Shift is a second door to the same room: it pushes onto
        // the same channel a second launch uses, so there is one show path.
        {
            let summon_tx = show_tx.clone();
            if crate::double_shift::start(move || {
                let _ = summon_tx.send(());
            }) {
                tracing::info!(target: "flint", "double-tap Shift armed");
            }
        }

        if let Err(error) =
            flint_platform::instance::serve(&flint_platform::data_dir(), move || {
                let _ = show_tx.send(());
            })
        {
            tracing::warn!(target: "flint", %error, "could not listen for other launches");
        }
        let show_rx = std::sync::Arc::new(std::sync::Mutex::new(show_rx));

        let open_task = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some(SharedString::from("Flint")),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(TRAFFIC_LIGHTS.0), px(TRAFFIC_LIGHTS.1))),
                }),
                kind: WindowKind::PopUp,
                focus: !hidden,
                show: !hidden,
                is_movable: true,
                is_resizable: false,
                // Blurred rather than Transparent: this is what creates the
                // NSVisualEffectView that the frosted and glass modes tint.
                // Solid mode covers it with an opaque panel, so one window
                // setting serves all three modes.
                window_background: WindowBackgroundAppearance::Blurred,
                window_min_size: None,
                ..Default::default()
            },
            {
                let native_slot = native_slot.clone();
                move |window, cx| {
                    let index = index.clone();
                    let watcher = watcher.take();
                    let host = host.clone();
                    let plugin_hotkeys = plugin_hotkeys.clone();
                    let view = cx.new(move |cx| {
                        LauncherView::new(
                            index,
                            keymap.clone(),
                            watcher,
                            initial,
                            host,
                            plugin_hotkeys,
                            cx,
                        )
                    });

                    // Dismissal is polled per frame in the controller
                    // (occlusion state), not observed: the observer
                    // delivers through a task that never runs here.

                    // The launcher must be typeable the instant it appears: no
                    // "click the box first" step. This is the single most common
                    // way launchers feel slow.
                    // A launcher is a transient panel: the buttons are
                    // redundant and they crowd the search field.
                    crate::mac_window::hide_traffic_lights(window);
                    // The window-level touch bar: the finder observes per-window
                    // responder state too, and the app-level nil does not stop
                    // it (macOS 27 bug). An accessory launcher has no touch bar.
                    crate::mac_window::disable_touch_bar_for_window(window);
                    // Below the input method's candidate window, above
                    // everything else. GPUI's PopUp level would cover the
                    // candidates when typing Chinese.
                    crate::mac_window::lower_below_input_method(window);

                    // The controller rides the window's own frame source.
                    // Tasks spawned during startup never run in this gpui
                    // build; `on_next_frame` fires every frame and re-arms
                    // itself - but only while the window is visible. When
                    // the launcher is hidden the frame source stops, so
                    // the hotkey, tray and second-launch summons are
                    // watched by a dedicated thread instead (below).
                    let summon = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    let summon_plugins =
                        std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                    // The tray object itself is not Send and stays on the
                    // main thread in the controller; the watcher parses the
                    // crate-global menu channel directly.
                    let hotkey_id = hotkeys.as_ref().map(|hotkeys| hotkeys.hotkey_id());
                    // Plugin shortcuts work while the launcher is hidden:
                    // the watcher thread receives their system events and
                    // asks the plugin what the press means.
                    let plugin_hotkeys = view.read(cx).plugin_hotkeys.clone();
                    let state = std::rc::Rc::new(ControllerState {
                        hotkeys,
                        native_slot: native_slot.clone(),
                        view: view.clone(),
                        ticks: std::sync::atomic::AtomicU64::new(0),
                        blink_at: std::cell::Cell::new(std::time::Instant::now()),
                        summon: summon.clone(),
                        summon_plugins: summon_plugins.clone(),
                        prompt_dialog: std::cell::RefCell::new(None),
                    });
                    // Click-away dismissal: watch every mouse-down on the
                    // system. Installs once, on the main thread, and lives
                    // as long as the app.
                    if !crate::mac_window::arm_global_click_monitor() {
                        tracing::warn!(target: "flint", "click-away monitor unavailable");
                    }
                    #[cfg(target_os = "windows")]
                    {
                        crate::mac_window::arm_click_away_for_window(window);
                    }

                    // No first tick here: running entity updates inside the
                    // build callback holds borrows that AppKit's keyboard
                    // notification observer needs, and the collision aborts
                    // the process (panic-in-panic) about once every ten
                    // launches. The frame source delivers the first tick on
                    // the first frame instead.
                    rearm(&state, window);

                    // The watcher thread keeps everything alive that must
                    // work while the launcher is hidden: the hotkey, the
                    // tray menu, and the second-launch / double-Shift
                    // summon channel. The tray and hotkey objects
                    // themselves are not Send, but their events arrive
                    // through crate-global channels, which a plain thread
                    // can drain. A summon is shown natively from the main
                    // queue (the tick is not running yet) and flagged for
                    // the next tick to focus the input.
                    {
                        use tray_icon::menu::MenuEvent;

                        let native = crate::mac_window::native_handle(window);
                        let prompt_wake = view.read(cx).prompt_wake.clone();
                        let show_rx = show_rx;
                        std::thread::Builder::new()
                            .name("flint-watcher".to_string())
                            .spawn(move || {
                                loop {
                                    let mut summon_now = false;

                                    // The hotkey: its channel is global, and
                                    // the manager itself lives on the main
                                    // thread. Drain every event: the main
                                    // launcher chord and every plugin chord
                                    // share the channel.
                                    while let Ok(event) =
                                        crate::hotkey::GlobalHotKeyEvent::receiver().try_recv()
                                    {
                                        if event.state != crate::hotkey::HotKeyState::Pressed {
                                            continue;
                                        }
                                        if Some(event.id()) == hotkey_id {
                                            summon_now = true;
                                        } else if let crate::plugin_hotkeys::HotkeyEffect::NeedSummon =
                                            plugin_hotkeys.invoke(event.id())
                                        {
                                            // A new window was queued in the
                                            // controller's tick, which only
                                            // runs while the launcher is on
                                            // screen.
                                            summon_now = true;
                                        }
                                    }

                                    // Second launches and double-Shift.
                                    if show_rx
                                        .lock()
                                        .map(|rx| rx.try_recv().is_ok())
                                        .unwrap_or(false)
                                    {
                                        summon_now = true;
                                    }

                                    // A capability prompt queued while the
                                    // launcher was hidden (a plugin's own
                                    // window asked for it): the tick is not
                                    // running, so the window has to be shown
                                    // for the dialog to be visible.
                                    if prompt_wake
                                        .swap(false, std::sync::atomic::Ordering::Relaxed)
                                    {
                                        summon_now = true;
                                    }

                                    // The tray menu and the icon click.
                                    while let Ok(event) = MenuEvent::receiver().try_recv() {
                                        use crate::tray::TrayCommand;
                                        match crate::tray::parse_menu_id(&event.id.0) {
                                            Some(TrayCommand::Show) => summon_now = true,
                                            Some(TrayCommand::ShowPlugins) => {
                                                summon_plugins.store(
                                                    true,
                                                    std::sync::atomic::Ordering::Relaxed,
                                                );
                                                summon_now = true;
                                            }
                                            Some(TrayCommand::FocusWindow(id)) => {
                                                crate::plugin_windows::focus_window_id(id);
                                            }
                                            Some(TrayCommand::HideAll) => {
                                                crate::plugin_windows::hide_all_windows();
                                            }
                                            Some(TrayCommand::CloseAll) => {
                                                crate::plugin_windows::close_all_windows();
                                            }
                                            Some(TrayCommand::Quit) => {
                                                // Quit: terminate from the main
                                                // queue; the tick is not
                                                // reliable when hidden.
                                                crate::mac_window::terminate_app();
                                            }
                                            None => {}
                                        }
                                    }
                                    if crate::tray::take_icon_click() {
                                        summon_now = true;
                                    }

                                    if summon_now {
                                        summon.store(true, std::sync::atomic::Ordering::Relaxed);
                                        crate::mac_window::dispatch_on_main(move || {
                                            crate::mac_window::show_activated_raw(native);
                                        });
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(16));
                                }
                            })
                            .expect("watcher thread");
                    }

                    let handle = view.read(cx).focus_handle(cx);
                    window.focus(&handle, cx);
                    // Captured here, while a `&Window` is in hand; the
                    // controller loop uses it without needing a borrow.
                    native_slot.set(crate::mac_window::native_handle(window));
                    // Mount the kit Root around the launcher: overlay layers
                    // (notifications, dialogs) live there. The launcher paints
                    // its own panel + glass, so Root's surface stays transparent.
                    cx.new(|cx| {
                        gpui_component::Root::new(view, window, cx).bg(gpui::transparent_black())
                    })
                }
            },
        );

        // Something must poll the open task: in this gpui build the window
        // only materialises when a spawned task awaits it. The controller
        // itself rides the window's frame source (see the build callback).
        cx.spawn(async move |_cx: &mut gpui::AsyncApp| {
            let _window = open_task.await.expect("failed to open launcher window");
        })
        .detach();
    });
    Ok(())
}

/// State carried by one controller tick. The window's frame source drives
/// the ticks - which stop while the launcher is hidden, so nothing that must
/// work while hidden (the hotkey, the tray, second-launch summons) lives in
/// the tick: the watcher thread owns those.
struct ControllerState {
    /// Owned for its lifetime: dropping this unregisters the global hotkey,
    /// which must survive for the whole app. The watcher thread polls the
    /// crate-global event channel with a copied id; it never touches this.
    #[allow(dead_code)]
    hotkeys: Option<crate::hotkey::HotkeyManager>,
    native_slot: std::rc::Rc<std::cell::Cell<crate::mac_window::NativeWindow>>,
    view: gpui::Entity<LauncherView>,
    ticks: std::sync::atomic::AtomicU64,
    /// When the caret last changed colour. Wall-clock, not a frame count:
    /// frames are demand-driven, so a count is not a duration.
    blink_at: std::cell::Cell<std::time::Instant>,
    /// Set by the watcher thread on a summon; consumed by the next tick,
    /// which then focuses the input and applies the show guard.
    summon: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Summon that should also open the plugins page (tray menu).
    summon_plugins: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The prompt currently shown as a kit alert dialog over the launcher:
    /// what it shows and the kit dialog id, so the tick can close or replace
    /// it when the view's prompt state changes.
    prompt_dialog: std::cell::RefCell<Option<(PromptDialogKey, gpui_component::dialog::DialogId)>>,
}

/// One controller tick: drain the hotkey channel, apply pending
/// show/hide requests, poll the tray, blink the caret. Re-arms itself on
/// the window's next frame, so the frame source keeps it alive.
fn controller_tick(
    state: &std::rc::Rc<ControllerState>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) {
    state
        .ticks
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

    // The caret blinks on the wall clock, not on the frame counter. Frame
    // delivery is demand-driven: an idle panel still ticks, but at whatever
    // rate the display link hands out frames, so "every 60 ticks" measured
    // nothing. It also used to sit after the show/hide early return below,
    // which meant it only ran on the rare frame something was shown or
    // hidden - the caret never changed colour at all.
    const CARET_BLINK: std::time::Duration = std::time::Duration::from_millis(530);
    let now = std::time::Instant::now();
    if now.duration_since(state.blink_at.get()) >= CARET_BLINK {
        state.blink_at.set(now);
        state.view.update(cx, |view, cx| {
            view.caret_on = !view.caret_on;
            cx.notify();
        });
    }

    // A notice is a message, not a state: once its moment has passed it goes
    // away by itself. Checked here because the frame source is what is already
    // running; nothing else has to be woken for it. Without this the deadline
    // was written and never read, and "树形字号 16" outlived the settings page.
    let notice_expired = state.view.update(cx, |view, cx| {
        if view.notice_until.is_some_and(|until| now >= until) && view.state.clear_notice() {
            view.notice_until = None;
            cx.notify();
            true
        } else {
            false
        }
    });
    if notice_expired {
        state.view.read(cx).sync_window_size(window);
    }

    // The Quick Look panel can dismiss itself (Esc in the panel, the app
    // resigning active). Keep the view's flag in step with what is actually
    // on screen: a stale `true` left the search box non-editable and made the
    // next Space press a no-op "close".
    state.view.update(cx, |view, cx| {
        if view.quicklook_open && !crate::quicklook::is_open() {
            // The open call is spawned out of the key handler and the panel
            // appears a turn later. Until the grace period passes, "not
            // visible yet" is not "closed".
            let settled = view
                .quicklook_opened_at
                .is_none_or(|at| at.elapsed() > std::time::Duration::from_millis(600));
            if settled {
                view.quicklook_open = false;
                view.quicklook_opened_at = None;
                cx.notify();
            }
        } else if view.quicklook_open {
            // Visible: nothing left to wait for.
            view.quicklook_opened_at = None;
        }
    });

    // Move keyboard focus between the kit search box and the launcher root
    // when the live surface changed (page switch, first frame after the
    // search Input was created). Happens here rather than in render: calling
    // `window.focus` during a render pass re-enters GPUI's draw cycle.
    let focus_change = state.view.update(cx, |view, cx| view.take_focus_change(cx));
    if let Some(handle) = focus_change {
        window.focus(&handle, cx);
    }

    // Host confirmations: the worker pushed a request; show it as the modal
    // prompt, one at a time - the prompt UI is single-request. Drained before
    // the show/hide split because a plugin window can raise a prompt while
    // the launcher is hidden: waiting for a summon nobody asked for leaves
    // the plugin blocked on a dialog that is not on screen.
    let prompt_raised = state.view.update(cx, |view, cx| {
        if view.state.prompt.is_none()
            && let Some(request) = view.prompts.lock().unwrap_or_else(|e| e.into_inner()).pop()
        {
            view.state.prompt = Some(request);
            view.focus_prompt = true;
            cx.notify();
            true
        } else {
            false
        }
    });

    // A prompt that just appeared needs the taller modal window; the flag
    // is set by the drain above, the size applies on this frame.
    let prompt_just_shown = state
        .view
        .update(cx, |view, _cx| std::mem::take(&mut view.focus_prompt));
    if prompt_just_shown {
        state.view.read(cx).sync_window_size(window);
    }
    // Dismissal: another application became frontmost after the panel had
    // the user's focus - a click on another window or the desktop.
    // `observe_window_activation` used to deliver this; its delivery runs
    // through a task that never runs in this gpui build, so the frontmost
    // application is read directly each tick. The panel is a non-activating
    // NSPanel, so key-window state is useless here (see `is_frontmost_app`).
    // A window that never had the focus (launched in the background) is not
    // a dismissal: it waits for the hotkey instead.
    // Summons (hotkey, tray, second launch, double-Shift) arrive through
    // the watcher thread, which has already shown the window natively; the
    // tick applies the UI half: the show guard, and focusing the input.
    // A launch-triggered show needs a longer guard than a hotkey: the
    // second process exits moments later, and the focus hand-off that
    // follows would otherwise be read as "the user clicked away" and
    // hide the window we were just asked to show.
    if state
        .summon
        .swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        // A click that happened while the launcher was hidden is stale, not
        // a dismissal: the monitor cannot know visibility, the tick does.
        let _ = crate::mac_window::take_click_away();
        state.view.update(cx, |view, _cx| {
            view.pending_show = true;
            view.has_been_active = true;
            view.suppress_hide_until =
                Some(std::time::Instant::now() + std::time::Duration::from_millis(400));
        });
    }
    if state
        .summon_plugins
        .swap(false, std::sync::atomic::Ordering::Relaxed)
    {
        state.view.update(cx, |view, cx| {
            view.open_page(crate::page::PageBody::Plugins);
            cx.notify();
        });
    }

    // Open plugin tabs requested since the last tick. This
    // must happen here, not in the event callback that received the
    // request: only tasks spawned from the frame tick run (this gpui
    // build's scheduling), and open_window is spawn-driven.
    {
        let engine = state.view.read(cx).engine.clone();
        // Shortcut-driven opens are queued by the watcher thread (it cannot
        // call open_window itself). Turn them into ordinary pending specs
        // here, before the drain below, so they share the one open path.
        let hotkey_opens = state.view.read(cx).plugin_hotkeys.take_pending_opens();
        if !hotkey_opens.is_empty() {
            state.view.update(cx, |view, cx| {
                for (owner, request) in hotkey_opens {
                    view.open_detached_request(owner, request, cx);
                }
            });
        }
        let specs: Vec<_> = state.view.update(cx, |view, _cx| {
            std::mem::take(&mut view.pending_plugin_open)
        });
        for spec in specs {
            crate::workspace::open_tab(cx, engine.clone(), spec);
        }
    }

    // The tray's "打开的窗口" submenu is refreshed by the tab registry when a
    // tab opens or closes (`plugin_windows::register` / `unregister`), so it
    // stays current even while the launcher is hidden and this tick is not
    // running.

    // Step aside for a plugin window: the panel resigns key to the plugin
    // window when it opens, and that is the moment to hide - never before,
    // or the app deactivates and the Normal window opens behind everything.
    if !state.view.read(cx).detached.is_empty() && !crate::mac_window::is_panel_key(window) {
        state.view.update(cx, |view, _cx| {
            if !view.pending_hide {
                view.pending_hide = true;
            }
        });
    }

    // A panel launched visible (app icon, login item) never goes through the
    // summon path, so nothing set `has_been_active`; click-away then ignored
    // every click for the life of the process. Seeing the panel on screen is
    // the condition the flag is meant to record. Hidden panels stay false, so
    // a click that happened before the launcher appeared is still ignored.
    let has_been_active = state.view.read(cx).has_been_active;
    if !has_been_active && crate::mac_window::is_visible(window) {
        state
            .view
            .update(cx, |view, _cx| view.has_been_active = true);
    }

    // Click-away dismissal: the global monitor saw a mouse-down outside the
    // launcher while it was on screen. The panel is a non-activating NSPanel,
    // so neither key-window state nor the frontmost application can tell a
    // click away from normal use - the monitor is the one signal that works.
    if crate::mac_window::take_click_away() && crate::mac_window::is_visible(window) {
        state.view.update(cx, |view, _cx| {
            if view.has_been_active
                && !view
                    .suppress_hide_until
                    .is_some_and(|until| std::time::Instant::now() < until)
            {
                view.save_pages();
                view.pending_hide = true;
            }
        });
    }

    // Program icons (Windows): the extraction worker answered since the
    // last frame. One wake-up per frame is enough - the refresh re-reads
    // every visible row, so the rest of the queue resolves with it.
    if state
        .view
        .read(cx)
        .icon_worker
        .as_ref()
        .is_some_and(|worker| worker.updates.try_recv().is_ok())
    {
        state.view.update(cx, |view, cx| {
            view.refresh_icons();
            cx.notify();
        });
    }

    // Query answers arrive on their own thread; the frame thread is where they
    // are allowed to touch the view. Nothing here blocks: an empty channel is
    // the common case.
    state.view.update(cx, |view, cx| {
        if view.drain_query() {
            cx.notify();
        }
    });

    // A moved panel remembers where it is, per screen.
    let panel_window: &gpui::Window = window;
    state
        .view
        .update(cx, |view, cx| view.observe_panel_corner(panel_window, cx));

    // Forget plugin tabs that closed themselves; the strip would keep
    // offering dead tabs forever otherwise.
    if state.view.update(cx, |view, _cx| view.prune_detached()) {
        state.view.update(cx, |view, _cx| {
            view.save_pages();
        });
    }

    // The plugin manager refreshes its registry when it becomes the active
    // page, and drains the background fetch / install results here. All three
    // steps are non-blocking: network work lives on its own threads.
    {
        let entered = state.view.update(cx, |view, _cx| {
            let is_plugins = view.state.active_body() == &crate::page::PageBody::Plugins;
            let entered = is_plugins && !view.plugins_page_active;
            view.plugins_page_active = is_plugins;
            if entered {
                view.enter_plugins_page();
            }
            entered
        });
        if entered {
            state.view.update(cx, |_, cx| cx.notify());
        }

        let registry_result = state.view.update(cx, |view, _cx| {
            match view.registry_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(value)) => {
                    view.registry_rx = None;
                    Some(value)
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    view.registry_rx = None;
                    Some((false, Err("后台线程异常退出".to_string())))
                }
                _ => None,
            }
        });
        if let Some((manual, result)) = registry_result {
            state.view.update(cx, |view, cx| {
                view.registry_fetched_at = Some(std::time::Instant::now());
                match result {
                    Ok((index, stale)) => {
                        view.registry_index = Some(index);
                        view.registry_error = stale;
                        if manual {
                            view.notify(if view.registry_error.is_some() {
                                "拉取失败，显示的是缓存"
                            } else {
                                "已拉取最新插件列表"
                            });
                        }
                    }
                    Err(error) => {
                        view.notify(format!("拉取失败: {error}"));
                        view.registry_error = Some(error);
                    }
                }
                cx.notify();
            });
        }

        let install_result = state.view.update(cx, |view, _cx| {
            match view.install_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(outcome)) => {
                    view.install_rx = None;
                    Some(Ok(outcome))
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    view.install_rx = None;
                    Some(Err(()))
                }
                _ => None,
            }
        });
        if let Some(result) = install_result {
            state.view.update(cx, |view, cx| {
                view.installing = None;
                match result {
                    Ok(outcome) => match outcome.result {
                        Ok(()) => {
                            // Load the new plugin immediately; the two-second
                            // directory poll would get there too, just later.
                            view.host.discover();
                            view.notify(format!(
                                "{} 已{}到 {}",
                                outcome.name,
                                if outcome.is_update {
                                    "更新"
                                } else {
                                    "安装"
                                },
                                outcome.version
                            ));
                        }
                        Err(error) => view.notify(format!("安装失败: {error}")),
                    },
                    Err(()) => view.notify("安装线程异常退出"),
                }
                cx.notify();
            });
        }
    }

    // Host release check and download: both run off the main thread, their
    // results land here. An available release raises the prompt once.
    {
        let update_result = state.view.update(cx, |view, _cx| {
            match view.update_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(outcome)) => {
                    view.update_rx = None;
                    Some(outcome)
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    view.update_rx = None;
                    None
                }
                _ => None,
            }
        });
        if let Some(flint_host::update::Outcome::Available {
            current,
            latest,
            release,
        }) = update_result
        {
            // A release with nothing for this platform has nothing to offer:
            // the dialog's only button would end in "no asset for …".
            if release.asset_for(flint_platform::platform_key()).is_none() {
                tracing::info!(
                    target: "flint",
                    latest = ?latest,
                    "a newer Flint exists but ships no package for this platform"
                );
            } else {
                state.view.update(cx, |view, cx| {
                    if view.update_prompt.is_none() {
                        view.update_prompt = Some(UpdatePrompt {
                            current,
                            latest,
                            release,
                        });
                        cx.notify();
                    }
                });
            }
        }

        let download_result = state.view.update(cx, |view, _cx| {
            match view.update_download_rx.as_ref().map(|rx| rx.try_recv()) {
                Some(Ok(result)) => {
                    view.update_download_rx = None;
                    Some(result)
                }
                Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => {
                    view.update_download_rx = None;
                    Some(Err("下载线程异常退出".to_string()))
                }
                _ => None,
            }
        });
        if let Some(result) = download_result {
            match result {
                Ok(()) => {
                    state.view.update(cx, |view, cx| {
                        view.notify("更新已下载并校验，正在替换并重启…");
                        cx.notify();
                    });
                    // The helper is already waiting for this PID to exit; it
                    // swaps the staged version in and starts it.
                    cx.quit();
                    return;
                }
                Err(error) => {
                    state.view.update(cx, |view, cx| {
                        view.notify(format!("更新失败：{error}"));
                        cx.notify();
                    });
                }
            }
        }
    }

    let (show, hide) = state.view.update(cx, |view, _cx| {
        let show = std::mem::take(&mut view.pending_show);
        let hide = std::mem::take(&mut view.pending_hide);
        (show, hide)
    });
    if !show && !hide {
        // Nothing to apply this frame; still mirror any prompt changes. Only
        // while the window is on screen: a dialog opened while hidden would
        // lose focus to the launcher on the next summon.
        if crate::mac_window::is_visible(window) {
            reconcile_prompt_dialog(state, window, cx, false);
        } else if prompt_raised {
            // A plugin window can ask for a high-risk capability while the
            // launcher is hidden (the plugin's own window is the one on
            // screen). The dialog lives over the launcher, so bring it up
            // like a summon - with the same guard against the activation
            // churn being read as a click-away.
            let _ = crate::mac_window::take_click_away();
            state.view.update(cx, |view, _cx| {
                view.pending_show = true;
                view.has_been_active = true;
                view.suppress_hide_until =
                    Some(std::time::Instant::now() + std::time::Duration::from_millis(400));
            });
        }
        rearm(state, window);
        return;
    }

    // The native calls go through `native_show` / `native_hide`: on Windows
    // they must not run inside this frame's App borrow (see there).
    if hide {
        // Whatever the closing page said stays with it: a notice is not a
        // greeting for the next summon.
        state.view.update(cx, |view, cx| {
            view.forget_page_feedback();
            // A composition that is still marked when the panel disappears
            // comes back on the next summon. Commit the typed text and drop
            // the preedit before the window is ordered out.
            view.settle_ime(window, cx);
            // The window is still where the user left it. Dismissal is the
            // last guaranteed moment to remember that.
            view.observe_panel_corner(window, cx);
        });
        crate::mac_window::discard_marked_text(state.native_slot.get());
        // A preview panel is a separate window: hiding the launcher must take
        // it down too, otherwise it lingers over the desktop after dismissal.
        if state
            .view
            .update(cx, |view, _cx| std::mem::take(&mut view.quicklook_open))
        {
            crate::quicklook::close();
        }
        native_hide(state.native_slot.get(), cx);
    }
    if show {
        let detected = std::time::Instant::now();
        // Follow the mouse to its display before showing: if the pointer is on a
        // different screen than the panel was last used on, move the (still
        // hidden) window there first, so it never appears on the wrong monitor.
        // A single-screen setup never moves, because the display matches.
        #[cfg(target_os = "macos")]
        {
            let displays = display_frames(cx);
            let mouse = crate::mac_window::mouse_in_gpui_space();
            let target = state.view.update(cx, |view, _cx| {
                view.summon_corner(&displays, mouse, PANEL_WIDTH, PANEL_HEIGHT)
            });
            if let Some((x, y)) = target {
                crate::mac_window::move_panel_to_gpui(
                    state.native_slot.get(),
                    f64::from(x),
                    f64::from(y),
                    f64::from(PANEL_HEIGHT),
                );
            }
        }
        // Order the window in first, then activate the app. Activating first
        // makes the still-hidden window report itself inactive, which the
        // blur observer treats as a dismissal and hides it again.
        native_show(state.native_slot.get(), cx);
        // The activation churn wakes the touch bar finder (macOS 27 bug):
        // say the app has no touch bar again, right at the churn moment.
        crate::mac_window::disable_touch_bar();
        cx.activate(true);
        let handle = state
            .view
            .update(cx, |view, cx| view.active_focus_handle(cx));
        window.activate_window();
        window.focus(&handle, cx);
        window.refresh();
        tracing::info!(
            target: "flint",
            activate_us = detected.elapsed().as_micros() as u64,
            "hotkey pressed: window activated"
        );
    }

    // Mirror the view's modal prompt (permission / update / install) into a
    // kit alert dialog over the launcher. Runs after the show/hide focus
    // handling so a prompt dialog opened on the summon tick keeps focus. The
    // dialog owns Enter/Esc and its buttons; the view state stays the single
    // source of truth. Not on a hide: `native_hide` may still be pending, so
    // the window can report itself visible for this one frame.
    if !hide && crate::mac_window::is_visible(window) {
        reconcile_prompt_dialog(state, window, cx, show);
    }

    // Re-arm for the next frame.
    rearm(state, window);
}

/// Show the window natively from the controller tick.
///
/// Windows: the frame callback that runs the tick still holds GPUI's App
/// borrow, and `ShowWindow` / `SetForegroundWindow` hand keyboard focus over
/// through the input method and the shell, which pump the Win32 message
/// queue while they follow. A keystroke queued at that moment was dispatched
/// re-entrantly into the borrow and dropped ("RefCell already borrowed" - in
/// one manual session, twenty times). A foreground task runs the same call
/// once the borrow is gone; the summon path has already shown the window
/// natively from the watcher thread, so nothing in this frame depends on
/// the call having run.
#[cfg(target_os = "windows")]
fn native_show(native: crate::mac_window::NativeWindow, cx: &mut gpui::App) {
    cx.foreground_executor()
        .spawn(async move {
            crate::mac_window::show_raw(native);
        })
        .detach();
}

#[cfg(not(target_os = "windows"))]
fn native_show(native: crate::mac_window::NativeWindow, _cx: &mut gpui::App) {
    crate::mac_window::show_raw(native);
}

/// Hide the window natively from the controller tick; see `native_show`.
#[cfg(target_os = "windows")]
fn native_hide(native: crate::mac_window::NativeWindow, cx: &mut gpui::App) {
    cx.foreground_executor()
        .spawn(async move {
            crate::mac_window::hide_raw(native);
        })
        .detach();
}

#[cfg(not(target_os = "windows"))]
fn native_hide(native: crate::mac_window::NativeWindow, _cx: &mut gpui::App) {
    crate::mac_window::hide_raw(native);
}

/// Run one blocking platform call on its own thread.
///
/// Opening a path and revealing a folder shell out, and on Windows
/// `CreateProcessW` (and the shell behind it) pumps the Win32 message loop.
/// Pumped inside an App borrow - a key handler is one - a queued keystroke
/// or click is dispatched re-entrantly and dropped. The call also blocked
/// the UI for the lifetime of the helper process; out here it blocks
/// nobody. Errors are logged, not returned: by the time they are known the
/// launcher has usually hidden itself.
fn off_ui_thread(name: &'static str, work: impl FnOnce() + Send + 'static) {
    if let Err(error) = std::thread::Builder::new()
        .name(format!("flint-{name}"))
        .spawn(work)
    {
        tracing::error!(target: "flint", %error, "could not start the {name} thread");
    }
}

/// Register the next tick on the window's frame source.
fn rearm(state: &std::rc::Rc<ControllerState>, window: &mut gpui::Window) {
    let state = std::rc::Rc::clone(state);
    window.on_next_frame(move |w, c| controller_tick(&state, w, c));
}

/// Keep the kit alert dialog in step with the view's modal prompt state.
///
/// The prompt state (permission request, update offer, install confirmation)
/// is driven by the host and the view's key/button handling; this mirrors it
/// into the window's dialog layer and replaces or closes the dialog when the
/// state changes.
fn reconcile_prompt_dialog(
    state: &std::rc::Rc<ControllerState>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
    force_reopen: bool,
) {
    let snapshot = state.view.update(cx, |view, _cx| view.prompt_snapshot());
    let desired = snapshot.as_ref().map(PromptSnapshot::key);
    let current = state.prompt_dialog.borrow().clone();
    if !force_reopen && current.as_ref().map(|(key, _)| key.clone()) == desired {
        return;
    }
    if let Some((_, id)) = current {
        window.close_dialog_by_id(id, cx);
    }
    *state.prompt_dialog.borrow_mut() = None;
    let Some(snapshot) = snapshot else {
        return;
    };
    let key = snapshot.key();
    let view = state.view.downgrade();
    let id = window.open_alert_dialog(cx, move |alert, _window, cx| {
        prompt_alert(alert, snapshot.clone(), view.clone(), cx)
    });
    *state.prompt_dialog.borrow_mut() = Some((key, id));
}

fn answer_prompt_from(
    view: &WeakEntity<LauncherView>,
    decision: flint_host::confirm::Decision,
    window: &mut Window,
    cx: &mut App,
) {
    if let Some(view) = view.upgrade() {
        view.update(cx, |view, cx| {
            view.state.answer_prompt(decision);
            view.sync_window_size(window);
            cx.notify();
        });
    }
}

/// Build the kit alert dialog for the current modal prompt.
fn prompt_alert(
    alert: AlertDialog,
    snapshot: PromptSnapshot,
    view: WeakEntity<LauncherView>,
    cx: &mut App,
) -> AlertDialog {
    use flint_host::confirm::Decision;
    let theme = view
        .upgrade()
        .map(|view| view.read(cx).state.theme())
        .unwrap_or_else(Theme::dark);
    match snapshot {
        PromptSnapshot::Permission {
            plugin,
            capability,
            risk,
            headline,
            details,
            consequence,
        } => {
            let shown = details
                .len()
                .min(flint_host::ConfirmationRequest::MAX_DETAILS);
            let mut body = div().flex().flex_col().gap(px(4.0));
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(color(theme.accent))
                            .child(capability),
                    )
                    .child(
                        div()
                            .text_size(px(10.5))
                            .text_color(color(theme.hint_text))
                            .child(risk.to_string()),
                    ),
            );
            body = body.child(
                div()
                    .text_size(px(14.0))
                    .text_color(color(theme.item_text))
                    .child(headline),
            );
            for line in details.iter().take(shown) {
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.item_subtitle))
                        .child(line.clone()),
                );
            }
            if details.len() > shown {
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child(format!("还有 {} 项", details.len() - shown)),
                );
            }
            body = body.child(
                div()
                    .mt(px(2.0))
                    .text_size(px(11.0))
                    .text_color(color(theme.hint_text))
                    .child(consequence),
            );

            let v_once = view.clone();
            let v_always = view.clone();
            let v_deny = view.clone();
            let v_ok = view.clone();
            let v_cancel = view.clone();
            let footer = DialogFooter::new()
                .child(Button::new("perm-deny").label("拒绝").ghost().on_click(
                    move |_event, window, cx| {
                        answer_prompt_from(&v_deny, Decision::Deny, window, cx);
                        window.close_dialog(cx);
                    },
                ))
                .child(Button::new("perm-always").label("始终允许").on_click(
                    move |_event, window, cx| {
                        answer_prompt_from(&v_always, Decision::AllowAlways, window, cx);
                        window.close_dialog(cx);
                    },
                ))
                .child(
                    Button::new("perm-once")
                        .label("允许一次")
                        .primary()
                        .on_click(move |_event, window, cx| {
                            answer_prompt_from(&v_once, Decision::AllowOnce, window, cx);
                            window.close_dialog(cx);
                        }),
                );
            alert
                .title("插件请求权限")
                .description(plugin)
                .width(px(520.0))
                .child(body)
                .footer(footer)
                .on_ok(move |_event, window, cx| {
                    answer_prompt_from(&v_ok, Decision::AllowOnce, window, cx);
                    true
                })
                .on_cancel(move |_event, window, cx| {
                    answer_prompt_from(&v_cancel, Decision::Deny, window, cx);
                    true
                })
        }
        PromptSnapshot::Update {
            current,
            latest,
            notes,
        } => {
            let mut body = div().flex().flex_col().gap(px(4.0));
            for line in notes {
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.item_subtitle))
                        .child(line),
                );
            }
            body = body.child(
                div()
                    .mt(px(2.0))
                    .text_size(px(11.0))
                    .text_color(color(theme.hint_text))
                    .child(
                        "下载并按 SHA256 校验后，替换当前版本并自动重启；新版本启动失败会恢复旧版本。"
                            .to_string(),
                    ),
            );
            let v_ok = view.clone();
            let v_cancel = view.clone();
            alert
                .title("发现新版本")
                .description(format!("{current} → {latest}"))
                .width(px(520.0))
                .show_cancel(true)
                .ok_text("下载并重启")
                .cancel_text("稍后")
                .child(body)
                .on_ok(move |_event, window, cx| {
                    if let Some(view) = v_ok.upgrade() {
                        view.update(cx, |view, cx| {
                            view.start_update_download(cx);
                            view.sync_window_size(window);
                            cx.notify();
                        });
                    }
                    true
                })
                .on_cancel(move |_event, window, cx| {
                    if let Some(view) = v_cancel.upgrade() {
                        view.update(cx, |view, cx| {
                            view.update_prompt = None;
                            view.sync_window_size(window);
                            cx.notify();
                        });
                    }
                    true
                })
        }
        PromptSnapshot::Install { entry, is_update } => {
            let mut body = div().flex().flex_col().gap(px(3.0));
            if !entry.summary.is_empty() {
                body = body.child(
                    div()
                        .text_size(px(11.0))
                        .text_color(color(theme.item_subtitle))
                        .child(entry.summary.clone()),
                );
            }
            if entry.capabilities.is_empty() {
                body = body.child(
                    div()
                        .mt(px(4.0))
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child("它不申请任何权限。".to_string()),
                );
            } else {
                body = body.child(
                    div()
                        .mt(px(4.0))
                        .text_size(px(11.0))
                        .text_color(color(theme.hint_text))
                        .child("它会申请这些权限：".to_string()),
                );
                for capability in &entry.capabilities {
                    let high = capability.needs_confirmation();
                    body = body.child(
                        div()
                            .text_size(px(11.0))
                            .text_color(color(if high {
                                theme.accent
                            } else {
                                theme.item_subtitle
                            }))
                            .child(capability.disclosure()),
                    );
                }
            }
            if entry.has_high_risk() {
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .mt(px(2.0))
                        .when_some(
                            crate::ui_icons::icon("warning", color(theme.accent)),
                            |el, icon| el.child(icon.with_size(px(14.0))),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(color(theme.accent))
                                .child("含高风险权限，每次使用都需要你确认。".to_string()),
                        ),
                );
            }
            let v_ok = view.clone();
            let v_cancel = view.clone();
            alert
                .title(format!(
                    "{} {} {}",
                    if is_update { "更新" } else { "安装" },
                    entry.name,
                    entry.version
                ))
                .description(entry.id.clone())
                .width(px(520.0))
                .show_cancel(true)
                .ok_text(if is_update { "更新" } else { "安装" })
                .cancel_text("取消")
                .child(body)
                .on_ok(move |_event, window, cx| {
                    if let Some(view) = v_ok.upgrade() {
                        view.update(cx, |view, cx| {
                            view.confirm_install();
                            view.sync_window_size(window);
                            cx.notify();
                        });
                    }
                    true
                })
                .on_cancel(move |_event, window, cx| {
                    if let Some(view) = v_cancel.upgrade() {
                        view.update(cx, |view, cx| {
                            view.install_prompt = None;
                            view.sync_window_size(window);
                            cx.notify();
                        });
                    }
                    true
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flint_protocol::Capability;

    fn info(id: &str, name: &str) -> flint_host::PluginInfo {
        flint_host::PluginInfo {
            id: id.to_string(),
            name: name.to_string(),
            version: "0.1.0".to_string(),
            description: String::new(),
            keyword: None,
            capabilities: vec![],
            state: flint_host::PluginState::Enabled,
            dir: std::path::PathBuf::from("/tmp"),
            icon: None,
        }
    }

    fn entry(id: &str, name: &str) -> flint_host::registry::Entry {
        flint_host::registry::Entry {
            schema: flint_host::registry::SCHEMA.to_string(),
            id: id.to_string(),
            name: name.to_string(),
            summary: "does a thing".to_string(),
            repo: "https://github.com/you/thing".to_string(),
            version: "1.0.0".to_string(),
            release: None,
            commit: "9f2c1a3".to_string(),
            protocol: flint_host::registry::PROTOCOL,
            license: "MIT".to_string(),
            maintainer: "you".to_string(),
            capabilities: vec![Capability::UiWindow],
            standalone: false,
            assets: vec![],
        }
    }

    #[test]
    fn merge_groups_installed_first_then_available() {
        let installed = vec![info("dev.a", "Alpha")];
        let index = flint_host::registry::Index {
            entries: vec![entry("dev.a", "Alpha"), entry("dev.b", "Beta")],
        };
        let rows = merge_plugin_rows(&installed, Some(&index), "");
        let headers: Vec<&str> = rows
            .iter()
            .filter_map(|row| match row {
                PluginListRow::Header(label) => Some(*label),
                _ => None,
            })
            .collect();
        assert_eq!(headers, vec!["已安装", "可安装"]);
        // The installed plugin is not repeated under 可安装.
        let available: Vec<&str> = rows
            .iter()
            .filter_map(|row| match row {
                PluginListRow::Available(entry) => Some(entry.id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(available, vec!["dev.b"]);
        assert_eq!(plugin_selectable_count(&rows), 2);
    }

    #[test]
    fn merge_filters_both_groups() {
        let installed = vec![info("dev.a", "Alpha"), info("dev.json", "JSON 格式化器")];
        let index = flint_host::registry::Index {
            entries: vec![
                entry("dev.jsonfmt", "JSON 格式化器"),
                entry("dev.b", "Beta"),
            ],
        };
        let rows = merge_plugin_rows(&installed, Some(&index), "json");
        let names: Vec<String> = rows
            .iter()
            .filter_map(|row| match row {
                PluginListRow::Installed(info) => Some(info.name.clone()),
                PluginListRow::Available(entry) => Some(entry.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(names, vec!["JSON 格式化器", "JSON 格式化器"]);
        assert_eq!(plugin_selectable_count(&rows), 2);
    }

    #[test]
    fn plugin_window_scrolls_to_keep_the_selection_visible() {
        let mut rows = vec![PluginListRow::Header("已安装")];
        for i in 0..12 {
            rows.push(PluginListRow::Installed(info(&format!("dev.p{i}"), "P")));
        }
        let count = plugin_selectable_count(&rows);
        assert_eq!(count, 12);
        // Selecting the last row scrolls so it lands inside the window.
        let (start, end) = plugin_window(&rows, count - 1, 0);
        assert!(end - start <= MAX_PLUGIN_VISIBLE_ROWS);
        assert!(start < rows.len() && end == rows.len());
        assert!(
            rows[start..end]
                .iter()
                .any(|row| matches!(row, PluginListRow::Installed(info) if info.id == "dev.p11"))
        );
        // Selecting the first row scrolls back to the top.
        let (start, end) = plugin_window(&rows, 0, 5);
        assert_eq!(start, 0);
        assert!(end <= MAX_PLUGIN_VISIBLE_ROWS);
    }

    #[test]
    fn plugin_row_at_skips_headers() {
        let rows = vec![
            PluginListRow::Header("已安装"),
            PluginListRow::Installed(info("dev.a", "Alpha")),
            PluginListRow::Header("可安装"),
            PluginListRow::Available(entry("dev.b", "Beta")),
        ];
        assert!(
            matches!(plugin_row_at(&rows, 0), Some(PluginListRow::Installed(info)) if info.id == "dev.a")
        );
        assert!(
            matches!(plugin_row_at(&rows, 1), Some(PluginListRow::Available(entry)) if entry.id == "dev.b")
        );
        assert!(plugin_row_at(&rows, 2).is_none());
    }

    #[test]
    fn launcher_sections_open_each_group_once() {
        let item =
            |id: u64, source: &str| flint_protocol::LauncherItem::new(id, "row").source(source);
        // "服务" matches the system entries and a file: two groups.
        let rows = vec![
            item(1, "dev.flint.system"),
            item(2, "dev.flint.system"),
            item(3, "dev.flint.files"),
        ];
        let groups = launcher_section_groups(&rows, 2, false);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, Some("dev.flint.system"));
        assert_eq!(groups[0].1, vec![0, 1]);
        assert_eq!(groups[1].0, Some("dev.flint.files"));
        assert_eq!(groups[1].1, vec![2]);

        // One source is one group; the view hides its header because the
        // results do not mix (`source_count <= 1`).
        let groups = launcher_section_groups(&rows[..2], 1, false);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, None);
        assert_eq!(groups[0].1, vec![0, 1]);

        // Idle sections: pages ("最近"), then past queries ("最近搜索"), each a
        // labelled run. A recents-only list stays one section.
        let idle = vec![
            item(1, RECENTS_SOURCE),
            item(2, RECENTS_SOURCE),
            item(3, HISTORY_SOURCE),
        ];
        let groups = launcher_section_groups(&idle, 2, true);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].0, Some(RECENTS_SOURCE));
        assert_eq!(groups[0].1, vec![0, 1]);
        assert_eq!(groups[1].0, Some(HISTORY_SOURCE));
        assert_eq!(groups[1].1, vec![2]);

        let groups = launcher_section_groups(&idle[..2], 1, true);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].0, Some(RECENTS_SOURCE));
        assert_eq!(groups[0].1, vec![0, 1]);

        // The panel reserves headers only for groups inside the top window.
        assert_eq!(launcher_header_count(&rows, 2, false, 3), 2);
        assert_eq!(launcher_header_count(&rows, 2, false, 2), 1);
        assert_eq!(launcher_header_count(&rows, 2, false, 0), 0);
        assert_eq!(launcher_header_count(&rows, 1, false, 3), 0);
        assert_eq!(launcher_header_count(&idle, 2, true, 3), 2);
        assert_eq!(launcher_header_count(&idle[..2], 1, true, 2), 1);
    }
    #[test]
    fn plugin_updates_only_go_forward_in_version_order() {
        assert!(version_is_newer("0.2.0", "0.1.0"));
        assert!(version_is_newer("0.10.0", "0.9.0"));
        assert!(version_is_newer("1.0.0", "0.99.99"));
        assert!(!version_is_newer("0.2.0", "0.2.0"));
        // A newer local/dev build must not be "updated" backwards.
        assert!(!version_is_newer("0.1.0", "0.2.0"));
        // Non-semver labels still fall back to inequality.
        assert!(version_is_newer("nightly", "0.2.0"));
        assert!(!version_is_newer("nightly", "nightly"));
    }

    #[test]
    fn chord_capture_requires_a_command_modifier() {
        use flint_config::Modifiers;
        // Command/Option/Control make it a shortcut; Shift alone would hijack
        // an ordinary typing key system-wide.
        assert!(chord_from_parts("v", Modifiers::NONE).is_err());
        assert!(
            chord_from_parts(
                "v",
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                }
            )
            .is_err()
        );
        let chord = chord_from_parts(
            "V",
            Modifiers {
                cmd: true,
                alt: true,
                ..Modifiers::NONE
            },
        )
        .expect("cmd+alt is capturable");
        assert_eq!(chord.key, "v");
        assert_eq!(chord.to_string(), "cmd+alt+v");
    }

    #[test]
    fn modifier_keys_do_not_complete_a_chord() {
        assert!(is_modifier_key("shift"));
        assert!(is_modifier_key("alt"));
        assert!(!is_modifier_key("v"));
        assert!(!is_modifier_key("space"));
    }

    #[test]
    fn a_blank_caption_does_not_open_a_column() {
        use flint_protocol::LauncherItem;
        assert_eq!(launcher_caption(&LauncherItem::new(1, "Safari")), None);
        assert_eq!(
            launcher_caption(&LauncherItem::new(1, "Safari").caption("   ")),
            None,
            "an empty caption is no caption"
        );
        assert_eq!(
            launcher_caption(&LauncherItem::new(1, "Safari").caption("  来自 Finder ")),
            Some("来自 Finder".to_string())
        );
    }

    #[test]
    fn an_ime_composition_is_settled_only_when_the_surface_changes() {
        // Typing on the same page: the composition belongs to the user.
        assert!(!ime_needs_settle(true, false, true));
        // A page switch reuses the Input for a different buffer.
        assert!(ime_needs_settle(true, true, true));
        // The switcher replaces the editable search surface.
        assert!(ime_needs_settle(true, false, false));
        // Nothing to settle without a composition.
        assert!(!ime_needs_settle(false, true, false));
    }

    #[test]
    fn human_sizes_read_well() {
        assert_eq!(human_size(512), "512 B");
        assert_eq!(human_size(2048), "2.0 KB");
        assert_eq!(human_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(human_size(200 * 1024 * 1024), "200 MB");
    }

    #[test]
    fn quarantine_name_shows_the_original_basename() {
        let entry = flint_host::quarantine::Quarantined {
            id: "abc".into(),
            original: std::path::PathBuf::from("/Users/me/notes.txt"),
            stored: std::path::PathBuf::from("/q/abc/notes.txt"),
            bytes: 5,
            quarantined_at: 0,
        };
        assert_eq!(quarantine_name(&entry), "notes.txt");
    }
}
