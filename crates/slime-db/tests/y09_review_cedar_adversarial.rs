//! Blind adversarial review tests for Y09 semantic refactors (reviewer helium-cedar).
//! Written before reading `y09_proof_first.rs` or `y09_refactor_suite.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use slime_db::refactor::{
    apply_refactor_plan_checked, has_placeholder_trap_call, parse_max_control_nesting,
    FileChange, FileChangeKind, RefactorEdit, RefactorPlan,
};
use slime_db::SlimeDb;
use slime_diagnostics::{apply_non_overlapping_edits, FileId, Span, Suggestion};
use slime_syntax::Edition;

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(prefix: &str) -> PathBuf {
    let id = COUNTER.fetch_add(1, Ordering::Relaxed);
    let p = std::env::temp_dir().join(format!("cedar-y09-{prefix}-{}-{id}", std::process::id()));
    let _ = fs::remove_dir_all(&p);
    fs::create_dir_all(&p).expect("create temp dir");
    p
}

fn db_with_file(path: &str, src: &str) -> (SlimeDb, FileId) {
    let mut db = SlimeDb::new();
    let rep = db.set_file(path, src.to_owned());
    (db, rep.file)
}

fn apply_rename_text(src: &str, plan: &slime_db::RenamePlan) -> String {
    let suggs: Vec<Suggestion> = plan
        .edits
        .iter()
        .map(|e| Suggestion::safe("rename", e.span, e.new_text.clone()))
        .collect();
    let (out, accepted) = apply_non_overlapping_edits(src, &suggs);
    assert_eq!(accepted.len(), suggs.len(), "rename emitted overlapping/oob edits");
    out
}

fn apply_refactor_text(src: &str, plan: &RefactorPlan) -> String {
    let suggs: Vec<Suggestion> = plan
        .edits
        .iter()
        .map(|e| Suggestion::safe("refactor", e.span, e.new_text.clone()))
        .collect();
    let (out, accepted) = apply_non_overlapping_edits(src, &suggs);
    assert_eq!(accepted.len(), suggs.len(), "refactor emitted overlapping/oob edits");
    out
}

#[test]
fn rename_rejects_keywords_same_scope_collision_and_inner_shadow_capture() {
    let src = "\
fn sample(a: i32, b: i32) -> i32 {
    let outer = a + b
    let kept = {
        let inner = 99
        outer + inner
    }
    kept
}
";
    let (db, fid) = db_with_file("shadow.slime", src);
    let outer_off = src.find("outer").expect("outer") as u32;

    assert!(db.plan_rename(fid, outer_off, "let").is_err(), "keyword must be rejected");
    assert!(db.plan_rename(fid, outer_off, "return").is_err(), "keyword must be rejected");
    assert!(db.plan_rename(fid, outer_off, "kept").is_err(), "same-scope collision must be rejected");
    assert!(db.plan_rename(fid, outer_off, "a").is_err(), "param collision must be rejected");
    assert!(
        db.plan_rename(fid, outer_off, "inner").is_err(),
        "renaming `outer` to `inner` would be captured by `let inner = 99` inside the block"
    );

    // Control: fresh name succeeds cleanly and re-checks.
    let plan = db.plan_rename(fid, outer_off, "sum_ab").expect("fresh rename");
    let renamed = apply_rename_text(src, &plan);
    assert!(renamed.contains("let sum_ab = a + b"));
    assert!(renamed.contains("sum_ab + inner"));
    let (_, fid2) = db_with_file("shadow2.slime", &renamed);
    assert!(renamed.contains("let inner = 99"));
    let _ = fid2;
}

