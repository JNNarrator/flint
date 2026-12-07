//! Windows USN Journal replay.
//!
//! `notify` reports what happens **while the launcher is running**. Anything that
//! happened while it was closed is invisible to it, so the index is stale from
//! the previous session until a full rescan. A full rescan of a large disk takes
//! tens of seconds; the USN Journal can replay the gap in milliseconds.
//!
//! # How it works
//!
//! Every NTFS volume keeps an append-only journal of changes, each tagged with
//! a USN (update sequence number). The launcher stores the last USN it applied
//! plus the volume's journal id. On the next start it asks for everything after
//! that USN and applies it.
//!
//! The journal id matters: Windows deletes and recreates journals, and replaying
//! against a new journal with an old USN would silently skip everything.
//!
//! # What is tested here
//!
//! Record parsing and the state file are pure functions and are tested on every
//! platform with synthetic buffers. The `DeviceIoControl` calls are Windows-only
//! and are **not** covered by those tests - they need a real NTFS volume.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Where a volume's replay stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JournalState {
    /// Identifies the journal. A different id means the journal was recreated.
    pub journal_id: u64,
    /// The next USN to read. Everything below this has been applied.
    pub next_usn: i64,
}

/// Size of one `USN_RECORD_V2` header before the file name.
///
/// The struct is variable-length: a fixed 60-byte header followed by a UTF-16
/// name of `name_length` bytes.
const RECORD_HEADER: usize = 60;

/// Walk a `USN_RECORD_V2` buffer and return the paths it mentions.
///
/// Pure: takes bytes and a volume root, returns paths. That is what makes the
/// tricky part testable without a Windows machine.
pub fn parse_records(buffer: &[u8], volume_root: &Path) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut offset = 0usize;

    while offset + RECORD_HEADER <= buffer.len() {
        let record_length =
            u32::from_le_bytes(buffer[offset..offset + 4].try_into().unwrap_or([0; 4])) as usize;
        if record_length < RECORD_HEADER || offset + record_length > buffer.len() {
            // A truncated or nonsense length means the buffer ended mid-record.
            break;
        }

        let name_length = u16::from_le_bytes(
            buffer[offset + 56..offset + 58]
                .try_into()
                .unwrap_or([0; 2]),
        ) as usize;
        let name_offset = u16::from_le_bytes(
            buffer[offset + 58..offset + 60]
                .try_into()
                .unwrap_or([0; 2]),
        ) as usize;

        let name_start = offset + name_offset;
        let name_end = name_start + name_length;
        if name_length > 0 && name_end <= offset + record_length {
            let units: Vec<u16> = buffer[name_start..name_end]
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| u16::from_le_bytes(*pair))
                .collect();
            let name = String::from_utf16_lossy(&units);
            if !name.is_empty() {
                paths.push(volume_root.join(name));
            }
        }

        offset += record_length;
    }

    paths
}

