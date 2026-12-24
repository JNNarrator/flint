//! Keeping the index current without rebuilding it.
//!
//! A full scan of the disk takes about 14 seconds. Doing that on every file
//! change is obviously wrong, and doing it periodically is only slightly less
//! wrong. So the watcher takes the other road: it receives filesystem events,
//! batches them, and applies each batch to the live index as a few upserts and
//! tombstones.
//!
//! # What this does and does not catch
//!
//! `notify` maps to FSEvents on macOS and ReadDirectoryChangesW on Windows.
//! Both report changes **while the process is running**. Neither replays what
//! happened while it was closed - that is the USN Journal's job on Windows, and
//! a full rescan on macOS. So the index is correct during a session and may be
//! stale from the previous one; the startup scan closes that gap.
//!
//! Events are debounced because a single save can produce several of them, and
//! because a build directory can produce thousands in a second.
//!
//! # Path form
//!
//! The paths in events are **resolved** by the OS: a change under `/var/...`
//! arrives as `/private/var/...` because `/var` is a symlink. The index stores
//! whatever the scanner produced, so the two only line up when the scan roots
//! are themselves resolved. Callers should pass canonical roots.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use flint_core::{Kind, SlabIndex};
use notify::{RecursiveMode, Watcher};

/// How long to wait after the last event before applying a batch.
const DEBOUNCE: Duration = Duration::from_millis(500);

/// How often a dirty index is written back to disk.
const SAVE_INTERVAL: Duration = Duration::from_secs(30);

pub struct IndexWatcher {
    index: Arc<RwLock<SlabIndex>>,
    roots: Vec<PathBuf>,
}

impl IndexWatcher {
    pub fn new(index: Arc<RwLock<SlabIndex>>, roots: Vec<PathBuf>) -> Self {
        Self { index, roots }
    }

    /// Start watching. Returns a handle that keeps the watcher alive.
    ///
    /// Dropping the handle stops watching; the background thread exits with it.
    pub fn start(&self, save_path: PathBuf) -> Option<WatcherHandle> {
        if self.roots.is_empty() {
            return None;
        }

        // Before watching, ask the journal what happened while we were gone.
        // The startup scan already covered the disk; this catches the changes
        // that landed after it without paying for another scan.
        #[cfg(windows)]
        if let Some(data_dir) = save_path.parent() {
            replay_journal(&self.index, &self.roots, data_dir);
        }

        // macOS has the same gap and the same answer: ask the system log what
        // changed instead of walking the disk again.
        #[cfg(target_os = "macos")]
        if let Some(data_dir) = save_path.parent() {
            // A cursor from another boot session or a different set of roots
            // means the gap is unknown, exactly like a missing one.
            let known = crate::fsevents::load_state(&crate::fsevents::state_path(data_dir))
                .filter(|state| state.is_current(&self.roots));
            replay_events(&self.index, &self.roots, data_dir);

            // No position before this start means the gap between building the
            // index and opening the app is unknown. Walk the disk once, off the
            // main thread, instead of trusting an index of unknown age.
            if known.is_none() {
                let roots: Vec<crate::Root> = self
                    .roots
                    .iter()
                    .map(|path| crate::Root::new(path.clone(), usize::MAX))
                    .collect();
                rescan_in_background(self.index.clone(), roots, save_path.clone());
            }
        }

        let (tx, rx) = std::sync::mpsc::channel::<PathBuf>();
        let watched = self.roots.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                for path in event.paths {
                    if !is_ignored(&path, &watched) {
                        let _ = tx.send(path);
                    }
                }
            })
            .ok()?;

        for root in &self.roots {
            if root.exists() {
                watcher.watch(root, RecursiveMode::Recursive).ok();
            }
        }

        let index = self.index.clone();
        let handle = WatcherHandle {
            stop: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        };
        let stop = handle.stop.clone();

        std::thread::Builder::new()
            .name("flint-index-watch".to_string())
            .spawn(move || {
                let mut pending: HashSet<PathBuf> = HashSet::new();
                let mut last_event = Instant::now();
                let mut last_save = Instant::now();
                let mut dirty = false;

                // `watcher` is moved into the thread so it lives as long as the
                // loop; dropping it would stop delivery.
                let _watcher = watcher;

                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match rx.recv_timeout(Duration::from_millis(200)) {
                        Ok(path) => {
                            pending.insert(path);
                            last_event = Instant::now();
                        }
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }

                    let quiet = last_event.elapsed() >= DEBOUNCE;
                    if !pending.is_empty() && quiet {
                        let batch: Vec<PathBuf> = pending.drain().collect();
                        let applied = apply_batch(&index, &batch);
                        if applied > 0 {
                            dirty = true;
                            tracing::debug!(target: "flint", applied, "index updated");
                        }
                    }

                    if dirty && last_save.elapsed() >= SAVE_INTERVAL {
                        // Save under a read lock: `save` only reads, and holding
                        // the write lock for a file write would stall queries.
                        if let Ok(index) = index.read()
                            && index.save(&save_path).is_ok()
                        {
                            dirty = false;
                            last_save = Instant::now();
                        }
                    }
                }
            })
            .ok()?;

        Some(handle)
    }
}

