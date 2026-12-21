//! Replacing this installation in place and restarting it.
//!
//! Downloading an installer is easy; replacing a running program is the part
//! that needs care. Both platforms share the same shape:
//!
//! 1. Stage the new version next to the current one (same filesystem, so the
//!    swap is a rename rather than a copy).
//! 2. Copy this executable to the updates directory as a small helper and ask
//!    it to run `flint __apply-update <manifest>`.
//! 3. Quit. The helper waits for this process to exit, moves the old version
//!    aside to a backup, renames the staged version into place, starts it,
//!    and watches it for a moment. If the new process dies immediately the
//!    helper restores the backup and starts that instead.
//!
//! macOS replaces the whole `.app` bundle, staged from the DMG with `ditto` so
//! signatures and extended attributes survive. Windows extracts `flint.exe`
//! from the portable zip: that works both for the NSIS-installed copy and for
//! a portable executable, without requiring the installer to know where the
//! running copy lives.
//!
//! The helper runs from a copy in the updates directory so moving the target
//! bundle/binary never touches the executable doing the moving.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::update::{Release, UpdateError, Version};

/// How long the helper waits for the old process to exit before giving up.
const EXIT_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the newly started process must stay alive to count as working.
const STARTUP_GRACE: Duration = Duration::from_millis(1500);

#[derive(Debug, thiserror::Error)]
pub enum SelfUpdateError {
    #[error("{0}")]
    Update(#[from] UpdateError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Message(String),
}

impl SelfUpdateError {
    fn message(text: impl Into<String>) -> Self {
        Self::Message(text.into())
    }
}

/// What kind of thing the helper is swapping.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApplyKind {
    MacApp,
    WindowsExe,
}

impl ApplyKind {
    fn supported_here(self) -> bool {
        match self {
            ApplyKind::MacApp => cfg!(target_os = "macos"),
            ApplyKind::WindowsExe => cfg!(windows),
        }
    }
}

/// The file the helper reads after the old process has exited.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyManifest {
    pub kind: ApplyKind,
    pub parent_pid: u32,
    /// New version waiting beside the target.
    pub staged: PathBuf,
    /// Current bundle (macOS) or executable (Windows).
    pub target: PathBuf,
    /// Where the current version is moved while the new one is tested.
    pub backup: PathBuf,
    /// Executable to run after the swap (inside the bundle on macOS).
    pub launch: PathBuf,
    /// Arguments to relaunch with.
    pub args: Vec<String>,
    /// Where the helper writes progress; it has no console.
    pub log: PathBuf,
    /// Downloaded archive / temporary paths to delete when finished.
    pub cleanup: Vec<PathBuf>,
}

struct PreparedUpdate {
    manifest: ApplyManifest,
    manifest_path: PathBuf,
    updates_dir: PathBuf,
}

/// Where update downloads, helpers and manifests live.
pub fn updates_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("updates")
}

/// Remove leftovers from an earlier update attempt. Called once at startup,
/// before this process can start an update of its own.
pub fn cleanup_stale(data_dir: &Path) {
    let dir = updates_dir(data_dir);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    for entry in entries.flatten() {
        let _ = remove_path(&entry.path());
    }
}

/// Download the update package, verify it, stage it and launch the helper that
/// will swap it in after this process exits.
///
/// The caller must exit promptly after this returns `Ok(())`.
pub fn install(
    release: &Release,
    platform: &str,
    data_dir: &Path,
    launch_args: &[String],
) -> Result<(), SelfUpdateError> {
    let updates = updates_dir(data_dir);
    let downloaded = crate::update::download_update_bundle(release, platform, &updates)?;
    prepare_and_apply(release, &downloaded.path, data_dir, launch_args)
}

#[cfg(target_os = "macos")]
fn prepare_and_apply(
    release: &Release,
    archive: &Path,
    data_dir: &Path,
    launch_args: &[String],
) -> Result<(), SelfUpdateError> {
    apply(prepare_macos(release, archive, data_dir, launch_args)?)
}

