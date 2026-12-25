//! Generic records retain semantic type identity, including narrow native layouts.
use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_to_interop, compile_to_mir_for_target, verify_mir, BuildProfile};
use slime_vm::{Value, Vm};

const SOURCE: &str = r#"
struct B<T> { v: T }
struct Pair<T, U> { left: B<T>, right: U }

fn wrap<T>(v: T) -> B<T> { B { v: v } }
fn read(b: B<u32>) -> u32 { b.v }
@export("f")
pub fn f(i: u32) -> u32 {
    let b = B { v: i }
    let byte: B<u8> = wrap(2u8)
    let pair = Pair { left: wrap(3u32), right: byte }
    read(b) + pair.left.v + pair.right.v.to_u32()
}
"#;

#[test]
fn typed_and_inferred_instances_share_concrete_layouts() {
    compile_to_interop("generic", SOURCE).expect("scalar export");
    for width in [PointerWidth::W32, PointerWidth::W64] {
        let mut m = compile_to_mir_for_target("generic", SOURCE, BuildProfile::Release, width)
            .expect("lower");
        verify_mir(&mut m).expect("verify");
        assert_eq!(m.structs.len(), 3);
        assert_eq!(m.narrow_fields.values().copied().collect::<Vec<_>>(), [8]);
        let mut vm = Vm::new(&m);
        assert_eq!(
            vm.call_by_name("f", vec![Value::U32(37)]),
            Ok(Value::U32(42))
        );
        let mut jit = LiveSession::new(m, JitOptions::default()).expect("jit");
        assert_eq!(
            jit.call_by_name("f", vec![Value::U32(37)]).expect("run"),
            Value::U32(42)
        );
    }
}

#[test]
fn generic_record_never_leaks_an_unsubstituted_abi() {
    let diagnostics = compile_to_interop(
        "bad",
        "struct B<T> { v: T } pub fn f(b: B<u32>) -> u32 { b.v }",
    )
    .expect_err("generic records require an explicit boundary representation");
    assert!(format!("{diagnostics:?}").contains("E0611"));
}

#[test]
fn generic_enums_require_concrete_public_representations_even_for_phantom_arguments() {
    for variants in ["A, B", "A(T), B"] {
        let src = format!(
            "enum E<T> {{ {variants} }}\n@export(\"consume\")\npub fn consume(x: E<u32>, y: E<bool>) {{}}"
        );
        let errors = compile_to_interop("bad", &src).expect_err("generic enum ABI");
        assert_eq!(errors.len(), 2);
        for (error, parameter) in errors.iter().zip(["x: E<u32>", "y: E<bool>"]) {
            assert!(error.code.is_some_and(|code| code.as_str() == "E0611"));
            assert!(error.message.contains("generic enum `E`"));
            let span = error.labels[0].span;
            assert_eq!(&src[span.start as usize..span.end as usize], parameter);
        }
        let (hir, _) = slime_lower::compile_source(&src).expect("internal generic enum");
        let id = *hir.enums.keys().next().expect("enum declaration");
        let errors = slime_lower::inspect_type("bad", &hir, id).expect_err("generic layout query");
        assert!(errors[0].code.is_some_and(|code| code.as_str() == "E0611"));
    }
}

#[test]
fn recursive_handle_specializations_have_finite_layouts() {
    let source = r#"
enum Chain<T> { End(T), Link(Option<Id<Chain<T>>>) }
enum Flip<A, B> { End(A), Link(Id<Flip<B, A>>) }
enum Reset<A, B> { End(B), Link(Id<Reset<u32, Option<A>>>) }
fn internal(a: Chain<u32>, b: Flip<u32, bool>, c: Reset<bool, f32>) {}
"#;
    let mut m =
        compile_to_mir_for_target("recursive", source, BuildProfile::Dev, PointerWidth::W64)
            .expect("lower finite recursion");
    verify_mir(&mut m).expect("verify finite recursion");
}
