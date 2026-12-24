//! Integration tests verifying every module in `std/*.slime`:
//! 1. Parses with zero diagnostics in `slime-syntax`.
//! 2. Round-trips idempotently through `slime-syntax::format_module`.
//! 3. Resolves and type-checks with zero errors in `slime-hir` + `slime-check`.

use std::fs;
use std::path::PathBuf;

use slime_check::check_module;
use slime_diagnostics::{render_diagnostics_human, RenderConfig, SourceMap};
use slime_hir::{lower_module, ModuleId};
use slime_stdlib::{get_module, ALL_MODULES};
use slime_syntax::{format_module, parse};

fn repo_std_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("std")
}

#[test]
fn all_std_modules_parse_format_roundtrip_and_type_check() {
    assert_eq!(ALL_MODULES.len(), 8, "expected 8 std modules");
    assert!(get_module("math").is_some());
    assert!(get_module("utf8").is_some());
    assert!(get_module("io").is_some());
    assert!(get_module("collections").is_some());
    assert!(get_module("nonexistent").is_none());

    // Ensure disk `std/*.slime` matches embedded modules exactly (no orphaned files).
    let mut disk_files: Vec<String> = fs::read_dir(repo_std_dir())
        .expect("std/ dir should exist")
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let p = e.path();
            if p.extension().and_then(|s| s.to_str()) == Some("slime") {
                p.file_name().and_then(|s| s.to_str()).map(str::to_string)
            } else {
                None
            }
        })
        .collect();
    disk_files.sort();
    assert_eq!(
        disk_files,
        vec![
            "audio.slime",
            "collections.slime",
            "color.slime",
            "io.slime",
            "math.slime",
            "physics2d.slime",
            "ui.slime",
            "utf8.slime",
        ]
    );

    let mut failures = Vec::new();
    for (idx, m) in ALL_MODULES.iter().enumerate() {
        let mut sm = SourceMap::new();
        let fid = sm.add_file(m.path, m.source);

        // 1. Parse with zero diagnostics.
        let parsed = parse(fid, m.source);
        if !parsed.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                parsed.diagnostics.as_slice(),
                &sm,
                RenderConfig::default(),
            );
            failures.push(format!("=== {} (parse) ===\n{}", m.path, rendered));
            continue;
        }

        // 2. Idempotent formatter round-trip.
        let fmt1 = format_module(&parsed.module);
        let fid1 = sm.add_file(format!("{}.fmt1", m.path), &fmt1);
        let reparsed = parse(fid1, &fmt1);
        if !reparsed.diagnostics.is_empty() {
            let rendered = render_diagnostics_human(
                reparsed.diagnostics.as_slice(),
                &sm,
                RenderConfig::default(),
            );
            failures.push(format!("=== {} (reparse after fmt) ===\n{}", m.path, rendered));
            continue;
        }
        let fmt2 = format_module(&reparsed.module);
        assert_eq!(fmt1, fmt2, "formatter not idempotent on {}", m.path);

        // 3. HIR lowering + type/ownership/exclusivity/capability/refinement check.
        let hir = lower_module(ModuleId(idx as u32), &parsed.module);
        let checked = check_module(&hir);
        let mut all_diags = hir.diagnostics.into_vec();
        all_diags.extend(checked.diagnostics.into_vec());
        let errors: Vec<_> = all_diags.iter().filter(|d| d.is_error()).cloned().collect();
        if !errors.is_empty() {
            let rendered = render_diagnostics_human(&errors, &sm, RenderConfig::default());
            failures.push(format!("=== {} (check) ===\n{}", m.path, rendered));
        }
    }

    if !failures.is_empty() {
        panic!(
            "{} std module(s) failed verification:\n\n{}",
            failures.len(),
            failures.join("\n\n")
        );
    }
}
