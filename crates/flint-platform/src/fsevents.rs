//! macOS FSEvents replay.
//!
//! `notify` reports what happens **while the launcher is running**. Anything that
//! happened while it was closed is invisible, so the index stays stale from the
//! previous session until a full rescan - and a launcher should not spend
//! seconds walking the disk every time it starts.
//!
//! macOS keeps a persistent log of file system events with monotonically
//! increasing ids. Asking for "everything since id N" is the same idea as the
//! Windows USN Journal, and it is just as fast.
//!
//! # Scope
//!
//! This reads the log once, applies what it finds, and stores the new position.
//! Live watching stays with `notify`; this only closes the gap between sessions.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where the replay stands.
///
/// The event id alone is not enough. It belongs to a boot session, a set of
/// volumes and a set of watched roots; replaying it after any of those changed
/// would silently apply a position that means something else. The identity
/// fields are optional so a file written by an older Flint still loads, and
/// `None` means "unknown" rather than "different".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalState {
    /// The last FSEvents id that has been applied.
    pub event_id: u64,
    /// `kern.bootsessionuuid`: FSEvents ids are not meaningful across a reboot
    /// of a restored snapshot.
    #[serde(default)]
    pub boot_id: Option<String>,
    /// Fingerprint of the watched roots: path, device and inode.
    #[serde(default)]
    pub roots: Vec<String>,
}

impl JournalState {
    /// A position with no history behind it.
    pub fn fresh(event_id: u64, roots: &[PathBuf]) -> Self {
        Self {
            event_id,
            boot_id: boot_id(),
            roots: root_fingerprint(roots),
        }
    }

    /// Whether this cursor still describes the current machine and roots.
    pub fn is_current(&self, roots: &[PathBuf]) -> bool {
        if self.roots != root_fingerprint(roots) {
            return false;
        }
        match (self.boot_id.as_deref(), boot_id()) {
            (Some(recorded), Some(current)) => recorded == current,
            // Either side unknown: do not invalidate on a missing sysctl.
            _ => true,
        }
    }
}

/// Fingerprint the watched roots, so a cursor is not replayed after a volume
/// is remounted somewhere else.
fn root_fingerprint(roots: &[PathBuf]) -> Vec<String> {
    let mut fingerprints: Vec<String> = roots
        .iter()
        .map(|root| {
            let path = root.canonicalize().unwrap_or_else(|_| root.clone());
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if let Ok(metadata) = std::fs::metadata(&path) {
                    return format!("{}:{}:{}", path.display(), metadata.dev(), metadata.ino());
                }
            }
            path.display().to_string()
        })
        .collect();
    fingerprints.sort();
    fingerprints
}

/// The current boot session, when the platform can name one.
#[cfg(target_os = "macos")]
pub fn boot_id() -> Option<String> {
    use std::ffi::{c_char, c_void};

    unsafe extern "C" {
        fn sysctlbyname(
            name: *const c_char,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> i32;
    }

    let name = c"kern.bootsessionuuid";
    let mut size = 0usize;
    unsafe {
        if sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
            || size == 0
        {
            return None;
        }
        let mut buffer = vec![0u8; size];
        if sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        ) != 0
        {
            return None;
        }
        buffer.truncate(size);
        // sysctl counts the terminating NUL in `size`.
        let value = String::from_utf8_lossy(&buffer)
            .trim_end_matches('\0')
            .trim()
            .to_string();
        (!value.is_empty()).then_some(value)
    }
}

#[cfg(not(target_os = "macos"))]
pub fn boot_id() -> Option<String> {
    None
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("fsevents.json")
}

pub fn load_state(path: &Path) -> Option<JournalState> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn save_state(path: &Path, state: &JournalState) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(state)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    std::fs::write(path, json)
}

