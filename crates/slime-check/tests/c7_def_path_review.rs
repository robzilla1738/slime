//! Sibling instantiations must see their own payload, even after the
//! first branch reaches a cycle beyond the inline definition path.
use slime_check::{infer_fn_return_loans, resolve_hir_type};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_syntax::parse;

#[test]
fn enum_siblings_classify_each_generic_payload_after_cycle_exit() {
    for (leaf, linear, shared, mutable) in [
        ("i32", false, 0, 0),
        ("Ticket", true, 0, 0),
        ("str", false, 2, 0),
        ("mut i32", false, 0, 2),
    ] {
        for root in ["Choice", "Envelope"] {
            let src = format!(
                "@linear\nstruct Ticket {{ id: i32 }}
                struct Payload<T> {{ cycle: Vec<Choice>, item: T }}
                enum Choice {{ None, Number(Payload<i32>), Item {{ value: Payload<{leaf}> }} }}
                enum Pair {{ Left(Choice), Right(Choice) }}
                struct Inner {{ pair: Pair }}
                enum Outer {{ Last {{ inner: Inner }} }}
                struct Envelope {{ outer: Outer }}
                fn project(index: i32, mut src: {root}) -> {root} from src {{ src }}"
            );
            let parsed = parse(FileId(0), &src);
            assert!(
                !parsed.diagnostics.has_errors(),
                "{src}: {:?}",
                parsed.diagnostics
            );
            let hir = lower_module(ModuleId(0), &parsed.module);
            assert!(
                !hir.diagnostics.has_errors(),
                "{src}: {:?}",
                hir.diagnostics
            );
            let f = hir
                .fns
                .values()
                .find(|f| f.name == "project")
                .expect("project");
            let ty = resolve_hir_type(&hir, f.ret.as_ref().expect("project result"));
            let loans = infer_fn_return_loans(&hir, f);
            assert_eq!(ty.is_linear(&hir), linear, "{src}");
            assert_eq!(
                (loans.shared_mask, loans.mut_mask),
                (shared, mutable),
                "{src}"
            );
        }
    }
}
