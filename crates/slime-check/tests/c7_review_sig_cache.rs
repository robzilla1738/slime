//! A failed same-bindings recheck must leave generic signatures usable.
use slime_check::{
    build_sig_cache, check_module, check_module_same_bindings_owned, OwnedCheckOutcome,
};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, HirModule, ModuleId};

fn module(ty: &str, actual: &str) -> HirModule {
    let source = format!(
        r#"
fn identity<T>(x:T)->T {{ x }}
fn flag(x:bool)->bool {{ identity(identity(x)) }}
fn number(x:i32)->i32 {{ identity(identity(x)) }}
fn edit(x:{ty})->{ty} {{ identity(identity({actual})) }}
"#
    );
    let syntax = slime_syntax::parse(FileId(0), &source);
    assert!(!syntax.diagnostics.has_errors(), "{:?}", syntax.diagnostics);
    let hir = lower_module(ModuleId(0), &syntax.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    hir
}

#[test]
fn generic_errors_recovery_and_changed_signature_match_cold_check() {
    let first = module("i32", "x");
    let mut previous = check_module(&first);
    assert!(!previous.diagnostics.has_errors());
    let mut cache = build_sig_cache(&first, previous.pointer_width);
    for (ty, arg, changed_sig, invalid) in [
        ("i32", "true", false, true),
        ("i32", "x", false, false),
        ("bool", "x", true, false),
        ("bool", "0i32", false, true),
        ("bool", "x", false, false),
        ("i32", "x", true, false),
    ] {
        let hir = module(ty, arg);
        let cold = check_module(&hir);
        assert_eq!(cold.diagnostics.has_errors(), invalid);
        let changed = [hir.symbols["edit"]];
        let mut ids: Vec<_> = hir.fns.keys().copied().collect();
        ids.sort_unstable_by(|a, b| b.cmp(a));
        let outcome = check_module_same_bindings_owned(
            &hir,
            previous,
            &mut cache,
            &changed,
            &ids,
            changed_sig,
            &[],
            &[],
            0,
        );
        previous = match outcome {
            OwnedCheckOutcome::Clean(current) if !invalid => {
                assert_eq!(current.expr_types, cold.expr_types);
                assert_eq!(current.call_type_args, cold.call_type_args);
                assert!(current.call_type_args.len() >= 6);
                current
            }
            OwnedCheckOutcome::WithErrors { current, previous } if invalid => {
                let messages = |r: slime_check::CheckResult| {
                    r.diagnostics
                        .into_vec()
                        .into_iter()
                        .map(|d| d.message)
                        .collect::<Vec<_>>()
                };
                assert_eq!(messages(current), messages(cold));
                assert!(!previous.diagnostics.has_errors());
                *previous
            }
            _ => panic!("unexpected recheck outcome for {ty} with {arg}"),
        }
    }
}
