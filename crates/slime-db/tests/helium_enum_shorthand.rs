#![allow(clippy::unwrap_used, missing_docs)]

use std::path::PathBuf;

use slime_db::SlimeDb;

fn cartridge_demo_source() -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/cartridge_demo/src/main.slime");
    std::fs::read_to_string(path).unwrap()
}

fn check_matches_fresh(name: &str, text: &str, warm: &mut SlimeDb, id: slime_diagnostics::FileId) {
    let mut fresh = SlimeDb::new();
    let fid = fresh.set_file("test.slime", text).file;
    assert_eq!(
        warm.diagnostics_json(id),
        fresh.diagnostics_json(fid),
        "diagnostics mismatch on {name}"
    );
}

#[test]
fn enum_shorthand_expr_tracks_variant_projection_after_insert_and_rename() {
    let src = cartridge_demo_source();
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", &src).file;
    assert!(warm.diagnostics(id).is_empty(), "initial fixture must check clean");

    // Step 0: exact r13_repo_attack prelude — insert a helper function before segment_metrics.
    let anchor = "/// Returns midpoint and Euclidean distance";
    let step0 = src.replacen(anchor, "fn probe_a(x: u32) -> u32 { x + 1u32 }\n/// Returns midpoint and Euclidean distance", 1);
    assert_ne!(step0, src);
    warm.set_file("test.slime", &step0);
    check_matches_fresh("step0", &step0, &mut warm, id);

    // Step 1: rename CartridgeError.EmptyInput -> missingnput.
    // parse_u32_ascii constructs Err(.EmptyInput), so warm must report E0305 just like fresh.
    let step1 = step0.replacen("    EmptyInput,", "    missingnput,", 1);
    assert_ne!(step1, step0);
    warm.set_file("test.slime", &step1);
    check_matches_fresh("step1", &step1, &mut warm, id);

    // Step 2: rename missingnput back -> EmptyInput. Warm must clear E0305 just like fresh.
    warm.set_file("test.slime", &step0);
    check_matches_fresh("step2_restore", &step0, &mut warm, id);
}

#[test]
fn enum_shorthand_expr_tracks_variant_projection_without_prelude_and_nested_contexts() {
    let src = cartridge_demo_source();
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", &src).file;
    assert!(warm.diagnostics(id).is_empty());

    let step1 = src.replacen("    EmptyInput,", "    missingnput,", 1);
    assert_ne!(step1, src);
    warm.set_file("test.slime", &step1);
    check_matches_fresh("direct_rename", &step1, &mut warm, id);

    // Restore.
    warm.set_file("test.slime", &src);
    check_matches_fresh("direct_restore", &src, &mut warm, id);

    // Control: renaming a variant used nowhere via shorthand still matches fresh.
    let step3 = src.replacen("    InvalidMass,", "    MovedMass,", 1);
    assert_ne!(step3, src);
    warm.set_file("test.slime", &step3);
    check_matches_fresh("other_variant_rename", &step3, &mut warm, id);
}

#[test]
fn enum_shorthand_arg_tracks_variant_without_enum_in_caller_signature() {
    let base = "\
enum Mode { A, B }
fn take_mode(m: Mode) -> i32 {
    match m {
        .A => 1,
        .B => 2,
    }
}
fn caller() -> i32 {
    take_mode(.A)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(warm.diagnostics(id).is_empty());

    let idx = warm.file_index(id).unwrap();
    let caller_projs = idx.proj_deps.get("fn:caller").expect("fn:caller proj_deps");
    assert!(
        caller_projs.contains("variant:Mode.A"),
        "expected variant:Mode.A in {caller_projs:?}"
    );
    assert!(
        caller_projs.contains("enum_meta:Mode"),
        "expected enum_meta:Mode in {caller_projs:?}"
    );
    assert!(
        !caller_projs.contains("variant:Mode.B"),
        "unexpected variant:Mode.B in {caller_projs:?}"
    );

    // Payload shape change on `.A` must invalidate `caller` (even though `Mode` is absent from its signature).
    let payload_changed = base.replace("enum Mode { A, B }", "enum Mode { A(i32), B }");
    warm.set_file("test.slime", &payload_changed);
    check_matches_fresh("payload_changed", &payload_changed, &mut warm, id);
    assert!(
        warm.diagnostics_json(id).contains("E0309"),
        "expected E0309 on caller: {}",
        warm.diagnostics_json(id)
    );

    // Restore and rename `.A` -> `.C`.
    warm.set_file("test.slime", base);
    check_matches_fresh("payload_restored", base, &mut warm, id);
    let renamed = base.replace("enum Mode { A, B }", "enum Mode { C, B }");
    warm.set_file("test.slime", &renamed);
    check_matches_fresh("variant_renamed", &renamed, &mut warm, id);
    assert!(
        warm.diagnostics_json(id).contains("E0305"),
        "expected E0305 on renamed variant: {}",
        warm.diagnostics_json(id)
    );
}
