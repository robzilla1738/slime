//! D01 regression cases for stable sorting and insertion-ordered removal.

use slime_cranelift::{JitOptions, LiveSession};
use slime_lower::compile_to_mir;
use slime_mir::verify_all;
use slime_vm::{Value, Vm};

fn compile(source: &str) -> slime_mir::Module {
    let mut module = compile_to_mir("d01", source).expect("lower");
    verify_all(&mut module).expect("verify");
    module
}

#[test]
fn stable_in_place_sort_preserves_ties_without_quadratic_comparisons() {
    let module = compile(
        r#"
@copy struct Row { key: u32, seq: u32 }
@no_alloc
fn order(mut rows: [Row]) -> u32 {
    let mut calls = 0u32
    rows.sort_by(|a, b| {
        calls += 1u32
        a.key < b.key
    })
    calls
}
pub fn run(n: u32, keys: u32) -> u32 {
    let mut v: Vec<Row> = Vec.new()
    for i in 0u32..n {
        v.push(Row { key: (n - i) % keys, seq: i })
    }
    let calls = order(mut v.as_mut_slice())
    for j in 1usize..v.len() {
        let a = v[j - 1usize]
        let b = v[j]
        assert a.key < b.key || (a.key == b.key && a.seq < b.seq)
    }
    calls
}
"#,
    );
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    for (n, keys) in [
        (0u32, 1),
        (1, 1),
        (47, 3),
        (117, 9),
        (1025, 132),
        (2049, 2050),
    ] {
        let args = vec![Value::U32(n), Value::U32(keys)];
        let Value::U32(calls) = jit.call_by_name("run", args).expect("stable sort") else {
            panic!("missing comparison count");
        };
        let bound = 8 * n * (n.max(1).ilog2() + 1);
        assert!(
            calls <= bound,
            "{calls} comparisons for n={n}, limit={bound}"
        );
    }
}

#[test]
fn separate_buffered_sort_keeps_equal_rows_in_input_order() {
    let module = compile(
        r#"
use std.collections.{sort_buffered_by}
pub fn run() -> u32 {
    let mut v = [31u32, 12u32, 23u32, 14u32, 35u32, 16u32, 27u32]
    sort_buffered_by(mut v, |a, b| a / 10u32 < b / 10u32)
    let mut code = 0u32
    for n in v { code = code * 10u32 + n % 10u32 }
    code
}
"#,
    );
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(2463715)));
}

#[test]
fn shifted_probe_clusters_preserve_iteration_and_owned_values() {
    let module = compile(
        r#"
pub fn run() -> u32 {
    let mut m: Map<u64, String> = Map.new()
    let mut s: Set<u64> = Set.new()
    // Equal high and low halves all collide in the folded hash.
    for i in 1u64..65u64 {
        let key = i * 4294967297u64
        m.insert(key, String.from("ok"))
        assert s.insert(key)
    }
    for i in 1u64..65u64 {
        if i % 3u64 == 0u64 {
            let key = i * 4294967297u64
            let Some(old) = m.remove(key) else { return 1u32 }
            assert old == "ok" && !m.contains_key(key)
            assert s.remove(key) && !s.contains(key)
        }
    }
    assert m.len() == 43usize && s.len() == 43usize
    let Some(last) = m.swap_remove(4294967297u64) else { return 2u32 }
    assert last == "ok" && s.swap_remove(4294967297u64)
    m.insert(4294967297u64, String.from("ok"))
    assert s.insert(4294967297u64)
    let mut expected: Vec<u64> = Vec.new()
    expected.push(64u64)
    for i in 2u64..64u64 {
        if i % 3u64 != 0u64 { expected.push(i) }
    }
    expected.push(1u64)
    let mut j = 0usize
    for k, mut v in m {
        assert k == expected[j] * 4294967297u64
        v.push_str("!")
        j += 1usize
    }
    assert j == expected.len()
    j = 0usize
    for k in s {
        assert k == expected[j] * 4294967297u64
        match m.get(k) {
            Some(v) => { assert v.as_str() == "ok!" }
            None => { return 3u32 }
        }
        j += 1usize
    }
    j.to_u32()
}
"#,
    );
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(43)));
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("run", vec![]).expect("jit run"),
        Value::U32(43)
    );
}

#[test]
fn drain_returns_owned_rows_in_order_and_keeps_both_outer_ranges() {
    let module = compile(
        r#"
pub fn run() -> u32 {
    let mut v: Vec<String> = Vec.new()
    for key in ["one", "two", "three", "four", "five", "six"] {
        v.push(String.from(key))
    }
    let empty = v.drain(1usize..1usize)
    assert empty.is_empty() && v.len() == 6usize
    let part = v.drain(1usize..4usize)
    assert part.len() == 3usize
    assert part[0usize] == "two" && part[1usize] == "three" && part[2usize] == "four"
    assert v.len() == 3usize && v[0usize] == "one" && v[1usize] == "five" && v[2usize] == "six"
    let suffix = v.drain(1usize..8usize)
    assert suffix.len() == 2usize && suffix[0usize] == "five" && suffix[1usize] == "six"
    let full = v.drain(0usize..1usize)
    assert full[0usize] == "one" && v.is_empty()
    let outside = v.drain(2usize..4usize)
    assert outside.is_empty()
    6u32
}
"#,
    );
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(6)));
    let drops = vm.drop_count;
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("run", vec![]).expect("jit run"),
        Value::U32(6)
    );
    assert_eq!(jit.drop_count(), drops);
}