#[test]
fn struct_field_rename_handles_shorthand_preserves_comments_strings_and_rejects_collision() {
    let src = "\
/// Pair holds `Pair.x` and `Pair.y`.
@copy
struct Pair {
    x: i32,
    y: i32,
}

// plain comment mentioning x should stay unchanged
fn use_pair(x: i32) -> i32 {
    let label = \"x\"
    let p = Pair { x, y: 2 }
    let v = match p {
        Pair { x, y } => x + y,
    }
    if label == \"x\" { v + p.x } else { 0 }
}
";
    let (db, fid) = db_with_file("pair.slime", src);
    assert!(
        db.plan_rename_field(fid, "Pair", "x", "y").is_err(),
        "renaming field `x` to existing field `y` must fail"
    );
    let plan = db
        .plan_rename_field(fid, "Pair", "x", "left")
        .expect("rename field x -> left");
    let out = apply_refactor_text(src, &plan);

    assert!(out.contains("/// Pair holds `Pair.left` and `Pair.y`."), "doc link not updated:\n{out}");
    assert!(
        out.contains("// plain comment mentioning x should stay unchanged"),
        "plain comment corrupted:\n{out}"
    );
    assert!(out.contains("let label = \"x\""), "string literal corrupted:\n{out}");
    assert!(out.contains("Pair { left: x, y: 2 }"), "shorthand literal broken:\n{out}");
    assert!(out.contains("Pair { left: x, y }"), "shorthand pattern broken:\n{out}");
    assert!(out.contains("p.left"), "field access not renamed:\n{out}");
    assert!(out.contains("left: i32"), "decl not renamed:\n{out}");

    let (db2, fid2) = db_with_file("pair2.slime", &out);
    assert_eq!(db2.diagnostics(fid2).len(), 0, "renamed code has diags: {:?}", db2.diagnostics(fid2));
}

#[test]
fn enum_variant_rename_rejects_collision_and_preserves_plain_comment_and_strings() {
    let src = "\
/// Mode can be `Mode.Fast` or `Mode.Slow`.
enum Mode {
    Fast,
    Slow,
}

// plain comment mentioning Fast stays
fn score(m: Mode) -> i32 {
    let name = \"Fast\"
    match m {
        Mode.Fast => if name == \"Fast\" { 10 } else { 0 },
        Mode.Slow => 1,
    }
}
";
    let (db, fid) = db_with_file("mode.slime", src);
    assert!(
        db.plan_rename_enum_variant(fid, "Mode", "Fast", "Slow").is_err(),
        "colliding variant name must fail"
    );
    let plan = db
        .plan_rename_enum_variant(fid, "Mode", "Fast", "Turbo")
        .expect("rename variant Fast -> Turbo");
    let out = apply_refactor_text(src, &plan);
    assert!(out.contains("/// Mode can be `Mode.Turbo` or `Mode.Slow`."), "doc link not updated:\n{out}");
    assert!(out.contains("// plain comment mentioning Fast stays"), "plain comment corrupted:\n{out}");
    assert!(out.contains("let name = \"Fast\""), "string literal corrupted:\n{out}");
    assert!(out.contains("Mode.Turbo"), "variant arm not updated:\n{out}");

    let (db2, fid2) = db_with_file("mode2.slime", &out);
    assert_eq!(db2.diagnostics(fid2).len(), 0, "renamed enum has diags: {:?}", db2.diagnostics(fid2));
}

#[test]
fn inline_local_preserves_precedence_and_refuses_stale_mutated_binding() {
    let prec_src = "\
fn f(a: i32, b: i32) -> i32 {
    let t = a + b
    t * 2
}
";
    let (db, fid) = db_with_file("prec.slime", prec_src);
    let t_off = prec_src.find("let t").expect("let t") as u32 + 4;
    let plan = db.plan_inline(fid, t_off, true).expect("inline t");
    let out = apply_refactor_text(prec_src, &plan);
    assert!(out.contains("(a + b) * 2"), "inline lost precedence parens:\n{out}");

    let stale_src = "\
fn g() -> i32 {
    let mut v = 1
    let t = v + 1
    v = 10
    t
}
";
    let (db_s, fid_s) = db_with_file("stale_inline.slime", stale_src);
    let ts_off = stale_src.find("let t").expect("let t") as u32 + 4;
    if let Ok(plan_s) = db_s.plan_inline(fid_s, ts_off, true) {
        let out_s = apply_refactor_text(stale_src, &plan_s);
        assert!(
            !out_s.contains("v = 10\n    v + 1") && !out_s.contains("v = 10\n    (v + 1)"),
            "inlining `t = v + 1` past `v = 10` silently changed result from 2 to 11:\n{out_s}"
        );
    }

    let mut_src = "\
fn h() -> i32 {
    let mut t = 1
    t = 2
    t + t
}
";
    let (db_m, fid_m) = db_with_file("mut_inline.slime", mut_src);
    let tm_off = mut_src.find("let mut t").expect("let mut t") as u32 + 8;
    assert!(
        db_m.plan_inline(fid_m, tm_off, true).is_err(),
        "inlining reassigned local `t` must be refused"
    );
}

