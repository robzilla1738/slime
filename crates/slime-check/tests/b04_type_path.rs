//! Named-type walks must detect both shallow and deep cycles and still inspect later fields.
use slime_check::{infer_fn_return_loans, resolve_hir_type};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;
use std::fmt::Write;

#[test]
fn deep_cycles_keep_linear_and_view_classification_independent() {
    for (depth, back) in [(1, 0), (4, 1), (5, 4), (14, 0), (14, 9)] {
        for leaf in ["i32", "Ticket", "str"] {
            let mut src = String::from("@linear\nstruct Ticket { id: i32 }\n");
            for i in 0..depth {
                writeln!(src, "struct N{i} {{ inner: N{} }}", i + 1).expect("field");
            }
            writeln!(
                src,
                "struct N{depth} {{ cycle: Vec<N{back}>, payload: {leaf} }}"
            )
            .expect("cycle");
            src.push_str("fn through(record: N0) -> N0 from record { record }");
            let parsed = parse(FileId(0), &src);
            assert!(!parsed.diagnostics.has_errors(), "{src}");
            let hir = lower_module(ModuleId(0), &parsed.module);
            assert!(!hir.diagnostics.has_errors(), "{src}");
            let f = hir
                .fns
                .values()
                .find(|f| f.name == "through")
                .expect("function");
            let ty = resolve_hir_type(&hir, f.ret.as_ref().expect("return type"));
            assert_eq!(ty.is_linear(&hir), leaf == "Ticket", "{src}");
            assert_eq!(
                infer_fn_return_loans(&hir, f).shared_mask,
                u64::from(leaf == "str"),
                "{src}"
            );
        }
    }
}
