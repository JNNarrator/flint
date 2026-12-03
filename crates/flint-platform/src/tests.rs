use super::*;

#[test]
fn scan_skips_pruned_names() {
    let base = std::env::temp_dir().join("flint-platform-scan-test");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("keep")).unwrap();
    std::fs::create_dir_all(base.join("node_modules")).unwrap();
    std::fs::write(base.join("a.txt"), b"hello").unwrap();
    std::fs::write(base.join("keep/b.txt"), b"world").unwrap();
    std::fs::write(base.join("node_modules/vendor.js"), b"x").unwrap();

    let mut index = flint_core::SlabIndex::new();
    let stats = scan_into(&mut index, &[Root::new(&base, 6)], 10_000);

    let names: Vec<String> = (0..index.len() as u32).map(|n| index.name(n).to_string()).collect();
    assert!(names.contains(&"a.txt".to_string()), "{names:?}");
    assert!(names.contains(&"b.txt".to_string()), "{names:?}");
    assert!(!names.contains(&"vendor.js".to_string()), "descended into a pruned dir: {names:?}");
    assert_eq!(stats.roots, 1);
    assert!(!stats.truncated);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn max_entries_stops_the_walk() {
    let base = std::env::temp_dir().join("flint-platform-limit-test");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    for i in 0..20 {
        std::fs::write(base.join(format!("f{i}.txt")), b"x").unwrap();
    }

    let mut index = flint_core::SlabIndex::new();
    let stats = scan_into(&mut index, &[Root::new(&base, 4)], 5);
    assert!(stats.truncated);
    assert_eq!(index.len(), 5);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn missing_roots_are_ignored() {
    let mut index = flint_core::SlabIndex::new();
    let stats = scan_into(&mut index, &[Root::new("/definitely/does/not/exist/flint", 2)], 100);
    assert_eq!(stats.entries, 0);
    assert_eq!(stats.roots, 0);
}

#[test]
fn expand_handles_home() {
    let home = dirs::home_dir().unwrap();
    assert_eq!(expand("~/x").unwrap(), home.join("x"));
    assert_eq!(expand("/abs/x").unwrap(), PathBuf::from("/abs/x"));
}

#[test]
fn full_disk_roots_is_the_root() {
    let roots = full_disk_roots();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].path, PathBuf::from("/"));
}
