#![allow(clippy::unwrap_used, missing_docs)]

use std::fs;
use std::path::Path;

use slime_db::SlimeDb;
use slime_diagnostics::FileId;
use slime_syntax::{format_module, parse};

fn repo_root() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn all_three_flagship_apps_parse_roundtrip_and_typecheck_cleanly() {
    let root = repo_root();
    let app_paths = [
        "apps/slime_asteroids/main.slime",
        "apps/slime_synth/main.slime",
        "apps/slime_physics_widget/lib.slime",
    ];

    let mut db = SlimeDb::new();
    for rel in app_paths {
        let full = root.join(rel);
        let src = fs::read_to_string(&full).unwrap_or_else(|e| panic!("failed reading {rel}: {e}"));

        // 1. Parse with zero diagnostics.
        let p1 = parse(FileId(0), &src);
        assert!(
            p1.diagnostics.is_empty(),
            "{rel} parse diagnostics: {:?}",
            p1.diagnostics.as_slice()
        );

        // 2. Idempotent format_module round-trip.
        let fmt1 = format_module(&p1.module);
        let p2 = parse(FileId(0), &fmt1);
        assert!(
            p2.diagnostics.is_empty(),
            "{rel} re-parse after format failed: {:?}",
            p2.diagnostics.as_slice()
        );
        let fmt2 = format_module(&p2.module);
        assert_eq!(fmt1, fmt2, "{rel} format_module is not idempotent");

        // 3. Resolve (slime-hir) & type/safety check (slime-check) with zero diagnostics.
        let report = db.set_file(rel, &src);
        let diags = db.diagnostics(report.file);
        assert!(
            diags.is_empty(),
            "{rel} semantic diagnostics:\n{}",
            db.diagnostics_human(report.file)
        );
    }
}