#[cfg(windows)]
fn prepare_and_apply(
    release: &Release,
    archive: &Path,
    data_dir: &Path,
    launch_args: &[String],
) -> Result<(), SelfUpdateError> {
    apply(prepare_windows(release, archive, data_dir, launch_args)?)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn prepare_and_apply(
    _release: &Release,
    _archive: &Path,
    _data_dir: &Path,
    _launch_args: &[String],
) -> Result<(), SelfUpdateError> {
    Err(SelfUpdateError::message(
        "this platform does not support in-place updates",
    ))
}

fn apply(prepared: PreparedUpdate) -> Result<(), SelfUpdateError> {
    std::fs::create_dir_all(&prepared.updates_dir)?;
    let json = serde_json::to_vec_pretty(&prepared.manifest)
        .map_err(|error| SelfUpdateError::message(format!("update manifest: {error}")))?;
    std::fs::write(&prepared.manifest_path, json)?;
    if let Err(error) = spawn_helper(&prepared.manifest_path, &prepared.updates_dir) {
        let _ = std::fs::remove_file(&prepared.manifest_path);
        let _ = remove_path(&prepared.manifest.staged);
        return Err(error);
    }
    Ok(())
}

fn spawn_helper(manifest_path: &Path, updates: &Path) -> Result<(), SelfUpdateError> {
    let current = std::env::current_exe()?;
    let helper_name = if cfg!(windows) {
        format!("flint-updater-{}.exe", std::process::id())
    } else {
        format!("flint-updater-{}", std::process::id())
    };
    let helper = updates.join(helper_name);
    let _ = remove_path(&helper);
    std::fs::copy(&current, &helper)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&helper)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&helper, permissions)?;
    }

    let mut command = Command::new(&helper);
    command
        .arg("__apply-update")
        .arg(manifest_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.spawn()?;
    Ok(())
}

/// Entry point for the hidden `__apply-update` subcommand.
pub fn run_helper(manifest_path: &Path) -> Result<(), SelfUpdateError> {
    let text = std::fs::read_to_string(manifest_path)?;
    let manifest: ApplyManifest = serde_json::from_str(&text)
        .map_err(|error| SelfUpdateError::message(format!("update manifest: {error}")))?;
    if !manifest.kind.supported_here() {
        return Err(SelfUpdateError::message(
            "update manifest is for another platform",
        ));
    }

    append_log(&manifest, "helper started");
    if !wait_for_process_exit(manifest.parent_pid, EXIT_TIMEOUT) {
        append_log(&manifest, "timed out waiting for the running Flint to exit");
        let _ = std::fs::remove_file(manifest_path);
        return Err(SelfUpdateError::message(
            "timed out waiting for the running Flint to exit",
        ));
    }
    append_log(&manifest, "old process exited; swapping");

    if let Err(error) = perform_swap(&manifest) {
        append_log(&manifest, &format!("swap failed: {error}"));
        let _ = rollback_swap(&manifest);
        finish_cleanup(&manifest, manifest_path);
        return Err(error);
    }

    match launch_and_check(&manifest) {
        Ok(()) => {
            append_log(&manifest, "new version is running; removing backup");
            let _ = remove_path(&manifest.backup);
            finish_cleanup(&manifest, manifest_path);
            Ok(())
        }
        Err(error) => {
            append_log(
                &manifest,
                &format!("new version did not stay running ({error}); rolling back"),
            );
            let _ = rollback_swap(&manifest);
            match spawn_launch(&manifest) {
                Ok(_) => append_log(&manifest, "old version relaunched"),
                Err(relaunch) => {
                    append_log(
                        &manifest,
                        &format!("could not relaunch old version: {relaunch}"),
                    );
                }
            }
            finish_cleanup(&manifest, manifest_path);
            Err(error)
        }
    }
}

/// Rename the old target to the backup and the staged version into place.
///
/// If the second rename fails the first is undone, so the caller is never left
/// with no executable at the original path.
fn perform_swap(manifest: &ApplyManifest) -> Result<(), SelfUpdateError> {
    if manifest.backup.exists() {
        remove_path(&manifest.backup)?;
    }
    if !manifest.target.exists() {
        return Err(SelfUpdateError::message(format!(
            "current installation is missing: {}",
            manifest.target.display()
        )));
    }
    std::fs::rename(&manifest.target, &manifest.backup)?;
    if let Err(error) = std::fs::rename(&manifest.staged, &manifest.target) {
        let _ = std::fs::rename(&manifest.backup, &manifest.target);
        return Err(error.into());
    }
    Ok(())
}

