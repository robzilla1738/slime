//! Block declarations have static identity and lexical visibility.
use slime_check::PointerWidth;
use slime_lower::{compile_source, compile_to_mir_for_target, BuildProfile};
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

#[test]
fn local_constants_and_helpers_are_scoped_and_forward_resolved() {
    let source = r#"
        const K: u32 = 100u32
        pub fn first(i: u32) -> u32 {
            let v = helper(i)
            fn helper(x: u32) -> u32 { plus(x) + K }
            fn plus(x: u32) -> u32 { x + 1u32 }
            const K: u32 = BASE * 3u32
            const BASE: u32 = 3u32
            v
        }
        pub fn second(i: u32) -> u32 {
            fn helper(x: u32) -> u32 { x + 1u32 }
            let nested = {
                const K: u32 = 5u32
                fn helper(x: u32) -> u32 { x + K }
                helper(i)
            }
            helper(nested) + K
        }
        pub fn lookup(i: u32) -> u32 {
            const N: usize = 2usize
            const TAG: u32 = 3u32
            const T: [u32; N] = [9u32; N]
            match i { TAG => T[0] + i, _ => 0u32 }
        }
    "#;
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut module = compile_to_mir_for_target("local", source, BuildProfile::Release, width)
            .expect("lower nested declarations");
        verify_all(&mut module).expect("verify");
        let mut vm = Vm::new(&module);
        for (name, input, expected) in [
            ("first", 3, 13),
            ("second", 3, 109),
            ("lookup", 3, 12),
            ("lookup", 2, 0),
        ] {
            assert_eq!(
                vm.call_by_name(name, vec![Value::U32(input)]),
                Ok(Value::U32(expected)),
                "{name}({input})"
            );
        }
    }
}

#[test]
fn local_items_neither_capture_runtime_values_nor_escape() {
    for (source, message) in [
        (
            "fn f(x: i32) -> i32 { fn h() -> i32 { x }\n h() }",
            "cannot capture",
        ),
        (
            "fn f() -> i32 { let x = 1\n const K: i32 = x\n K }",
            "cannot capture",
        ),
        ("fn f() -> i32 { const K: i32 = K\n K }", "cyclic constant"),
        (
            "fn f() -> i32 { fn h() -> i32 { 1 }\n fn h() -> i32 { 2 }\n h() }",
            "duplicate block item",
        ),
        (
            "fn f() { const HIDDEN: i32 = 2 }\nfn g() -> i32 { HIDDEN }",
            "HIDDEN",
        ),
        (
            "fn f() { fn secret() -> i32 { 2 } }\nfn g() -> i32 { secret() }",
            "secret",
        ),
    ] {
        let errors = compile_source(source).expect_err(source);
        assert!(
            errors.iter().any(|d| d.message.contains(message)),
            "{source}: {errors:?}"
        );
    }
}
