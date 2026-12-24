//! Values copied from a receiver are evaluated before its exclusive call loan.
use slime_check::PointerWidth;
use slime_lower::{compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

#[test]
fn scalar_field_is_read_before_mutable_receiver_loan() {
    let src = r#"
struct P { x: f32, y: f32 }
fn push(mut p: P, by: f32) { p.y += by }
pub fn go(v: f32) -> f32 {
    let mut p = P { x: v, y: 0.0 }
    push(mut p, p.x)
    p.y
}

"#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("apex_borrow", src, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut module).expect("verify");
        assert_eq!(Vm::new(&module).call_by_name("go", vec![Value::F32(3.0)]), Ok(Value::F32(3.0)));
    }
}

#[test]
fn scalar_slice_element_is_read_before_mutable_slice_loan() {
    let src = "fn put(mut l: [f32], v: f32) { l[0] = v }\npub fn go(mut l: [f32]) { put(mut l, l[1]) }";
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("apex_slice_borrow", src, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut module).expect("verify");
    }
}
