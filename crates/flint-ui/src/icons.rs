//! Application icons, read straight out of the bundle.
//!
//! The obvious implementation is `NSWorkspace.iconForFile:`, and it does not
//! work here. That call synchronously reaches back into the main thread; from a
//! worker thread it deadlocks against GPUI's run loop, and from the main thread
//! it re-enters the UI and GPUI panics with "RefCell already borrowed".
//!
//! So the icon is read the dumb way instead: macOS app bundles carry an
//! `.icns` file, which is a simple chunk container that usually embeds PNG data
//! verbatim. Parsing it is pure file IO - no AppKit, no threads, no re-entrancy,
//! and it is fast enough to run inline.
//!
//! Windows has no such file: a program's artwork sits inside the `.exe`, and
//! a shortcut's in whatever it points at, and only the shell can read either.
//! That call is slow enough to matter (it can load the whole file), so there
//! the cache hands the path to a worker thread and answers "not yet" until
//! the pixels come back.
//!
//! Applications are the case that matters: a launcher's results are mostly apps,
//! and an app without its real icon is unrecognisable. Documents fall back to
//! no icon for now.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};

use gpui::{Image, ImageFormat, ImageSource, RenderImage};
use image::Frame;

/// Cap on cached icons. A few hundred decoded images is a few megabytes.
const CACHE_CAPACITY: usize = 512;

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

/// What the cache knows about one path.
#[derive(Clone)]
enum Entry {
    /// Answered: the icon, or the knowledge that there is none.
    Ready(Option<Arc<Image>>),
    /// Asked for, not back yet.
    Pending,
}

/// Icons by path. Shared with the Windows extraction worker, hence the lock.
#[derive(Default)]
pub struct IconCache {
    entries: Mutex<HashMap<PathBuf, Entry>>,
}

impl IconCache {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, Entry>> {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The answer for `path` if there is one yet: `Some(None)` means "no icon".
    fn answered(&self, path: &Path) -> Option<Option<Arc<Image>>> {
        match self.lock().get(path)? {
            Entry::Ready(image) => Some(image.clone()),
            Entry::Pending => None,
        }
    }

    fn insert(&self, path: &Path, entry: Entry) {
        let mut entries = self.lock();
        if entries.len() >= CACHE_CAPACITY {
            entries.clear();
        }
        entries.insert(path.to_path_buf(), entry);
    }

    /// Icon for a path, loading on first use.
    ///
    /// Only file IO happens here, so it is safe to call from an event handler -
    /// but not from `render`, where an unexpected read could stall a frame.
    /// This is the macOS path: a few kilobytes of `.icns`.
    pub fn get(&self, path: &Path) -> Option<Arc<Image>> {
        if let Some(answered) = self.answered(path) {
            return answered;
        }
        let image =
            icon_png(path).map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
        self.insert(path, Entry::Ready(image.clone()));
        image
    }

    /// Icon for a path, asking `worker` for it if it is not in yet.
    ///
    /// `key` is what the answer is cached under and `probe` is the path the
    /// shell is asked about; they are the same for a program and differ for a
    /// document, whose icon depends only on its type (see
    /// `file_icons::shell_icon_key`).
    ///
    /// Returns the icon when it is already known, and `None` both for "no
    /// icon" and "still being extracted" - the caller shows a stand-in
    /// either way and asks again when the worker reports back.
    pub fn get_or_request(
        &self,
        key: &Path,
        probe: &Path,
        worker: &Sender<IconRequest>,
    ) -> Option<Arc<Image>> {
        if let Some(answered) = self.answered(key) {
            return answered;
        }
        self.insert(key, Entry::Pending);
        let _ = worker.send(IconRequest {
            key: key.to_path_buf(),
            probe: probe.to_path_buf(),
        });
        None
    }

    /// The worker's answer for a path.
    pub fn resolve(&self, path: &Path, image: Option<Arc<Image>>) {
        self.insert(path, Entry::Ready(image));
    }

