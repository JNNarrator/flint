//! Design tokens for the launcher surface.
//!
//! The shell is replaceable (that is the whole point of keeping this crate
//! thin), so the palette lives here as plain data rather than as GPUI types:
//! any future shell can consume the same tokens, and the appearance decisions
//! are testable without a window.
//!
//! Colors are packed `0xRRGGBBAA` - the layout both GPUI and most GPU
//! pipelines want, so there is no conversion layer at render time.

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

    pub fn toggled(self) -> Self {
        match self {
            Appearance::Light => Appearance::Dark,
            Appearance::Dark => Appearance::Light,
        }
    }
}

/// How much of the desktop shows through the panel.
///
/// Three levels rather than an on/off switch because the honest trade is
/// readability: glass over a busy wallpaper eats text contrast, and the user
/// needs a way back to a solid surface without hunting for a setting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GlassMode {
    /// Fully opaque panel. The readable default.
    Solid,
    /// macOS system blur (NSVisualEffectView) under a tinted panel.
    Frosted,
    /// Frosted plus the cues that read as "glass": a bright inner top edge, a
    /// soft outer shadow, and a stronger border. Still L2 - no refraction or
    /// specular shader work, which would mean leaving GPUI's paint pipeline.
    Glass,
}

impl GlassMode {
    pub fn next(self) -> Self {
        match self {
            GlassMode::Solid => GlassMode::Frosted,
            GlassMode::Frosted => GlassMode::Glass,
            GlassMode::Glass => GlassMode::Solid,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            GlassMode::Solid => "纯色",
            GlassMode::Frosted => "毛玻璃",
            GlassMode::Glass => "液态玻璃",
        }
    }

    /// Panel alpha per mode.
    ///
    /// Two hard constraints shape these numbers:
    ///
    /// 1. Solid must be fully opaque, or the "off" position is a lie.
    /// 2. Text has to stay readable over a busy wallpaper. Earlier values
    ///    (frosted `0xE6`/`0xF0`) were chosen when GPUI's blur did not produce
    ///    a backdrop on macOS 27: with real blur working again the tint is
    ///    lowered enough for the blurred desktop to show through, while still
    ///    keeping a dark/light wash behind the text.
    ///
    /// L3 lowers alpha slightly more than L2 because the light and shadow
    /// overlays add visual depth without adding opacity - the panel itself can
    /// be a touch more transparent and still read as solid enough for text.
    fn panel_alpha(self, appearance: Appearance) -> u32 {
        match (self, appearance) {
            (GlassMode::Solid, _) => 0xFF,
            (GlassMode::Frosted, Appearance::Dark) => 0xD2,
            (GlassMode::Frosted, Appearance::Light) => 0xE2,
            (GlassMode::Glass, Appearance::Dark) => 0xBC,
            (GlassMode::Glass, Appearance::Light) => 0xCE,
        }
    }
}

