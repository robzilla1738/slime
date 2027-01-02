//! Keep recursive-specialization regressions outside the test runner's process.
//! Only run the checker. A rejected program must never reach monomorphization.
use slime_check::{
    build_sig_cache, check_module, check_module_same_bindings_owned, CheckResult, OwnedCheckOutcome,
};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, HirModule, ModuleId};
use std::process::Command;

fn module(source: &str) -> HirModule {
    let syntax = slime_syntax::parse(FileId(0), source);
    assert!(!syntax.diagnostics.has_errors(), "{:?}", syntax.diagnostics);
    let hir = lower_module(ModuleId(0), &syntax.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    hir
}

fn isolated(test: &str, run: impl FnOnce()) {
    const CHILD: &str = "SLIME_GROWTH_CHECK_CHILD";
    if std::env::var(CHILD).as_deref() == Ok(test) {
        run();
        return;
    }
    let child = Command::new(std::env::current_exe().expect("checker test binary"))
        .args(["--exact", test, "--nocapture"])
        .env(CHILD, test)
        .output()
        .expect("launch isolated checker");
    assert!(
        child.status.success() && String::from_utf8_lossy(&child.stdout).contains("1 passed"),
        "checker child {}\n{}\n{}",
        child.status,
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}

fn assert_growth(result: CheckResult) {
    let diagnostics = result.diagnostics.into_vec();
    assert!(
        diagnostics
            .iter()
            .any(|d| d.code.as_ref().is_some_and(|c| c.as_str() == "E0408")
                && d.message.contains("unbounded generic specialization")),
        "missing unbounded specialization diagnostic: {diagnostics:?}"
    );
}

#[test]
fn finite_substitutions_are_legal() {
    isolated("finite_substitutions_are_legal", || {
        for src in [
            "fn again<T>(x: T) { again(x) }",
            "fn flip<A, B>(x: A, y: B) { flip(y, x) }",
            "fn settle<T>(x: T) { settle(Some(1i32)) }",
            "fn reset<A, B>(x: A, y: B) { reset(true, Some(x)) }",
        ] {
            let result = check_module(&module(src));
            assert!(
                !result.diagnostics.has_errors(),
                "{src}: {:?}",
                result.diagnostics
            );
        }
    });
}

#[test]
fn reject_repeated_wrapping() {
    isolated("reject_repeated_wrapping", || {
        for src in [
            "fn grow<T>(x: T) { grow(Some(x)) } pub fn main() { grow(1i32) }",
            "fn rotate<A, B>(x: A, y: B) { rotate(y, Some(x)) }",
            "fn wrap<T>(x: T) { wrap((x, 1i32)) }",
        ] {
            assert_growth(check_module(&module(src)));
        }
    });
}

#[test]
fn rechecked_caller_closes_cycle_through_retained_body() {
    isolated(
        "rechecked_caller_closes_cycle_through_retained_body",
        || {
            let source = |arg: &str| {
                module(&format!(
            "fn start<T>(x: T) {{ finish({arg}) }}\nfn finish<U>(y: U) {{ start(Some(y)) }}"
        ))
            };
            let first = source("1i32");
            let previous = check_module(&first);
            assert!(
                !previous.diagnostics.has_errors(),
                "{:?}",
                previous.diagnostics
            );
            let mut cache = build_sig_cache(&first, previous.pointer_width);
            let edited = source("x");
            assert_growth(check_module(&edited));
            let mut ids: Vec<_> = edited.fns.keys().copied().collect();
            ids.sort_unstable_by(|a, b| b.cmp(a));
            let changed = [edited.symbols["start"]];
            match check_module_same_bindings_owned(
                &edited,
                previous,
                &mut cache,
                &changed,
                &ids,
                false,
                &[],
                &[],
                0,
            ) {
                OwnedCheckOutcome::WithErrors { current, previous } => {
                    assert_growth(current);
                    assert!(!previous.diagnostics.has_errors());
                }
                _ => panic!("retained specialization was lost on recheck"),
            }
        },
    );
}
