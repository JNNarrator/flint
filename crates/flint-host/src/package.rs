//! Packing a plugin into one file, and installing it again.
//!
//! A plugin is a directory: a manifest plus a binary plus whatever it ships. A
//! user who wants to install one should not have to create that directory
//! structure by hand - they should get a single file, double-click it, and be
//! done.
//!
//! # The archive is untrusted
//!
//! An archive can contain `../../.ssh/authorized_keys`. Every entry is checked
//! before anything is written: no absolute paths, no parent traversal, and the
//! manifest is validated before the plugin is put where the loader will find it.

use std::path::{Component, Path, PathBuf};

use crate::manifest::Manifest;

/// Extension for a packed plugin.
pub const EXTENSION: &str = "flintplugin";

/// The file a manifest's `entry` names inside a plugin directory.
///
/// Manifests name the entry without a suffix, and Cargo's Windows output is
/// `<entry>.exe`. `Command::new` does not append it to a path that already
/// names a file, so the spawner and the packaging checks both go through
/// here instead of each guessing.
pub fn entry_binary(entry: &Path) -> PathBuf {
    #[cfg(target_os = "windows")]
    if entry.extension().is_none() {
        let mut with_exe = entry.to_path_buf();
        with_exe.set_extension("exe");
        return with_exe;
    }
    entry.to_path_buf()
}

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Zip(String),
    #[error("{path}: {source}")]
    Manifest {
        path: PathBuf,
        source: crate::manifest::ManifestError,
    },
    #[error("archive entry {0:?} escapes the plugin directory")]
    UnsafeEntry(String),
    #[error("archive has no plugin.toml")]
    NoManifest,
    #[error("plugin {0} is already installed; pass --force to replace it")]
    AlreadyInstalled(String),
    #[error("{0:?} is named in the manifest but is not in the package")]
    MissingEntry(String),
}

/// Pack a plugin directory into `<id>-<version>.flintplugin`.
pub fn pack(dir: &Path, out: Option<&Path>) -> Result<PathBuf, PackageError> {
    let manifest_path = dir.join("plugin.toml");
    let manifest = Manifest::load(&manifest_path).map_err(|source| PackageError::Manifest {
        path: manifest_path,
        source,
    })?;

    let target = match out {
        Some(path) => path.to_path_buf(),
        None => PathBuf::from(format!("{}-{}.{EXTENSION}", manifest.id, manifest.version)),
    };

    let file = std::fs::File::create(&target)?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    // The entry binary must be in the archive, or the plugin cannot start.
    let entry_path = entry_binary(&dir.join(&manifest.entry));
    if !entry_path.is_file() {
        return Err(PackageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("entry {:?} is missing", manifest.entry),
        )));
    }

    let mut files = Vec::new();
    collect(dir, dir, &mut files)?;
    files.sort();

    for path in files {
        let relative = path
            .strip_prefix(dir)
            .map_err(|_| PackageError::UnsafeEntry(path.display().to_string()))?;
        let name = relative.to_string_lossy().replace('\\', "/");
        zip.start_file(name, options)
            .map_err(|error| PackageError::Zip(error.to_string()))?;
        let mut source = std::fs::File::open(&path)?;
        std::io::copy(&mut source, &mut zip)?;
    }

    zip.finish()
        .map_err(|error| PackageError::Zip(error.to_string()))?;
    Ok(target)
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            collect(root, &path, out)?;
        } else {
            out.push(path);
        }
    }
    let _ = root;
    Ok(())
}

/// Install a packed plugin into `plugins_dir`.
///
/// Extraction happens in a temporary directory first: a half-extracted plugin
/// in the real plugins directory would be picked up by the loader mid-write.
pub fn install(archive: &Path, plugins_dir: &Path, force: bool) -> Result<Manifest, PackageError> {
    let file = std::fs::File::open(archive)?;
    let mut zip =
        zip::ZipArchive::new(file).map_err(|error| PackageError::Zip(error.to_string()))?;

    let staging = plugins_dir.join(format!(
        ".install-{}-{}",
        std::process::id(),
        archive.file_name().unwrap_or_default().to_string_lossy()
    ));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;

    let result = (|| {
        for index in 0..zip.len() {
            let mut entry = zip
                .by_index(index)
                .map_err(|error| PackageError::Zip(error.to_string()))?;
            let name = entry.name().to_string();
            let relative = safe_relative(&name)?;
            let target = staging.join(relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let mut out = std::fs::File::create(&target)?;
            std::io::copy(&mut entry, &mut out)?;
        }

        let manifest_path = staging.join("plugin.toml");
        if !manifest_path.is_file() {
            return Err(PackageError::NoManifest);
        }
        let manifest = Manifest::load(&manifest_path).map_err(|source| PackageError::Manifest {
            path: manifest_path.clone(),
            source,
        })?;

        let destination = plugins_dir.join(&manifest.id);
        if destination.exists() && !force {
            return Err(PackageError::AlreadyInstalled(manifest.id.clone()));
        }
        if destination.exists() {
            std::fs::remove_dir_all(&destination)?;
        }
        std::fs::rename(&staging, &destination)?;

        // Zip does not reliably carry the executable bit, and a plugin that
        // cannot be executed is an installed plugin that will never run.
        make_executable(&destination.join(&manifest.entry))?;
        Ok(manifest)
    })();

    if result.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
    }
    result
}

/// Ensure the entry can actually be executed.
#[cfg(unix)]
fn make_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    if !path.exists() {
        return Ok(());
    }
    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(path, permissions)
}

