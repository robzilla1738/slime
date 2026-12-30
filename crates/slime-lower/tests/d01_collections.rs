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

const DROP_CONTROL: &str = r#"
@export
pub fn exercise(early: u32) -> u32 {
    let mut values: Vec<String> = Vec.with_capacity(3usize)
    values.push(String.from("aa"))
    values.push(String.from("bb"))
    values.push(String.from("cc"))
    let part = values.drain(1usize..2usize)
    assert values.len() == 2usize && values[0usize].as_str() == "aa" && values[1usize].as_str() == "cc"
    assert part.len() == 1usize && part[0usize].as_str() == "bb"
    if early != 0u32 { return 7u32 }
    let Some(row) = values.pop() else { return 3u32 }
    assert row.as_str() == "cc"
    9u32
}
"#;

#[test]
fn drain_drops_three_strings_and_both_buffers_on_early_and_normal_exit() {
    check_drops("drain", DROP_CONTROL, 5);
}

const OWNED_SORT: &str = r#"
struct Row { key: u32, seq: u32, note: String }

@no_alloc
fn order(mut rows: Vec<Row>) -> u32 {
    let mut count = 0u32
    rows.sort_by(|a,b| {
        count += 1u32
        a.key < b.key
    })
    count
}

@export
pub fn exercise(early: u32) -> u32 {
    let mut rows: Vec<Row> = Vec.with_capacity(193usize)
    let distinct = if early == 1u32 { 13u32 } else { 74u32 }
    for i in 0u32..193u32 {
        rows.push(Row { key: (i * 31u32 + 11u32) % distinct, seq: i, note: String.from("ab") })
    }
    let calls = order(mut rows)
    assert calls > 0u32
    assert rows.len() == 193usize
    let mut prior = 0u32
    let mut seq = 0u32
    for i in 0usize..rows.len() {
        let k = rows[i].key
        let j = rows[i].seq
        assert j < 193u32 && k == (j * 31u32 + 11u32) % distinct
        assert i == 0usize || prior < k || (prior == k && seq < j)
        assert rows[i].note.as_str() == "ab"
        prior = k
        seq = j
    }
    if early == 1u32 { return 7u32 }
    9u32
}
"#;

#[test]
fn captured_sort_moves_each_equal_key_payload_once_on_all_backends() {
    // 193 owned names and one vector. Both a low-cardinality fallback
    // and an input with enough distinct keys for internal scratch.
    check_drops("sort", OWNED_SORT, 194);
}

const OWNED_MAP: &str = r#"
struct Row { rank: u32, name: String }
@export
pub fn exercise(early: u32) -> u32 {
    let mut map: Map<u32, Row> = Map.with_capacity(64usize)
    for i in 1u32..36u32 {
        map.insert(i, Row { rank: i, name: String.from("ok") })
    }
    let stride = if early == 1u32 { 4u32 } else { 3u32 }
    for i in 1u32..36u32 {
        if i % stride == 0u32 {
            let Some(old) = map.remove(i) else { return 1u32 }
            assert old.rank == i && old.name.as_str() == "ok"
            assert !map.contains_key(i)
        }
    }
    let mut next = 1u32
    for key, mut row in map {
        if next % stride == 0u32 { next += 1u32 }
        assert key == next && row.rank == next
        row.rank += 100u32
        next += 1u32
    }
    assert next == 36u32
    for i in 1u32..36u32 {
        if i % stride != 0u32 {
            match map.get(i) {
                Some(row) => { assert row.rank == i + 100u32 && row.name.as_str() == "ok" }
                None => { return 2u32 }
            }
        }
    }
    if early == 1u32 { return 7u32 }
    9u32
}
"#;

#[test]
fn ordered_removal_preserves_owned_rows_across_compaction_on_all_backends() {
    // Thirty-five strings plus the value, key and index buffers.
    check_drops("map", OWNED_MAP, 38);
}

