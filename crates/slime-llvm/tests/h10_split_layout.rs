//! H10 structural guard: the native backend stays split into the six ownership
//! folders and no file in this crate grows past 1,500 lines.
use std::fs;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).expect("read crate directory") {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            if path.file_name().and_then(|name| name.to_str()) != Some("target") {
                collect(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

#[test]
fn backend_is_split_and_no_file_exceeds_1500_lines() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for folder in ["ops", "facts", "simd", "profile", "calls", "runtime"] {
        assert!(
            root.join("src").join(folder).join("mod.rs").is_file(),
            "missing src/{folder}/mod.rs"
        );
    }
    let mut files = Vec::new();
    collect(&root, &mut files);
    assert!(files.len() > 40, "expected the split backend files");
    let mut largest = 0usize;
    for path in files {
        if path.starts_with(root.join("target")) {
            continue;
        }
        let bytes = fs::read(&path).expect("read crate file");
        let lines = bytes.iter().filter(|&&byte| byte == b'\n').count()
            + usize::from(!bytes.is_empty() && !bytes.ends_with(b"\n"));
        if lines > largest {
            largest = lines;
        }
        assert!(
            lines <= 1500,
            "{} has {lines} lines (limit 1,500)",
            path.display()
        );
    }
    assert!(largest > 0);
}
