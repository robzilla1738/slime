//! Digest every `.slime` file in the repository for H12's before/after proof.
//!
//! For each file and edition this prints a line with source path, parse
//! cleanliness, round-trip status, and hashes of the AST, token stream and
//! diagnostics. Running it before and after a refactor must produce
//! byte-identical output.

#![allow(clippy::unwrap_used, missing_docs)]

use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use slime_diagnostics::FileId;
use slime_syntax::{format_module, parse_with_edition, Edition};

fn hash_debug<T: std::fmt::Debug + ?Sized>(value: &T) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{value:?}").hash(&mut hasher);
    hasher.finish()
}

fn collect_slime_files(dir: &Path, root: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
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

fn edition_report(src: &str, edition: Edition) -> String {
    let parsed = parse_with_edition(FileId(0), src, edition);
    let clean = !parsed.diagnostics.has_errors();
    let module_hash = hash_debug(&parsed.module);
    let tokens_hash = hash_debug(&parsed.tokens);
    let diagnostics_hash = hash_debug(parsed.diagnostics.as_slice());
    let status = if clean {
        let formatted = format_module(&parsed.module);
        let reparsed = parse_with_edition(FileId(0), &formatted, edition);
        let formatted_twice = format_module(&reparsed.module);
        if reparsed.diagnostics.has_errors() {
            "reparse"
        } else if formatted != formatted_twice {
            "nonidempotent"
        } else {
            "ok"
        }
    } else {
        let _ = format_module(&parsed.module);
        "dirty"
    };
    format!(
        "{clean}\t{status}\t{module_hash:016x}\t{tokens_hash:016x}\t{diagnostics_hash:016x}"
    )
}

fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..");
    let mut files = Vec::new();
    collect_slime_files(&root, &root, &mut files);
    files.sort();

    let mut counts = [0usize; 5];
    for rel in &files {
        let full = root.join(rel);
        let rel_display = rel.to_string_lossy().replace('\\', "/");
        let Ok(src) = fs::read_to_string(&full) else {
            println!("file\t{rel_display}\tREAD_ERROR");
            counts[4] += 1;
            continue;
        };
        let v04 = edition_report(&src, Edition::V04);
        let v05 = edition_report(&src, Edition::V05);
        for status in [v04.split('\t').nth(1), v05.split('\t').nth(1)] {
            match status {
                Some("ok") => counts[0] += 1,
                Some("dirty") => counts[1] += 1,
                Some("reparse") => counts[2] += 1,
                Some("nonidempotent") => counts[3] += 1,
                _ => counts[4] += 1,
            }
        }
        println!("file\t{rel_display}\t{v04}\t{v05}");
    }
    println!(
        "summary\tfiles={}\teditions={}\tok={}\tdirty={}\treparse={}\tnonidempotent={}\terror={}",
        files.len(),
        files.len() * 2,
        counts[0],
        counts[1],
        counts[2],
        counts[3],
        counts[4]
    );
}