/// Where the replay state for a volume lives.
pub fn state_path(data_dir: &Path, volume: &str) -> PathBuf {
    let safe: String = volume
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    data_dir.join("usn").join(format!("{safe}.json"))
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Build one `USN_RECORD_V2` for a name.
    fn record(name: &str, reason: u32) -> Vec<u8> {
        let units: Vec<u16> = name.encode_utf16().collect();
        let name_bytes: Vec<u8> = units.iter().flat_map(|u| u.to_le_bytes()).collect();
        let length = RECORD_HEADER + name_bytes.len();

        let mut bytes = vec![0u8; length];
        bytes[0..4].copy_from_slice(&(length as u32).to_le_bytes());
        // version 2 at offset 4, file reference and parent at 8/16, usn at 24
        bytes[4..6].copy_from_slice(&2u16.to_le_bytes());
        bytes[40..44].copy_from_slice(&reason.to_le_bytes());
        bytes[56..58].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        bytes[58..60].copy_from_slice(&(RECORD_HEADER as u16).to_le_bytes());
        bytes[RECORD_HEADER..].copy_from_slice(&name_bytes);
        bytes
    }

    #[test]
    fn one_record_becomes_one_path() {
        let buffer = record("notes.txt", 0);
        let paths = parse_records(&buffer, Path::new("C:\\"));
        assert_eq!(paths, vec![Path::new("C:\\").join("notes.txt")]);
    }

    #[test]
    fn several_records_are_all_read() {
        let mut buffer = record("a.txt", 0);
        buffer.extend(record("dir/b.txt", 0));
        let paths = parse_records(&buffer, Path::new("C:\\"));
        assert_eq!(paths.len(), 2);
        assert_eq!(paths[1], Path::new("C:\\").join("dir/b.txt"));
    }

    #[test]
    fn a_truncated_record_stops_the_walk() {
        let mut buffer = record("a.txt", 0);
        buffer.extend_from_slice(&[0xFF, 0xFF, 0x00, 0x00]);
        let paths = parse_records(&buffer, Path::new("C:\\"));
        assert_eq!(
            paths.len(),
            1,
            "the complete record is kept, the stub is not"
        );
    }

    #[test]
    fn an_empty_buffer_yields_nothing() {
        assert!(parse_records(&[], Path::new("C:\\")).is_empty());
    }

    #[test]
    fn state_round_trips() {
        let dir = std::env::temp_dir().join(format!("flint-usn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = state_path(&dir, "C:");

        let state = JournalState {
            journal_id: 42,
            next_usn: 9_000,
        };
        save_state(&path, &state).unwrap();
        assert_eq!(load_state(&path), Some(state));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_state_file_is_not_an_error() {
        assert_eq!(load_state(Path::new("/nonexistent/usn.json")), None);
    }
}

/// The Windows half: ask the volume what changed since `state`.
///
/// One batch only. If the volume changed more than `MAX_REPLAY_BYTES` since the
/// last run, the caller falls back to a full scan rather than looping for an
/// unbounded time at startup.
#[cfg(windows)]
pub fn read_changes(
    volume_root: &Path,
    state: Option<JournalState>,
) -> std::io::Result<(Vec<PathBuf>, JournalState)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// FSCTL_QUERY_USN_JOURNAL
    const QUERY: u32 = 0x0009_00F4;
    /// FSCTL_READ_USN_JOURNAL
    const READ: u32 = 0x0009_00F8;
    /// One megabyte per replay: enough for a normal day, bounded for a busy one.
    const MAX_REPLAY_BYTES: usize = 1024 * 1024;

    let volume = format!(r"\\?\{}", volume_root.display());
    let wide: Vec<u16> = std::ffi::OsStr::new(&volume)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }

    let result = (|| {
        // 1. What is the journal now?
        let mut journal = [0u8; 64];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                QUERY,
                std::ptr::null(),
                0,
                journal.as_mut_ptr().cast(),
                journal.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let journal_id = u64::from_le_bytes(journal[0..8].try_into().unwrap_or([0; 8]));
        let first_usn = i64::from_le_bytes(journal[16..24].try_into().unwrap_or([0; 8]));
        let next_usn = i64::from_le_bytes(journal[24..32].try_into().unwrap_or([0; 8]));

        // A different journal, or a USN older than the journal keeps, means the
        // gap cannot be replayed: start over from the current position.
        let start = match state {
            Some(known) if known.journal_id == journal_id && known.next_usn >= first_usn => {
                known.next_usn
            }
            _ => next_usn,
        };
        if start >= next_usn {
            return Ok((
                Vec::new(),
                JournalState {
                    journal_id,
                    next_usn,
                },
            ));
        }

        // 2. Read one batch of records after `start`.
        let mut request = [0u8; 40];
        request[0..8].copy_from_slice(&start.to_le_bytes());
        request[8..12].copy_from_slice(&u32::MAX.to_le_bytes()); // any reason
        request[16..24].copy_from_slice(&journal_id.to_le_bytes());

        let mut buffer = vec![0u8; MAX_REPLAY_BYTES];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                READ,
                request.as_ptr().cast(),
                request.len() as u32,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }

        let used = (returned as usize).min(buffer.len());
        if used < 8 {
            return Ok((
                Vec::new(),
                JournalState {
                    journal_id,
                    next_usn,
                },
            ));
        }

        // The first 8 bytes of the reply are the next USN to ask for.
        let advanced = i64::from_le_bytes(buffer[0..8].try_into().unwrap_or([0; 8]));
        let paths = parse_records(&buffer[8..used], volume_root);

        Ok((
            paths,
            JournalState {
                journal_id,
                // Never move backwards: a short read must not rewind the state.
                next_usn: advanced.max(start),
            },
        ))
    })();

    unsafe {
        CloseHandle(handle);
    }
    result
}

