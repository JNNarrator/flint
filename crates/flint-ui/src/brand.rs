//! The flame mark, compiled into the binary.
//!
//! The icons are embedded rather than loaded from disk: the launcher is one
//! executable, and a missing PNG should be a compile error, not a blank corner
//! in the UI.
//!
//! Two variants exist because the mark has to read on both backgrounds - the
//! dark mark keeps the warm glow, the light one is deepened for paper. Picking
//! the wrong one is the classic branding mistake the brand guide warns about.

use std::sync::Arc;

use gpui::{ImageSource, RenderImage};
use image::{Frame, RgbaImage};

/// Which set of artwork to use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Artwork {
    Dark,
    Light,
}

impl Artwork {
    pub fn for_appearance(appearance: crate::theme::Appearance) -> Self {
        match appearance {
            crate::theme::Appearance::Dark => Artwork::Dark,
            crate::theme::Appearance::Light => Artwork::Light,
        }
    }
}

const MARK_DARK: &[u8] = include_bytes!("../../../packaging/icons/mark-dark-256.png");
const MARK_LIGHT: &[u8] = include_bytes!("../../../packaging/icons/mark-light-256.png");
/// Black silhouette with alpha: macOS recolours it for either menu bar.
pub const TRAY_TEMPLATE: &[u8] = include_bytes!("../../../packaging/icons/tray-template@2x.png");

/// Decode embedded PNG bytes into the format GPUI's renderer wants.
///
/// GPUI uploads images as **BGRA**, not RGBA. Skipping the swap does not fail
/// loudly - it renders a blue flame instead of an orange one, which is exactly
/// how this was found.
fn decode(bytes: &'static [u8]) -> Arc<RenderImage> {
    let mut image = image::load_from_memory(bytes)
        .unwrap_or_else(|error| panic!("embedded artwork is not a valid PNG: {error}"))
        .to_rgba8();
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    let mut frames: smallvec::SmallVec<[Frame; 1]> = smallvec::SmallVec::new();
    frames.push(Frame::new(image));
    Arc::new(RenderImage::new(frames))
}

/// The mark, ready to hand to `gpui::img`.
pub fn mark(artwork: Artwork) -> ImageSource {
    let bytes = match artwork {
        Artwork::Dark => MARK_DARK,
        Artwork::Light => MARK_LIGHT,
    };
    ImageSource::Render(decode(bytes))
}

/// The same mark as raw RGBA, for the tray icon.
pub fn tray_rgba() -> (Vec<u8>, u32, u32) {
    let image: RgbaImage = image::load_from_memory(TRAY_TEMPLATE)
        .unwrap_or_else(|error| panic!("embedded tray artwork is not a valid PNG: {error}"))
        .to_rgba8();
    let (width, height) = image.dimensions();
    (image.into_raw(), width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_embedded_asset_decodes() {
        // A corrupt or missing file would otherwise only show up as a blank
        // corner at runtime.
        for artwork in [Artwork::Dark, Artwork::Light] {
            let source = mark(artwork);
            assert!(matches!(source, ImageSource::Render(_)));
        }
        let (rgba, width, height) = tray_rgba();
        assert_eq!(rgba.len(), (width * height * 4) as usize);
        assert!(width > 0 && height > 0);
    }
}
