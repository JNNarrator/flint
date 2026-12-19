//! Bridge: Flint's own theme onto gpui-kit's `Theme`, so kit components
//! render in Flint's colors without Flint owning a second palette.
//!
//! Decision (2026-12-17): the theme stays Flint's (Flint Theme → gpui-kit
//! ThemeColor mapping, one direction only). The kit's glass modes have no
//! equivalent here - frosted/glass are window-level NSVisualEffectView
//! effects Flint draws itself, and the kit's components never ask for them.

use gpui::{App, Hsla, hsla};

use crate::theme::{Appearance, Theme};

/// The parts of a Flint theme that determine the kit palette.
///
/// `sync_if_changed` compares this before touching the global so a render
/// loop that runs every frame does not refresh every window on every frame.
#[derive(Clone, Copy, PartialEq)]
struct Fingerprint {
    appearance: u8,
    panel: u32,
    panel_border: u32,
    accent: u32,
    item_text: u32,
    item_subtitle: u32,
    item_selected_bg: u32,
    hint_text: u32,
    caret: u32,
    separator: u32,
    item_selected_text: u32,
}

impl Fingerprint {
    fn of(theme: &Theme) -> Self {
        Self {
            appearance: match theme.appearance {
                Appearance::Dark => 0,
                Appearance::Light => 1,
            },
            panel: theme.panel,
            panel_border: theme.panel_border,
            accent: theme.accent,
            item_text: theme.item_text,
            item_subtitle: theme.item_subtitle,
            item_selected_bg: theme.item_selected_bg,
            hint_text: theme.hint_text,
            caret: theme.caret,
            separator: theme.separator,
            item_selected_text: theme.item_selected_text,
        }
    }
}

/// The fingerprint last pushed to gpui-kit, or `None` before the first sync.
static LAST: std::sync::Mutex<Option<Fingerprint>> = std::sync::Mutex::new(None);

/// Copy Flint's palette into the gpui-kit theme global when it changed.
///
/// Safe to call from `render`: a theme that already reached the kit costs one
/// mutex read and one struct compare, no window refresh.
pub fn sync_if_changed(cx: &mut App, source: &Theme) {
    let fingerprint = Fingerprint::of(source);
    {
        let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        if *last == Some(fingerprint) {
            return;
        }
    }
    sync(cx, source);
    *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(fingerprint);
}

/// Copy Flint's palette into the gpui-kit theme global.
///
/// Components read `cx.theme()` and get Flint's colors; anything the kit needs
/// that Flint does not define keeps the kit's mode default.
fn sync(cx: &mut App, source: &Theme) {
    // Setting the mode loads that mode's registered theme and replaces the
    // colors, so the palette edits go into a second update (see Theme::update).
    let mode = appearance_of(source.appearance);
    gpui_component::Theme::update(cx, |theme| theme.mode = mode);
    gpui_component::Theme::update(cx, |theme| {
        let colors = &mut theme.colors;
        colors.background = unpack_hsla(source.panel);
        colors.border = unpack_hsla(source.panel_border);
        colors.foreground = unpack_hsla(source.item_text);
        colors.muted_foreground = unpack_hsla(source.hint_text);
        colors.accent = unpack_hsla(source.accent);
        colors.accent_foreground = unpack_hsla(source.item_selected_text);
        colors.ring = unpack_hsla(source.accent);
        colors.caret = unpack_hsla(source.caret);
        colors.input = unpack_hsla(source.panel);
        colors.selection = unpack_hsla(source.item_selected_bg);
        colors.muted = unpack_hsla(source.separator);
        colors.primary = unpack_hsla(source.accent);
        colors.primary_foreground = unpack_hsla(source.item_selected_text);
        colors.button = unpack_hsla(source.panel);
        colors.button_foreground = unpack_hsla(source.item_text);
        colors.button_hover = unpack_hsla(source.item_selected_bg);
        colors.button_active = unpack_hsla(source.item_selected_bg);
        colors.list = unpack_hsla(source.panel);
        colors.list_hover = unpack_hsla(source.item_selected_bg);
        colors.list_active = unpack_hsla(source.item_selected_bg);
        colors.popover = unpack_hsla(source.panel);
        colors.popover_foreground = unpack_hsla(source.item_text);
        colors.sidebar = unpack_hsla(source.panel);
        colors.sidebar_foreground = unpack_hsla(source.item_text);
        // List-specific: alternating rows, group headers, highlighted text,
        // and the active row's border. The plugin page renders through kit
        // List, so these keep it on Flint's palette rather than the kit's
        // defaults.
        colors.list_even = unpack_hsla(source.panel);
        colors.list_head = unpack_hsla(source.hint_text);
        colors.list_highlight_foreground = unpack_hsla(source.item_text);
        colors.list_active_border = unpack_hsla(source.accent);
        // Tabs, switches and secondary surfaces (Kbd / Tag / Buttons). Flint
        // has one accent and one selection wash, so the kit's semantic roles
        // collapse onto those rather than falling back to its own palette.
        colors.secondary = unpack_hsla(source.item_selected_bg);
        colors.secondary_hover = unpack_hsla(source.item_selected_bg);
        colors.secondary_active = unpack_hsla(source.item_selected_bg);
        colors.secondary_foreground = unpack_hsla(source.item_text);
        colors.tab = unpack_hsla(source.item_selected_bg);
        colors.tab_bar = unpack_hsla(source.item_selected_bg);
        colors.tab_active = unpack_hsla(source.panel);
        colors.tab_active_foreground = unpack_hsla(source.item_text);
        colors.tab_foreground = unpack_hsla(source.item_subtitle);
        // `switch` is the switch's *unchecked* track; checked uses `primary`
        // (= accent). Keeping the two distinct is what makes on/off readable.
        colors.switch = unpack_hsla(source.item_selected_bg);
        colors.switch_thumb = unpack_hsla(source.panel);
    });
}