/// Undo `perform_swap`: remove the new version and put the backup back.
fn rollback_swap(manifest: &ApplyManifest) -> std::io::Result<()> {
    if !manifest.backup.exists() {
        return Ok(());
    }
    remove_path(&manifest.target)?;
    std::fs::rename(&manifest.backup, &manifest.target)
}

fn spawn_launch(manifest: &ApplyManifest) -> std::io::Result<std::process::Child> {
    let mut command = Command::new(&manifest.launch);
    command
        .args(&manifest.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    command.spawn()
}

fn launch_and_check(manifest: &ApplyManifest) -> Result<(), SelfUpdateError> {
    let mut child = spawn_launch(manifest)?;
    let deadline = Instant::now() + STARTUP_GRACE;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(SelfUpdateError::message(format!(
                    "new version exited during startup ({status})"
                )));
            }
            Ok(None) => {}
            Err(error) => return Err(error.into()),
        }
        if Instant::now() >= deadline {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn finish_cleanup(manifest: &ApplyManifest, manifest_path: &Path) {
    let _ = remove_path(&manifest.staged);
    for path in &manifest.cleanup {
        let _ = remove_path(path);
    }
    let _ = std::fs::remove_file(manifest_path);
    // A helper copy cannot delete itself on Windows; the next startup's
    // `cleanup_stale` will. On macOS removing a running executable is fine.
    if let Ok(current) = std::env::current_exe()
        && current
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("flint-updater-"))
    {
        let _ = std::fs::remove_file(current);
    }
}

fn append_log(manifest: &ApplyManifest, line: &str) {
    use std::io::Write;
    if let Some(parent) = manifest.log.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&manifest.log)
    else {
        return;
    };
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let _ = writeln!(file, "[{seconds}] {line}");
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.is_dir() {
                std::fs::remove_dir_all(path)
            } else {
                std::fs::remove_file(path)
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn wait_for_process_exit(pid: u32, timeout: Duration) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    let deadline = Instant::now() + timeout;
    loop {
        let alive = unsafe { kill(pid as i32, 0) } == 0;
        if !alive {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
fn wait_for_process_exit(pid: u32, timeout: Duration) -> bool {
    use std::ffi::c_void;

    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_OBJECT_0: u32 = 0;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            // It has already exited.
            return true;
        }
        let milliseconds = timeout.as_millis().min(u32::MAX as u128) as u32;
        let result = WaitForSingleObject(handle, milliseconds);
        CloseHandle(handle);
        result == WAIT_OBJECT_0
    }
}

/// Check that a staged binary reports the version the release promises.
///
/// This catches a mislabelled or truncated asset before the old version is
/// touched. `--version` prints `flint <version>`; the parser accepts the tagged
/// form too.
fn verify_binary_version(binary: &Path, expected: Version) -> Result<(), SelfUpdateError> {
    let output = Command::new(binary).arg("--version").output()?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if output.status.success()
        && text
            .split_whitespace()
            .any(|word| Version::parse(word) == Some(expected))
    {
        return Ok(());
    }
    Err(SelfUpdateError::message(format!(
        "更新包里的程序版本不是 {expected}（--version 输出：{}）",
        text.trim()
    )))
}

/// Extract the launcher executable from the portable Windows zip.
#[cfg(any(windows, test))]
fn extract_exe_from_zip(
    archive_path: &Path,
    output: &Path,
    exe_name: &str,
) -> Result<(), SelfUpdateError> {
    let file = std::fs::File::open(archive_path)?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|error| SelfUpdateError::message(format!("解析更新包失败: {error}")))?;
    let wanted = Path::new(exe_name)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(exe_name)
        .to_lowercase();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| SelfUpdateError::message(format!("读取更新包失败: {error}")))?;
        let name = entry.name().to_string();
        if name.ends_with('/') {
            continue;
        }
        let base = Path::new(&name)
            .file_name()
            .and_then(|part| part.to_str())
            .unwrap_or("")
            .to_lowercase();
        if base != wanted {
            continue;
        }
        let mut out = std::fs::File::create(output)?;
        std::io::copy(&mut entry, &mut out)?;
        return Ok(());
    }
    Err(SelfUpdateError::message(format!(
        "更新包里找不到 {exe_name}"
    )))
}

