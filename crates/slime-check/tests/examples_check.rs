//! Integration tests verifying all golden examples resolve and type-check cleanly
//! with zero errors, plus deterministic `DefHash` stability across formatting edits.

use std::fs;
use std::path::PathBuf;

use slime_check::check_module;
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_syntax::{format_module, parse};

fn repo_examples_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("examples")
}

#[test]
fn type_checks_all_golden_examples_with_zero_errors() {
    let dir = repo_examples_dir();
    let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
        .expect("examples directory should exist")
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("slime"))
        .collect();
    entries.sort();
    for required in [
        "01_hello_math.slime",
        "02_particle_arena.slime",
        "03_audio_synth.slime",
        "04_landing_flight.slime",
        "05_web_physics_lib.slime",
        "06_indexed_mesh.slime",
    ] {
        assert!(entries.contains(&dir.join(required)), "missing example {required}");
    }

    let mut failures = Vec::new();
    for (idx, path) in entries.iter().enumerate() {
        let src = fs::read_to_string(path).expect("readable example");
        let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("?");
        let mut sm = SourceMap::new();
        let fid = sm.add_file(name, &src);

        let parsed = parse(fid, &src);
        assert!(parsed.diagnostics.is_empty(), "parse failed for {name}");
        let hir = lower_module(ModuleId(idx as u32), &parsed.module);
        let checked = check_module(&hir);

        let mut all_diags = hir.diagnostics.into_vec();
        all_diags.extend(checked.diagnostics.into_vec());

        let errors: Vec<_> = all_diags.iter().filter(|d| d.is_error()).cloned().collect();
        if !errors.is_empty() {
            let rendered = render_diagnostics_human(&errors, &sm, RenderConfig::default());
            failures.push(format!("=== {name} ===\n{rendered}"));
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} example(s) failed HIR/type checking:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}

#[test]
fn def_hash_is_stable_across_formatting_and_changes_on_edit() {
    let a = "pub fn add(x: i32, y: i32) -> i32 { x + y }\n";
    let b = "/// doc\npub fn add(x: i32, y: i32) -> i32 {\n    x + y\n}\n";
    let c = "pub fn add(x: i32, y: i32) -> i32 { x - y }\n";

    let pa = parse(slime_diagnostics::FileId(0), a);
    let pb = parse(slime_diagnostics::FileId(0), &format_module(&parse(slime_diagnostics::FileId(0), b).module));
    let pc = parse(slime_diagnostics::FileId(0), c);

    let ha = lower_module(ModuleId(0), &pa.module);
    let hb = lower_module(ModuleId(0), &pb.module);
    let hc = lower_module(ModuleId(0), &pc.module);

    let da = ha.def(ha.symbols["add"]).expect("add def").hash;
    let db = hb.def(hb.symbols["add"]).expect("add def").hash;
    let dc = hc.def(hc.symbols["add"]).expect("add def").hash;
    assert_eq!(da, db, "DefHash must ignore whitespace and comments");
    assert_ne!(da, dc, "DefHash must change when body changes");
}
