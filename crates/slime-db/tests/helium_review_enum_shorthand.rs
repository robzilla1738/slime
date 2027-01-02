#![allow(clippy::unwrap_used, missing_docs)]

use slime_db::SlimeDb;

fn assert_matches_fresh(label: &str, text: &str, warm: &mut SlimeDb, id: slime_diagnostics::FileId) {
    let mut fresh = SlimeDb::new();
    let fid = fresh.set_file("test.slime", text).file;
    assert_eq!(
        warm.diagnostics_json(id),
        fresh.diagnostics_json(fid),
        "incremental diagnostics diverged from clean check at {label}"
    );
}

#[test]
fn enum_shorthand_coarse_fallback_tracks_enum_dep() {
    let base = "\
enum Mode { A, B }
fn take_mode(m: Mode) -> i32 {
    match m {
        .A => 1i32,
        .B => 2i32,
    }
}
fn caller() -> i32 {
    take_mode(.A)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(warm.diagnostics(id).is_empty(), "base must check clean");

    // Step 1: introduce a parse error so the next edit takes the
    // `recovering_from_invalid` path where `fp_diff` is `None`.
    let broken = format!("{base}\nfn broken( {{");
    warm.set_file("test.slime", broken);
    assert!(!warm.diagnostics(id).is_empty(), "syntax error expected");

    // Step 2: fix the syntax error AND change Mode.A payload (keeps symbol names
    // identical so `same_bind` stays true while `recovering_from_invalid` sets
    // `fp_diff = None` and `changed_projections = None`!).
    let payload_changed = base
        .replace("enum Mode { A, B }", "enum Mode { A(i32), B }")
        .replace(".A => 1i32", ".A(_) => 1i32");
    warm.set_file("test.slime", &payload_changed);
    assert_matches_fresh("recover_and_payload_change", &payload_changed, &mut warm, id);
    assert!(
        warm.diagnostics_json(id).contains("E0309"),
        "expected E0309 on caller after coarse recovery payload change: {}",
        warm.diagnostics_json(id)
    );
}

#[test]
fn enum_shorthand_unknown_variant_clears_when_added_in_place() {
    let base = "\
enum Mode { A }
fn take_mode(m: Mode) -> i32 {
    match m {
        .A => 1i32,
    }
}
fn caller() -> i32 {
    take_mode(.B)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(
        warm.diagnostics_json(id).contains("E0305"),
        "initial unknown variant must fail with E0305: {}",
        warm.diagnostics_json(id)
    );

    let added = "\
enum Mode { A, B }
fn take_mode(m: Mode) -> i32 {
    match m {
        .A => 1i32,
        .B => 2i32,
    }
}
fn caller() -> i32 {
    take_mode(.B)
}
";
    warm.set_file("test.slime", added);
    assert_matches_fresh("add_missing_variant", added, &mut warm, id);
    assert!(
        warm.diagnostics(id).is_empty(),
        "expected E0305 to clear once B exists: {}",
        warm.diagnostics_json(id)
    );
}

#[test]
fn enum_shorthand_tuple_and_generic_variants_track_changes() {
    let base = "\
enum Boxed<T> { Full(T), Empty }
fn take_box(b: Boxed<i32>) -> i32 {
    match b {
        .Full(v) => v,
        .Empty => 0i32,
    }
}
fn caller_full() -> i32 {
    take_box(.Full(7i32))
}
fn caller_empty() -> i32 {
    take_box(.Empty)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(warm.diagnostics(id).is_empty(), "base must check clean");

    // Change tuple variant payload arity/type.
    let arity = base.replace("Full(T)", "Full(T, T)").replace(".Full(v) => v", ".Full(v, _) => v");
    warm.set_file("test.slime", &arity);
    assert_matches_fresh("generic_payload_arity", &arity, &mut warm, id);
    assert!(warm.diagnostics_json(id).contains("E0309"));

    // Restore and rename tuple variant.
    warm.set_file("test.slime", base);
    assert_matches_fresh("generic_restore", base, &mut warm, id);
    let renamed = base.replace("Full(T)", "Filled(T)").replace(".Full(v) => v", ".Filled(v) => v");
    warm.set_file("test.slime", &renamed);
    assert_matches_fresh("generic_rename_full", &renamed, &mut warm, id);
    assert!(warm.diagnostics_json(id).contains("E0305"));

    // Coarse fallback on generic tuple variant.
    warm.set_file("test.slime", base);
    warm.set_file("test.slime", format!("{base}\nfn broken( {{"));
    warm.set_file("test.slime", &renamed);
    assert_matches_fresh("generic_coarse_rename_full", &renamed, &mut warm, id);
    assert!(warm.diagnostics_json(id).contains("E0305"));
}

#[test]
fn enum_shorthand_in_place_payload_change_tracks_variant_dep() {
    let base = "\
enum Mode { A, B }
fn take_mode(_m: Mode) -> i32 { 0i32 }
fn caller() -> i32 {
    take_mode(.A)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(warm.diagnostics(id).is_empty(), "base must check clean");

    // In-place edit of `enum Mode` only (same bindings, same def count,
    // `take_mode` does not match on `Mode`).
    let payload_changed = "\
enum Mode { A(i32), B }
fn take_mode(_m: Mode) -> i32 { 0i32 }
fn caller() -> i32 {
    take_mode(.A)
}
";
    warm.set_file("test.slime", payload_changed);
    assert_matches_fresh("in_place_payload_change", payload_changed, &mut warm, id);
    assert!(
        warm.diagnostics_json(id).contains("E0309"),
        "expected E0309 on caller: {}",
        warm.diagnostics_json(id)
    );
}

#[test]
fn enum_shorthand_proj_deps_match_let_and_inferred_call() {
    let base = "\
enum Mode { A, B }
fn take_mode(m: Mode) -> i32 {
    match m {
        .A => 1i32,
        .B => 2i32,
    }
}
fn caller_let() -> i32 {
    let x: Mode = .A
    take_mode(x)
}
fn caller_inferred() -> i32 {
    take_mode(.A)
}
";
    let mut warm = SlimeDb::new();
    let id = warm.set_file("test.slime", base).file;
    assert!(warm.diagnostics(id).is_empty());

    let idx = warm.file_index(id).unwrap();
    let inferred_projs = idx.proj_deps.get("fn:caller_inferred").unwrap();
    assert!(inferred_projs.contains("enum_meta:Mode"));
    assert!(inferred_projs.contains("variant:Mode.A"));
    assert!(!inferred_projs.contains("variant:Mode.B"));

    let let_projs = idx.proj_deps.get("fn:caller_let").unwrap();
    assert!(let_projs.contains("enum_meta:Mode"));
    assert!(let_projs.contains("variant:Mode.A"));
}
