//! Tells the indexer when a document folder changed.
//!
//! The index is a cache of what is on disk, and a cache that only consults the
//! clock is a cache that lies for ten minutes: save a document, search for it,
//! and the launcher answers with yesterday's version. So the filesystem says
//! when to look - the same `notify` the name index already uses.
//!
//! Only the document folders are watched, not the whole disk. The kernel's cost
//! is per watched tree, and a launcher already pays that for the name index;
//! three folders are a fraction of a drive.
//!
//! Reads are ignored on purpose. Extracting a PDF reads it, and a refresh that
//! watched its own reads would retrigger itself forever.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use notify::event::EventKind;
use notify::{RecursiveMode, Watcher};

/// How long the folders must be quiet before the index looks again.
///
/// Saving from an editor is a burst of writes; refreshing on the first one
/// would read a half-written file.
const QUIET: Duration = Duration::from_millis(1500);

pub struct ChangeWatch {
    /// Dropped with the struct, and dropping it stops the watch.
    _watcher: notify::RecommendedWatcher,
    events: Receiver<PathBuf>,
}

impl ChangeWatch {
    /// Watch every root that exists. `None` when the platform has no watcher
    /// (or none of the roots can be watched), in which case the caller falls
    /// back to polling.
    pub fn new(roots: &[PathBuf]) -> Option<Self> {
        let (events, receiver) = std::sync::mpsc::channel::<PathBuf>();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                let Ok(event) = event else { return };
                if !is_interesting(&event.kind) {
                    return;
                }
                // The paths are what makes this cheap: the indexer re-reads
                // the file that was saved instead of walking the folder.
                for path in event.paths {
                    let _ = events.send(path);
                }
            })
            .ok()?;
        let mut watching = 0;
        for root in roots {
            if root.is_dir() && watcher.watch(root, RecursiveMode::Recursive).is_ok() {
                watching += 1;
            }
        }
        if watching == 0 {
            return None;
        }
        tracing::info!(target: "flint::content", roots = watching, "content watch started");
        Some(Self {
            _watcher: watcher,
            events: receiver,
        })
    }

    /// Block until something changed, or until `fallback` passes.
    ///
    /// Returns the paths that changed, or `None` when the timer ran out (the
    /// caller then does a full pass). After the first event it keeps waiting
    /// until `QUIET` passes without another one, so a burst of writes - an
    /// editor saving, a build writing - becomes one batch.
    pub fn wait(&self, fallback: Duration) -> Option<Vec<PathBuf>> {
        let first = match self.events.recv_timeout(fallback) {
            Ok(path) => path,
            Err(RecvTimeoutError::Timeout) => return None,
            // The watcher is gone; behave like the polling fallback rather
            // than spinning on a closed channel.
            Err(RecvTimeoutError::Disconnected) => {
                std::thread::sleep(fallback);
                return None;
            }
        };
        let mut paths = vec![first];
        while let Ok(path) = self.events.recv_timeout(QUIET) {
            paths.push(path);
        }
        Some(paths)
    }
}

/// Whether this event is worth a refresh.
///
/// Reads are not: the indexer's own extraction reads every document, and
/// reacting to that would keep it busy forever. Everything else - a create, a
/// write, a rename, a delete - changes what should be indexed.
fn is_interesting(kind: &EventKind) -> bool {
    !matches!(kind, EventKind::Access(_))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_read_is_not_a_change() {
        use notify::event::{AccessKind, AccessMode};
        assert!(!is_interesting(&EventKind::Access(AccessKind::Close(
            AccessMode::Read
        ))));
        assert!(is_interesting(&EventKind::Create(
            notify::event::CreateKind::File
        )));
        assert!(is_interesting(&EventKind::Modify(
            notify::event::ModifyKind::Any
        )));
        assert!(is_interesting(&EventKind::Remove(
            notify::event::RemoveKind::File
        )));
    }

    #[test]
    fn writing_a_file_wakes_the_watch() {
        let dir = std::env::temp_dir().join(format!("flint-watch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let watch = ChangeWatch::new(std::slice::from_ref(&dir)).expect("a watch on a temp dir");

        std::fs::write(dir.join("notes.md"), "hello").unwrap();
        let started = Instant::now();
        let paths = watch
            .wait(Duration::from_secs(10))
            .expect("the watcher never reported the write");
        assert!(
            paths.iter().any(|path| path.ends_with("notes.md")),
            "the write should name its file, got {paths:?}"
        );
        // The burst has to settle before the index looks.
        assert!(started.elapsed() >= QUIET);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