/// The `.app` bundle containing an executable path.
#[cfg(any(target_os = "macos", test))]
fn app_bundle_for(exe: &Path) -> Option<PathBuf> {
    exe.ancestors()
        .find(|path| {
            path.extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        })
        .map(Path::to_path_buf)
}

#[cfg(target_os = "macos")]
fn find_app_in_mount(mount: &Path) -> Result<PathBuf, SelfUpdateError> {
    let mut fallback = None;
    for entry in std::fs::read_dir(mount)? {
        let path = entry?.path();
        if !path.is_dir() {
            continue;
        }
        if !path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        {
            continue;
        }
        if path.file_name().and_then(|name| name.to_str()) == Some("Flint.app") {
            return Ok(path);
        }
        fallback.get_or_insert(path);
    }
    fallback.ok_or_else(|| SelfUpdateError::message("更新 DMG 里没有找到 .app 包"))
}

#[cfg(target_os = "macos")]
fn prepare_macos(
    release: &Release,
    archive: &Path,
    data_dir: &Path,
    launch_args: &[String],
) -> Result<PreparedUpdate, SelfUpdateError> {
    let raw_exe = std::env::current_exe()?;
    let current_exe = raw_exe.canonicalize().unwrap_or(raw_exe);
    let app = app_bundle_for(&current_exe).ok_or_else(|| {
        SelfUpdateError::message(format!(
            "当前程序不在 .app 安装包里（{}），无法原地替换；请用 DMG 安装版",
            current_exe.display()
        ))
    })?;
    let parent = app
        .parent()
        .ok_or_else(|| SelfUpdateError::message("安装包没有上级目录"))?
        .to_path_buf();
    let app_name = app
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("Flint.app")
        .to_string();
    let relative_exe = current_exe
        .strip_prefix(&app)
        .map_err(|_| SelfUpdateError::message("无法确定安装包内的可执行文件路径"))?
        .to_path_buf();

    let pid = std::process::id();
    let updates = updates_dir(data_dir);
    std::fs::create_dir_all(&updates)?;
    let mount = updates.join(format!("mount-{pid}"));
    let _ = remove_path(&mount);
    std::fs::create_dir_all(&mount)?;

    let staged = parent.join(format!(".{app_name}.update-{pid}"));

    let stage_result = (|| -> Result<(), SelfUpdateError> {
        let output = Command::new("/usr/bin/hdiutil")
            .args([
                "attach",
                "-nobrowse",
                "-readonly",
                "-noautoopen",
                "-mountpoint",
            ])
            .arg(&mount)
            .arg(archive)
            .output()
            .map_err(|error| SelfUpdateError::message(format!("无法运行 hdiutil: {error}")))?;
        if !output.status.success() {
            return Err(SelfUpdateError::message(format!(
                "挂载更新包失败: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
        let source_app = find_app_in_mount(&mount)?;
        let _ = remove_path(&staged);
        let status = Command::new("/usr/bin/ditto")
            .arg(&source_app)
            .arg(&staged)
            .status()?;
        if !status.success() {
            let _ = remove_path(&staged);
            return Err(SelfUpdateError::message("复制新的 Flint.app 失败"));
        }
        let staged_exe = staged.join(&relative_exe);
        if !staged_exe.is_file() {
            let _ = remove_path(&staged);
            return Err(SelfUpdateError::message("更新包里的 Flint.app 不完整"));
        }
        if let Some(version) = release.version()
            && let Err(error) = verify_binary_version(&staged_exe, version)
        {
            let _ = remove_path(&staged);
            return Err(error);
        }
        Ok(())
    })();

    // Always unmount, even when staging failed part-way.
    let _ = Command::new("/usr/bin/hdiutil")
        .args(["detach", "-quiet"])
        .arg(&mount)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = remove_path(&mount);
    stage_result?;

    let launch = app.join(&relative_exe);
    let backup = parent.join(format!(".{app_name}.backup-{pid}"));
    let manifest = ApplyManifest {
        kind: ApplyKind::MacApp,
        parent_pid: pid,
        staged,
        target: app,
        backup,
        launch,
        args: launch_args.to_vec(),
        log: updates.join("apply.log"),
        cleanup: vec![archive.to_path_buf()],
    };
    let manifest_path = updates.join(format!("apply-{pid}.json"));
    Ok(PreparedUpdate {
        manifest,
        manifest_path,
        updates_dir: updates,
    })
}

#[cfg(windows)]
fn prepare_windows(
    release: &Release,
    archive: &Path,
    data_dir: &Path,
    launch_args: &[String],
) -> Result<PreparedUpdate, SelfUpdateError> {
    let raw_exe = std::env::current_exe()?;
    let target = raw_exe.canonicalize().unwrap_or(raw_exe);
    let exe_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("flint.exe")
        .to_string();
    let parent = target
        .parent()
        .ok_or_else(|| SelfUpdateError::message("程序没有上级目录"))?
        .to_path_buf();
    let pid = std::process::id();
    let updates = updates_dir(data_dir);
    std::fs::create_dir_all(&updates)?;

    let extracted = updates.join(format!("extracted-{pid}.exe"));
    let _ = remove_path(&extracted);
    if let Err(error) = extract_exe_from_zip(archive, &extracted, &exe_name) {
        let _ = remove_path(&extracted);
        return Err(error);
    }
    if let Some(version) = release.version()
        && let Err(error) = verify_binary_version(&extracted, version)
    {
        let _ = remove_path(&extracted);
        return Err(error);
    }

    // Stage beside the target so the swap is a same-volume rename, and fail
    // now if the install directory is not writable rather than after exit.
    let staged = parent.join(format!(".{exe_name}.update-{pid}"));
    let _ = remove_path(&staged);
    let copy_result = std::fs::copy(&extracted, &staged);
    let _ = remove_path(&extracted);
    copy_result?;

    let backup = parent.join(format!(".{exe_name}.backup-{pid}"));
    let manifest = ApplyManifest {
        kind: ApplyKind::WindowsExe,
        parent_pid: pid,
        staged,
        launch: target.clone(),
        target,
        backup,
        args: launch_args.to_vec(),
        log: updates.join("apply.log"),
        cleanup: vec![archive.to_path_buf()],
    };
    let manifest_path = updates.join(format!("apply-{pid}.json"));
    Ok(PreparedUpdate {
        manifest,
        manifest_path,
        updates_dir: updates,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("flint-self-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn manifest(target: PathBuf, staged: PathBuf, backup: PathBuf) -> ApplyManifest {
        ApplyManifest {
            kind: ApplyKind::WindowsExe,
            parent_pid: 0,
            staged,
            target,
            backup,
            launch: PathBuf::from("unused"),
            args: Vec::new(),
            log: PathBuf::from("unused.log"),
            cleanup: Vec::new(),
        }
    }

    #[test]
    fn the_enclosing_app_bundle_is_found() {
        assert_eq!(
            app_bundle_for(Path::new("/Applications/Flint.app/Contents/MacOS/flint")),
            Some(PathBuf::from("/Applications/Flint.app"))
        );
        assert_eq!(
            app_bundle_for(Path::new("/Users/x/target/debug/flint")),
            None
        );
    }

    #[test]
    fn swap_replaces_a_file_and_keeps_the_old_one() {
        let dir = temp("swap-file");
        let target = dir.join("flint.exe");
        let staged = dir.join("flint.new.exe");
        let backup = dir.join("flint.old.exe");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(&staged, b"new").unwrap();
        let manifest = manifest(target.clone(), staged.clone(), backup.clone());

        perform_swap(&manifest).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old");
        assert!(!staged.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn swap_replaces_an_app_bundle_directory() {
        let dir = temp("swap-dir");
        let target = dir.join("Flint.app");
        let staged = dir.join(".Flint.app.update");
        let backup = dir.join(".Flint.app.backup");
        std::fs::create_dir_all(target.join("Contents")).unwrap();
        std::fs::write(target.join("Contents/old"), b"old").unwrap();
        std::fs::create_dir_all(staged.join("Contents")).unwrap();
        std::fs::write(staged.join("Contents/new"), b"new").unwrap();

        let manifest = manifest(target.clone(), staged.clone(), backup.clone());
        perform_swap(&manifest).unwrap();
        assert!(target.join("Contents/new").is_file());
        assert!(backup.join("Contents/old").is_file());

        rollback_swap(&manifest).unwrap();
        assert!(target.join("Contents/old").is_file());
        assert!(!backup.join("Contents/old").is_file());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_second_rename_restores_the_original() {
        let dir = temp("swap-fail");
        let target = dir.join("flint.exe");
        let staged = dir.join("missing.exe");
        let backup = dir.join("flint.old.exe");
        std::fs::write(&target, b"old").unwrap();
        let manifest = manifest(target.clone(), staged, backup.clone());

        assert!(perform_swap(&manifest).is_err());
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(!backup.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rollback_replaces_the_new_version_with_the_backup() {
        let dir = temp("rollback");
        let target = dir.join("flint.exe");
        let staged = dir.join("new.exe");
        let backup = dir.join("old.exe");
        std::fs::write(&target, b"old").unwrap();
        std::fs::write(&staged, b"new").unwrap();
        let manifest = manifest(target.clone(), staged, backup.clone());
        perform_swap(&manifest).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new");

        rollback_swap(&manifest).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"old");
        assert!(!backup.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn manifest_round_trips_through_json() {
        let manifest = ApplyManifest {
            kind: ApplyKind::MacApp,
            parent_pid: 42,
            staged: PathBuf::from("/Applications/.Flint.app.update-42"),
            target: PathBuf::from("/Applications/Flint.app"),
            backup: PathBuf::from("/Applications/.Flint.app.backup-42"),
            launch: PathBuf::from("/Applications/Flint.app/Contents/MacOS/flint"),
            args: vec!["gui".to_string(), "--autostart".to_string()],
            log: PathBuf::from("/tmp/apply.log"),
            cleanup: vec![PathBuf::from("/tmp/Flint.dmg")],
        };
        let json = serde_json::to_string(&manifest).unwrap();
        let back: ApplyManifest = serde_json::from_str(&json).unwrap();
        assert_eq!(back, manifest);
    }

    #[test]
    fn the_executable_is_extracted_from_the_portable_zip() {
        use std::io::Write;

        let dir = temp("zip");
        let archive = dir.join("Flint-1.4.0-windows-x64.zip");
        {
            let file = std::fs::File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            let options = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated);
            zip.start_file("README.md", options).unwrap();
            zip.write_all(b"notes").unwrap();
            zip.start_file("flint.exe", options).unwrap();
            zip.write_all(b"new binary").unwrap();
            zip.finish().unwrap();
        }
        let out = dir.join("staged.exe");
        extract_exe_from_zip(&archive, &out, "flint.exe").unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"new binary");

        assert!(extract_exe_from_zip(&archive, &out, "other.exe").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn the_staged_binary_must_report_the_release_version() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp("version");
        let binary = dir.join("flint");
        std::fs::write(&binary, "#!/bin/sh\necho 'flint 1.4.0'\n").unwrap();
        let mut permissions = std::fs::metadata(&binary).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&binary, permissions).unwrap();

        assert!(verify_binary_version(&binary, Version::parse("1.4.0").unwrap()).is_ok());
        assert!(verify_binary_version(&binary, Version::parse("1.4.1").unwrap()).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cleanup_stale_empties_the_updates_directory() {
        let dir = temp("stale");
        let updates = updates_dir(&dir);
        std::fs::create_dir_all(updates.join("mount-1")).unwrap();
        std::fs::write(updates.join("Flint.dmg"), b"x").unwrap();
        cleanup_stale(&dir);
        assert!(updates.is_dir());
        assert_eq!(std::fs::read_dir(&updates).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