fn check_drops(name: &str, source: &str, count: u64) {
    use slime_check::PointerWidth;
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use slime_lower::{compile_to_mir_for_target, BuildProfile};
    use std::{path::PathBuf, process::Command};

    let module = compile(source);
    let mut vm = Vm::new(&module);
    let mut jit = LiveSession::new(module.clone(), JitOptions::default()).expect("jit");
    for (early, expected) in [(1, 7), (0, 9)] {
        let before = (vm.drop_count, jit.drop_count());
        let args = vec![Value::U32(early)];
        assert_eq!(
            vm.call_by_name("exercise", args.clone()),
            Ok(Value::U32(expected))
        );
        assert_eq!(
            jit.call_by_name("exercise", args)
                .expect("call drop fixture"),
            Value::U32(expected)
        );
        assert_eq!(
            (vm.drop_count - before.0, jit.drop_count() - before.1),
            (count, count)
        );
    }

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/d01")
        .join(format!("drops-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("create drop probe output directory");
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let mut m = compile_to_mir_for_target(name, source, BuildProfile::Release, width)
            .expect("lower drop fixture");
        verify_all(&mut m).expect("verify drop fixture MIR");
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["probe".into()],
            ..Default::default()
        };
        let emitted = emit_module(&m, &options).expect("emit drop fixture IR");
        // Count non-null releases, retaining the actual allocator and every free.
        // The fixtures preallocate every buffer to exclude growth releases.
        let mut ir = emitted
            .llvm_ir
            .replace("call void @__slime_free(", "call void @count_free(");
        ir.push_str("\n@drop_total = internal global i32 0\n");
        if ir.contains("call void @count_free(") {
            ir.push_str(
                r#"
define internal void @count_free(ptr %p) {
  %live = icmp ne ptr %p, null
  %increment = zext i1 %live to i32
  %old = load i32, ptr @drop_total
  %now = add i32 %old, %increment
  store i32 %now, ptr @drop_total
  call void @__slime_free(ptr %p)
  ret void
}
"#,
            );
        }
        ir.push_str(
            r#"
define i32 @probe(i32 %early) {
  store i32 0, ptr @drop_total
  %flag = call i32 @exercise(i32 %early)
  %total = load i32, ptr @drop_total
  %base = mul i32 %total, 100
  %answer = add i32 %base, %flag
  ret i32 %answer
}
"#,
        );
        let output = if target == Target::Native {
            let driver = "#include <stdio.h>\nextern int probe(int); int main(void){printf(\"%d \",probe(1));printf(\"%d\",probe(0));}";
            let bin = compile_native(&ir, &dir.join("probe"), &options, Some(driver))
                .expect("compile native drop probe");
            Command::new(bin.path)
                .output()
                .expect("run native drop probe")
        } else {
            let bin = compile_wasm(&ir, &dir.join("probe.wasm"), &options)
                .expect("compile Wasm drop probe");
            Command::new("node").arg("-e").arg("const {probe}=new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports;console.log(probe(1),probe(0))")
                .arg(bin.path).output().expect("run Wasm drop probe")
        };
        assert!(
            output.status.success(),
            "{target:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            format!("{} {}", count * 100 + 7, count * 100 + 9),
            "{target:?}"
        );
    }
}

