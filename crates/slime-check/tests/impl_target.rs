//! Receiver substitutions follow the impl target, including nested and reordered parameters.
use slime_check::{check_module, CheckResult, IntTy, Ty};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};

fn check(source: &str) -> CheckResult {
    let parsed = slime_syntax::parse(FileId(0), source);
    assert!(!parsed.diagnostics.has_errors(), "{:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
    check_module(&hir)
}

fn accept(source: &str, arguments: &[Ty]) {
    let result = check(source);
    assert!(
        !result.diagnostics.has_errors(),
        "{source}: {:?}",
        result.diagnostics
    );
    let instances: Vec<_> = result.call_type_args.values().collect();
    assert_eq!(instances, [arguments], "{source}");
}

#[test]
fn matching_names_control() {
    accept(
        "struct Cell<T> { value: T }
         impl<T> Cell<T> { fn extract(take self) -> T { self.value } }
         fn main() -> i32 { let c = Cell { value: 31i32 }; c.extract() }",
        &[Ty::Int(IntTy::I32)],
    );
}

#[test]
fn receiver_and_self_return_use_the_impl_scope() {
    accept(
        "struct Cell<T> { value: T }
         impl<U> Cell<U> {
             fn extract(take self) -> U { self.value }
             fn retain(take self) -> Self { self }
         }
         fn main() -> i32 { let c = Cell { value: 31i32 }; c.extract() }",
        &[Ty::Int(IntTy::I32)],
    );
}

#[test]
fn substituted_arguments_are_in_impl_then_method_order() {
    accept(
        "struct Pair<A,B> { left: A, right: B }
         impl<X,Y> Pair<Y,X> { fn combine<Z>(take self, z: Z) -> (X,Z) { (self.right,z) } }
         fn main() -> (i32,u64) {
             let p = Pair { left: true, right: 17i32 }
             p.combine(45u64)
         }",
        &[Ty::Int(IntTy::I32), Ty::Bool, Ty::Int(IntTy::U64)],
    );
}

#[test]
fn nested_target_extracts_only_the_parameter() {
    accept(
        "struct Cell<T> { value: T }
         impl<X> Cell<Option<X>> { fn extract(take self) -> Option<X> { self.value } }
         fn main() -> Option<i32> { let c = Cell { value: Some(41i32) }; c.extract() }",
        &[Ty::Int(IntTy::I32)],
    );
}

#[test]
fn specialized_impl_cannot_be_called_with_the_wrong_receiver() {
    let positive = "struct Cell<T> { value: T }
         impl Cell<i32> { fn count(self) -> i32 { 7i32 } }
         fn main() -> i32 { let c = Cell { value: 13i32 }; c.count() }";
    let result = check(positive);
    assert!(!result.diagnostics.has_errors(), "{:?}", result.diagnostics);
    let bad = check(&positive.replace("13i32", "true"));
    assert!(
        bad.diagnostics.has_errors(),
        "accepted Cell<bool> as Cell<i32>"
    );
}