/// The kit's mode for a Flint appearance.
pub fn appearance_of(appearance: Appearance) -> gpui_component::ThemeMode {
    match appearance {
        Appearance::Dark => gpui_component::ThemeMode::Dark,
        Appearance::Light => gpui_component::ThemeMode::Light,
    }
}

/// `0xRRGGBBAA` (Flint's storage) → (r, g, b, a) as floats.
fn unpack(packed: u32) -> (f32, f32, f32, f32) {
    (
        ((packed >> 24) & 0xFF) as f32 / 255.0,
        ((packed >> 16) & 0xFF) as f32 / 255.0,
        ((packed >> 8) & 0xFF) as f32 / 255.0,
        (packed & 0xFF) as f32 / 255.0,
    )
}

/// `0xRRGGBBAA` → Hsla. Flint's palette is authored in RGB while the kit
/// stores Hsla; the conversion is exact, hue included.
fn unpack_hsla(packed: u32) -> Hsla {
    let (r, g, b, a) = unpack(packed);
    let (h, s, l) = rgb_to_hsl(r, g, b);
    hsla(h, s, l, a)
}

/// RGB → HSL.
fn rgb_to_hsl(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l);
    }
    let d = max - min;
    let s = if l > 0.5 {
        d / (2.0 - max - min)
    } else {
        d / (max + min)
    };
    let h = if max == r {
        ((g - b) / d + if g < b { 4.0 } else { 0.0 }) / 6.0
    } else if max == g {
        ((b - r) / d + 2.0) / 6.0
    } else {
        ((r - g) / d + 4.0) / 6.0
    };
    (h, s, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unpack_reads_rgba_not_argb() {
        // 0xFFFFFF0A is white at 4% alpha, not an opaque yellow: the
        // alpha byte is the last one.
        let (r, g, b, a) = unpack(0xFFFFFF0A);
        assert_eq!((r, g, b), (1.0, 1.0, 1.0));
        assert!((a - 10.0 / 255.0).abs() < 1e-6);
    }

    #[test]
    fn accent_keeps_its_hue() {
        let hsla = unpack_hsla(0xE8743BFF);
        assert!((hsla.a - 1.0).abs() < 1e-6);
        // Orange: hue in the 0.0..0.1 range, not a blue-violet.
        assert!(hsla.h > 0.0 && hsla.h < 0.12, "hue was {}", hsla.h);
        assert!(hsla.s > 0.5 && hsla.l > 0.3 && hsla.l < 0.7);
    }
}