#[test]
fn apply_refactor_plan_checked_rejects_stale_disk_expected_sha_and_existing_create() {
    let dir = temp_dir("apply");
    let pa = dir.join("a.slime");
    let pb = dir.join("b.slime");
    let p_exist = dir.join("exist.slime");
    let src_a = "fn a() -> i32 { 1 }\n";
    let src_b = "fn b() -> i32 { 2 }\n";
    let src_e = "fn keep() -> i32 { 9 }\n";
    fs::write(&pa, src_a).expect("write a");
    fs::write(&pb, src_b).expect("write b");
    fs::write(&p_exist, src_e).expect("write exist");

    let sa = pa.to_string_lossy().to_string();
    let sb = pb.to_string_lossy().to_string();
    let se = p_exist.to_string_lossy().to_string();
    let mut hashes = BTreeMap::new();
    hashes.insert(sa.clone(), slime_pkg::sha256_hex(src_a.as_bytes()));
    hashes.insert(sb.clone(), slime_pkg::sha256_hex(src_b.as_bytes()));

    let plan = RefactorPlan {
        kind: "test".into(),
        summary: "two-file".into(),
        edits: vec![
            RefactorEdit {
                file: FileId(0),
                path: sa.clone(),
                span: Span::new(FileId(0), 16, 17),
                expected_old_text: "1".into(),
                new_text: "10".into(),
            },
            RefactorEdit {
                file: FileId(1),
                path: sb.clone(),
                span: Span::new(FileId(0), 16, 17),
                expected_old_text: "2".into(),
                new_text: "20".into(),
            },
        ],
        file_changes: Vec::new(),
        file_sha256: hashes.clone(),
        impacted_files: vec![sa.clone(), sb.clone()],
        impacted_packages: Vec::new(),
        untouched_packages: Vec::new(),
        preserved_build_identities: BTreeMap::new(),
        preview_diff: String::new(),
    };

    // Wrong expected_sha256 leaves both files untouched.
    let mut bad_exp = hashes.clone();
    bad_exp.insert(sa.clone(), "0".repeat(64));
    assert!(apply_refactor_plan_checked(&plan, Some(&bad_exp)).is_err());
    assert_eq!(fs::read_to_string(&pa).expect("read a"), src_a);
    assert_eq!(fs::read_to_string(&pb).expect("read b"), src_b);

    // Create over existing file refuses and leaves all three files untouched.
    let mut overwrite_plan = plan.clone();
    overwrite_plan.file_changes.push(FileChange {
        path: se.clone(),
        kind: FileChangeKind::Create,
        content: "fn clobbered() -> i32 { 0 }\n".into(),
    });
    assert!(apply_refactor_plan_checked(&overwrite_plan, Some(&hashes)).is_err());
    assert_eq!(fs::read_to_string(&pa).expect("read a"), src_a);
    assert_eq!(fs::read_to_string(&pb).expect("read b"), src_b);
    assert_eq!(fs::read_to_string(&p_exist).expect("read exist"), src_e);

    // External edit to file B before apply refuses and leaves file A untouched.
    fs::write(&pb, "fn b() -> i32 { 99 }\n").expect("write external b");
    assert!(apply_refactor_plan_checked(&plan, Some(&hashes)).is_err());
    assert_eq!(fs::read_to_string(&pa).expect("read a"), src_a);
    assert_eq!(fs::read_to_string(&pb).expect("read b"), "fn b() -> i32 { 99 }\n");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn lint_fact_helpers_ignore_strings_and_comments() {
    let clean = r#"
fn safe_fn() -> str {
    // todo() panic("boom")
    let s = "todo() panic(\"not a trap\")"
    s
}
"#;
    assert!(!has_placeholder_trap_call(clean, Edition::V05), "string/comment falsely flagged as placeholder trap");
    let real = "fn stub() { panic(\"boom\") }\n";
    assert!(has_placeholder_trap_call(real, Edition::V05), "real panic call missed");
    assert_eq!(parse_max_control_nesting(clean, Edition::V05), 0);
}