#[test]
fn ordered_text_keys_handle_erase_reinsert_swap_and_clear() {
    let module = compile(
        r#"
pub fn run() -> u32 {
    let mut m: Map<String, u32> = Map.new()
    let mut s: Set<String> = Set.new()
    let keys = ["a","b","č","δ","e","猫","g","h","i","j","k","l","m","n","o","p","q","r","s","t"]
    for i in 0usize..keys.len() {
        m.insert(String.from(keys[i]),i.to_u32())
        assert s.insert(String.from(keys[i]))
    }
    // Physical and logical tails differ after an ordered removal.
    assert m.remove("č") == Some(2u32)
    assert s.remove("č")
    assert m.remove("s") == Some(18u32)
    assert s.remove("s")
    assert m.swap_remove("a") == Some(0u32)
    assert s.swap_remove("a")
    assert m.swap_remove("猫") == Some(5u32)
    assert s.swap_remove("猫")
    let entry = m.entry("č")
    let _ = entry.or_insert(2u32)
    assert s.insert(String.from("č"))
    assert !s.insert(String.from("δ"))
    let order = [19u32,1u32,3u32,4u32,17u32,6u32,7u32,8u32,9u32,10u32,
                 11u32,12u32,13u32,14u32,15u32,16u32,2u32]
    let mut i = 0usize
    for key, value in m {
        assert value == order[i]
        assert key.as_str() == keys[value.to_usize()]
        i += 1usize
    }
    assert i == order.len()
    i = 0usize
    for key in s {
        assert key.as_str() == keys[order[i].to_usize()]
        assert m.get(key.as_str()) == Some(order[i])
        i += 1usize
    }
    assert i == order.len()
    m.clear()
    s.clear()
    m.insert(String.from("new"), 42u32)
    assert s.insert(String.from("new"))
    assert m.len() == 1usize && s.len() == 1usize
    let mut seen = 0u32
    for key in s {
        assert key.as_str() == "new"
        seen += m.get(key.as_str()).unwrap()
    }
    seen
}
"#,
    );
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(42)));
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("run", vec![])
            .expect("run JIT text-key fixture"),
        Value::U32(42)
    );
}

#[test]
fn ordered_indexes_match_a_dense_reference_through_growth_and_compaction() {
    // Fold every intermediate sequence, including all misses and duplicate
    // inserts. The oracle never uses a hash table or slot arithmetic.
    let mut oracle: Vec<u32> = Vec::new();
    let mut seed = 76235u32;
    let mut fingerprint = 1u64;
    for _ in 0..800 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let key = seed % 67;
        let position = oracle.iter().position(|&old| old == key);
        match (seed >> 29, position) {
            (0..=3, None) => oracle.push(key),
            (4..=5, Some(i)) => {
                oracle.remove(i);
            }
            (6..=7, Some(i)) => {
                oracle.swap_remove(i);
            }
            _ => {}
        }
        fingerprint = fingerprint
            .wrapping_mul(65537)
            .wrapping_add(oracle.len() as u64);
        for &k in &oracle {
            fingerprint = fingerprint.wrapping_mul(65537).wrapping_add(u64::from(k));
        }
    }
    let module = compile(
        r#"
pub fn run() -> u64 {
    let mut seed = 76235u32
    let mut hash = 1u64
    let mut m: Map<u32,u32> = Map.with_capacity(0usize)
    let mut s: Set<u32> = Set.with_capacity(0usize)
    for step in 0u32..800u32 {
        seed = seed.wrapping_mul(1664525u32).wrapping_add(1013904223u32)
        let key = seed % 67u32
        let op = seed >> 29u32
        if op < 4u32 {
            let existed = m.contains_key(key)
            if op == 0u32 {
                let entry = m.entry(key)
                let _ = entry.or_insert(key)
            } else if op == 1u32 {
                let _ = m.entry(key).or_insert_with(|| key)
            } else {
                m.insert(key,key)
            }
            assert s.insert(key) != existed
        } else if op < 6u32 {
            let old = m.remove(key)
            assert s.remove(key) == old.is_some()
        } else {
            let old = m.swap_remove(key)
            assert s.swap_remove(key) == old.is_some()
        }
        assert m.len() == s.len()
        hash = hash.wrapping_mul(65537u64).wrapping_add(m.len().to_u64())
        let mut other = hash
        for k,v in m {
            assert k == v && m.get(k) == Some(v)
            hash = hash.wrapping_mul(65537u64).wrapping_add(k.to_u64())
        }
        for k in s {
            other = other.wrapping_mul(65537u64).wrapping_add(k.to_u64())
        }
        assert hash == other
    }
    hash
}
"#,
    );
    let mut jit = LiveSession::new(module, JitOptions::default()).expect("jit");
    assert_eq!(
        jit.call_by_name("run", vec![])
            .expect("run JIT transaction fixture"),
        Value::U64(fingerprint)
    );
}

