//! Incremental lowering must reconstruct positional constructors and retain all fields.
use slime_diagnostics::FileId;
use slime_hir::{lower_module_for_target, relower_module, ModuleId, PointerWidth};
use slime_syntax::{parse, reparse_module_range};

#[test]
fn tuple_fields_and_constructors_survive_body_edits() {
    let original = "struct Pair(pub i32, pub bool)\nfn sep() -> i32 { 1 }\nfn make() -> Pair { Pair(1, true) }\nfn after() -> i32 { make().0 }\n";
    let edited = original.replace("Pair(1, true)", "Pair(42, false)");
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = parse(FileId(0), original).module;
        let base = lower_module_for_target(ModuleId(0), &module, width);
        let edit = reparse_module_range(&mut module, original, &edited).expect("reparse body");
        let (actual, summary) =
            relower_module(base, &module, edit, width).expect("incremental HIR");
        assert!(summary.same_bindings);
        let cold = lower_module_for_target(ModuleId(0), &parse(FileId(0), &edited).module, width);
        let id = cold.symbols["Pair"];
        let fields = &actual.structs[&id].fields;
        assert_eq!(
            fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(),
            ["0", "1"]
        );
        assert_eq!(
            format!("{fields:?}"),
            format!("{:?}", cold.structs[&id].fields)
        );
        for (id, function) in cold.fns {
            assert_eq!(format!("{:?}", actual.fns[&id]), format!("{function:?}"));
        }
    }
}
