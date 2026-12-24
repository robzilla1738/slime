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
