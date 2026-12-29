//! Independent D01 check: two stable passes reuse mutable capture state.

use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

#[test]
fn consecutive_stable_sorts_keep_ties_and_mutable_capture_counts() {
    let source = r#"
@copy struct Row { key: u32, seq: u32 }

@no_alloc
fn reorder(mut rows: Vec<Row>) -> u32 {
    let mut first = 0u32
    let mut second = 0u32
    let mut total = 0u32
    rows.sort_by(|a, b| {
        first += 1u32
        total += 1u32
        a.key < b.key
    })
    for j in 1usize..rows.len() {
        let a = rows[j - 1usize]
        let b = rows[j]
        assert a.key < b.key || (a.key == b.key && a.seq < b.seq)
    }
    rows.sort_by(|a, b| {
        second += 1u32
        total += 1u32
        b.key < a.key
    })
    for j in 1usize..rows.len() {
        let a = rows[j - 1usize]
        let b = rows[j]
        assert a.key > b.key || (a.key == b.key && a.seq < b.seq)
    }
    assert first > 0u32 && second > 0u32
    assert total == first + second
    assert total < 10000u32
    total
}

pub fn run() -> u32 {
    let mut rows: Vec<Row> = Vec.with_capacity(257usize)
    for i in 0u32..257u32 {
        rows.push(Row { key: (i * 19u32 + 7u32) % 17u32, seq: i })
    }
    reorder(mut rows)
}
"#;
    let mut module = compile_to_mir("d01_capture_review", source).expect("lower");
    verify_all(&mut module).expect("verify");
    let mut vm = Vm::new(&module);
    let expected = vm.call_by_name("run", vec![]).expect("VM stable passes");
    assert!(matches!(&expected, Value::U32(n) if *n > 0 && *n < 10000));
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("JIT");
    assert_eq!(jit.call_by_name("run", vec![]).expect("JIT stable passes"), expected);
}