/// Stop watching when dropped.
pub struct WatcherHandle {
    stop: Arc<std::sync::atomic::AtomicBool>,
}

impl Drop for WatcherHandle {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Apply one debounced batch. Returns how many entries changed.
fn apply_batch(index: &Arc<RwLock<SlabIndex>>, batch: &[PathBuf]) -> usize {
    let Ok(mut index) = index.write() else {
        return 0;
    };
    let mut changed = 0;
    for path in batch {
        if path.exists() {
            let kind = classify(path);
            if index.upsert_path(path, kind) {
                changed += 1;
            }
        } else if index.remove_path(path) {
            changed += 1;
        }
    }
    changed
}

fn classify(path: &Path) -> Kind {
    let Ok(metadata) = std::fs::metadata(path) else {
        return Kind::File;
    };
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    crate::classify(path, name, metadata.is_dir())
}

/// Whether a change under `path` matters, judged the way the scanner judges
/// where to descend: by the directory names *below the watched root*. A root
/// may itself sit under a pruned name (the user's Start Menu lives under
/// `AppData`); what lies above it is none of the watcher's business.
fn is_ignored(path: &Path, roots: &[PathBuf]) -> bool {
    let below_root = roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.as_os_str().len())
        .and_then(|root| path.strip_prefix(root).ok().map(Path::to_path_buf))
        .unwrap_or_else(|| path.to_path_buf());
    below_root.ancestors().skip(1).any(|dir| {
        dir.file_name()
            .is_some_and(|name| crate::is_pruned_name(&name.to_string_lossy()))
    })
}

/// Replay what changed while the launcher was closed (Windows only).
///
/// Called before the watcher starts. Anything the journal reports is applied
/// through the same `apply_batch` the watcher uses, so a replayed change and a
/// live one cannot diverge.
///
/// A failure here is logged and ignored: the startup scan already ran, and the
/// index is correct for everything it saw. Replay is an optimisation for the
/// gap, not the source of truth.
#[cfg(windows)]
pub fn replay_journal(index: &Arc<RwLock<SlabIndex>>, roots: &[PathBuf], data_dir: &Path) -> usize {
    let mut applied = 0;

    // One journal per volume, so group the roots by drive.
    let mut volumes: Vec<PathBuf> = Vec::new();
    for root in roots {
        if let Some(volume) = root
            .components()
            .next()
            .map(|c| PathBuf::from(c.as_os_str()))
            && !volumes.contains(&volume)
        {
            volumes.push(volume);
        }
    }

    for volume in volumes {
        let state_path = crate::usn::state_path(data_dir, &volume.display().to_string());
        let previous = crate::usn::load_state(&state_path);

        match crate::usn::read_changes(&volume, previous) {
            Ok((paths, state)) => {
                if !paths.is_empty() {
                    applied += apply_batch(index, &paths);
                    tracing::info!(
                        target: "flint",
                        volume = %volume.display(),
                        changed = paths.len(),
                        "replayed changes from the USN journal"
                    );
                }
                if let Err(error) = crate::usn::save_state(&state_path, &state) {
                    tracing::warn!(target: "flint", %error, "could not save the journal position");
                }
            }
            Err(error) => {
                tracing::warn!(
                    target: "flint",
                    volume = %volume.display(),
                    %error,
                    "could not read the USN journal; relying on the scan"
                );
            }
        }
    }

    applied
}