#[test]
fn buffered_sort_is_rejected_transitively_in_no_alloc_code() {
    let mut module = compile_to_mir(
        "buffered",
        r#"
use std.collections.{sort_buffered_by}
fn sort(mut rows: [i32]) {
    sort_buffered_by(mut rows, |a,b| a < b)
}
@no_alloc
pub fn run(mut rows: [i32]) {
    sort(mut rows)
}
"#,
    )
    .expect("lower");
    let errors = verify_all(&mut module).expect_err("scratch vector must count");
    assert!(
        errors.iter().any(|d| d.code == "E_ALLOC_IN_NO_ALLOC"),
        "{errors:?}"
    );
}

#[test]
fn named_comparator_sorts_instead_of_silently_skipping_the_call() {
    check_drops(
        "named",
        r#"
fn ascending(a: i32, b: i32) -> bool { a < b }
pub fn exercise(first: u32) -> u32 {
    let mut rows = [9, 3, 4, 7, 2, 1]
    rows.sort_by(ascending)
    assert rows[0usize] == 1 && rows[3usize] == 4
    if first == 1u32 { rows[4usize].to_u32() } else { rows[5usize].to_u32() }
}
"#,
        0,
    );
}

#[test]
fn runtime_comparator_uses_the_selected_order() {
    check_drops(
        "selected",
        r#"
fn ascending(a: i32, b: i32) -> bool { a < b }
fn descending(a: i32, b: i32) -> bool { a > b }
pub fn exercise(first: u32) -> u32 {
    let mut rows = [9, 3, 4, 7, 2, 1]
    let compare = if first == 1u32 { ascending } else { descending }
    rows.sort_by(compare)
    if first == 1u32 { rows[4usize].to_u32() } else { rows[0usize].to_u32() }
}
"#,
        0,
    );
}

#[test]
fn user_definitions_cannot_replace_builtin_sort_helpers() {
    check_drops(
        "builtin",
        r#"
fn std__collections__stable_order(n: usize, op: fn(usize, usize, bool) -> bool) { assert false }
fn std__collections__sort_unstable<T: Ord>(mut items: [T]) { assert false }

@no_alloc
pub fn exercise(first: u32) -> u32 {
    let mut v = [31, 12, 23, 14, 35, 19, 27]
    v.sort_by(|a, b| a / 10 < b / 10)
    assert v[0usize] == 12 && v[3usize] == 23
    v.sort_by(|a, b| a < b)
    assert v[0usize] == 12 && v[3usize] == 23
    if first == 1u32 { v[4usize].to_u32() % 10u32 } else { v[2usize].to_u32() % 10u32 }
}
"#,
        0,
    );
}

#[test]
fn wrapped_cluster_and_leading_hole_preserve_copy_row_writeback() {
    check_drops(
        "wrapped",
        r#"
// Folding each key gives 48. Its mixed hash starts at bucket 62 of 64.
fn key(i: u32) -> u64 { (i.to_u64() * 4294967297u64) ^ 48u64 }

pub fn exercise(stop: u32) -> u32 {
    let mut rows: Map<u64, u32> = Map.with_capacity(32usize)
    for i in 0u32..15u32 { rows.insert(key(i), i) }
    for i in [0u32, 7u32, 13u32] { assert rows.remove(key(i)) == Some(i) }
    assert rows.swap_remove(key(2u32)) == Some(2u32)
    rows.insert(key(17u32), 17u32)
    let order = [1u32,14u32,3u32,4u32,5u32,6u32,8u32,9u32,10u32,11u32,12u32,17u32]
    let mut visited = 0usize
    for k, mut v in rows {
        assert k == key(order[visited]) && v == order[visited]
        visited += 1usize
        v += 100u32
        if k == key(4u32) { continue }
        if k == key(8u32) && stop == 1u32 { break }
        v += 100u32
    }
    for i in 0usize..order.len() {
        let id = order[i]
        let delta = if i >= visited { 0u32 }
            else if id == 4u32 || (id == 8u32 && stop == 1u32) { 100u32 }
            else { 200u32 }
        assert rows.get(key(id)) == Some(id + delta)
    }
    if stop == 1u32 { return visited.to_u32() }
    visited.to_u32() - 3u32
}
"#,
        2,
    );
}

