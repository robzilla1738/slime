//! Independent review of code and navigation after growing and shrinking trivia.

use slime_db::SlimeDb;
use slime_diagnostics::FileId;
use slime_hir::{lower_module, relower_module, ModuleId, PointerWidth};
use slime_mir::{Rvalue, Statement};
use slime_syntax::{parse, reparse_module_range};

fn source(gap: &str) -> String {
    format!("fn answer() -> i32 {{ 42 }}\n{gap}fn main() -> i32 {{ dbg(answer()) }}\n")
}

#[test]
fn round_trip_gap_preserves_ids_and_relocates_the_debug_label() {
    let mut prior = source("");
    let mut ast = parse(FileId(0), &prior).module;
    let mut hir = lower_module(ModuleId(0), &ast);
    let mut db = SlimeDb::new();
    let file = db.set_file("gap.slime", &prior).file;
    for gap in ["// café ☕\n\n", "// α\n", ""] {
        let next = source(gap);
        let edit = reparse_module_range(&mut ast, &prior, &next).expect("gap edit");
        assert_eq!(edit.old_items, 1..1);
        let (updated, summary) =
            relower_module(hir, &ast, edit, PointerWidth::W64).expect("reuse HIR");
        let fresh = lower_module(ModuleId(0), &parse(FileId(0), &next).module);
        assert_eq!(summary.suffix_first_item, 1);
        assert_eq!(summary.unchanged_ranges.len(), 2);
        for (id, before, after) in summary.unchanged_ranges {
            assert_eq!(before, after);
            assert_eq!(updated.fns[&id].span, fresh.fns[&id].span);
        }
        assert_eq!(db.set_file("gap.slime", &next).file, file);
        let offset = next.rfind("answer()").expect("call site");
        let label = format!("dbg@{offset}: ");
        let mir = db.verified_mir(file).expect("valid program");
        assert!(
            mir.functions
                .iter()
                .flat_map(|f| &f.blocks)
                .flat_map(|b| &b.stmts)
                .any(
                    |s| matches!(s, Statement::Assign { rvalue: Rvalue::StaticBytes(bytes), .. }
                if bytes == label.as_bytes())
                ),
            "missing {label}"
        );
        let mut cold = SlimeDb::new();
        let cold_file = cold.set_file("gap.slime", &next).file;
        let loc = db
            .goto_definition(file, offset as u32)
            .expect("answer definition");
        assert_eq!(Some(loc), cold.goto_definition(cold_file, offset as u32));
        prior = next;
        hir = updated;
    }
}
