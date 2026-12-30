//! Independent H09 review guard (new file only): required construct folders,
//! the 1,500-line ceiling in owned crates, preserved public MIR facade paths,
//! and a lowering/verification smoke test.

use std::fs;
use std::path::{Path, PathBuf};

use slime_mir::{
    gpu::check_gpu,
    ir::Module,
    no_alloc::check_no_alloc,
    ownership::{check_and_insert_drops, places_conflict},
    release::check_release_invariants,
    shake::tree_shake,
    trap::TrapTable,
    verify::verify_module,
};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonical repo root")
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
        .map(|entry| entry.expect("directory entry").path())
        .collect();
    entries.sort();
    for path in entries {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if name == "target" {
                continue;
            }
            collect_files(&path, out);
        } else if path.is_file() {
            if path.extension().and_then(|ext| ext.to_str()) == Some("gz") {
                continue;
            }
            out.push(path);
        }
    }
}

#[test]
fn required_construct_folders_exist_and_are_wired() {
    let root = repo_root();
    let requirements = [
        (
            "crates/slime-lower/src",
            &[
                "calls", "iter", "text", "numeric", "conc", "gpu", "patterns",
            ][..],
        ),
        (
            "crates/slime-mir/src",
            &["borrow", "ops", "passes", "limits"][..],
        ),
    ];
    for (crate_src, folders) in requirements {
        let src = root.join(crate_src);
        let mut source_files = Vec::new();
        collect_files(&src, &mut source_files);
        for folder in folders {
            let entry = src.join(folder).join("mod.rs");
            assert!(
                entry.is_file(),
                "missing construct module entry {}",
                entry.display()
            );
            let wired = format!("mod {folder};");
            assert!(
                source_files.iter().any(|file| {
                    file.extension().and_then(|ext| ext.to_str()) == Some("rs")
                        && fs::read_to_string(file)
                            .map(|text| text.contains(&wired))
                            .unwrap_or(false)
                }),
                "construct folder `{folder}` under {crate_src} is not mounted by a module declaration"
            );
        }
    }
}

#[test]
fn no_owned_crate_file_exceeds_1500_lines() {
    let root = repo_root();
    let mut files = Vec::new();
    for crate_dir in ["crates/slime-lower", "crates/slime-mir"] {
        let dir = root.join(crate_dir);
        let mut entries = Vec::new();
        collect_files(&dir, &mut entries);
        assert!(!entries.is_empty(), "no files under {crate_dir}");
        files.extend(entries);
    }
    let mut offenders = Vec::new();
    for file in files {
        let lines = fs::read_to_string(&file)
            .unwrap_or_else(|e| panic!("read {}: {e}", file.display()))
            .lines()
            .count();
        if lines > 1500 {
            offenders.push(format!(
                "{} ({lines} lines)",
                file.strip_prefix(&root).unwrap_or(&file).display()
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "files over the 1,500-line ceiling: {}",
        offenders.join(", ")
    );
}

#[test]
fn public_mir_facades_and_lowering_verification_still_work() {
    let _ = Module::new("h09_facade_guard");
    let _ = TrapTable::new();
    let _ = check_and_insert_drops;
    let _ = places_conflict;
    let _ = verify_module;
    let _ = check_gpu;
    let _ = check_no_alloc;
    let _ = check_release_invariants;
    let _ = tree_shake;

    let source = r#"
fn bump(x: u32) -> u32 { x + 1u32 }
pub fn run(n: u32) -> u32 {
    let mut total = 0u32
    for i in 0u32..n {
        total += bump(i)
    }
    match total { 0u32 => 1u32, _ => total }
}
"#;
    let mut module = slime_lower::compile_to_mir("h09_guard", source).expect("lower");
    slime_lower::verify_mir(&mut module).expect("verify");
    assert!(module.functions.iter().any(|f| f.name == "bump"));
}
