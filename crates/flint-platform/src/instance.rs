//! Single-instance enforcement.
//!
//! A launcher running twice is not a cosmetic problem: two processes fight over
//! the same global hotkey (one of them silently loses) and each holds a full
//! copy of the index. So a second launch must not start a second launcher.
//!
//! Two pieces:
//!
//! - an advisory file lock, which the OS releases when the process dies, so a
//!   crash cannot leave a stale lock behind (unlike a pid file);
//! - a local socket, so the second launch can ask the first one to show itself
//!   instead of doing nothing at all.
//!
//! The lock is taken first. If it fails, another instance owns it, and the
//! second process only signals that instance and exits.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};

/// Holds the lock for as long as the process lives.
pub struct InstanceGuard {
    _file: File,
    path: PathBuf,
    /// The named mutex handle on Windows. Kept for the life of the guard: the
    /// OS releases the mutex when this handle closes, which is what makes the
    /// lock crash-safe. Zero means "not held".
    #[cfg(windows)]
    mutex: usize,
}

#[cfg(windows)]
impl Drop for InstanceGuard {
    fn drop(&mut self) {
        if self.mutex != 0 {
            // Closing the last handle destroys the mutex; a crashed process gets
            // the same treatment from the kernel, so no stale lock can survive.
            platform::close_handle(self.mutex);
            self.mutex = 0;
        }
    }
}

impl InstanceGuard {
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::io::{Read, Write};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};

    pub fn lock_path(dir: &Path) -> PathBuf {
        dir.join("flint.lock")
    }

    pub fn socket_path(dir: &Path) -> PathBuf {
        dir.join("flint.sock")
    }

    /// Take an exclusive advisory lock. Fails when another process holds it.
    pub fn acquire(dir: &Path) -> io::Result<InstanceGuard> {
        fs::create_dir_all(dir)?;
        let path = lock_path(dir);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;

        let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if rc != 0 {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another Flint instance holds the lock",
            ));
        }

        // Best effort: record the owner for anyone debugging a stuck instance.
        let _ = file.set_len(0);
        let mut writer = &file;
        let _ = writeln!(writer, "{}", std::process::id());

        Ok(InstanceGuard { _file: file, path })
    }

    /// Ask the running instance to show its window. Returns an error when
    /// nothing is listening.
    pub fn notify_existing(dir: &Path) -> io::Result<()> {
        let mut stream = UnixStream::connect(socket_path(dir))?;
        stream.write_all(b"show\n")?;
        stream.flush()
    }

    /// Serve "show" requests until the process exits.
    ///
    /// A stale socket file from a crashed run would make `bind` fail, so it is
    /// removed first. That is safe because the lock (not the socket) is the
    /// authority on whether an instance is alive.
    pub fn serve(dir: &Path, on_show: impl Fn() + Send + 'static) -> io::Result<()> {
        let path = socket_path(dir);
        let _ = fs::remove_file(&path);
        let listener = UnixListener::bind(&path)?;
        std::thread::Builder::new()
            .name("flint-ipc".to_string())
            .spawn(move || {
                for stream in listener.incoming() {
                    let Ok(mut stream) = stream else { continue };
                    let mut buf = [0u8; 16];
                    if stream.read(&mut buf).is_ok() {
                        on_show();
                    }
                }
            })
            .ok();
        Ok(())
    }
}

#[cfg(windows)]
mod platform {
    //! Named kernel objects, not files.
    //!
    //! Windows has no advisory `flock`, and a lock file alone cannot tell "the
    //! owner is alive" from "the owner crashed and left the file behind". A
    //! named mutex can: the kernel destroys it when the last handle closes,
    //! including when the process is killed. A named event is the wake-up call
    //! the second launch sends to the first.

    use super::*;

    type Handle = *mut std::ffi::c_void;

    /// `CreateMutexW` reports a pre-existing object through `GetLastError`
    /// rather than through a null handle.
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const EVENT_MODIFY_STATE: u32 = 0x0002;
    const INFINITE: u32 = 0xFFFF_FFFF;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            attributes: *const std::ffi::c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> Handle;
        fn CreateEventW(
            attributes: *const std::ffi::c_void,
            manual_reset: i32,
            initial_state: i32,
            name: *const u16,
        ) -> Handle;
        fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> Handle;
        fn SetEvent(handle: Handle) -> i32;
        fn WaitForSingleObject(handle: Handle, milliseconds: u32) -> u32;
        fn CloseHandle(handle: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    fn wide(name: &str) -> Vec<u16> {
        name.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Kernel object names are machine-wide, so the data directory is folded
    /// into the name: two profiles (or a portable copy on another drive) get
    /// their own instance rather than blocking each other.
    fn object_tag(dir: &Path) -> u64 {
        // FNV-1a: no dependency, and the value never leaves this process.
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in dir.to_string_lossy().to_lowercase().bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100_0000_01b3);
        }
        hash
    }