#[test]
fn standard_helpers_require_the_embedded_definition_not_a_matching_user_name() {
    let (mut hir, _) = slime_lower::compile_source(
        r#"
fn std__collections__stable_order() {}
fn std__map__erase_index() {}
pub fn run() {
    let mut items = [2, 1]
    items.sort_by(|x, y| x < y)
    let mut keys: Set<i32> = Set.new()
    let _ = keys.remove(1)
}
"#,
    )
    .expect("standard helper imports");
    for (module, function) in [("collections", "stable_order"), ("map", "erase_index")] {
        let helper = hir
            .embedded_fn(module, function)
            .expect("standalone helper");
        assert!(helper.from_std);
        let id = helper.def_id;
        // The package linker mangles symbols before constructing HIR.
        let package_symbol = format!("__pkg_std.{module}__{function}");
        hir.fns.get_mut(&id).expect("find original helper").name = package_symbol;
        assert_eq!(
            hir.embedded_fn(module, function)
                .expect("resolve linked standard helper")
                .def_id,
            id
        );
        hir.fns.remove(&id);
        assert!(hir.embedded_fn(module, function).is_none());
    }
}

const STEPPED_DRAIN: &str = r#"
@export
pub fn exercise(reverse: u32) -> u32 {
    let mut values: Vec<String> = Vec.with_capacity(6usize)
    for s in ["aa", "bb", "cc", "dd", "ee", "ff"] { values.push(String.from(s)) }
    let positions = if reverse == 1u32 {
        (0usize..100usize).rev().step_by(2usize)
    } else {
        (1usize..=19usize).step_by(2usize)
    }
    let part = values.drain(positions)
    assert part.len() == 3usize && values.len() == 3usize
    assert values[0usize].as_str() == "aa" && values[1usize].as_str() == "cc"
    assert values[2usize].as_str() == "ee" && part[1usize].as_str() == "dd"
    if reverse == 1u32 {
        assert part[0usize].as_str() == "ff" && part[2usize].as_str() == "bb"
        return 7u32
    }
    assert part[0usize].as_str() == "bb" && part[2usize].as_str() == "ff"
    9u32
}
"#;

#[test]
fn stepped_drain_returns_range_order_and_releases_all_owners() {
    // Six strings, their source and destination, and one index buffer.
    check_drops("stepped", STEPPED_DRAIN, 9);
}

const REVERSED_DRAIN: &str = r#"
@export
pub fn exercise(clipped: u32) -> u32 {
    let mut values: Vec<String> = Vec.with_capacity(6usize)
    for s in ["aa", "bb", "cc", "dd", "ee", "ff"] { values.push(String.from(s)) }
    let end = if clipped == 1u32 { 100usize } else { 5usize }
    let part = values.drain((1usize..end).rev())
    assert values[0usize].as_str() == "aa"
    if clipped == 1u32 {
        assert values.len() == 1usize && part.len() == 5usize
        assert part[0usize].as_str() == "ff" && part[4usize].as_str() == "bb"
        return 7u32
    }
    assert values.len() == 2usize && values[1usize].as_str() == "ff"
    assert part.len() == 4usize && part[0usize].as_str() == "ee" && part[3usize].as_str() == "bb"
    9u32
}
"#;

#[test]
fn reverse_drain_clips_before_walking_the_range_and_keeps_two_buffers() {
    check_drops("reversed", REVERSED_DRAIN, 8);
}

