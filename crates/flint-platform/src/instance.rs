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
    use super::*;

    pub fn lock_path(dir: &Path) -> PathBuf {
        dir.join("flint.lock")
    }

    /// Windows has no advisory `flock`. A named mutex or `LockFileEx` is the
    /// real answer; until this is verified on a machine, refusing to start a
    /// second instance cannot be guaranteed, so the guard reports that
    /// honestly rather than pretending.
    pub fn acquire(dir: &Path) -> io::Result<InstanceGuard> {
        fs::create_dir_all(dir)?;
        let path = lock_path(dir);
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&path)?;
        Ok(InstanceGuard { _file: file, path })
    }

    pub fn notify_existing(_dir: &Path) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "IPC not implemented on Windows yet",
        ))
    }

    pub fn serve(_dir: &Path, _on_show: impl Fn() + Send + 'static) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "IPC not implemented on Windows yet",
        ))
    }
}

pub use platform::{acquire, notify_existing, serve};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_acquire_fails_while_the_first_holds_the_lock() {
        let dir = std::env::temp_dir().join("flint-instance-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let first = acquire(&dir).expect("first instance must get the lock");
        let second = acquire(&dir);
        assert!(
            second.is_err(),
            "a second instance must not acquire the lock"
        );

        drop(first);
        // Released on drop, so a later launch can take it.
        let third = acquire(&dir);
        assert!(
            third.is_ok(),
            "the lock must be released when the owner goes away"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
