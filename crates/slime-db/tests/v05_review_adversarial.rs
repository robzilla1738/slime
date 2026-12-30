//! Independent blind adversarial tests for V05 (`slime-db`).

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_db::SlimeDb;
use slime_diagnostics::{Diagnostic, FileId};
use slime_pkg::TargetKind;
use slime_syntax::Edition;

static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let n = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("clock")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime-v05-rev-{prefix}-{}-{nanos}-{n}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

type DiagKey = (
    Option<String>,
    String,
    String,
    Vec<(u32, u32, String)>,
    Vec<(u32, u32, String)>,
);

fn normalize_diags(diags: &[Diagnostic]) -> Vec<DiagKey> {
    let mut out: Vec<DiagKey> = diags
        .iter()
        .map(|d| {
            let labels = d
                .labels
                .iter()
                .map(|l| (l.span.start, l.span.end, l.message.clone()))
                .collect();
            let sugs = d
                .suggestions
                .iter()
                .map(|s| (s.span.start, s.span.end, s.replacement.clone()))
                .collect();
            (
                d.code.map(|c| c.as_str().to_owned()),
                d.severity.as_str().to_owned(),
                d.message.clone(),
                labels,
                sugs,
            )
        })
        .collect();
    out.sort();
    out
}

fn assert_matches_cold(
    label: &str,
    db: &SlimeDb,
    fid: FileId,
    path: &str,
    src: &str,
    target: TargetKind,
    edition: Edition,
) {
    let mut cold = SlimeDb::new();
    let crep = cold.set_file_with_edition(path, src, target, edition);
    let cfid = crep.file;

    let inc_diags = normalize_diags(&db.diagnostics(fid));
    let cold_diags = normalize_diags(&cold.diagnostics(cfid));
    assert_eq!(
        inc_diags, cold_diags,
        "{label}: diagnostics mismatch vs cold check\n  inc:  {inc_diags:#?}\n  cold: {cold_diags:#?}"
    );
    assert_eq!(
        db.verified_mir(fid).is_some(),
        cold.verified_mir(cfid).is_some(),
        "{label}: verified_mir presence mismatch vs cold check"
    );
    assert_eq!(
        db.document_symbols(fid),
        cold.document_symbols(cfid),
        "{label}: document_symbols mismatch vs cold check"
    );
    assert_eq!(
        db.all_tests(fid),
        cold.all_tests(cfid),
        "{label}: all_tests mismatch vs cold check"
    );

    // Sample hover, goto_definition, and references across every top-level symbol span.
    for sym in cold.document_symbols(cfid) {
        let off = sym.selection_span.start;
        assert_eq!(
            db.hover(fid, off),
            cold.hover(cfid, off),
            "{label}: hover mismatch for `{}` at offset {off}",
            sym.name
        );
        assert_eq!(
            db.goto_definition(fid, off),
            cold.goto_definition(cfid, off),
            "{label}: goto_definition mismatch for `{}` at offset {off}",
            sym.name
        );
        assert_eq!(
            db.references(fid, off),
            cold.references(cfid, off),
            "{label}: references mismatch for `{}` at offset {off}",
            sym.name
        );
    }
}

fn make_pure_module(f0: &str, f1: &str, f2: &str, extra_fns: usize) -> String {
    let mut s = String::new();
    s.push_str(f0);
    s.push('\n');
    s.push_str(f1);
    s.push('\n');
    s.push_str(f2);
    s.push('\n');
    for i in 0..extra_fns {
        s.push_str(&format!("pub fn ok_{i}(x: i32) -> i32 {{ x + {} }}\n", i + 1));
    }
    s
}

