//! OCR for scanned PDFs (no text layer) using Vision, macOS only.
//!
//! A scanned PDF has no text to extract; the page is just an image. We render
//! each page into a bitmap with CoreGraphics, hand it to Vision's text
//! recogniser, and return the recognised lines. This is deliberately the *last*
//! resort in `extract_pdf`: a document with a real text layer never reaches it.
//!
//! Cost is real, so it is bounded by the caller: at most `max_pages`, and the
//! caller caps the returned text. The first OCR in a process pays a one-time
//! ~25 s Vision model load; after that a page is ~0.25 s. The content indexer is
//! a background thread, so that load happens off the UI.
//!
//! Non-macOS builds do not compile this module.

use std::path::Path;

use objc2::AnyThread;
use objc2::rc::{Retained, autoreleasepool};
use objc2_core_foundation::CFURL;
use objc2_core_graphics::{
    CGAffineTransformMakeScale, CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace,
    CGContext, CGImage, CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSArray, NSDictionary, NSString};
use objc2_vision::{
    VNImageRequestHandler, VNRecognizeTextRequest, VNRequest, VNRequestTextRecognitionLevel,
};

/// Render scale: 2x the PDF point size. Enough detail for small print without
/// turning a 55-page document into gigabytes of bitmaps.
const RENDER_SCALE: f64 = 2.0;

/// Run OCR over the first `max_pages` pages of `path`.
///
/// Returns `None` when the file is not a readable PDF, is encrypted, or no text
/// was recognised. Never panics: a bad page is skipped, not fatal.
pub fn ocr_pdf(path: &Path, max_pages: usize) -> Option<String> {
    autoreleasepool(|_| {
        let url = CFURL::from_file_path(path)?;
        let document = CGPDFDocument::with_url(Some(&*url))?;
        if CGPDFDocument::is_encrypted(Some(&*document))
            && !CGPDFDocument::is_unlocked(Some(&*document))
        {
            return None;
        }
        let pages = CGPDFDocument::number_of_pages(Some(&*document));
        if pages == 0 {
            return None;
        }
        let limit = max_pages.max(1).min(pages);
        let space = CGColorSpace::new_device_rgb()?;

        let mut out = String::new();
        for page_number in 1..=limit {
            let Some(page) = CGPDFDocument::page(Some(&*document), page_number) else {
                continue;
            };
            if let Some(page_text) = recognize_page(&page, &space) {
                out.push_str(&page_text);
                out.push('\n');
            }
            // A scanned book can be hundreds of pages; stop once we have plenty.
            if out.len() >= 200_000 {
                break;
            }
        }

        (!out.trim().is_empty()).then_some(out)
    })
}

/// Render one page to a CGImage and OCR it.
fn recognize_page(page: &CGPDFPage, space: &CGColorSpace) -> Option<String> {
    unsafe {
        let rect = CGPDFPage::box_rect(Some(page), CGPDFBox::MediaBox);
        let width = (rect.size.width * RENDER_SCALE).ceil() as usize;
        let height = (rect.size.height * RENDER_SCALE).ceil() as usize;
        if width == 0 || height == 0 {
            return None;
        }

        // RGBA, 8 bits per channel, premultiplied last (bitmapInfo = 1). The
        // page's own content paints the background, so a scanned (opaque) page
        // fills the bitmap; a text-only page would draw onto transparent black,
        // but those never reach OCR because they have a text layer.
        let context =
            CGBitmapContextCreate(std::ptr::null_mut(), width, height, 8, 0, Some(space), 1)?;
        let scale = CGAffineTransformMakeScale(RENDER_SCALE, RENDER_SCALE);
        CGContext::concat_ctm(Some(&*context), scale);
        CGContext::set_should_antialias(Some(&*context), true);
        CGContext::draw_pdf_page(Some(&*context), Some(page));

        let image = CGBitmapContextCreateImage(Some(&*context))?;
        Some(recognize_image(&image))
    }
}

/// Run Vision text recognition on one CGImage.
fn recognize_image(image: &CGImage) -> String {
    unsafe {
        let request = VNRecognizeTextRequest::new();
        request.setRecognitionLevel(VNRequestTextRecognitionLevel::Accurate);
        request.setUsesLanguageCorrection(true);
        let zh = NSString::from_str("zh-Hans");
        let en = NSString::from_str("en-US");
        let languages = NSArray::from_slice(&[&*zh, &*en]);
        request.setRecognitionLanguages(&languages);

        let options = NSDictionary::new();
        let handler = VNImageRequestHandler::initWithCGImage_options(
            VNImageRequestHandler::alloc(),
            image,
            &options,
        );
        let as_request: Retained<VNRequest> = request.clone().into_super().into_super();
        let requests = NSArray::from_retained_slice(&[as_request]);
        if handler.performRequests_error(&requests).is_err() {
            return String::new();
        }

        let mut out = String::new();
        if let Some(observations) = request.results() {
            for observation in observations.iter() {
                let candidates = observation.topCandidates(1);
                if let Some(best) = candidates.iter().next() {
                    out.push_str(&best.string().to_string());
                    out.push('\n');
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// End-to-end OCR check against a real file. Ignored by default (needs a
    /// scanned PDF and ~25 s for the first Vision model load):
    ///
    /// FLINT_OCR_PDF=/path/scan.pdf cargo test -p flint-plugin-content probe_ocr -- --ignored --nocapture
    #[test]
    #[ignore]
    fn probe_ocr() {
        let Ok(path) = std::env::var("FLINT_OCR_PDF") else {
            return;
        };
        let text = ocr_pdf(std::path::Path::new(&path), 5).unwrap_or_default();
        println!(
            "ocr chars={} preview={:?}",
            text.chars().count(),
            text.chars().take(120).collect::<String>()
        );
        assert!(!text.trim().is_empty(), "expected some recognised text");
    }
}