#[test]
fn draining_ranges_matches_indices_selected_before_mutation() {
    let module = compile(
        r#"
fn check(n:usize, range:Range<usize>) -> u32 {
    let mut original: Vec<usize> = Vec.with_capacity(n)
    let mut selected: Vec<usize> = Vec.new()
    let mut taken: Vec<bool> = Vec.with_capacity(n)
    for i in 0usize..n { original.push(i); taken.push(false) }
    for i in range {
        if i < n {
            selected.push(i)
            taken[i] = true
        }
    }
    let removed = original.drain(range)
    assert removed.len() == selected.len() && original.len() + removed.len() == n
    for i in 0usize..removed.len() { assert removed[i] == selected[i] }
    let mut j = 0usize
    for i in 0usize..n {
        if !taken[i] {
            assert original[j] == i
            j += 1usize
        }
    }
    assert j == original.len()
    1u32
}
pub fn run() -> u32 {
    let mut cases = 0u32
    for n in [0usize,1usize,2usize,5usize,11usize,16usize] {
        for start in [0usize,1usize,4usize,9usize] {
            for end in [0usize,2usize,8usize,16usize,23usize] {
                for step in [1usize,2usize,3usize,7usize] {
                    let r = start..end
                    cases += check(n,r.step_by(step))
                    cases += check(n,r.step_by(step).rev())
                    cases += check(n,r.rev().step_by(step))
                }
            }
        }
    }
    assert cases == 1440u32
    let mut v: Vec<usize> = Vec.new()
    for i in 0usize..8usize { v.push(i) }
    let clipped = v.drain((1usize..4294967295usize).rev().step_by(2usize))
    assert clipped.len() == 3usize && clipped[0usize] == 6usize && clipped[2usize] == 2usize
    assert v.len() == 5usize && v[4usize] == 7usize
    cases
}
"#,
    );
    let mut vm = Vm::new(&module);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(1440)));
}

#[test]
fn scoped_sort_preserves_byte_stride_and_distinguishes_equivalent_keys() {
    check_drops(
        "narrow",
        r#"
@export
pub fn exercise(descending: u32) -> u32 {
    let mut bytes: Vec<u8> = Vec.with_capacity(9usize)
    for n in [255u8,47u8,11u8,19u8,44u8,10u8,6u8,0u8,253u8] {
        bytes.push(n)
    }
    bytes.sort_by(|a,b| a / 10u8 < b / 10u8)
    let equal = [6u8,0u8,11u8,19u8,10u8,47u8,44u8,255u8,253u8]
    for i in 0usize..bytes.len() { assert bytes[i] == equal[i] }
    if descending == 1u32 {
        bytes.sort_by(|a,b| b < a)
        assert bytes[0usize] == 255u8 && bytes[8usize] == 0u8
        return bytes[2usize].to_u32() - 40u32
    }
    bytes.sort_by(|a,b| a < b)
    assert bytes[0usize] == 0u8 && bytes[8usize] == 255u8
    bytes[4usize].to_u32() - 10u32
}
"#,
        1,
    );
}

#[test]
fn natural_integer_sort_respects_binding_direction_and_side_effects() {
    check_drops(
        "integer",
        r#"
@no_alloc
pub fn exercise(descending: u32) -> u32 {
    let mut values = [9, -7, 3, -2, 0, 3, -8]
    values.sort_by(|x, y| x < x)
    assert values[0usize] == 9 && values[6usize] == -8
    values.sort_by(|x, y| x < y)
    let expected = [-8, -7, -2, 0, 3, 3, 9]
    for i in 0usize..values.len() { assert values[i] == expected[i] }
    values.sort_by(|x, y| y < x)
    for i in 0usize..values.len() { assert values[i] == expected[6usize - i] }
    if descending == 1u32 { return (0 - values[5usize]).to_u32() }
    let mut calls = 0u32
    values.sort_by(|x, y| {
        calls += 1u32
        x < y
    })
    assert calls > 0u32
    values[6usize].to_u32()
}
"#,
        0,
    );
}