    /// Cache lookup only.
    pub fn peek(&self, path: &Path) -> Option<Arc<Image>> {
        self.answered(path).flatten()
    }

    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.lock().is_empty()
    }
}

/// One icon request: the key to cache the answer under, and the path the
/// shell is asked about. They differ for a document, whose icon depends only
/// on its type.
#[derive(Debug, Clone)]
pub struct IconRequest {
    pub key: PathBuf,
    pub probe: PathBuf,
}

/// The channel a row's icon is requested through, and the one the worker
/// wakes the UI on.
pub struct IconWorker {
    pub requests: Sender<IconRequest>,
    pub updates: std::sync::mpsc::Receiver<()>,
}

/// Start the icon extraction worker (Windows; elsewhere there is nothing
/// for it to do, and every icon is read inline).
#[cfg(target_os = "windows")]
pub fn start_worker(cache: Arc<IconCache>) -> Option<IconWorker> {
    let (requests, rx) = std::sync::mpsc::channel::<IconRequest>();
    let (updates, wake) = std::sync::mpsc::channel::<()>();
    let started = std::thread::Builder::new()
        .name("flint-icons".to_string())
        .spawn(move || {
            if let Err(error) = flint_platform::init_icon_thread() {
                tracing::debug!(target: "flint", %error, "icon worker runs without COM");
            }
            for request in rx {
                let image = flint_platform::file_icon_png(&request.probe)
                    .map(|bytes| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)));
                cache.resolve(&request.key, image);
                // Coalesce: the UI re-reads every visible row, one wake-up
                // per answer is all it needs.
                let _ = updates.send(());
            }
        });
    match started {
        Ok(_) => Some(IconWorker {
            requests,
            updates: wake,
        }),
        Err(error) => {
            tracing::error!(target: "flint", %error, "could not start the icon worker");
            None
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn start_worker(_cache: Arc<IconCache>) -> Option<IconWorker> {
    None
}

/// PNG bytes for a plugin's declared icon.
///
/// A plugin may ship either a PNG or an `.icns`: a Mac plugin author already
/// has the latter, and asking them to export a second file for the launcher
/// is a reason not to bother. Anything else is refused here rather than
/// handed to the decoder, so a mislabelled file fails once at load time
/// instead of once per frame.
pub fn png_bytes_from_path(path: &Path) -> Option<Vec<u8>> {
    if !path.is_file() {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() > PNG_MAGIC.len() && bytes[..PNG_MAGIC.len()] == PNG_MAGIC {
        return Some(bytes);
    }
    // An `.icns` is a container, not an image: the PNG inside it is what
    // every renderer in this crate actually wants.
    if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("icns"))
    {
        return largest_png_in_icns(&bytes);
    }
    None
}

/// A PNG as something `gpui::img` can draw.
///
/// Same channel swap as the embedded artwork: GPUI uploads **BGRA**. Getting
/// it wrong does not fail loudly - it draws the plugin icon in the wrong
/// colours, which is how the brand assets were found to be swapped too.
pub fn image_from_png(bytes: &[u8]) -> Option<ImageSource> {
    let mut image = image::load_from_memory(bytes).ok()?.to_rgba8();
    for pixel in image.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }

    let mut frames: smallvec::SmallVec<[Frame; 1]> = smallvec::SmallVec::new();
    frames.push(Frame::new(image));
    Some(ImageSource::Render(Arc::new(RenderImage::new(frames))))
}

/// PNG bytes for an app bundle's icon, if it has one.
fn icon_png(path: &Path) -> Option<Vec<u8>> {
    let icns = find_icns(path)?;
    let bytes = std::fs::read(icns).ok()?;
    largest_png_in_icns(&bytes)
}

/// Locate the bundle's `.icns`. `AppIcon.icns` is the convention, but plenty of
/// apps use another name, so fall back to any `.icns` in Resources.
fn find_icns(bundle: &Path) -> Option<PathBuf> {
    if !bundle.is_dir() {
        return None;
    }
    let resources = bundle.join("Contents").join("Resources");
    let preferred = resources.join("AppIcon.icns");
    if preferred.is_file() {
        return Some(preferred);
    }
    let entries = std::fs::read_dir(&resources).ok()?;
    entries.flatten().map(|entry| entry.path()).find(|path| {
        path.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("icns"))
    })
}