/// The event ids, for tests that do not need a real stream.
pub const ITEM_CREATED: u32 = 0x0000_0100;
pub const ITEM_REMOVED: u32 = 0x0000_0200;
pub const ITEM_RENAMED: u32 = 0x0000_0800;
pub const ITEM_MODIFIED: u32 = 0x0000_1000;
pub const ITEM_IS_DIR: u32 = 0x0002_0000;

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use std::ffi::{CStr, c_char, c_void};

    /// `FSEventStreamEventId`
    type EventId = u64;
    type StreamRef = *mut c_void;

    /// Deliver one event per file, and do not wait for a batch to settle.
    const FILE_EVENTS: u32 = 0x0000_0010;
    const NO_DEFER: u32 = 0x0000_0002;

    type Callback = extern "C" fn(
        stream: StreamRef,
        info: *mut c_void,
        num_events: usize,
        event_paths: *mut c_void,
        event_flags: *const u32,
        event_ids: *const EventId,
    );

    #[link(name = "CoreServices", kind = "framework")]
    unsafe extern "C" {
        fn FSEventsGetCurrentEventId() -> EventId;
        fn FSEventStreamCreate(
            allocator: *const c_void,
            callback: Callback,
            context: *mut c_void,
            paths: *const c_void,
            since_when: EventId,
            latency: f64,
            flags: u32,
        ) -> StreamRef;
        fn FSEventStreamScheduleWithRunLoop(
            stream: StreamRef,
            run_loop: *mut c_void,
            mode: *const c_void,
        );
        fn FSEventStreamStart(stream: StreamRef) -> bool;
        fn FSEventStreamStop(stream: StreamRef);
        fn FSEventStreamInvalidate(stream: StreamRef);
        fn FSEventStreamRelease(stream: StreamRef);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopRunInMode(
            mode: *const c_void,
            seconds: f64,
            return_after_source_handled: u8,
        ) -> i32;
        fn CFStringCreateWithCString(
            allocator: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFArrayCreate(
            allocator: *const c_void,
            values: *const *const c_void,
            num_values: isize,
            callbacks: *const c_void,
        ) -> *const c_void;
        fn CFRelease(value: *const c_void);
        static kCFRunLoopDefaultMode: *const c_void;
        static kCFAllocatorDefault: *const c_void;
        static kCFTypeArrayCallBacks: *const c_void;
    }

    const UTF8: u32 = 0x0800_0100;

    /// `FSEventStreamContext`.
    ///
    /// The stream wants a pointer to *this struct*, not to the info itself -
    /// passing the sink directly made the callback receive a garbage pointer and
    /// the process died with a segfault.
    #[repr(C)]
    struct StreamContext {
        version: isize,
        info: *mut c_void,
        retain: Option<extern "C" fn(*const c_void) -> *const c_void>,
        release: Option<extern "C" fn(*const c_void)>,
        copy_description: Option<extern "C" fn(*const c_void) -> *const c_void>,
    }

    struct Sink {
        paths: Vec<PathBuf>,
        latest: EventId,
    }

    extern "C" fn on_events(
        _stream: StreamRef,
        info: *mut c_void,
        num_events: usize,
        event_paths: *mut c_void,
        _event_flags: *const u32,
        event_ids: *const EventId,
    ) {
        if info.is_null() || event_paths.is_null() {
            return;
        }
        let sink = unsafe { &mut *(info as *mut Sink) };
        // Without kFSEventStreamCreateFlagUseCFTypes the paths arrive as a C
        // array of C strings, which is far easier to read than a CFArray.
        let paths =
            unsafe { std::slice::from_raw_parts(event_paths as *const *const c_char, num_events) };
        for (index, path) in paths.iter().enumerate() {
            if !path.is_null() {
                let text = unsafe { CStr::from_ptr(*path) }
                    .to_string_lossy()
                    .into_owned();
                if !text.is_empty() {
                    sink.paths.push(PathBuf::from(text));
                }
            }
            if !event_ids.is_null() {
                let id = unsafe { *event_ids.add(index) };
                sink.latest = sink.latest.max(id);
            }
        }
    }

    /// Replay the log since `since`.
    ///
    /// Returns the paths that changed and the new position. Bounded: the run
    /// loop is pumped for at most `MAX_WAIT` seconds, and a stalled stream is
    /// not allowed to hold up startup.
    pub fn read_changes(
        roots: &[PathBuf],
        since: Option<JournalState>,
    ) -> std::io::Result<(Vec<PathBuf>, JournalState)> {
        use std::time::{Duration, Instant};

        const MAX_WAIT: Duration = Duration::from_secs(3);

        let current = unsafe { FSEventsGetCurrentEventId() };
        let start = match since {
            Some(state)
                if state.event_id > 0 && state.event_id <= current && state.is_current(roots) =>
            {
                state.event_id
            }
            // No position, one from another boot/volume, or one from the
            // future: there is no gap that can be replayed safely.
            _ => return Ok((Vec::new(), JournalState::fresh(current, roots))),
        };

        let mut sink = Sink {
            paths: Vec::new(),
            latest: start,
        };

        unsafe {
            // Build the CFArray of paths to watch.
            let strings: Vec<*const c_void> = roots
                .iter()
                .filter_map(|root| {
                    let c = std::ffi::CString::new(root.to_string_lossy().as_bytes()).ok()?;
                    Some(CFStringCreateWithCString(
                        kCFAllocatorDefault,
                        c.as_ptr(),
                        UTF8,
                    ))
                })
                .collect();
            let array = CFArrayCreate(
                kCFAllocatorDefault,
                strings.as_ptr(),
                strings.len() as isize,
                kCFTypeArrayCallBacks,
            );

            let mut context = StreamContext {
                version: 0,
                info: &mut sink as *mut Sink as *mut c_void,
                retain: None,
                release: None,
                copy_description: None,
            };
            let stream = FSEventStreamCreate(
                kCFAllocatorDefault,
                on_events,
                &mut context as *mut StreamContext as *mut c_void,
                array,
                start,
                0.0,
                FILE_EVENTS | NO_DEFER,
            );
            CFRelease(array);
            for string in strings {
                CFRelease(string);
            }
            if stream.is_null() {
                return Ok((Vec::new(), JournalState::fresh(current, roots)));
            }

            let run_loop = CFRunLoopGetCurrent();
            FSEventStreamScheduleWithRunLoop(stream, run_loop, kCFRunLoopDefaultMode);
            let started = FSEventStreamStart(stream);

            tracing::debug!(target: "flint::fsevents", started, start, current, "stream");
            if started {
                // Pump until the log is caught up or the budget runs out.
                let deadline = Instant::now() + MAX_WAIT;
                while Instant::now() < deadline && sink.latest < current {
                    CFRunLoopRunInMode(kCFRunLoopDefaultMode, 0.1, 1);
                }
            }
            tracing::debug!(
                target: "flint::fsevents",
                paths = sink.paths.len(),
                latest = sink.latest,
                "replayed the log"
            );

            FSEventStreamStop(stream);
            FSEventStreamInvalidate(stream);
            FSEventStreamRelease(stream);
        }

        let paths = std::mem::take(&mut sink.paths);
        Ok((paths, JournalState::fresh(sink.latest.max(start), roots)))
    }
}

#[cfg(target_os = "macos")]
pub use platform::read_changes;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips() {
        let dir = std::env::temp_dir().join(format!("flint-fsevents-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = state_path(&dir);

        let state = JournalState::fresh(12345, &[]);
        save_state(&path, &state).unwrap();
        assert_eq!(load_state(&path), Some(state));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_state_file_is_not_an_error() {
        assert_eq!(load_state(Path::new("/nonexistent/fsevents.json")), None);
    }

    #[test]
    fn the_flag_values_match_the_headers() {
        // These are read from FSEvents.h; a typo here silently drops events.
        assert_eq!(ITEM_CREATED, 0x100);
        assert_eq!(ITEM_REMOVED, 0x200);
        assert_eq!(ITEM_RENAMED, 0x800);
        assert_eq!(ITEM_MODIFIED, 0x1000);
    }
}