#[test]
fn isolated_standard_modules_can_call_builtin_collection_helpers() {
    let parsed = slime_syntax::parse(
        slime_diagnostics::FileId(0),
        r#"
pub fn run() -> u32 {
    let mut v = [2u32, 3u32, 1u32]
    v.sort_by(|a, b| a > b)
    let mut keys: Set<u32> = Set.new()
    for item in v { assert keys.insert(item) }
    assert keys.swap_remove(2u32)
    let mut result = 0u32
    for k in keys { result = result * 10u32 + k }
    result
}
"#,
    );
    assert!(!parsed.diagnostics.has_errors());
    let hir = slime_hir::lower_std_module(slime_hir::ModuleId(0), "isolated", &parsed.module);
    assert!(!hir.diagnostics.has_errors());
    let checked = slime_check::check_module(&hir);
    assert!(!checked.diagnostics.has_errors());
    let mut mir =
        slime_lower::lower_to_mir("isolated", &hir, &checked).expect("lower standard calls");
    verify_all(&mut mir).expect("verify standard calls");
    let mut vm = Vm::new(&mir);
    assert_eq!(vm.call_by_name("run", vec![]), Ok(Value::U32(31)));
}

#[test]
fn embedded_map_uses_its_own_index_helper_once() {
    let identity = slime_hir::resolve_std_module("map", slime_diagnostics::FileId(0))
        .expect("embedded map")
        .module
        .items[0]
        .span
        .file;
    let source = concat!(
        include_str!("../../../std/map.slime"),
        r#"
pub fn exercise() -> bool {
    let mut keys: Set<u32> = Set.new()
    assert keys.insert(4u32)
    keys.remove(4u32)
}
"#
    );
    for file in [identity, slime_diagnostics::FileId(0)] {
        let parsed = slime_syntax::parse(file, source);
        assert!(!parsed.diagnostics.has_errors());
        let hir = slime_hir::lower_std_module(slime_hir::ModuleId(0), "map", &parsed.module);
        assert!(!hir.diagnostics.has_errors(), "{:?}", hir.diagnostics);
        assert_eq!(
            hir.fns
                .values()
                .filter(|f| f.name.ends_with("erase_index"))
                .count(),
            1,
            "the current module must not be loaded a second time"
        );
        let checked = slime_check::check_module(&hir);
        assert!(!checked.diagnostics.has_errors());
        let mut mir = slime_lower::lower_to_mir("map", &hir, &checked).expect("lower std.map");
        verify_all(&mut mir).expect("verify map self use");
        let mut vm = Vm::new(&mir);
        assert_eq!(vm.call_by_name("exercise", vec![]), Ok(Value::Bool(true)));
    }
}

#[test]
fn helper_dependencies_follow_the_contract_and_transitive_calls() {
    use slime_diagnostics::builtins::{std_helper_modules_for_method, std_modules_for_method};
    for method in ["remove", "swap_remove"] {
        assert_eq!(std_helper_modules_for_method(method), &["map"]);
    }
    assert_eq!(std_helper_modules_for_method("sort_by"), &["collections"]);
    assert_eq!(std_modules_for_method("keys"), &["map"]);
    assert!(std_helper_modules_for_method("keys").is_empty());
    // The root contains no method calls. The imported UI module removes
    // entries from its undo stack, so method discovery also runs there.
    // (Named-import transitive discovery via `TextBoxState.insert_text` is
    // covered in `crates/slime-hir/tests/std_pruning.rs`.)
    let parsed = slime_syntax::parse(slime_diagnostics::FileId(0), "use std.ui.*\n");
    assert!(!parsed.diagnostics.has_errors());
    let hir = slime_hir::lower_std_module(slime_hir::ModuleId(0), "transitive", &parsed.module);
    assert!(!hir.diagnostics.has_errors());
    assert!(hir.embedded_fn("map", "erase_index").is_some());
}
