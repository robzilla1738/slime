//! An incomplete call before a test can consume that test during error recovery.
use slime_db::SlimeDb;

#[test]
fn deleting_call_suffix_and_repairing_it_agrees_with_a_clean_check() {
    let before = "struct S { a: u32 }\nimpl S { fn inc(mut self) { self.a += 1u32 } }\n\
                  pub fn f(i: u32) -> u32 { let mut s = S { a: i }\n s.inc()\n s.a }\n\
                  test \"v\" { assert f(3u32) == 4u32 }\n";
    let broken = before.replace("inc()\n s.a", "inc(\n");
    let mut warm = SlimeDb::new();
    for src in [before, broken.as_str(), before] {
        let mut cold = SlimeDb::new();
        let id = warm.set_file("case.slime", src).file;
        let other = cold.set_file("case.slime", src).file;
        assert_eq!(warm.diagnostics_json(id), cold.diagnostics_json(other));
        let pos = src.rfind("f(").expect("tail call") as u32;
        assert_eq!(
            warm.goto_definition(id, pos),
            cold.goto_definition(other, pos)
        );
        assert_eq!(warm.hover(id, pos), cold.hover(other, pos));
    }
}