#[test]
fn adv_saved_untouched_diags_no_stale_or_duplicate() {
    let path = "adv_diags.slime";
    let ok_a = "pub fn a_fn(x: i32) -> i32 { x + 1 }";
    let bad_a1 = "pub fn a_fn(x: i32) -> i32 { missing_a1 }";
    let bad_a2 = "pub fn a_fn(x: i32) -> i32 { missing_a2 }";
    let fixed_a_grow = "pub fn a_fn(x: i32) -> i32 { let tmp = x + 10; tmp + 2 }";
    let bad_b = "pub fn b_fn(x: i32) -> i32 { missing_b }";
    let ok_b = "pub fn b_fn(x: i32) -> i32 { x + 2 }";
    let ok_c = "pub fn c_fn(x: i32) -> i32 { x + 3 }";
    let ok_c_grow = "pub fn c_fn(x: i32) -> i32 { let y = x * 2; y + 300 }";

    // Case 1: two errors -> fix a (hir_delta != 0) while b stays broken.
    let mut db = SlimeDb::new();
    let s0 = make_pure_module(bad_a1, bad_b, ok_c, 20);
    let fid = db.set_file(path, &s0).file;
    assert_matches_cold("s0", &db, fid, path, &s0, TargetKind::Native, Edition::V05);

    let s1 = make_pure_module(fixed_a_grow, bad_b, ok_c, 20);
    db.set_file(path, &s1);
    assert_matches_cold("fix_a_grow_with_b_bad", &db, fid, path, &s1, TargetKind::Native, Edition::V05);

    // Case 2: two errors -> change a from missing_a1 to missing_a2 while b stays broken.
    let mut db2 = SlimeDb::new();
    let fid2 = db2.set_file(path, &s0).file;
    let s2 = make_pure_module(bad_a2, bad_b, ok_c, 20);
    db2.set_file(path, &s2);
    assert_matches_cold("swap_a_err_with_b_bad", &db2, fid2, path, &s2, TargetKind::Native, Edition::V05);

    // Case 3: edit clean c (same hir_delta and growing hir_delta) while a and b are broken.
    let mut db3 = SlimeDb::new();
    let fid3 = db3.set_file(path, &s0).file;
    let s3 = make_pure_module(bad_a1, bad_b, "pub fn c_fn(x: i32) -> i32 { x + 9 }", 20);
    db3.set_file(path, &s3);
    assert_matches_cold("edit_c_same_with_ab_bad", &db3, fid3, path, &s3, TargetKind::Native, Edition::V05);
    let s4 = make_pure_module(bad_a1, bad_b, ok_c_grow, 20);
    db3.set_file(path, &s4);
    assert_matches_cold("edit_c_grow_with_ab_bad", &db3, fid3, path, &s4, TargetKind::Native, Edition::V05);

    // Case 4: single error -> fix it with hir_delta != 0.
    let mut db4 = SlimeDb::new();
    let s_one_err = make_pure_module(bad_a1, ok_b, ok_c, 20);
    let fid4 = db4.set_file(path, &s_one_err).file;
    assert_matches_cold("one_err", &db4, fid4, path, &s_one_err, TargetKind::Native, Edition::V05);
    let s_fixed = make_pure_module(fixed_a_grow, ok_b, ok_c, 20);
    db4.set_file(path, &s_fixed);
    assert_matches_cold("fix_only_err_grow", &db4, fid4, path, &s_fixed, TargetKind::Native, Edition::V05);

    // Case 5: edit c with length shift BEFORE b_fn (shifting bad_b's span!).
    let mut db5 = SlimeDb::new();
    let s_shift0 = make_pure_module(ok_c, bad_b, ok_a, 20);
    let fid5 = db5.set_file(path, &s_shift0).file;
    let s_shift1 = make_pure_module(ok_c_grow, bad_b, ok_a, 20);
    db5.set_file(path, &s_shift1);
    assert_matches_cold("shift_before_bad_b", &db5, fid5, path, &s_shift1, TargetKind::Native, Edition::V05);

    // Case 6: clean -> error in a -> fix a via same hir_delta -> error in b -> fix b.
    let mut db6 = SlimeDb::new();
    let s_clean = make_pure_module(ok_a, ok_b, ok_c, 20);
    let fid6 = db6.set_file(path, &s_clean).file;
    let s_a_err = make_pure_module(bad_a1, ok_b, ok_c, 20);
    db6.set_file(path, &s_a_err);
    assert_matches_cold("clean_to_a_err", &db6, fid6, path, &s_a_err, TargetKind::Native, Edition::V05);
    let s_a_fix = make_pure_module(ok_a, ok_b, ok_c, 20);
    db6.set_file(path, &s_a_fix);
    assert_matches_cold("a_err_to_clean", &db6, fid6, path, &s_a_fix, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_mini_check_pure_fn_string_vec_and_patterns() {
    let path = "adv_mini.slime";
    let base = concat!(
        "pub fn str_fn(take a: String, take b: String) -> String { a }\n",
        "pub fn match_fn(x: i32) -> i32 {\n",
        "    match x {\n",
        "        0 => 1,\n",
        "        1..=5 => 2,\n",
        "        _ => 3,\n",
        "    }\n",
        "}\n",
        "pub fn fmt_fn(x: i32) -> String { \"val={x}\" }\n",
        "pub fn arr_fn(a: [i32; 4]) -> i32 { a[0] + a[3] }\n",
        "pub fn other(x: i32) -> i32 { x + 1 }\n",
    );
    let mut db = SlimeDb::new();
    let fid = db.set_file_with_edition(path, base, TargetKind::Native, Edition::V05).file;
    assert_matches_cold("mini_base", &db, fid, path, base, TargetKind::Native, Edition::V05);

    // Edit str_fn to return b instead of a (same hir_delta, builtin String).
    let e1 = base.replace("{ a }", "{ b }");
    db.set_file_with_edition(path, &e1, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_str_swap", &db, fid, path, &e1, TargetKind::Native, Edition::V05);

    // Edit str_fn to trigger a use-after-move error if duplicated (must match cold).
    let e2 = e1.replace("-> String { b }", "-> String { let _c = a; a }");
    db.set_file_with_edition(path, &e2, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_str_move_err", &db, fid, path, &e2, TargetKind::Native, Edition::V05);

    // Recover back to clean.
    db.set_file_with_edition(path, &e1, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_str_recover", &db, fid, path, &e1, TargetKind::Native, Edition::V05);

    // Edit match_fn arm literal (same hir_delta).
    let e3 = e1.replace("1..=5 => 2", "1..=5 => 9");
    db.set_file_with_edition(path, &e3, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_match_lit", &db, fid, path, &e3, TargetKind::Native, Edition::V05);

    // Edit match_fn to drop wildcard arm (non-exhaustive error must NOT be silently accepted).
    let e4 = e3.replace("        _ => 3,\n", "");
    db.set_file_with_edition(path, &e4, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_match_non_exhaustive", &db, fid, path, &e4, TargetKind::Native, Edition::V05);

    // Recover and edit arr_fn index literal.
    let e5 = e3.replace("a[0] + a[3]", "a[0] + a[1]");
    db.set_file_with_edition(path, &e5, TargetKind::Native, Edition::V05);
    assert_matches_cold("mini_arr_idx", &db, fid, path, &e5, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_trivia_gap_shift_atomicity_and_edge_cases() {
    let path = "adv_trivia.slime";

    // 1. Variable-length comments at start, middle, EOF, UTF-8, CRLF.
    let base = "pub fn first(x: i32) -> i32 { x + 1 }\n\npub fn second(x: i32) -> i32 { first(x) + 2 }\n";
    let mut db = SlimeDb::new();
    let fid = db.set_file(path, base).file;

    let steps = [
        format!("// café 😀 日本語 header\n{base}"),
        format!("// short\n{base}"),
        format!("// a\n// b\r\n{base}"),
        "pub fn first(x: i32) -> i32 { x + 1 }\n// middle comment growing 1234567890\npub fn second(x: i32) -> i32 { first(x) + 2 }\n".to_owned(),
        "pub fn first(x: i32) -> i32 { x + 1 }\n// m\npub fn second(x: i32) -> i32 { first(x) + 2 }\n".to_owned(),
        "pub fn first(x: i32) -> i32 { x + 1 }\n// m\npub fn second(x: i32) -> i32 { first(x) + 2 }\n// trailing no newline".to_owned(),
        // Doc comment change must NOT be falsely treated as pure trivia.
        "/// doc comment on first\npub fn first(x: i32) -> i32 { x + 1 }\n\npub fn second(x: i32) -> i32 { first(x) + 2 }\n".to_owned(),
        // Inner doc comment.
        "//! inner module doc\npub fn first(x: i32) -> i32 { x + 1 }\n\npub fn second(x: i32) -> i32 { first(x) + 2 }\n".to_owned(),
    ];
    for (i, src) in steps.iter().enumerate() {
        db.set_file(path, src);
        assert_matches_cold(&format!("trivia_step_{i}"), &db, fid, path, src, TargetKind::Native, Edition::V05);
    }

    // 2. Deleting newline after `// comment` immediately before `pub fn second` MUST NOT skip.
    let with_nl = "pub fn first(x: i32) -> i32 { x + 1 }\n// note\npub fn second(x: i32) -> i32 { first(x) + 2 }\n";
    let no_nl = "pub fn first(x: i32) -> i32 { x + 1 }\n// notepub fn second(x: i32) -> i32 { first(x) + 2 }\n";
    let mut db2 = SlimeDb::new();
    let fid2 = db2.set_file(path, with_nl).file;
    let rep_no_nl = db2.set_file(path, no_nl);
    assert!(!rep_no_nl.check_skipped, "unterminated // swallowing fn must not skip check");
    assert_matches_cold("unterminated_comment", &db2, fid2, path, no_nl, TargetKind::Native, Edition::V05);

    // 3. Unclosed block comment `/*` swallowing second item MUST NOT skip.
    let block_swallow = "pub fn first(x: i32) -> i32 { x + 1 }\n/*\npub fn second(x: i32) -> i32 { first(x) + 2 }\n";
    let mut db3 = SlimeDb::new();
    let fid3 = db3.set_file(path, with_nl).file;
    let rep_blk = db3.set_file(path, block_swallow);
    assert!(!rep_blk.check_skipped, "unclosed /* swallowing fn must not skip check");
    assert_matches_cold("unclosed_block_comment", &db3, fid3, path, block_swallow, TargetKind::Native, Edition::V05);

    // 4. Empty file <-> comment-only file.
    let mut db4 = SlimeDb::new();
    let fid4 = db4.set_file(path, "").file;
    for (i, s) in ["// hello\n", "// hi", "", "// a\n// b\n"].iter().enumerate() {
        db4.set_file(path, *s);
        assert_matches_cold(&format!("empty_trivia_{i}"), &db4, fid4, path, s, TargetKind::Native, Edition::V05);
    }

    // 5. Module with const + array_const_exprs + generic fn bound + impl on std type:
    //    test variable-length trivia shift BEFORE those items (checks partial-mutation atomicity
    //    when index.shift_spans_from runs before shift_hir_spans_from!).
    let tricky = concat!(
        "pub fn head() -> i32 { 1 }\n",
        "pub const N: usize = 3;\n",
        "pub fn use_arr(a: [i32; 1 + 2]) -> i32 { a[0] }\n",
        "pub trait Tag { fn tag(self) -> i32; }\n",
        "impl Tag for i32 { fn tag(self) -> i32 { self } }\n",
        "pub fn bad_tail() -> i32 { missing_tail }\n",
    );
    let mut db5 = SlimeDb::new();
    let fid5 = db5.set_file(path, tricky).file;
    assert_matches_cold("tricky_base", &db5, fid5, path, tricky, TargetKind::Native, Edition::V05);
    let tricky_grown = format!("// prepended long comment 0123456789abcdef\n{tricky}");
    db5.set_file(path, &tricky_grown);
    assert_matches_cold("tricky_grown", &db5, fid5, path, &tricky_grown, TargetKind::Native, Edition::V05);
    let tricky_shrunk = format!("// s\n{tricky}");
    db5.set_file(path, &tricky_shrunk);
    assert_matches_cold("tricky_shrunk", &db5, fid5, path, &tricky_shrunk, TargetKind::Native, Edition::V05);
    let tricky_fix = tricky_shrunk.replace("missing_tail", "42");
    db5.set_file(path, &tricky_fix);
    assert_matches_cold("tricky_fix", &db5, fid5, path, &tricky_fix, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_signature_projection_capability_and_gpu_invalidation() {
    let path = "adv_sig.slime";

    // Struct field / enum variant projection changes (DefId shift).
    let base = concat!(
        "pub struct Pt { pub x: i32, pub y: i32 }\n",
        "pub enum Msg { Ping, Val(i32) }\n",
        "pub fn read_x(p: Pt) -> i32 { p.x }\n",
        "pub fn mk_pt() -> Pt { Pt { x: 1, y: 2 } }\n",
        "pub fn handle(m: Msg) -> i32 {\n",
        "    match m { Msg.Ping => 0, Msg.Val(v) => v }\n",
        "}\n",
        "pub fn unrelated(a: i32) -> i32 { a + 1 }\n",
    );
    let mut db = SlimeDb::new();
    let fid = db.set_file(path, base).file;
    assert_matches_cold("sig_base", &db, fid, path, base, TargetKind::Native, Edition::V05);

    // Add struct field: mk_pt must now error (missing field z).
    let s_field = base.replace("pub y: i32 }", "pub y: i32, pub z: i32 }");
    db.set_file(path, &s_field);
    assert_matches_cold("struct_field_add", &db, fid, path, &s_field, TargetKind::Native, Edition::V05);

    // Fix mk_pt, then add enum variant: handle must now error (non-exhaustive match).
    let s_field_fix = s_field.replace("Pt { x: 1, y: 2 }", "Pt { x: 1, y: 2, z: 3 }");
    db.set_file(path, &s_field_fix);
    assert_matches_cold("struct_field_fix", &db, fid, path, &s_field_fix, TargetKind::Native, Edition::V05);

    let s_var = s_field_fix.replace("Val(i32) }", "Val(i32), Stop }");
    db.set_file(path, &s_var);
    assert_matches_cold("enum_variant_add", &db, fid, path, &s_var, TargetKind::Native, Edition::V05);

    // Param type change breaks caller.
    let s_var_fix = s_var.replace("Msg.Val(v) => v }", "Msg.Val(v) => v, Msg.Stop => 9 }");
    db.set_file(path, &s_var_fix);
    assert_matches_cold("enum_variant_fix", &db, fid, path, &s_var_fix, TargetKind::Native, Edition::V05);

    let s_sig = s_var_fix.replace("pub fn unrelated(a: i32) -> i32", "pub fn unrelated(a: bool) -> i32");
    let s_sig = s_sig.replace("a + 1", "if a { 1 } else { 0 }");
    db.set_file(path, &s_sig);
    assert_matches_cold("sig_param_type", &db, fid, path, &s_sig, TargetKind::Native, Edition::V05);

    // Target switch (Native 64-bit <-> Web 32-bit) and Edition switch (V04 <-> V05).
    let ed_src = "pub fn msg() -> String { \"hi {\"x\"}\" }\n";
    let mut dbe = SlimeDb::new();
    let fide = dbe.set_file_with_edition("ed.slime", ed_src, TargetKind::Native, Edition::V05).file;
    assert_matches_cold("ed_v05", &dbe, fide, "ed.slime", ed_src, TargetKind::Native, Edition::V05);
    dbe.set_file_with_edition("ed.slime", ed_src, TargetKind::Native, Edition::V04);
    assert_matches_cold("ed_v04", &dbe, fide, "ed.slime", ed_src, TargetKind::Native, Edition::V04);
    dbe.set_file_with_edition("ed.slime", ed_src, TargetKind::Web, Edition::V05);
    assert_matches_cold("ed_web_v05", &dbe, fide, "ed.slime", ed_src, TargetKind::Web, Edition::V05);

    // Also test valid @gpu(compute) kernel calling helper — editing helper to do non-GPU op must match cold!
    let gpu_ok = concat!(
        "fn helper(x: f32) -> f32 { x + 1.0 }\n",
        "@gpu(compute)\n",
        "fn kern(@builtin(global_invocation_id) id: vec3<u32>) { let _v = helper(id.x as f32); }\n",
    );
    let gpu_bad = gpu_ok.replace("x + 1.0", "let s = \"nope\"; x + 1.0");
    let mut dbg = SlimeDb::new();
    let fidg = dbg.set_file("gpu.slime", gpu_ok).file;
    assert_matches_cold("gpu_ok", &dbg, fidg, "gpu.slime", gpu_ok, TargetKind::Native, Edition::V05);
    dbg.set_file("gpu.slime", &gpu_bad);
    assert_matches_cold("gpu_bad", &dbg, fidg, "gpu.slime", &gpu_bad, TargetKind::Native, Edition::V05);
    dbg.set_file("gpu.slime", gpu_ok);
    assert_matches_cold("gpu_recover", &dbg, fidg, "gpu.slime", gpu_ok, TargetKind::Native, Edition::V05);

    // Inferred capability propagation through private helper chain.
    let cap_ok = concat!(
        "cap Log { fn log(msg: String); }\n",
        "fn leaf() -> i32 { 1 }\n",
        "fn mid() -> i32 { leaf() }\n",
        "@no_alloc\n",
        "pub fn top() -> i32 { mid() }\n",
    );
    let cap_bad = cap_ok.replace("fn leaf() -> i32 { 1 }", "fn leaf() -> i32 needs { Log } { 1 }");
    let mut dbc = SlimeDb::new();
    let fidc = dbc.set_file("cap.slime", cap_ok).file;
    assert_matches_cold("cap_ok", &dbc, fidc, "cap.slime", cap_ok, TargetKind::Native, Edition::V05);
    dbc.set_file("cap.slime", &cap_bad);
    assert_matches_cold("cap_bad", &dbc, fidc, "cap.slime", &cap_bad, TargetKind::Native, Edition::V05);
    dbc.set_file("cap.slime", cap_ok);
    assert_matches_cold("cap_recover", &dbc, fidc, "cap.slime", cap_ok, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_comptime_and_embed_invalidation() {
    // 1. Transitive comptime callee edit (leaf edited -> mid -> caller with comptime block).
    let path = "adv_ct.slime";
    let ct_ok = concat!(
        "fn ct_leaf(n: i32) -> i32 { n + 1 }\n",
        "fn ct_mid(n: i32) -> i32 { ct_leaf(n) * 2 }\n",
        "pub fn ct_caller() -> i32 {\n",
        "    let v: i32 = comptime { ct_mid(5) };\n",
        "    v\n",
        "}\n",
        "pub fn untouched(x: i32) -> i32 { x + 7 }\n",
    );
    let mut db = SlimeDb::new();
    let fid = db.set_file(path, ct_ok).file;
    assert_matches_cold("ct_ok", &db, fid, path, ct_ok, TargetKind::Native, Edition::V05);

    // Edit ct_leaf to divide by zero at comptime -> ct_caller MUST be rechecked and fail!
    let ct_div0 = ct_ok.replace("n + 1", "1 / (n - 5)");
    let rep = db.set_file(path, &ct_div0);
    assert!(
        rep.rechecked_defs.iter().any(|k| k.contains("ct_caller"))
            || !db.diagnostics(fid).is_empty()
            || SlimeDb::check_once(path, &ct_div0, TargetKind::Native, Edition::V05).is_empty(),
        "editing transitive comptime callee must invalidate ct_caller: {rep:?}"
    );
    assert_matches_cold("ct_div0", &db, fid, path, &ct_div0, TargetKind::Native, Edition::V05);

    // Recover back to clean.
    db.set_file(path, ct_ok);
    assert_matches_cold("ct_recover", &db, fid, path, ct_ok, TargetKind::Native, Edition::V05);

    // 2. embed() asset changes on disk while source text stays byte-identical (relative path).
    let rel_dir = PathBuf::from(format!("target/v05-rev-embed-{}", std::process::id()));
    fs::create_dir_all(&rel_dir).expect("mkdir rel embed dir");
    let asset = rel_dir.join("data.bin");
    let src_path = rel_dir.join("app.slime");
    fs::write(&asset, b"hello").expect("write asset");
    let rel_asset = asset.to_string_lossy().replace('\\', "/");
    let src = format!("pub fn get_bytes() -> u8 {{ let b = embed(\"{rel_asset}\")\n b[0usize] }}\n");
    fs::write(&src_path, &src).expect("write src");

    let mut dbe = SlimeDb::new();
    let pstr = src_path.to_string_lossy().into_owned();
    let fide = dbe.set_file(&pstr, &src).file;
    assert_eq!(dbe.diagnostics(fide), vec![], "embed init diagnostics");
    let rep0 = dbe.set_file(&pstr, &src);
    assert!(rep0.cache_hit, "unchanged asset should hit cache: {rep0:?}");
    assert_matches_cold("embed_init", &dbe, fide, &pstr, &src, TargetKind::Native, Edition::V05);

    fs::write(&asset, b"world!").expect("mutate asset");
    let rep1 = dbe.set_file(&pstr, &src);
    assert!(!rep1.cache_hit, "mutated asset must invalidate cache even with identical source");
    assert_matches_cold("embed_mutated", &dbe, fide, &pstr, &src, TargetKind::Native, Edition::V05);

    fs::remove_file(&asset).expect("remove asset");
    let rep2 = dbe.set_file(&pstr, &src);
    assert!(!rep2.cache_hit, "deleted asset must invalidate cache");
    assert_matches_cold("embed_deleted", &dbe, fide, &pstr, &src, TargetKind::Native, Edition::V05);

    fs::write(&asset, b"restored").expect("restore asset");
    dbe.set_file(&pstr, &src);
    assert_matches_cold("embed_restored", &dbe, fide, &pstr, &src, TargetKind::Native, Edition::V05);

    let _ = fs::remove_dir_all(&rel_dir);
}

#[test]
fn adv_parallel_load_workspace_determinism_and_diamond() {
    let dir = temp_dir("ws-det");
    let write_pkg = |name: &str, deps: &str, src: &str| {
        let p = dir.join(name);
        fs::create_dir_all(p.join("src")).expect("mkdir");
        fs::write(
            p.join("slime.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n{deps}"),
        )
        .expect("toml");
        fs::write(p.join("src/lib.slime"), src).expect("lib");
        p
    };

    let core_src = concat!(
        "pub struct Item { pub id: i32, pub weight: i32 }\n",
        "pub enum Kind { A, B(i32) }\n",
        "pub fn core_val(x: i32) -> i32 { x + 1 }\n",
        "pub fn core_other(x: i32) -> i32 { x + 2 }\n",
        "fn core_priv(x: i32) -> i32 { x * 3 }\n",
    );
    let _p_core = write_pkg("core", "", core_src);
    let _p_left = write_pkg(
        "left",
        "[dependencies]\ncore = { path = \"../core\" }\n",
        "use core.{Item, core_val};\npub fn left_id(it: Item) -> i32 { core_val(it.id) }\n",
    );
    let _p_right = write_pkg(
        "right",
        "[dependencies]\ncore = { path = \"../core\" }\n",
        "use core.{Kind, core_other};\npub fn right_k(k: Kind) -> i32 { match k { Kind.A => 0, Kind.B(v) => core_other(v) } }\n",
    );
    let _p_app = write_pkg(
        "app",
        "[dependencies]\nleft = { path = \"../left\" }\nright = { path = \"../right\" }\ncore = { path = \"../core\" }\n",
        "use left.{left_id};\nuse right.{right_k};\nuse core.{Item, Kind};\npub fn run_app(it: Item, k: Kind) -> i32 { left_id(it) + right_k(k) }\n",
    );
    // Include an independent leaf package with an intentional check diagnostic + a glob importer.
    let _p_glob = write_pkg(
        "glob_user",
        "[dependencies]\ncore = { path = \"../core\" }\n",
        "use core.*;\npub fn g_fn(x: i32) -> i32 { core_val(x) }\n",
    );
    fs::write(
        dir.join("slime.toml"),
        "[workspace]\nmembers = [\"core\", \"left\", \"right\", \"app\", \"glob_user\"]\n",
    )
    .expect("ws toml");

    let snapshot = |workers: usize| {
        let mut db = SlimeDb::new();
        db.set_worker_count(workers);
        let loaded = db.load_workspace(&dir, TargetKind::Native).expect("load ws");
        let ws = db.workspace().expect("ws state");
        let hashes: Vec<_> = ws
            .packages
            .iter()
            .map(|(n, p)| (n.clone(), p.pub_iface_hash, p.body_hash, p.pub_projections.clone()))
            .collect();
        let diags: Vec<_> = db
            .workspace_diagnostics()
            .into_iter()
            .map(|pd| (pd.package, pd.file, normalize_diags(&pd.diagnostics)))
            .collect();
        let fids: Vec<_> = ws
            .packages
            .keys()
            .map(|n| {
                let p = ws.packages[n].entry_file.canonicalize().expect("canon");
                (n.clone(), db.file_id(&p.to_string_lossy()))
            })
            .collect();
        (loaded, fids, hashes, diags)
    };

    let base = snapshot(1);
    for workers in [2usize, 4, 8, 16] {
        let got = snapshot(workers);
        assert_eq!(got, base, "workspace output differs at workers={workers}");
    }

    // Overlay propagation: private body edit reuses all dependents; public edit invalidates only affected.
    let mut db = SlimeDb::new();
    db.set_worker_count(4);
    db.load_workspace(&dir, TargetKind::Native).expect("load ws");
    let core_path = dir.join("core/src/lib.slime");

    let r_priv = db.update_overlay(&core_path, core_src.replace("x * 3", "x * 7 + 1"));
    assert!(!r_priv.pub_iface_changed, "private body edit must not change pub iface");
    assert!(
        r_priv.invalidated_dependents.is_empty(),
        "private body edit must not invalidate dependents: {:?}",
        r_priv.invalidated_dependents
    );

    let r_other = db.update_overlay(
        &core_path,
        core_src.replace("core_other(x: i32)", "core_other(x: i32, y: i32)"),
    );
    assert!(r_other.pub_iface_changed);
    let inv: BTreeSet<_> = r_other.invalidated_dependents.iter().map(String::as_str).collect();
    assert!(inv.contains("right"), "expected right invalidated, got {inv:?}");
    assert!(!inv.contains("left"), "unrelated package left should be reused: {inv:?}");

    // Adding a new public symbol in core must invalidate glob importer `glob_user` (potential shadowing/collision).
    let r_glob = db.update_overlay(
        &core_path,
        format!("{core_src}pub fn g_fn(x: i32) -> i32 {{ x }}\n"),
    );
    assert!(r_glob.pub_iface_changed);
    let inv_glob: BTreeSet<_> = r_glob.invalidated_dependents.iter().map(String::as_str).collect();
    assert!(inv_glob.contains("glob_user"), "adding colliding pub fn must invalidate glob_user: {inv_glob:?}");

    // Revert overlay restores baseline cleanly.
    let r_rev = db.revert_overlay(&core_path).expect("revert");
    assert!(r_rev.pub_iface_changed);

    // Reloading workspace with an active unsaved overlay preserves it.
    db.update_overlay(&core_path, core_src.replace("x + 1", "x + 99"));
    db.load_workspace(&dir, TargetKind::Native).expect("reload ws");
    let core_fid = db
        .file_id(&core_path.canonicalize().expect("canon").to_string_lossy())
        .expect("core fid");
    assert!(
        db.source(core_fid).expect("src").contains("x + 99"),
        "reload_workspace must preserve active unsaved overlay"
    );

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn adv_gpu_lower_error_not_skipped_by_check_sigs_fast_path() {
    // Reproduces V05 `db.rs:1460` + `db.rs:1856`: when `old.verified` is `None` (because
    // `lower_to_gpu` failed with `E_GPU_VALIDATION` on `kern`) while `old.check_sigs` is `Some`,
    // editing `helper` enters `can_try_owned`, skips `lower_to_gpu` (`had_verified == false`),
    // and keeps stale `E_GPU_VALIDATION` instead of reporting cold check's `E0529`.
    let gpu_init = concat!(
        "fn helper(x: f32) -> f32 { x + 1.0 }\n",
        "@gpu(compute)\n",
        "fn kern(x: f32) { let _v = helper(x); }\n",
    );
    let gpu_bad = gpu_init.replace("x + 1.0", "let s = \"nope\"; x + 1.0");
    let mut db = SlimeDb::new();
    let fid = db.set_file("gpu_stale.slime", gpu_init).file;
    assert_matches_cold("gpu_init", &db, fid, "gpu_stale.slime", gpu_init, TargetKind::Native, Edition::V05);
    db.set_file("gpu_stale.slime", &gpu_bad);
    assert_matches_cold("gpu_bad_after_gpu_err", &db, fid, "gpu_stale.slime", &gpu_bad, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_constant_scopes_trivia_partial_mutation_atomicity() {
    // Reproduces Fast path 1d calling `old.index.shift_spans_from` (mutating `old.index` in place!)
    // immediately before `shift_hir_spans_from` returns `false` because `!hir.constant_scopes.is_empty()`.
    let path = "adv_const_trivia.slime";
    let base = concat!(
        "pub const N: i32 = 3;\n",
        "pub fn alpha(x: i32) -> i32 { x + N }\n",
        "pub fn beta(y: i32) -> i32 { alpha(y) + 1 }\n",
        "pub fn gamma() -> i32 { missing_const_err }\n",
    );
    let mut db = SlimeDb::new();
    let fid = db.set_file_with_edition(path, base, TargetKind::Native, Edition::V05).file;
    assert_matches_cold("const_base", &db, fid, path, base, TargetKind::Native, Edition::V05);

    // Prepend variable-length comment -> triggers Fast path 1d with byte_delta > 0.
    let grown = format!("// variable length comment 0123456789abcdef\n{base}");
    db.set_file_with_edition(path, &grown, TargetKind::Native, Edition::V05);
    assert_matches_cold("const_grown", &db, fid, path, &grown, TargetKind::Native, Edition::V05);

    // Shrink comment -> byte_delta < 0.
    let shrunk = format!("// x\n{base}");
    db.set_file_with_edition(path, &shrunk, TargetKind::Native, Edition::V05);
    assert_matches_cold("const_shrunk", &db, fid, path, &shrunk, TargetKind::Native, Edition::V05);

    // Same test on a CLEAN const file (no errors) so `old.index` + `old.hir` go through `restore_same_bindings` / `refresh`!
    let clean_base = concat!(
        "pub const N: i32 = 3;\n",
        "pub fn alpha(x: i32) -> i32 { x + N }\n",
        "pub fn beta(y: i32) -> i32 { alpha(y) + 1 }\n",
    );
    let mut db2 = SlimeDb::new();
    let fid2 = db2.set_file_with_edition(path, clean_base, TargetKind::Native, Edition::V05).file;
    let clean_grown = format!("// long prepended comment +++++++++++++++++++\n{clean_base}");
    db2.set_file_with_edition(path, &clean_grown, TargetKind::Native, Edition::V05);
    assert_matches_cold("clean_const_grown", &db2, fid2, path, &clean_grown, TargetKind::Native, Edition::V05);
    // Inspect every byte offset across `alpha` and `beta` references!
    let mut cold = SlimeDb::new();
    let cfid = cold.set_file_with_edition(path, &clean_grown, TargetKind::Native, Edition::V05).file;
    let alpha_def = clean_grown.find("alpha(y)").expect("call") as u32;
    assert_eq!(
        db2.goto_definition(fid2, alpha_def),
        cold.goto_definition(cfid, alpha_def),
        "goto_definition corrupted after const trivia shift fallback"
    );
    assert_eq!(
        db2.hover(fid2, alpha_def),
        cold.hover(cfid, alpha_def),
        "hover corrupted after const trivia shift fallback"
    );
}

#[test]
fn adv_saved_untouched_diags_clean_to_err_and_shift() {
    let path = "adv_clean_to_err.slime";
    let base = make_pure_module(
        "pub fn a_fn(x: i32) -> i32 { x + 1 }",
        "pub fn b_fn(x: i32) -> i32 { missing_b }",
        "pub fn c_fn(x: i32) -> i32 { x + 3 }",
        20,
    );
    let mut db = SlimeDb::new();
    let fid = db.set_file_with_edition(path, &base, TargetKind::Native, Edition::V05).file;
    assert_matches_cold("c2e_base", &db, fid, path, &base, TargetKind::Native, Edition::V05);

    // Edit clean a_fn -> new error (hir_delta != 0) while b_fn stays broken.
    let e1 = base.replace("x + 1", "let z = missing_a; z + 1");
    db.set_file_with_edition(path, &e1, TargetKind::Native, Edition::V05);
    assert_matches_cold("c2e_a_err_grow", &db, fid, path, &e1, TargetKind::Native, Edition::V05);

    // Fix a_fn (back to clean, hir_delta != 0) while b_fn stays broken.
    db.set_file_with_edition(path, &base, TargetKind::Native, Edition::V05);
    assert_matches_cold("c2e_a_fix", &db, fid, path, &base, TargetKind::Native, Edition::V05);

    // Edit clean a_fn (same hir_delta, growing bytes) shifting b_fn's span while b_fn stays broken.
    let e2 = base.replace("x + 1", "x + 1000000");
    db.set_file_with_edition(path, &e2, TargetKind::Native, Edition::V05);
    assert_matches_cold("c2e_a_shift_bytes", &db, fid, path, &e2, TargetKind::Native, Edition::V05);

    // Edit clean c_fn (after b_fn) to have a type error, then fix c_fn, while b_fn stays broken.
    let e3 = e2.replace("x + 3", "true");
    db.set_file_with_edition(path, &e3, TargetKind::Native, Edition::V05);
    assert_matches_cold("c2e_c_type_err", &db, fid, path, &e3, TargetKind::Native, Edition::V05);
    db.set_file_with_edition(path, &e2, TargetKind::Native, Edition::V05);
    assert_matches_cold("c2e_c_fix", &db, fid, path, &e2, TargetKind::Native, Edition::V05);
}

#[test]
fn adv_mini_check_callee_stub_and_set_file_for_watch_parity() {
    let path = "adv_mini_callee.slime";
    let mut base = String::new();
    for i in 0..18usize {
        base.push_str(&format!("pub fn h_{i}(a: i32, b: i32) -> i32 {{ a + b + {i} }}\n"));
    }
    base.push_str("pub fn caller_two(x: i32) -> i32 { h_0(x, 1) + h_1(x, 2) }\n");
    base.push_str("pub fn caller_many(x: i32) -> i32 {\n");
    base.push_str("    h_0(x,0)+h_1(x,0)+h_2(x,0)+h_3(x,0)+h_4(x,0)+h_5(x,0)+h_6(x,0)+h_7(x,0)+h_8(x,0)+h_9(x,0)+h_10(x,0)+h_11(x,0)+h_12(x,0)+h_13(x,0)+h_14(x,0)+h_15(x,0)+h_16(x,0)+h_17(x,0)\n");
    base.push_str("}\n");

    let mut db = SlimeDb::new();
    let fid = db.set_file_with_edition(path, &base, TargetKind::Native, Edition::V05).file;
    assert_matches_cold("mc_base", &db, fid, path, &base, TargetKind::Native, Edition::V05);

    // Same hir_delta edit hitting 2-callee stub path.
    let e1 = base.replace("h_0(x, 1) + h_1(x, 2)", "h_0(x, 3) + h_1(x, 4)");
    let r1 = db.set_file_for_watch(path, &e1, TargetKind::Native, Edition::V05);
    assert!(r1.reused_defs.is_empty(), "set_file_for_watch should omit reused_defs clone");
    assert_matches_cold("mc_two_callees", &db, fid, path, &e1, TargetKind::Native, Edition::V05);

    // Named args / wrong arg type / wrong arg count must all fall back and match cold.
    let e2 = e1.replace("h_0(x, 3) + h_1(x, 4)", "h_0(x, true) + h_1(x, 4)");
    db.set_file_for_watch(path, &e2, TargetKind::Native, Edition::V05);
    assert_matches_cold("mc_bad_arg_type", &db, fid, path, &e2, TargetKind::Native, Edition::V05);

    let e3 = e1.replace("h_0(x, 3) + h_1(x, 4)", "h_0(x, 5) + h_1(x, 6)");
    db.set_file_with_edition(path, &e3, TargetKind::Native, Edition::V05);
    assert_matches_cold("mc_recover", &db, fid, path, &e3, TargetKind::Native, Edition::V05);

    // >16 callees exceeds cap -> must fall back cleanly and match cold.
    let e4 = e3.replace("h_17(x,0)", "h_17(x,9)");
    db.set_file_for_watch(path, &e4, TargetKind::Native, Edition::V05);
    assert_matches_cold("mc_over_16_callees", &db, fid, path, &e4, TargetKind::Native, Edition::V05);
}

#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn usize(&mut self, n: usize) -> usize {
        (self.next() as usize) % n
    }
}

#[test]
fn adv_seeded_differential_fuzz_pure_and_rich_modules() {
    // Part A: 200 random edits on a pure-fn module (hits mini_check, fast_pure, saved_untouched_diags,
    // variable-length trivia shift, error injection, recovery).
    let mut rng = Rng(0x5EED_0505_CAFE_BABE);
    let n = 40usize;
    let mut comments = vec![String::new(); n + 1];
    let mut bodies: Vec<String> = (0..n).map(|i| format!("x + {}", i + 1)).collect();
    let render_pure = |comments: &[String], bodies: &[String]| {
        let mut s = String::new();
        for (i, body) in bodies.iter().enumerate() {
            s.push_str(&comments[i]);
            s.push_str(&format!("pub fn f_{i}(x: i32) -> i32 {{ {body} }}\n"));
        }
        s.push_str(&comments[n]);
        s
    };

    let path = "fuzz_pure.slime";
    let mut db = SlimeDb::new();
    let init = render_pure(&comments, &bodies);
    let fid = db.set_file(path, &init).file;
    assert_matches_cold("pure_init", &db, fid, path, &init, TargetKind::Native, Edition::V05);

    for step in 0..200usize {
        match rng.usize(10) {
            0..=1 => {
                // Variable-length non-doc comment edit (incl. UTF-8).
                let slot = rng.usize(n + 1);
                comments[slot] = match rng.usize(4) {
                    0 => String::new(),
                    1 => "// a\n".to_owned(),
                    2 => format!("// step {step} café 😀 padding_{}\n", "z".repeat(rng.usize(24))),
                    _ => format!("// s{step}\r\n"),
                };
            }
            2..=4 => {
                // Same-hir_delta literal edit.
                let i = rng.usize(n);
                bodies[i] = format!("x + {}", rng.usize(999) + 1);
            }
            5..=6 => {
                // Growing/shrinking valid body (changes hir_delta).
                let i = rng.usize(n);
                bodies[i] = if rng.usize(2) == 0 {
                    format!("let t = x + {}; t * 2 + {}", rng.usize(10), rng.usize(10))
                } else {
                    format!("x + {}", rng.usize(9) + 1)
                };
            }
            7 => {
                // Inject undefined-ident check error (leaves other diags present!).
                let i = rng.usize(n);
                bodies[i] = format!("no_such_{}", rng.usize(5));
            }
            8 => {
                // Inject growing check error (type mismatch with let).
                let i = rng.usize(n);
                bodies[i] = "let bad: bool = x + 1; bad".to_owned();
            }
            _ => {
                // Repair a random function back to valid.
                let i = rng.usize(n);
                bodies[i] = format!("x + {}", rng.usize(9) + 1);
            }
        }
        let src = render_pure(&comments, &bodies);
        db.set_file(path, &src);
        assert_matches_cold(
            &format!("pure_step_{step}"),
            &db,
            fid,
            path,
            &src,
            TargetKind::Native,
            Edition::V05,
        );
    }

    // Part B: 200 random edits on a rich module (structs, enums, traits, impls, consts, generics,
    // comptime, tests, signature edits, field/variant edits, target switches).
    let rpath = "fuzz_rich.slime";
    let mut rcomments = vec![String::new(); 8];
    let mut rfield_z = false;
    let mut rvar_c = false;
    let mut rhelper_body = "x + 1".to_owned();
    let mut rconst_val = 3usize;
    let mut rparam_bool = false;
    let mut rtarget = TargetKind::Native;
    let render_rich = |rc: &[String], fz: bool, vc: bool, hb: &str, cv: usize, pb: bool| {
        let fz_s = if fz { ", pub z: i32" } else { "" };
        let vc_s = if vc { ", C" } else { "" };
        let (pt, pbod) = if pb { ("bool", "if b { 1 } else { 0 }") } else { ("i32", "b + 2") };
        format!(
            "{}pub const K: usize = {cv};\n\
             {}pub struct S {{ pub x: i32, pub y: i32{fz_s} }}\n\
             {}pub enum E {{ A, B(i32){vc_s} }}\n\
             {}pub fn helper(x: i32) -> i32 {{ {hb} }}\n\
             {}pub fn use_s(s: S) -> i32 {{ s.x }}\n\
             {}pub fn mk_s() -> S {{ S {{ x: 1, y: 2 }} }}\n\
             {}pub fn match_e(e: E) -> i32 {{ match e {{ E.A => 0, E.B(v) => helper(v) }} }}\n\
             pub fn typed_p(b: {pt}) -> i32 {{ {pbod} }}\n\
             pub fn call_typed() -> i32 {{ typed_p(5) }}\n\
             test \"t_helper\" {{ assert(helper(1) >= 0); }}\n{}",
            rc[0], rc[1], rc[2], rc[3], rc[4], rc[5], rc[6], rc[7]
        )
    };

    let mut rdb = SlimeDb::new();
    let rinit = render_rich(&rcomments, rfield_z, rvar_c, &rhelper_body, rconst_val, rparam_bool);
    let rfid = rdb.set_file_with_edition(rpath, &rinit, rtarget, Edition::V05).file;
    assert_matches_cold("rich_init", &rdb, rfid, rpath, &rinit, rtarget, Edition::V05);

    for step in 0..200usize {
        match rng.usize(8) {
            0 => {
                let slot = rng.usize(rcomments.len());
                rcomments[slot] = if rng.usize(2) == 0 {
                    String::new()
                } else {
                    format!("// rc {step} {}\n", "é".repeat(rng.usize(6)))
                };
            }
            1 => rfield_z = !rfield_z,
            2 => rvar_c = !rvar_c,
            3 => {
                rhelper_body = match rng.usize(4) {
                    0 => format!("x + {}", rng.usize(20)),
                    1 => "let w = x * 2; w + 3".to_owned(),
                    2 => "bad_ident".to_owned(),
                    _ => "x + 1".to_owned(),
                };
            }
            4 => rconst_val = rng.usize(8) + 1,
            5 => rparam_bool = !rparam_bool,
            6 => {
                rtarget = if rtarget == TargetKind::Native {
                    TargetKind::Web
                } else {
                    TargetKind::Native
                };
            }
            _ => {
                rhelper_body = "x + 1".to_owned();
                rfield_z = false;
                rvar_c = false;
                rparam_bool = false;
            }
        }
        let src = render_rich(&rcomments, rfield_z, rvar_c, &rhelper_body, rconst_val, rparam_bool);
        rdb.set_file_with_edition(rpath, &src, rtarget, Edition::V05);
        assert_matches_cold(
            &format!("rich_step_{step}"),
            &rdb,
            rfid,
            rpath,
            &src,
            rtarget,
            Edition::V05,
        );
    }
}
