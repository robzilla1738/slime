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

#[test]
fn mutating_argument_between_mut_loan_and_scalar_read_still_fails() {
    let mut_call_src = r#"
struct P { x: f32, y: f32 }
fn bump(mut p: P) -> f32 { p.x += 1.0; p.x }
fn f(mut p: P, a: f32, b: f32) { p.y += a + b }
pub fn go(v: f32) -> f32 {
    let mut p = P { x: v, y: 0.0 }
    f(mut p, bump(mut p), p.x)
    p.y
}
"#;
    let res = compile_to_mir_for_target("apex_borrow_bad_call", mut_call_src, BuildProfile::Release, PointerWidth::W64)
        .map_err(|e| format!("{e:?}"))
        .and_then(|mut m| verify_all(&mut m).map_err(|e| format!("{e:?}")));
    let text = res.expect_err("intervening mutating call must be rejected");
    assert!(text.contains("E0404") || text.contains("E_ALIAS_CONFLICT"), "unexpected: {text}");

    let mut_index_src = r#"
fn bump(mut l: [f32]) -> usize { l[0] = 9.0; 1usize }
fn put(mut l: [f32], v: f32) { l[0] = v }
pub fn go(mut l: [f32]) { put(mut l, l[bump(mut l)]) }
"#;
    let res = compile_to_mir_for_target("apex_borrow_bad_idx", mut_index_src, BuildProfile::Release, PointerWidth::W64)
        .map_err(|e| format!("{e:?}"))
        .and_then(|mut m| verify_all(&mut m).map_err(|e| format!("{e:?}")));
    let text = res.expect_err("mutating index expression must be rejected");
    assert!(text.contains("E0404") || text.contains("E_ALIAS_CONFLICT"), "unexpected: {text}");
}
