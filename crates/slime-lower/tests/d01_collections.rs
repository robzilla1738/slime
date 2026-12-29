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
    use slime_check::PointerWidth;
    use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
    use slime_lower::{compile_to_mir_for_target, BuildProfile};
    use std::{path::PathBuf, process::Command};

    let module = compile(DROP_CONTROL);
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
            jit.call_by_name("exercise", args).unwrap(),
            Value::U32(expected)
        );
        assert_eq!(
            (vm.drop_count - before.0, jit.drop_count() - before.1),
            (5, 5)
        );
    }

    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/d01")
        .join(format!("drops-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (target, width) in [
        (Target::Native, PointerWidth::W64),
        (Target::Wasm32, PointerWidth::W32),
    ] {
        let mut m =
            compile_to_mir_for_target("drops", DROP_CONTROL, BuildProfile::Release, width).unwrap();
        verify_all(&mut m).unwrap();
        let options = CodegenOptions {
            target,
            opt_level: OptLevel::O3,
            wasm_exports: vec!["probe".into()],
            ..Default::default()
        };
        let emitted = emit_module(&m, &options).unwrap();
        // Count non-null releases, retaining the actual allocator and every free.
        // Both vectors were preallocated, so no buffer growth releases occur.
        let mut ir = emitted
            .llvm_ir
            .replace("call void @__slime_free(", "call void @count_free(");
        ir.push_str(
            r#"
@drop_total = internal global i32 0
define internal void @count_free(ptr %p) {
  %live = icmp ne ptr %p, null
  %increment = zext i1 %live to i32
  %old = load i32, ptr @drop_total
  %now = add i32 %old, %increment
  store i32 %now, ptr @drop_total
  call void @__slime_free(ptr %p)
  ret void
}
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
            let bin = compile_native(&ir, &dir.join("probe"), &options, Some(driver)).unwrap();
            Command::new(bin.path).output().unwrap()
        } else {
            let bin = compile_wasm(&ir, &dir.join("probe.wasm"), &options).unwrap();
            Command::new("node").arg("-e").arg("const {probe}=new WebAssembly.Instance(new WebAssembly.Module(require('fs').readFileSync(process.argv[1]))).exports;console.log(probe(1),probe(0))")
                .arg(bin.path).output().unwrap()
        };
        assert!(
            output.status.success(),
            "{target:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            "507 509",
            "{target:?}"
        );
    }
}
