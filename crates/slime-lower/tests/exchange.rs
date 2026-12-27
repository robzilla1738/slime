//! Ownership and runtime parity for issue #3.
use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::{compile_source_with_edition, lower_to_mir, verify_mir};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn module(src: &str) -> Result<slime_mir::Module, String> {
    let (hir, check) =
        compile_source_with_edition(src, Edition::V05).map_err(|e| format!("{e:?}"))?;
    let mut m = lower_to_mir("exchange", &hir, &check).map_err(|e| format!("{e:?}"))?;
    verify_mir(&mut m).map_err(|e| format!("{e:?}"))?;
    Ok(m)
}

fn verify(src: &str, expected: u32) {
    let m = module(src).expect("check and verify");
    let mut vm = Vm::new(&m);
    let mut jit =
        LiveSession::new(m.clone(), JitOptions::default().with_verify(true)).expect("JIT");
    vm.trace_collections();
    jit.trace_collections();
    assert_eq!(
        vm.call_by_name("main", vec![]).expect("VM"),
        Value::U32(expected)
    );
    assert_eq!(
        jit.call_by_name("main", vec![]).expect("JIT"),
        Value::U32(expected)
    );
    let (created, releases) = jit.collection_releases().expect("complete trace");
    assert_eq!(
        (created, releases.as_slice()),
        vm.collection_releases().expect("VM history")
    );
    assert_eq!(created as usize, releases.len());
}

#[test]
fn exchange_owners_through_inout_and_keep_old_value_alive() {
    verify(
        r#"
struct R { n: Vec<u32> }
struct Pair { left: R, right: R }
fn make(n: u32) -> R {
    let mut data: Vec<u32> = Vec.new()
    data.push(n)
    R { n: data }
}
fn exchange(mut a: R, mut b: R, take next: R) -> R {
    swap(mut a, mut b)
    replace(mut b, take next)
}
pub fn main() -> u32 {
    let mut p = Pair { left: make(1u32), right: make(2u32) }
    let next = make(3u32)
    let old = exchange(mut p.left, mut p.right, take next)
    p.left.n[0usize] * 100u32 + p.right.n[0usize] * 10u32 + old.n[0usize]
}
"#,
        231,
    );
}

#[test]
fn header_reassignment_retains_external_text() {
    verify(
        r#"
fn trim(title: str) -> usize {
    let mut t = title
    t = t[0usize..(t.len() - 1usize)]
    let short = t[1usize..t.len()]
    t = short
    while t.len() > 2usize {
        t = t[1usize..t.len()]
    }
    assert t == "xy"
    t.len()
}
pub fn main() -> u32 { trim("abcdxyz").to_u32() }
"#,
        2,
    );
}

#[test]
fn owner_and_argument_checks_survive_exchange() {
    for bad in [
        "fn f(mut a: i32) { swap(mut a, mut a) }",
        "fn f(mut a: i32, mut b: u32) { swap(mut a, mut b) }",
        "fn f(mut a: i32, b: i32) { swap(mut a, mut b) }",
        "fn f(mut a: i32, mut b: i32) { swap(a, mut b) }",
        "fn f(mut a: i32) { let b = replace(mut a, 1) }",
        "fn f(mut a: i32) { let b = replace(mut a, take 3u64) }",
        "fn f() { let mut s = String.new()\nlet mut t = s.as_str()\nt = t[0usize..t.len()]\ns.clear()\nassert t.len() == 0usize }",
        "fn f(mut a: Vec<u32>, take b: Vec<u32>) { let c = replace(mut a, take b)\nassert b.len() == 0usize }",
    ] {
        assert!(module(bad).is_err(), "accepted {bad}");
    }
}
