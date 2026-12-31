//! Failing-first baseline controls for Y09 refactoring gaps.

use slime_db::SlimeDb;
use slime_diagnostics::{apply_non_overlapping_edits, Suggestion};

fn apply_plan(src: &str, plan: &slime_db::RenamePlan) -> String {
    let edits: Vec<Suggestion> = plan
        .edits
        .iter()
        .map(|e| Suggestion::safe("rename", e.span, e.new_text.clone()))
        .collect();
    let (out, accepted) = apply_non_overlapping_edits(src, &edits);
    assert_eq!(accepted.len(), edits.len(), "rename edits must not overlap");
    out
}

#[test]
fn passing_control_local_rename_succeeds() {
    let src = "fn add_one(val: i32) -> i32 {\n    val + 1\n}\n";
    let mut db = SlimeDb::new();
    let rep = db.set_file("ctrl.slime", src);
    let off = src.find("val").expect("offset") as u32;
    let plan = db.plan_rename(rep.file, off, "num").expect("local rename");
    let out = apply_plan(src, &plan);
    assert!(out.contains("fn add_one(num: i32) -> i32"), "got:\n{out}");
    assert!(out.contains("num + 1"), "got:\n{out}");
}

#[test]
fn baseline_gap_rename_preserves_and_updates_doc_links() {
    let src = concat!(
        "/// Helper returning double input.\n",
        "fn double_it(x: i32) -> i32 { x * 2 }\n",
        "/// Calls `double_it` to scale a value.\n",
        "pub fn main() -> i32 { double_it(21) }\n",
    );
    let mut db = SlimeDb::new();
    let rep = db.set_file("doclink.slime", src);
    let off = src.find("fn double_it").expect("decl") as u32 + 3;
    let plan = db.plan_rename(rep.file, off, "scale_two").expect("rename");
    let out = apply_plan(src, &plan);
    assert!(
        out.contains("/// Calls `scale_two` to scale a value."),
        "doc link was not updated:\n{out}"
    );
    assert!(out.contains("/// Helper returning double input."));
}

#[test]
fn baseline_gap_rename_struct_field_handles_shorthand() {
    let src = concat!(
        "struct Point { x: i32, y: i32 }\n",
        "fn make(x: i32, y: i32) -> Point {\n",
        "    Point { x, y }\n",
        "}\n",
        "pub fn main() -> i32 {\n",
        "    let p = make(3, 4)\n",
        "    p.x + p.y\n",
        "}\n",
    );
    let mut db = SlimeDb::new();
    let rep = db.set_file("field.slime", src);
    let off = src.find("x: i32, y").expect("field decl") as u32;
    let plan = db.plan_rename(rep.file, off, "px").expect("field rename");
    let out = apply_plan(src, &plan);
    assert!(out.contains("struct Point { px: i32, y: i32 }"), "got:\n{out}");
    assert!(out.contains("Point { px: x, y }"), "shorthand broke:\n{out}");
    assert!(out.contains("p.px + p.y"), "field read missed:\n{out}");
}

#[test]
fn baseline_gap_rename_enum_variant_updates_match_and_doc() {
    let src = concat!(
        "/// Mode states.\n",
        "enum Mode { Idle, Active(i32) }\n",
        "/// Handles `Mode.Active`.\n",
        "fn score(m: Mode) -> i32 {\n",
        "    match m {\n",
        "        Mode.Idle => 0,\n",
        "        Mode.Active(n) => n,\n",
        "    }\n",
        "}\n",
        "pub fn main() -> i32 { score(Mode.Active(7)) }\n",
    );
    let mut db = SlimeDb::new();
    let rep = db.set_file("enum_ren.slime", src);
    let off = src.find("Active(i32)").expect("variant decl") as u32;
    let plan = db.plan_rename(rep.file, off, "Running").expect("variant rename");
    let out = apply_plan(src, &plan);
    assert!(out.contains("Running(i32)"), "decl:\n{out}");
    assert!(out.contains("Mode.Running(n)"), "match:\n{out}");
    assert!(out.contains("Mode.Running(7)"), "ctor:\n{out}");
    assert!(out.contains("/// Handles `Mode.Running`."), "doc:\n{out}");
}
