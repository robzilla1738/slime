//! Repeated tag tests must leave owned payloads in place.
use slime_lower::{compile_source, compile_to_mir, verify_mir};
use slime_vm::{Value, Vm};

#[test]
fn option_and_result_discriminants_do_not_consume_payloads() {
    let src = r#"
        struct Message { body: String }
        pub fn check() -> bool {
            let x: Option<Message> = Some(Message { body: String.new() })
            let y: Option<String> = None
            let z: Result<Message, String> = Err(String.new())
            x.is_some() && x != None && None != x && !x.is_none() &&
                y.is_none() && y == None && None == y && !y.is_some() &&
                z.is_err() && !z.is_ok()
        }
    "#;
    let mut m = compile_to_mir("tags", src).expect("lower tag tests");
    verify_mir(&mut m).expect("verify tag tests");
    assert_eq!(
        Vm::new(&m).call_by_name("check", vec![]),
        Ok(Value::Bool(true))
    );
    for (ty, method) in [
        ("Option<String>", "is_some"),
        ("Result<String, String>", "is_err"),
    ] {
        let src = format!("fn f(x: {ty}) -> bool {{ x.{method}(1u32) }}");
        assert!(compile_source(&src).is_err());
    }
}

#[test]
fn string_index_advises_using_byte_or_utf8_view() {
    let errors =
        compile_source("fn f(s: String) -> u8 { s[0usize] }").expect_err("invalid String index");
    assert!(errors
        .iter()
        .flat_map(|e| &e.helps)
        .any(|help| help.contains("as_bytes()") && help.contains("as_str()")));
    compile_source("fn f(s: String) -> u8 { s.as_bytes()[0usize] }").expect("valid byte access");
}

#[test]
fn loop_can_diverge_return_or_break_with_a_value() {
    let src = r#"
        fn forever() -> u32 { loop { continue } }
        pub fn run(b: bool) -> u32 {
            loop {
                if b { break 3u32 }
                return 5u32
            }
        }
    "#;
    let mut m = compile_to_mir("loops", src).expect("lower loops");
    verify_mir(&mut m).expect("verify loops");
    for (b, expected) in [(true, 3), (false, 5)] {
        assert_eq!(
            Vm::new(&m).call_by_name("run", vec![Value::Bool(b)]),
            Ok(Value::U32(expected))
        );
    }
}

#[test]
fn nominal_equality_accepts_copy_and_derived_owned_records() {
    let source = r#"
        @copy struct Point { x: u32 }
        @derive(PartialEq)
        struct Row { bytes: Vec<u8> }
        pub fn same(a: Point, b: Point) -> bool { a == b }
        pub fn compare(a: Row, b: Row) -> bool { a != b }
        pub fn none(o: Option<String>) -> bool { o == None }
    "#;
    let mut mir = compile_to_mir("eq", source).expect("valid equality");
    verify_mir(&mut mir).expect("equality borrows owned fields");
}
