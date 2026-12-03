use super::*;

#[test]
fn scan_skips_configured_dirs() {
    let base = std::env::temp_dir().join("flint-platform-scan-test");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("keep")).unwrap();
    std::fs::create_dir_all(base.join("node_modules")).unwrap();
    std::fs::write(base.join("a.txt"), b"hello").unwrap();
    std::fs::write(base.join("keep/b.txt"), b"world").unwrap();
    std::fs::write(base.join("node_modules/vendor.js"), b"x").unwrap();

    let out = scan(&[Root::new(&base, 3)]);
    let names: Vec<&str> = out.entries.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"a.txt"));
    assert!(names.contains(&"b.txt"));
    assert!(
        !names.contains(&"vendor.js"),
        "skipped dir was descended: {names:?}"
    );
    assert_eq!(out.roots_scanned, 1);
    assert!(!out.truncated);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn missing_roots_are_ignored() {
    let out = scan(&[Root::new("/definitely/does/not/exist/flint", 2)]);
    assert!(out.entries.is_empty());
    assert_eq!(out.roots_scanned, 0);
}

#[test]
fn human_size_formats_units() {
    assert_eq!(human_size(999), "999 B");
    assert_eq!(human_size(1024), "1.0 KB");
    assert_eq!(human_size(1024 * 1024), "1.0 MB");
}

#[test]
fn expand_handles_home() {
    let home = dirs::home_dir().unwrap();
    assert_eq!(expand("~/x").unwrap(), home.join("x"));
    assert_eq!(expand("/abs/x").unwrap(), PathBuf::from("/abs/x"));
}