#[cfg(not(unix))]
fn make_executable(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

/// Turn an archive entry name into a relative path, refusing anything that
/// could write outside the plugin directory.
fn safe_relative(name: &str) -> Result<PathBuf, PackageError> {
    let path = Path::new(name);
    for component in path.components() {
        match component {
            Component::Normal(_) => {}
            Component::CurDir => {}
            _ => return Err(PackageError::UnsafeEntry(name.to_string())),
        }
    }
    Ok(path.to_path_buf())
}

/// Copy a plugin directory in, for people who ship a folder rather than an
/// archive.
pub fn install_dir(
    source: &Path,
    plugins_dir: &Path,
    force: bool,
) -> Result<Manifest, PackageError> {
    let manifest_path = source.join("plugin.toml");
    let manifest =
        Manifest::load(&manifest_path).map_err(|source_error| PackageError::Manifest {
            path: manifest_path.clone(),
            source: source_error,
        })?;

    // Check the entry before touching the plugins directory. Installing a
    // plugin whose binary is missing "succeeds" and then fails to load, which
    // reads as a broken launcher rather than a broken package.
    if !entry_binary(&source.join(&manifest.entry)).is_file() {
        return Err(PackageError::MissingEntry(manifest.entry.clone()));
    }

    let destination = plugins_dir.join(&manifest.id);
    if destination.exists() && !force {
        return Err(PackageError::AlreadyInstalled(manifest.id.clone()));
    }
    if destination.exists() {
        std::fs::remove_dir_all(&destination)?;
    }
    std::fs::create_dir_all(plugins_dir)?;
    copy_tree(source, &destination)?;
    Ok(manifest)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_tree(&source, &target)?;
        } else {
            std::fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("flint-pack-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn plugin(dir: &Path, id: &str) {
        std::fs::write(
            dir.join("plugin.toml"),
            format!(
                "schema = \"spark/1\"\nid = \"{id}\"\nname = \"T\"\nversion = \"0.1.0\"\nentry = \"bin\"\n"
            ),
        )
        .unwrap();
        // What the manifest's unsuffixed `entry` refers to on this platform:
        // `bin` on Unix, the `bin.exe` Cargo builds on Windows.
        std::fs::write(entry_binary(&dir.join("bin")), b"#!/bin/sh\n").unwrap();
    }

    #[test]
    fn pack_then_install_round_trips() {
        let base = temp("roundtrip");
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        plugin(&source, "dev.test.pack");

        let archive = pack(&source, Some(&base.join("p.flintplugin"))).unwrap();
        assert!(archive.is_file());

        let plugins = base.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        let manifest = install(&archive, &plugins, false).unwrap();
        assert_eq!(manifest.id, "dev.test.pack");
        assert!(entry_binary(&plugins.join("dev.test.pack/bin")).is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn installing_twice_needs_force() {
        let base = temp("force");
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        plugin(&source, "dev.test.force");

        let archive = pack(&source, Some(&base.join("p.flintplugin"))).unwrap();
        let plugins = base.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();

        install(&archive, &plugins, false).unwrap();
        assert!(matches!(
            install(&archive, &plugins, false),
            Err(PackageError::AlreadyInstalled(_))
        ));
        assert!(install(&archive, &plugins, true).is_ok());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_traversal_entry_is_refused() {
        // The classic zip-slip: an entry that climbs out of the target.
        assert!(safe_relative("../../.ssh/authorized_keys").is_err());
        assert!(safe_relative("/etc/passwd").is_err());
        assert!(safe_relative("plugin.toml").is_ok());
        assert!(safe_relative("lib/inner.so").is_ok());
    }

    #[test]
    fn an_archive_without_a_manifest_is_refused() {
        use std::io::Write;

        let base = temp("nomanifest");
        let archive = base.join("bad.flintplugin");
        {
            let file = std::fs::File::create(&archive).unwrap();
            let mut zip = zip::ZipWriter::new(file);
            zip.start_file("bin", zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(b"x").unwrap();
            zip.finish().unwrap();
        }

        let plugins = base.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        assert!(matches!(
            install(&archive, &plugins, false),
            Err(PackageError::NoManifest)
        ));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(unix)]
    fn the_entry_is_executable_after_installing() {
        // Zip does not reliably carry the executable bit; a plugin that cannot
        // run is an installed plugin that silently never loads.
        use std::os::unix::fs::PermissionsExt;

        let base = temp("exec");
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        plugin(&source, "dev.test.exec");

        let archive = pack(&source, Some(&base.join("p.flintplugin"))).unwrap();
        let plugins = base.join("plugins");
        std::fs::create_dir_all(&plugins).unwrap();
        install(&archive, &plugins, false).unwrap();

        let entry = plugins.join("dev.test.exec/bin");
        let mode = std::fs::metadata(&entry).unwrap().permissions().mode();
        assert!(mode & 0o111 != 0, "entry mode was {mode:o}");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn installing_a_directory_works() {
        let base = temp("dir");
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        plugin(&source, "dev.test.dir");

        let plugins = base.join("plugins");
        let manifest = install_dir(&source, &plugins, false).unwrap();
        assert_eq!(manifest.id, "dev.test.dir");
        assert!(plugins.join("dev.test.dir/plugin.toml").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    #[cfg(target_os = "windows")]
    fn a_directory_built_on_windows_packs_and_installs() {
        // Cargo names the entry `bin.exe` here while the manifest still says
        // `entry = "bin"`. Both paths used to look for the bare name and
        // refuse a directory that was perfectly installable.
        let base = temp("windows-entry");
        let source = base.join("src");
        std::fs::create_dir_all(&source).unwrap();
        plugin(&source, "dev.test.exe");
        assert!(source.join("bin.exe").is_file());

        pack(&source, Some(&base.join("p.flintplugin"))).unwrap();
        install_dir(&source, &base.join("plugins"), false).unwrap();

        let _ = std::fs::remove_dir_all(&base);
    }
}