/// Replay what changed while the launcher was closed (macOS only).
///
/// The macOS counterpart of [`replay_journal`]: same contract, same
/// idempotent `apply_batch`, same "log it and carry on" failure policy.
#[cfg(target_os = "macos")]
pub fn replay_events(index: &Arc<RwLock<SlabIndex>>, roots: &[PathBuf], data_dir: &Path) -> usize {
    let state_path = crate::fsevents::state_path(data_dir);
    let previous = crate::fsevents::load_state(&state_path);

    match crate::fsevents::read_changes(roots, previous) {
        Ok((paths, state)) => {
            let applied = if paths.is_empty() {
                0
            } else {
                apply_batch(index, &paths)
            };
            if applied > 0 {
                tracing::info!(
                    target: "flint",
                    changed = applied,
                    "replayed changes from the FSEvents log"
                );
            }
            if let Err(error) = crate::fsevents::save_state(&state_path, &state) {
                tracing::warn!(target: "flint", %error, "could not save the FSEvents position");
            }
            applied
        }
        Err(error) => {
            tracing::warn!(
                target: "flint",
                %error,
                "could not read the FSEvents log; relying on the scan"
            );
            0
        }
    }
}

/// The first launch after `flint index` has no FSEvents position to replay
/// from, so the gap between building the index and opening the app is
/// unknowable. Rather than guess, walk the disk once - in the background, so
/// the panel still opens immediately - and swap the result in.
///
/// This runs at most once per installation: the replay writes a position on
/// that same first launch, so the next start takes the fast path. It is also
/// what a first launch with no index at all uses - a launcher that tells the
/// user to run a CLI command first is not a launcher.
pub fn rescan_in_background(
    index: Arc<RwLock<SlabIndex>>,
    roots: Vec<crate::Root>,
    save_path: PathBuf,
) {
    std::thread::spawn(move || {
        let mut fresh = SlabIndex::new();
        let stats = crate::scan_into(&mut fresh, &roots, usize::MAX);
        fresh.finalize();

        if let Ok(mut current) = index.write() {
            *current = fresh;
        }
        if let Ok(guard) = index.read()
            && let Err(error) = guard.save(&save_path)
        {
            tracing::warn!(target: "flint", %error, "could not save the rescanned index");
        }

        tracing::info!(
            target: "flint",
            entries = stats.entries,
            "rescanned the disk on first launch"
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-watch-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn shared_index() -> Arc<RwLock<SlabIndex>> {
        let mut index = SlabIndex::new();
        let dir = index.intern_dir(Path::new("/tmp"));
        index.push(dir, Kind::File, "seed.txt");
        index.finalize();
        Arc::new(RwLock::new(index))
    }

    #[test]
    fn a_new_file_is_added_and_a_deleted_one_is_tombstoned() {
        let base = temp("batch");
        let index = shared_index();

        let created = base.join("fresh.txt");
        std::fs::write(&created, b"x").unwrap();
        assert_eq!(apply_batch(&index, std::slice::from_ref(&created)), 1);
        assert!(index.read().unwrap().find_path(&created).is_some());

        std::fs::remove_file(&created).unwrap();
        assert_eq!(apply_batch(&index, std::slice::from_ref(&created)), 1);
        assert!(index.read().unwrap().find_path(&created).is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_batch_that_changes_nothing_reports_zero() {
        let index = shared_index();
        // An unknown path that does not exist: neither added nor removed.
        assert_eq!(
            apply_batch(&index, &[PathBuf::from("/tmp/flint-never-existed")]),
            0
        );
    }

    #[test]
    fn noisy_directories_are_ignored() {
        let roots = [PathBuf::from("/")];
        assert!(is_ignored(
            Path::new("/Users/x/project/node_modules/react/index.js"),
            &roots
        ));
        assert!(is_ignored(Path::new("/Users/x/project/.git/HEAD"), &roots));
        assert!(!is_ignored(
            Path::new("/Users/x/Documents/notes.md"),
            &roots
        ));
    }

    #[test]
    fn a_root_under_a_pruned_name_is_still_watched() {
        // The per-user Start Menu lives under `AppData`. Only what is below
        // the root counts, or every shortcut would be dropped.
        #[cfg(target_os = "windows")]
        let (root, changed) = (
            PathBuf::from(r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu"),
            PathBuf::from(
                r"C:\Users\x\AppData\Roaming\Microsoft\Windows\Start Menu\Programs\Flint.lnk",
            ),
        );
        #[cfg(not(target_os = "windows"))]
        let (root, changed) = (
            PathBuf::from("/Users/x/AppData/Start Menu"),
            PathBuf::from("/Users/x/AppData/Start Menu/Programs/Flint.lnk"),
        );
        assert!(!is_ignored(&changed, std::slice::from_ref(&root)));

        // Seen through the drive root alone the same change is pruned,
        // which is why the Start Menu is a root of its own; with both roots
        // in play the nearer one decides.
        let drives = [PathBuf::from(if cfg!(target_os = "windows") {
            r"C:\"
        } else {
            "/"
        })];
        assert!(is_ignored(&changed, &drives));
        assert!(!is_ignored(&changed, &[drives[0].clone(), root]));
    }

    #[test]
    fn classify_distinguishes_apps_and_directories() {
        let base = temp("classify");
        // Each platform marks an application its own way: a bundle on macOS,
        // a shortcut or a program on Windows.
        #[cfg(target_os = "macos")]
        let app = {
            let app = base.join("Thing.app");
            std::fs::create_dir_all(&app).unwrap();
            app
        };
        #[cfg(target_os = "windows")]
        let app = {
            let app = base.join("Thing.lnk");
            std::fs::write(&app, b"L").unwrap();
            app
        };
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        assert_eq!(classify(&app), Kind::App);

        let plain = base.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        assert_eq!(classify(&plain), Kind::Dir);

        let file = base.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(classify(&file), Kind::File);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_watcher_picks_up_a_new_file() {
        // Watch the resolved root, exactly as production does. Watching the
        // unresolved one makes events arrive in a different form than the path
        // the test looks up - on Windows the temp directory has an 8.3 short
        // name that canonicalisation expands.
        let base = temp("live").canonicalize().unwrap();
        let index = shared_index();
        let watcher = IndexWatcher::new(index.clone(), vec![base.clone()]);
        let save = base.join("index.bin");
        let handle = watcher.start(save).expect("watcher must start");

        let created = base.join("appeared.txt");
        std::fs::write(&created, b"hello").unwrap();
        // Events carry resolved paths, so compare against the resolved form -
        // normalised the same way the index normalises everything else.
        let expected = flint_core::slab::normalize(&created);

        // Debounce is 500 ms; allow a generous margin for CI.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if index.read().unwrap().find_path(&expected).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(
            index.read().unwrap().find_path(&expected).is_some(),
            "a file created under a watched root must enter the index"
        );

        drop(handle);
        let _ = std::fs::remove_dir_all(&base);
    }
}