    fn mutex_name(dir: &Path) -> String {
        format!("Local\\Flint.Instance.{:016x}", object_tag(dir))
    }

    fn event_name(dir: &Path) -> String {
        format!("Local\\Flint.Show.{:016x}", object_tag(dir))
    }

    /// Close a handle captured as a `usize`.
    pub fn close_handle(handle: usize) {
        unsafe {
            CloseHandle(handle as Handle);
        }
    }

    pub fn lock_path(dir: &Path) -> PathBuf {
        dir.join("flint.lock")
    }

    /// Take the single-instance mutex.
    ///
    /// The file is still created: it gives a human something to look at when
    /// diagnosing a stuck instance, but the mutex - not the file - decides who
    /// owns the launcher.
    pub fn acquire(dir: &Path) -> io::Result<InstanceGuard> {
        fs::create_dir_all(dir)?;
        let path = lock_path(dir);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;

        let name = wide(&mutex_name(dir));
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            // We opened the existing object, so it is ours to close, but we do
            // not own the launcher.
            unsafe { CloseHandle(handle) };
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                "another Flint instance holds the lock",
            ));
        }

        let _ = file.set_len(0);
        let mut writer = &file;
        let _ =
            std::io::Write::write_all(&mut writer, format!("{}\n", std::process::id()).as_bytes());

        Ok(InstanceGuard {
            _file: file,
            path,
            mutex: handle as usize,
        })
    }

    /// Ask the running instance to show itself.
    ///
    /// Retried briefly: the second process can get here before the first one
    /// has created the event, and "no event yet" is a race, not a failure.
    pub fn notify_existing(dir: &Path) -> io::Result<()> {
        let name = wide(&event_name(dir));
        let mut last = io::Error::new(
            io::ErrorKind::NotFound,
            "the running instance has not opened its wake-up event yet",
        );
        for attempt in 0..20 {
            let handle = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, name.as_ptr()) };
            if !handle.is_null() {
                let ok = unsafe { SetEvent(handle) };
                unsafe { CloseHandle(handle) };
                return if ok == 0 {
                    Err(io::Error::last_os_error())
                } else {
                    Ok(())
                };
            }
            last = io::Error::last_os_error();
            std::thread::sleep(std::time::Duration::from_millis(25));
            let _ = attempt;
        }
        Err(last)
    }

    /// Serve "show" requests until the process exits.
    ///
    /// The handle is deliberately leaked into the thread: it has to stay open
    /// for as long as the launcher runs, and closing it would make the next
    /// launch unable to signal.
    pub fn serve(dir: &Path, on_show: impl Fn() + Send + 'static) -> io::Result<()> {
        let name = wide(&event_name(dir));
        let handle = unsafe { CreateEventW(std::ptr::null(), 0, 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let raw = handle as usize;
        std::thread::Builder::new()
            .name("flint-ipc".to_string())
            .spawn(move || {
                loop {
                    let rc = unsafe { WaitForSingleObject(raw as Handle, INFINITE) };
                    if rc != 0 {
                        // WAIT_FAILED or the object went away: stop rather than
                        // spin on a handle that will never signal again.
                        break;
                    }
                    on_show();
                }
            })
            .ok();
        Ok(())
    }
}

pub use platform::{acquire, notify_existing, serve};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_fails_while_the_first_holds_the_lock() {
        let dir = std::env::temp_dir().join(format!("flint-instance-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let first = acquire(&dir).expect("first instance must get the lock");
        let second = acquire(&dir);
        assert!(
            second.is_err(),
            "a second instance must not acquire the lock"
        );

        drop(first);
        // Released on drop, so a later launch can take it. Retry briefly: a
        // concurrently spawned child (curl, ps, ...) can inherit the lock file
        // descriptor for the instant between fork and exec, and the kernel
        // keeps the flock until that descriptor closes. A real leak still
        // fails once the deadline passes.
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
        let third = loop {
            match acquire(&dir) {
                Ok(guard) => break Ok(guard),
                Err(error) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                    let _ = error;
                }
                Err(error) => break Err(error),
            }
        };
        assert!(
            third.is_ok(),
            "the lock must be released when the owner goes away"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