/// The Windows half: ask the volume what changed since `state`.
///
/// One batch only. If the volume changed more than `MAX_REPLAY_BYTES` since the
/// last run, the caller falls back to a full scan rather than looping for an
/// unbounded time at startup.
#[cfg(windows)]
pub fn read_changes(
    volume_root: &Path,
    state: Option<JournalState>,
) -> std::io::Result<(Vec<PathBuf>, JournalState)> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    /// FSCTL_QUERY_USN_JOURNAL
    const QUERY: u32 = 0x0009_00F4;
    /// FSCTL_READ_USN_JOURNAL
    const READ: u32 = 0x0009_00F8;
    /// One megabyte per replay: enough for a normal day, bounded for a busy one.
    const MAX_REPLAY_BYTES: usize = 1024 * 1024;

    let volume = format!(r"\\?\{}", volume_root.display());
    let wide: Vec<u16> = std::ffi::OsStr::new(&volume)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }

    let result = (|| {
        // 1. What is the journal now?
        let mut journal = [0u8; 64];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                QUERY,
                std::ptr::null(),
                0,
                journal.as_mut_ptr().cast(),
                journal.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let journal_id = u64::from_le_bytes(journal[0..8].try_into().unwrap_or([0; 8]));
        let first_usn = i64::from_le_bytes(journal[16..24].try_into().unwrap_or([0; 8]));
        let next_usn = i64::from_le_bytes(journal[24..32].try_into().unwrap_or([0; 8]));

        // A different journal, or a USN older than the journal keeps, means the
        // gap cannot be replayed: start over from the current position.
        let start = match state {
            Some(known) if known.journal_id == journal_id && known.next_usn >= first_usn => {
                known.next_usn
            }
            _ => next_usn,
        };
        if start >= next_usn {
            return Ok((
                Vec::new(),
                JournalState {
                    journal_id,
                    next_usn,
                },
            ));
        }

        // 2. Read one batch of records after `start`.
        let mut request = [0u8; 40];
        request[0..8].copy_from_slice(&start.to_le_bytes());
        request[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        request[16..24].copy_from_slice(&journal_id.to_le_bytes());

        let mut buffer = vec![0u8; MAX_REPLAY_BYTES];
        let mut returned = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                handle,
                READ,
                request.as_ptr().cast(),
                request.len() as u32,
                buffer.as_mut_ptr().cast(),
                buffer.len() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }

        let used = (returned as usize).min(buffer.len());
        if used < 8 {
            return Ok((
                Vec::new(),
                JournalState {
                    journal_id,
                    next_usn,
                },
            ));
        }

        // The first 8 bytes of the reply are the next USN to ask for.
        let advanced = i64::from_le_bytes(buffer[0..8].try_into().unwrap_or([0; 8]));
        let paths = parse_records(&buffer[8..used], volume_root);

        Ok((
            paths,
            JournalState {
                journal_id,
                // Never move backwards: a short read must not rewind the state.
                next_usn: advanced.max(start),
            },
        ))
    })();

    unsafe {
        CloseHandle(handle);
    }
    result
}