/// Extract the largest embedded PNG from an `.icns` container.
///
/// The format is a header (`icns` + big-endian total length) followed by
/// chunks of `type` + big-endian length + payload. Modern icons embed PNG for
/// the large sizes, so no image decoding is needed: the biggest chunk that
/// starts with the PNG signature is the sharpest available icon.
fn largest_png_in_icns(bytes: &[u8]) -> Option<Vec<u8>> {
    if bytes.len() < 8 || &bytes[0..4] != b"icns" {
        return None;
    }
    let total = u32::from_be_bytes(bytes[4..8].try_into().ok()?) as usize;
    let end = total.min(bytes.len());

    let mut best: Option<&[u8]> = None;
    let mut offset = 8usize;
    while offset + 8 <= end {
        let chunk_len = u32::from_be_bytes(bytes[offset + 4..offset + 8].try_into().ok()?) as usize;
        // A zero or absurd length would loop forever; bail instead.
        if chunk_len < 8 || offset + chunk_len > end {
            break;
        }
        let payload = &bytes[offset + 8..offset + chunk_len];
        if payload.len() > PNG_MAGIC.len() && payload[..PNG_MAGIC.len()] == PNG_MAGIC {
            let better = best.is_none_or(|current| payload.len() > current.len());
            if better {
                best = Some(payload);
            }
        }
        offset += chunk_len;
    }
    best.map(|payload| payload.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid ICNS container from a list of chunks.
    fn icns_with(chunks: &[(&[u8; 4], &[u8])]) -> Vec<u8> {
        let mut body = Vec::new();
        for (kind, payload) in chunks {
            body.extend_from_slice(*kind);
            body.extend_from_slice(&((payload.len() + 8) as u32).to_be_bytes());
            body.extend_from_slice(payload);
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"icns");
        out.extend_from_slice(&((body.len() + 8) as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    fn fake_png(size: usize) -> Vec<u8> {
        let mut png = PNG_MAGIC.to_vec();
        png.extend(std::iter::repeat_n(0u8, size));
        png
    }

    #[test]
    fn picks_the_largest_png_chunk() {
        let small = fake_png(10);
        let large = fake_png(100);
        let container = icns_with(&[(b"icp4", &small), (b"ic10", &large), (b"ic07", &small)]);
        let picked = largest_png_in_icns(&container).expect("should find a PNG");
        assert_eq!(
            picked.len(),
            large.len(),
            "must take the biggest embedded PNG"
        );
    }

    #[test]
    fn rejects_non_icns_input() {
        assert!(largest_png_in_icns(b"not an icns file at all").is_none());
        assert!(largest_png_in_icns(&[]).is_none());
    }

    #[test]
    fn tolerates_chunks_without_png() {
        let container = icns_with(&[(b"TOC ", b"metadata"), (b"ic07", &fake_png(20))]);
        assert!(largest_png_in_icns(&container).is_some());
    }

    #[test]
    fn stops_on_corrupt_chunk_length() {
        let mut container = icns_with(&[(b"ic07", &fake_png(20))]);
        // Corrupt the first chunk length to something impossible.
        container[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
        // Must return rather than loop or panic.
        let _ = largest_png_in_icns(&container);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn reads_a_real_bundle_icon() {
        let path = Path::new("/System/Applications/Calculator.app");
        if !path.exists() {
            return;
        }
        let png = icon_png(path).expect("system apps ship an .icns with PNG data");
        assert_eq!(&png[..4], &[0x89, b'P', b'N', b'G']);
        assert!(png.len() > 1000, "icon was only {} bytes", png.len());
    }

    #[test]
    fn non_bundle_paths_have_no_icon() {
        assert!(icon_png(Path::new("/tmp/definitely-not-a-bundle")).is_none());
    }
}
