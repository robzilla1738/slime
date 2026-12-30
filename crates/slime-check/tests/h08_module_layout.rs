//! H08 structural guard: feature folders have one entry and their own tests,
//! and no file in the checker crate exceeds the 1,500-line limit.

use std::fs;
use std::path::{Path, PathBuf};

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("readable directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("rs") {
            out.push(path);
        }
    }
}

#[test]
fn no_checker_file_exceeds_1500_lines() {
    let root = manifest_dir();
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("tests"), &mut files);
    files.sort();
    let mut oversized = Vec::new();
    for path in &files {
        let text = fs::read_to_string(path).expect("readable source");
        let lines = text.lines().count();
        if lines > 1500 {
            oversized.push((path.strip_prefix(&root).unwrap_or(path).display().to_string(), lines));
        }
    }
    assert!(oversized.is_empty(), "files over 1500 lines: {oversized:?}");
}

#[test]
fn feature_folders_expose_one_entry_and_own_tests() {
    let root = manifest_dir().join("src");
    for name in [
        "traits", "generics", "effects", "numeric", "errors", "iteration", "closures", "layout",
        "calls",
    ] {
        let dir = root.join(name);
        assert!(dir.is_dir(), "missing feature folder {name}/");
        assert!(dir.join("mod.rs").is_file(), "missing entry {name}/mod.rs");
        assert!(dir.join("tests.rs").is_file(), "missing tests {name}/tests.rs");
        let entry = fs::read_to_string(dir.join("mod.rs")).expect("readable entry");
        assert!(entry.contains("mod tests;"), "{name}/mod.rs does not declare its tests");
    }
}
