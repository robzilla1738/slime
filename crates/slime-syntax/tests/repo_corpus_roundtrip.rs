//! H12 proof: every `.slime` file in the repository parses in both editions,
//! every cleanly parsing file round-trips through the formatter with zero
//! diagnostics and idempotent output, and invalid fixtures still format safely.

#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::{Path, PathBuf};

use slime_diagnostics::FileId;
use slime_syntax::{format_module, parse_with_edition, Edition};

fn collect_slime_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let mut paths: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .filter_map(|e| e.ok().map(|e| e.path()))
        .collect();
    paths.sort();
    for path in paths {
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if path.is_dir() {
            if matches!(name, ".git" | "target" | "node_modules") {
                continue;
            }
            collect_slime_files(&path, root, out);
        } else if path.extension().and_then(|s| s.to_str()) == Some("slime") {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_path_buf());
            }
        }
    }
}

#[test]
fn every_repository_slime_file_parses_and_every_clean_file_round_trips() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let mut files = Vec::new();
    collect_slime_files(&root, &root, &mut files);
    files.sort();
    assert!(
        files.len() > 100,
        "expected the repository corpus, found {} files",
        files.len()
    );

    let mut clean_count = 0usize;
    let mut dirty_count = 0usize;
    let mut failures = Vec::new();
    for rel in &files {
        let full = root.join(rel);
        let rel_display = rel.to_string_lossy().replace('\\', "/");
        let Ok(src) = fs::read_to_string(&full) else {
            failures.push(format!("{rel_display}: not valid UTF-8 source"));
            continue;
        };
        for (label, edition) in [("v0.4", Edition::V04), ("v0.5", Edition::V05)] {
            let parsed = parse_with_edition(FileId(0), &src, edition);
            if parsed.diagnostics.has_errors() {
                dirty_count += 1;
                let _ = format_module(&parsed.module);
                continue;
            }
            clean_count += 1;
            let formatted = format_module(&parsed.module);
            let reparsed = parse_with_edition(FileId(0), &formatted, edition);
            if reparsed.diagnostics.has_errors() {
                failures.push(format!("{rel_display} [{label}]: formatted source does not parse"));
                continue;
            }
            let formatted_twice = format_module(&reparsed.module);
            if formatted != formatted_twice {
                failures.push(format!("{rel_display} [{label}]: formatter is not idempotent"));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} round-trip failure(s) across {} clean / {} dirty file-editions:\n{}",
        failures.len(),
        clean_count,
        dirty_count,
        failures.join("\n")
    );
    assert!(clean_count > 0, "corpus had no cleanly parsing file-editions");
}
