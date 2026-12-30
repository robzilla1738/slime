//! Independent blind adversarial tests for L08 `SlimeDb` incremental invalidation,
//! target switching, and `@derive_fn` editor checks.

use slime_db::SlimeDb;
use slime_pkg::TargetKind;
use slime_syntax::Edition;

#[test]
fn adv_db_comptime_method_edit_invalidates_caller() {
    let mut db = SlimeDb::new();
    let src_v1 = r#"
@copy
struct Calc {}
impl Calc {
    fn factor(self) -> i32 {
        7i32
    }
}
pub fn computed() -> i32 {
    comptime {
        let c = Calc {}
        c.factor() * 2i32
    }
}
pub fn unrelated() -> i32 {
    99i32
}
"#;
    let src_v2 = src_v1.replace("7i32", "11i32");
    let r1 = db.set_file_for_target("untitled:adv_method.slime", src_v1, TargetKind::Native);
    assert!(
        !db.diagnostics_json(r1.file).contains("\"error\""),
        "v1 diagnostics: {}",
        db.diagnostics_json(r1.file)
    );
    let r2 = db.set_file_for_target("untitled:adv_method.slime", &src_v2, TargetKind::Native);
    assert!(
        r2.rechecked_defs.iter().any(|d| d == "fn:computed"),
        "editing method `Calc.factor` called inside `comptime {{ ... }}` must invalidate `fn:computed`, got {:?}",
        r2.rechecked_defs
    );
    assert!(
        !r2.rechecked_defs.iter().any(|d| d == "fn:unrelated"),
        "unrelated function must not be invalidated: {:?}",
        r2.rechecked_defs
    );
}

#[test]
fn adv_db_target_switch_refuses_w64_usize_on_web() {
    let mut db = SlimeDb::new();
    let src = "pub fn big() -> usize { 4294967296usize }\n";
    let r_nat = db.set_file_for_target("untitled:adv_width.slime", src, TargetKind::Native);
    assert!(
        !db.diagnostics_json(r_nat.file).contains("\"error\""),
        "Native (W64) must accept 2^32 usize: {}",
        db.diagnostics_json(r_nat.file)
    );
    let r_web = db.set_file_for_target("untitled:adv_width.slime", src, TargetKind::Web);
    assert!(
        db.diagnostics_json(r_web.file).contains("\"error\""),
        "Web (W32) MUST reject 2^32 usize after Native check (no target cache poisoning): {}",
        db.diagnostics_json(r_web.file)
    );
}

#[test]
fn adv_db_check_once_remaps_derive_bad_field() {
    let src = r#"derive fn bad_f(info: TypeInfo) -> Items {
    let mut out = items_new()
    let mut body = Vec.new()
    body.push(String.from("let v: i32 = s.bad"))
    let mut ps = Vec.new()
    ps.push(param("s", info.name.as_str()))
    out.items.push(item_fn("use_bad", true, ps, "i32", body, "bad"))
    out
}

@derive(bad_f)
struct Row {
    a: i32,
    b: i32,
    bad: String,
}
"#;
    let diags = SlimeDb::check_once("adv_derive.slime", src, TargetKind::Native, Edition::V05);
    assert!(!diags.is_empty(), "bad derived field must report error");
    let bad_line = src.lines().position(|l| l.contains("bad: String")).expect("review test") + 1;
    let got_line = {
        let off = diags[0].labels[0].span.start as usize;
        src[..off.min(src.len())].bytes().filter(|&b| b == b'\n').count() + 1
    };
    assert_eq!(got_line, bad_line, "expected blame on line {bad_line}, got {got_line}: {diags:?}");
}