/// System accessibility setting: when "reduce transparency" is on, glass is
/// forced off. Respecting this is not optional - it exists because
/// translucency is unreadable for some people.
pub fn effective_glass(mode: GlassMode, reduce_transparency: bool) -> GlassMode {
    if reduce_transparency {
        GlassMode::Solid
    } else {
        mode
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Theme {
    pub appearance: Appearance,
    pub glass: GlassMode,
    pub backdrop: u32,
    pub panel: u32,
    pub panel_border: u32,
    /// The bright edge along the top of a glass panel. L3 makes this 2px and
    /// brighter than L2's 1px.
    pub panel_highlight: u32,
    /// White wash fading downward from the top — simulates light hitting the
    /// glass surface. Five steps from ~12% to ~0%.
    pub glass_top_glow: u32,
    /// Dark wash rising from the bottom — simulates the refraction shadow.
    /// Five steps from ~0% to ~8%.
    pub glass_bottom_shadow: u32,
    /// Subtle bright border on left/right edges — light catching the glass side.
    pub glass_inner_glow: u32,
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
    // JSON syntax highlighting for the formatter editor.
    pub json_key: u32,
    pub json_string: u32,
    pub json_number: u32,
    pub json_punct: u32,
    /// A soft accent for hovers and button chips.
    pub accent_soft: u32,
}

impl Theme {
    pub fn dark() -> Self {
        Self::build(Appearance::Dark, GlassMode::Frosted)
    }

    pub fn light() -> Self {
        Self::build(Appearance::Light, GlassMode::Frosted)
    }

    pub fn build(appearance: Appearance, glass: GlassMode) -> Self {
        let alpha = glass.panel_alpha(appearance);
        match appearance {
            Appearance::Dark => Self {
                appearance,
                glass,
                backdrop: 0x00000000,
                panel: with_alpha(0x1C1C1E, alpha),
                // Frosted and solid share the restrained hairline edge; only
                // Glass adds the stronger border (on top of its bright top
                // highlight). A bright border on frosted read as a stray
                // white-gray bar along the top of the window.
                panel_border: if glass == GlassMode::Glass {
                    0xFFFFFF38
                } else {
                    0xFFFFFF1A
                },
                panel_highlight: if glass == GlassMode::Glass {
                    0xFFFFFF80
                } else {
                    0xFFFFFF14
                },
                // L3 overlays: white wash for top glow, dark for bottom shadow.
                glass_top_glow: if glass == GlassMode::Glass {
                    0xFFFFFF30
                } else {
                    0x00000000
                },
                glass_bottom_shadow: if glass == GlassMode::Glass {
                    0x00000020
                } else {
                    0x00000000
                },
                glass_inner_glow: if glass == GlassMode::Glass {
                    0xFFFFFF18
                } else {
                    0x00000000
                },
                input_text: 0xF5F5F7FF,
                input_placeholder: 0x98989DFF,
                caret: 0xE8743BFF,
                item_selected_bg: 0xFFFFFF0A,
                item_selected_text: 0xFFFFFFFF,
                item_text: 0xE8E8EDFF,
                item_subtitle: 0x9A9AA0FF,
                separator: 0xFFFFFF16,
                hint_text: 0x8A8A90FF,
                accent: 0xE8743BFF,
                json_key: 0xFF7BA8FF,
                json_string: 0x7BD88FFF,
                json_number: 0xE8C27AFF,
                json_punct: 0x9CA0A8FF,
                accent_soft: 0x3A2E28FF,
            },
            Appearance::Light => Self {
                appearance,
                glass,
                backdrop: 0x00000000,
                panel: with_alpha(0xF7F7F8, alpha),
                panel_border: if glass == GlassMode::Glass {
                    0x00000038
                } else {
                    0x0000001A
                },
                panel_highlight: if glass == GlassMode::Glass {
                    0xFFFFFFD0
                } else {
                    0xFFFFFF80
                },
                glass_top_glow: if glass == GlassMode::Glass {
                    0xFFFFFFFF
                } else {
                    0x00000000
                },
                glass_bottom_shadow: if glass == GlassMode::Glass {
                    0x1C1C1E18
                } else {
                    0x00000000
                },
                glass_inner_glow: if glass == GlassMode::Glass {
                    0xFFFFFFB0
                } else {
                    0x00000000
                },
                input_text: 0x1C1C1EFF,
                input_placeholder: 0x8A8A90FF,
                caret: 0xC2410CFF,
                item_selected_bg: 0x0066FF24,
                item_selected_text: 0x000000FF,
                item_text: 0x1C1C1EFF,
                item_subtitle: 0x6E6E73FF,
                separator: 0x00000014,
                hint_text: 0x8A8A90FF,
                accent: 0xC2410CFF,
                json_key: 0xC2577AFF,
                json_string: 0x6FA86BFF,
                json_number: 0xC98A4DFF,
                json_punct: 0x8A6E70FF,
                accent_soft: 0x4A3A30FF,
            },
        }
    }

    pub fn for_state(appearance: Appearance, glass: GlassMode, reduce_transparency: bool) -> Self {
        Self::build(appearance, effective_glass(glass, reduce_transparency))
    }
}

fn with_alpha(rgb: u32, alpha: u32) -> u32 {
    (rgb << 8) | alpha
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
    fn solid_mode_is_fully_opaque() {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let theme = Theme::build(appearance, GlassMode::Solid);
            assert_eq!(
                theme.panel & 0xFF,
                0xFF,
                "solid panel must not be translucent"
            );
        }
    }

    #[test]
    fn glass_modes_get_more_transparent() {
        let solid = Theme::build(Appearance::Dark, GlassMode::Solid).panel & 0xFF;
        let frosted = Theme::build(Appearance::Dark, GlassMode::Frosted).panel & 0xFF;
        let glass = Theme::build(Appearance::Dark, GlassMode::Glass).panel & 0xFF;
        assert!(
            solid > frosted && frosted > glass,
            "{solid} {frosted} {glass}"
        );
    }

    #[test]
    fn only_glass_gets_the_strong_border() {
        for appearance in [Appearance::Light, Appearance::Dark] {
            let solid = Theme::build(appearance, GlassMode::Solid).panel_border & 0xFF;
            let frosted = Theme::build(appearance, GlassMode::Frosted).panel_border & 0xFF;
            let glass = Theme::build(appearance, GlassMode::Glass).panel_border & 0xFF;
            assert_eq!(frosted, solid, "frosted must keep the subtle edge");
            assert!(glass > frosted, "glass border should be stronger");
        }
    }

    #[test]
    fn reduce_transparency_forces_solid() {
        assert_eq!(effective_glass(GlassMode::Glass, true), GlassMode::Solid);
        assert_eq!(effective_glass(GlassMode::Glass, false), GlassMode::Glass);
    }

    #[test]
    fn glass_mode_cycles_back_to_start() {
        let mut mode = GlassMode::Solid;
        for _ in 0..3 {
            mode = mode.next();
        }
        assert_eq!(mode, GlassMode::Solid);
    }

    #[test]
    fn contrast_is_inverted_between_modes() {
        let dark = Theme::build(Appearance::Dark, GlassMode::Solid);
        let light = Theme::build(Appearance::Light, GlassMode::Solid);
        assert!(rgba(dark.panel)[0] < 0.2);
        assert!(rgba(light.panel)[0] > 0.9);
    }

    #[test]
    fn rgba_unpacks_channels() {
        assert_eq!(rgba(0xFF00FF80), [1.0, 0.0, 1.0, 128.0 / 255.0]);
    }
}
