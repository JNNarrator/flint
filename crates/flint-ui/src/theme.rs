//! Design tokens for the launcher surface.
//!
//! The shell is replaceable (that is the whole point of keeping this crate
//! thin), so the palette lives here as plain data rather than as GPUI types:
//! any future shell - GPUI, egui, Tauri - can consume the same tokens, and the
//! light/dark decision is testable without a window.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
}

impl Appearance {
    /// Follow the OS unless the user pinned one. `None` means "system".
    pub fn resolve(preference: Option<Appearance>, system_dark: bool) -> Appearance {
        match preference {
            Some(explicit) => explicit,
            None if system_dark => Appearance::Dark,
            None => Appearance::Light,
        }
    }
}

/// Colors are packed `0xRRGGBBAA`, the layout both GPUI (`Rgba`) and most GPU
/// pipelines want, so no conversion layer is needed at render time.
#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub appearance: Appearance,
    pub backdrop: u32,
    pub panel: u32,
    pub panel_border: u32,
    pub input_text: u32,
    pub input_placeholder: u32,
    pub caret: u32,
    pub item_selected_bg: u32,
    pub item_selected_text: u32,
    pub item_text: u32,
    pub item_subtitle: u32,
    pub separator: u32,
    pub hint_text: u32,
    pub accent: u32,
}

impl Theme {
    pub fn dark() -> Self {
        Self {
            appearance: Appearance::Dark,
            // Slightly translucent panel over a blurred backdrop, matching the
            // "floating slab" look people expect from Spotlight/Alfred.
            backdrop: 0x00000099,
            panel: 0x1C1C1EEB,
            panel_border: 0xFFFFFF1F,
            input_text: 0xF5F5F7FF,
            input_placeholder: 0x8E8E93FF,
            caret: 0xE8743BFF,
            item_selected_bg: 0xFFFFFF1A,
            item_selected_text: 0xFFFFFFFF,
            item_text: 0xE5E5EAFF,
            item_subtitle: 0x8E8E93FF,
            separator: 0xFFFFFF14,
            hint_text: 0x6E6E73FF,
            accent: 0xE8743BFF,
        }
    }

    pub fn light() -> Self {
        Self {
            appearance: Appearance::Light,
            backdrop: 0x00000033,
            panel: 0xF7F7F8F2,
            panel_border: 0x0000001A,
            input_text: 0x1C1C1EFF,
            input_placeholder: 0x8E8E93FF,
            caret: 0xC2410CFF,
            item_selected_bg: 0x0066FF1F,
            item_selected_text: 0x000000FF,
            item_text: 0x1C1C1EFF,
            item_subtitle: 0x6E6E73FF,
            separator: 0x00000014,
            hint_text: 0x8E8E93FF,
            accent: 0xC2410CFF,
        }
    }

    pub fn for_appearance(appearance: Appearance) -> Self {
        match appearance {
            Appearance::Light => Self::light(),
            Appearance::Dark => Self::dark(),
        }
    }
}

/// Split a packed color into 0..1 floats, which is what a GPU pipeline wants.
pub fn rgba(packed: u32) -> [f32; 4] {
    [
        ((packed >> 24) & 0xFF) as f32 / 255.0,
        ((packed >> 16) & 0xFF) as f32 / 255.0,
        ((packed >> 8) & 0xFF) as f32 / 255.0,
        (packed & 0xFF) as f32 / 255.0,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_preference_wins_over_default() {
        assert_eq!(Appearance::resolve(None, true), Appearance::Dark);
        assert_eq!(Appearance::resolve(None, false), Appearance::Light);
    }

    #[test]
    fn explicit_preference_beats_system() {
        assert_eq!(
            Appearance::resolve(Some(Appearance::Light), true),
            Appearance::Light
        );
    }

    #[test]
    fn contrast_is_inverted_between_modes() {
        let dark = Theme::dark();
        let light = Theme::light();
        let dark_luma = rgba(dark.panel)[0];
        let light_luma = rgba(light.panel)[0];
        assert!(dark_luma < 0.2, "dark panel should be dark");
        assert!(light_luma > 0.9, "light panel should be light");
    }

    #[test]
    fn rgba_unpacks_channels() {
        assert_eq!(rgba(0xFF00FF80), [1.0, 0.0, 1.0, 128.0 / 255.0]);
    }
}
