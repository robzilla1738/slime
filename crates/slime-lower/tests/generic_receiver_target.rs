//! The MIR specialization key must use the same substitution as type checking.
use slime_lower::{compile_to_mir, verify_mir};
use slime_vm::{Value, Vm};

fn probe(program: &str, expected: i32) {
    let mut module = compile_to_mir("receiver", program).expect("typecheck and lower");
    verify_mir(&mut module).expect("well-typed MIR");
    let mut vm = Vm::new(&module);
    let value = vm.call_by_name("probe", vec![]).expect("execute probe");
    assert_eq!(value, Value::I32(expected));
}

#[test]
fn reordered_and_method_parameters_reach_mir() {
    probe(
        "struct Pair<A,B> { left: A, right: B }
         impl<X,Y> Pair<Y,X> {
             fn combine<Z>(take self, z: Z) -> (X,Z) { (self.right,z) }
         }
         pub fn probe() -> i32 {
             let p = Pair { left: true, right: 17i32 }
             let result = p.combine(25u64)
             result.0 + result.1.to_i32()
         }",
        42,
    );
}

#[test]
fn nested_target_preserves_self_and_payload() {
    probe(
        "struct Cell<T> { value: T }
         impl<X> Cell<Option<X>> {
             fn retain(take self) -> Self { self }
             fn extract(take self) -> Option<X> { self.value }
         }
         pub fn probe() -> i32 {
             let c = Cell { value: Some(61i32) }
             c.retain().extract().unwrap()
         }",
        61,
    );
}
