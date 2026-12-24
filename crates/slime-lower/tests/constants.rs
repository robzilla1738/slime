//! Constant declarations, patterns and fixed dimensions must agree on every target.
use slime_check::PointerWidth;
use slime_lower::{compile_source, compile_to_mir_for_target, BuildProfile};
use slime_mir::{verify_all, TrapCode};
use slime_vm::{Value, Vm, VmError};

const SOURCE: &str = r#"
    const LAST: u32 = WIDTH - 1u32
    const WIDTH: u32 = 1u32 << 10u32
    const B: f32 = 1.5 * 2.0
    const T: [f32; N] = [1.0, 2.0, B]
    const C: vec3 = vec3(1.0, 2.0, 3.0)
    const N: usize = 3usize
    @copy struct P { a: [u32; N * 2] }
    pub fn mask(i: u32) -> u32 { i & LAST }
    pub fn choose(i: u32) -> u32 { match i { LAST => 1u32, _ => 0u32 } }
    pub fn interval(i: u32) -> u32 { match i { LAST..=WIDTH => 1u32, _ => 0u32 } }
    pub fn at(i: u32) -> f32 { T[i] }
    pub fn channel() -> f32 { C.y }
    fn bump(mut x: u32) -> u32 { x += 1u32
        x }
    pub fn once() -> u32 {
        let mut x = 0u32
        let v = T[bump(mut x)]
        x
    }
    fn sum(mut a: [u32; 6]) -> u32 {
        let mut total = 0u32
        for x in a { total += x }
        total
    }
    pub fn repeated() -> u32 {
        let mut p = P { a: [2u32; 3 * 2] }
        sum(mut p.a)
    }
"#;

#[test]
fn constants_are_values_and_patterns_compare_them() {
    use Value::{F32, U32};
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("constants", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_all(&mut m).expect("verify");
        let mut vm = Vm::new(&m);
        assert_eq!(vm.call_by_name("mask", vec![U32(1027)]), Ok(U32(3)));
        assert_eq!(vm.call_by_name("choose", vec![U32(3)]), Ok(U32(0)));
        assert_eq!(vm.call_by_name("choose", vec![U32(1023)]), Ok(U32(1)));
        for (input, expected) in [(1022, 0), (1023, 1), (1024, 1), (1025, 0)] {
            assert_eq!(
                vm.call_by_name("interval", vec![U32(input)]),
                Ok(U32(expected))
            );
        }
        assert_eq!(vm.call_by_name("at", vec![U32(2)]), Ok(F32(3.0)));
        assert_eq!(vm.call_by_name("channel", vec![]), Ok(F32(2.0)));
        assert_eq!(vm.call_by_name("once", vec![]), Ok(U32(1)));
        assert_eq!(vm.call_by_name("repeated", vec![]), Ok(U32(12)));
        assert!(matches!(
            vm.call_by_name("at", vec![U32(3)]),
            Err(VmError::Trap {
                code: TrapCode::OutOfBounds,
                ..
            })
        ));
    }
}

#[test]
fn invalid_constants_fail_before_codegen() {
    for (src, code) in [
        ("const X: u32 = 1u32 / 0u32", "E0321"),
        ("const X: u8 = 255u8 + 1u8", "E0321"),
        ("const X: u32 = 0u32 - 1u32", "E0321"),
        ("const X: u32 = Y\nconst Y: u32 = X", "E0321"),
        ("const X: f32 = Y\nconst Y: f32 = X", "E0321"),
        (
            "fn runtime() -> f32 { 0.0 }\nconst X: f32 = runtime()",
            "E0321",
        ),
        ("fn f(a: [u8; MISSING]) {}", "E0320"),
        ("fn f(a: [u8; 255u8 + 1u8]) {}", "E0320"),
        ("fn f(a: [u8; 256u8]) {}", "E0320"),
        (
            "const A: u32 = 8u32\nfn f(x: i32) { match x { A => (), _ => () } }",
            "E0301",
        ),
        ("fn f(n: usize) { let a = [1u32; n] }", "E0320"),
        (
            "const N: usize = 3usize\nfn f(N: usize) { let a = [1u32; N] }",
            "E0320",
        ),
    ] {
        let errors = compile_source(src).expect_err(src);
        assert!(
            errors
                .iter()
                .any(|e| e.code.is_some_and(|c| c.as_str() == code)),
            "{src}: {errors:?}"
        );
    }
}
