//! Ticket T06 4-backend differential parity, trap, NLL, canonical hashing,
//! and nested-record repository benchmark tests.

use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_mir::TrapCode;
use slime_syntax::parse;
use slime_vm::{Value, Vm, VmError};

const COLLECTION_PARITY_SRC: &str = r#"
struct Item {
    name: String,
    qty: i32,
    price: i32,
}

fn check_vec_views() -> i32 {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { name: String.from("gamma"), qty: 2, price: 30 })
    items.push(Item { name: String.from("alpha"), qty: 5, price: 10 })
    items.push(Item { name: String.from("beta"), qty: 3, price: 20 })

    let g1 = match items.get(1usize) {
        Some(v) => v.qty * v.price,
        None => -1,
    }
    let g_oob = match items.get(9usize) {
        Some(v) => v.qty,
        None => 7,
    }
    let f0 = match items.first() {
        Some(v) => v.price,
        None => -1,
    }
    let l0 = match items.last() {
        Some(v) => v.price,
        None => -1,
    }
    match items.get_mut(0usize) {
        Some(mut m) => { m.qty = 4 }
        None => {}
    }
    match items.first_mut() {
        Some(mut m) => { m.price = 35 }
        None => {}
    }
    match items.last_mut() {
        Some(mut m) => { m.qty = 6 }
        None => {}
    }
    let found = match items.find(|x| x.qty == 5) {
        Some(v) => v.price,
        None => -1,
    }
    let miss = match items.find(|x| x.qty == 99) {
        Some(v) => v.price,
        None => 11,
    }

    items.swap(0usize, 2usize)
    items.swap(0usize, 0usize)
    let after_swap = items[0usize].qty * 10 + items[2usize].qty

    items.sort_by(|a, b| a.price < b.price)
    let sorted_sig = items[0usize].price * 100 + items[1usize].price * 10 + items[2usize].price

    let mut nums: Vec<i32> = Vec.new()
    nums.push(10)
    nums.push(20)
    nums.push(30)
    nums.push(40)
    let copy_get = match nums.get(2usize) {
        Some(x) => x,
        None => -1,
    }
    match nums.get_mut(1usize) {
        Some(mut p) => { p = 25 }
        None => {}
    }
    match nums.first_mut() {
        Some(mut p) => { p = 15 }
        None => {}
    }
    match nums.last_mut() {
        Some(mut p) => { p = 45 }
        None => {}
    }
    let split_sum = match nums.split_at(2usize) {
        Some((left, right)) => left[0usize] + right[1usize],
        None => -1,
    }
    match nums.split_at_mut(2usize) {
        Some((mut left, mut right)) => {
            left[1usize] = 27
            right[0usize] = 33
        }
        None => {}
    }
    let split_mut_sum = nums[1usize] + nums[2usize]
    let copy_find = match nums.find(|x| x == 33) {
        Some(x) => x,
        None => -1,
    }
    // 50 + 7 + 30 + 20 + 10 + 11 + (6*10+4) + (10*100+20*10+35) + 30 + (15+45) + (27+33) + 33
    // = 128 + 64 + 1235 + 30 + 60 + 60 + 33 = 1610
    g1 + g_oob + f0 + l0 + found + miss + after_swap + sorted_sig + copy_get + split_sum + split_mut_sum + copy_find
}

fn check_map_views_entry_and_index() -> i32 {
    let mut inv: Map<String, Item> = Map.new()
    inv.insert(String.from("sword"), Item { name: String.from("Sword"), qty: 2, price: 50 })
    inv.insert(String.from("shield"), Item { name: String.from("Shield"), qty: 1, price: 80 })

    let v_ok = match inv.get("sword") {
        Some(it) => it.price,
        None => -1,
    }
    let v_miss = match inv.get("bow") {
        Some(it) => it.qty,
        None => 9,
    }
    match inv.get_mut("sword") {
        Some(mut it) => { it.qty = 5 }
        None => {}
    }

    // Direct place indexing & in-place mutation without cloning.
    inv["shield"].qty += 3
    let direct = inv["sword"].qty * 10 + inv["shield"].qty

    // Entry API: existing key must NOT run closure; missing key inserts lazily.
    let mut lazy_calls = 0
    let e1 = inv.entry("sword").or_insert_with(|| {
        lazy_calls += 1
        Item { name: String.from("Wrong"), qty: 99, price: 99 }
    })
    e1.price += 10
    let e2 = inv.entry("helm").or_insert_with(|| {
        lazy_calls += 1
        Item { name: String.from("Helm"), qty: 4, price: 40 }
    })
    e2.qty += 1
    let e3 = inv.entry("boots").or_insert(Item { name: String.from("Boots"), qty: 2, price: 25 })
    e3.price = 30

    // Explicit `return` inside `or_insert_with` must return from the closure, not this function.
    let e_ret = inv.entry("ret").or_insert_with(|| {
        return Item { name: String.from("Ret"), qty: 3, price: 12 }
    })
    e_ret.qty += 1

    // Bound `let e = map.entry(k)` form.
    let ent = inv.entry("ring")
    let e4 = ent.or_insert(Item { name: String.from("Ring"), qty: 7, price: 15 })
    e4.qty += 2

    // Scalar map Copy + mut view + entry + direct index.
    let mut counts: Map<i32, i32> = Map.new()
    counts.insert(1, 10)
    counts[1] += 5
    match counts.get_mut(1) {
        Some(mut c) => { c += 2 }
        None => {}
    }
    let ce = counts.entry(2).or_insert(20)
    ce += 3
    let c_copy = match counts.get(1) {
        Some(x) => x,
        None => -1,
    }

    // 50 + 9 + 54 + 60 + 5 + 30 + 9 + 1 + 17 + 23 + 4 = 262
    v_ok + v_miss + direct + inv["sword"].price + inv["helm"].qty + inv["boots"].price + inv["ring"].qty + lazy_calls + c_copy + counts[2] + inv["ret"].qty
}

pub fn check_utf8_slice_and_order() -> i32 {
    let s = String.from("héllo 世界")
    // "h" (1) + "é" (2) + "llo " (4) + "世" (3) + "界" (3) = 13 bytes
    let sub1 = s[1usize..3usize]
    let sub2 = s[7usize..10usize]
    let lit = "héllo 世界"
    let sub3 = lit[10usize..13usize]
    let utf8_sum = s.len().to_i32() + sub1.len().to_i32() + sub2.len().to_i32() + sub3.len().to_i32()

    // Canonical iteration order across inserts, updates, growth, and removals.
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("k0"), 3)
    m.insert(String.from("k1"), 5)
    m.insert(String.from("k2"), 7)
    m.insert(String.from("k3"), 11)
    m.insert(String.from("k4"), 13)
    m.insert(String.from("k5"), 17)
    m.insert(String.from("k6"), 19)
    m.insert(String.from("k7"), 23)
    m.insert(String.from("k2"), 29)
    let _ = m.remove("k4")
    m.insert(String.from("k8"), 31)

    let mut hash = 17
    for _, v in m {
        hash = hash.wrapping_mul(31).wrapping_add(v)
    }

    let mut st: Set<i32> = Set.new()
    let _ = st.insert(10)
    let _ = st.insert(20)
    let _ = st.insert(30)
    let _ = st.insert(20)
    let _ = st.remove(10)
    let _ = st.insert(40)
    let mut s_hash = 5
    for k in st {
        s_hash = s_hash.wrapping_mul(13).wrapping_add(k)
    }

    // Also iterate Map<String, Item>.
    let mut objs: Map<String, Item> = Map.new()
    objs.insert(String.from("first"), Item { name: String.from("a"), qty: 2, price: 3 })
    objs.insert(String.from("second"), Item { name: String.from("b"), qty: 4, price: 5 })
    let mut obj_sum = 0
    for _, it in objs {
        obj_sum += it.qty + it.price
    }

    utf8_sum + (hash & 0xFFFF) + (s_hash & 0xFFFF) + obj_sum
}

pub fn run_all() -> i32 {
    check_vec_views() + check_map_views_entry_and_index() + check_utf8_slice_and_order()
}

pub fn trap_missing_key() -> i32 {
    let mut m: Map<String, i32> = Map.new()
    m.insert(String.from("a"), 1)
    m["missing"]
}

pub fn trap_utf8_mid() -> i32 {
    let s = String.from("é")
    s[0usize..1usize].len().to_i32()
}

pub fn trap_utf8_rev() -> i32 {
    let s = String.from("abc")
    s[2usize..1usize].len().to_i32()
}

pub fn trap_utf8_view_mid() -> i32 {
    let mut m: Map<i32, String> = Map.new()
    m.insert(1, String.from("é"))
    match m.get(1) {
        Some(s) => s[0usize..1usize].len().to_i32(),
        None => -1,
    }
}
"#;

fn check_error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    parsed
        .diagnostics
        .as_slice()
        .iter()
        .chain(hir.diagnostics.as_slice().iter())
        .chain(check.diagnostics.as_slice().iter())
        .filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned()))
        .collect()
}

fn compile_for_width(src: &str, width: PointerWidth) -> slime_mir::Module {
    let parsed = parse(FileId(0), src);
    assert!(!parsed.diagnostics.has_errors(), "parse: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "hir: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, width);
    assert!(!check.diagnostics.has_errors(), "check: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile("t06_parity", &hir, &check, BuildProfile::Dev)
        .unwrap_or_else(|d| panic!("lower: {d:?}"));
    verify_mir(&mut mir).unwrap_or_else(|d| panic!("mir: {d:?}"));
    mir
}

#[test]
fn t06_four_backend_parity_and_asan_ubsan() {
    let mir64 = compile_for_width(COLLECTION_PARITY_SRC, PointerWidth::W64);
    let mir32 = compile_for_width(COLLECTION_PARITY_SRC, PointerWidth::W32);

    // 1. VM
    let mut vm = Vm::new(&mir64);
    let Value::I32(expected_vec) = vm.call_by_name("check_vec_views", vec![]).expect("vm vec") else {
        panic!("expected i32");
    };
    let Value::I32(expected_map) = vm.call_by_name("check_map_views_entry_and_index", vec![]).expect("vm map") else {
        panic!("expected i32");
    };
    let Value::I32(expected_utf8) = vm.call_by_name("check_utf8_slice_and_order", vec![]).expect("vm utf8") else {
        panic!("expected i32");
    };
    let Value::I32(expected_all) = vm.call_by_name("run_all", vec![]).expect("vm all") else {
        panic!("expected i32");
    };
    assert_eq!(expected_vec, 1610, "vec views checksum");
    assert_eq!(expected_map, 262, "map views/entry/index checksum");
    assert_eq!(expected_all, expected_vec + expected_map + expected_utf8);

    // Traps on VM.
    for trap_fn in ["trap_missing_key", "trap_utf8_mid", "trap_utf8_rev", "trap_utf8_view_mid"] {
        let err = vm.call_by_name(trap_fn, vec![]).expect_err(trap_fn);
        assert!(
            matches!(err, VmError::Trap { code: TrapCode::OutOfBounds, .. }),
            "expected OutOfBounds for {trap_fn}, got {err:?}"
        );
    }

    // 2. Cranelift JIT with shadow & epoch memory verification (`--jit-verify`)
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions {
            verify_mode: VerifyMode::Structural,
            verify_memory: true,
            ..Default::default()
        },
    )
    .expect("cranelift compile");
    assert_eq!(session.call_by_name("run_all", vec![]).expect("jit all"), Value::I32(expected_all));
    assert_eq!(
        session.call_by_name("check_utf8_slice_and_order", vec![]).expect("jit utf8"),
        Value::I32(expected_utf8)
    );
    for trap_fn in ["trap_missing_key", "trap_utf8_mid", "trap_utf8_rev", "trap_utf8_view_mid"] {
        let err = session.call_by_name(trap_fn, vec![]).expect_err(trap_fn);
        assert!(
            err.to_string().contains("OutOfBounds") || format!("{err:?}").contains("OutOfBounds"),
            "expected OutOfBounds for jit {trap_fn}, got {err:?}"
        );
    }

    // 3. Native LLVM (-O0 + ASan/UBSan and -O3)
    let harness = format!(
        r#"
        #include <stdint.h>
        #include <stdio.h>
        extern int32_t run_all(void);
        extern int32_t check_utf8_slice_and_order(void);
        int main(void) {{
            int32_t u = check_utf8_slice_and_order();
            if (u != {expected_utf8}) {{ fprintf(stderr, "utf8: %d != %d\n", u, {expected_utf8}); return 1; }}
            int32_t a = run_all();
            if (a != {expected_all}) {{ fprintf(stderr, "all: %d != %d\n", a, {expected_all}); return 2; }}
            return 0;
        }}
        "#
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions {
            target: Target::Native,
            opt_level: opt,
            ..Default::default()
        };
        let ir = emit_module(&mir64, &opts).expect("emit native LLVM");
        if opt == OptLevel::O0 {
            let san_dir = std::env::temp_dir().join(format!("slime_t06_asan_{}", std::process::id()));
            std::fs::create_dir_all(&san_dir).expect("mkdir asan");
            let ll = san_dir.join("mod.ll");
            let main_c = san_dir.join("main.c");
            let san_bin = san_dir.join("bin");
            std::fs::write(&ll, &ir.llvm_ir).expect("write ll");
            let san_harness = format!("#include <stdio.h>\n#include <stdint.h>\n#include <stdlib.h>\nvoid __slime_trap(uint32_t code) {{ fprintf(stderr, \"TRAP code=%u\\n\", code); exit(100 + (int)code); }}\n{harness}");
            std::fs::write(&main_c, san_harness).expect("write main.c");
            let mut build = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            build.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            let build = build
                .arg(&ll)
                .arg(&main_c)
                .args(["-o"])
                .arg(&san_bin)
                .output()
                .expect("clang asan");
            assert!(
                build.status.success(),
                "clang ASan build failed:\n{}",
                String::from_utf8_lossy(&build.stderr)
            );
            let asan_opts = if cfg!(target_os = "linux") {
                "detect_leaks=1:halt_on_error=1"
            } else {
                "halt_on_error=1"
            };
            let san_run = Command::new(&san_bin)
                .env("ASAN_OPTIONS", asan_opts)
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = std::fs::remove_dir_all(&san_dir);
            assert!(
                san_run.status.success(),
                "ASan/UBSan failed: status={:?} stderr={}",
                san_run.status,
                String::from_utf8_lossy(&san_run.stderr)
            );
        }
        let out_path = std::env::temp_dir().join(format!("slime_t06_native_{}_{opt:?}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_path, &opts, Some(&harness)).expect("compile native LLVM");
        let run = Command::new(&bin.path).output().expect("run native");
        let _ = std::fs::remove_file(&bin.path);
        assert!(
            run.status.success(),
            "native {opt:?} failed: status={:?} stderr={}",
            run.status,
            String::from_utf8_lossy(&run.stderr)
        );
    }

    // 4. Freestanding wasm32 executed via Node.js
    let w_opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        ..Default::default()
    };
    let w_ir = emit_module(&mir32, &w_opts).expect("emit wasm LLVM");
    let w_dir = std::env::temp_dir().join(format!("slime_t06_wasm_{}", std::process::id()));
    std::fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("t06.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts).expect("compile wasm");
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{
                __slime_trap(code) {{ throw new Error('trap:' + code); }},
            }}
        }});
        const all = instance.exports.run_all();
        const utf8 = instance.exports.check_utf8_slice_and_order();
        if (all !== {expected_all} || utf8 !== {expected_utf8}) {{
            console.error('mismatch', {{ all, utf8 }});
            process.exit(1);
        }}
        for (const fn of ['trap_missing_key', 'trap_utf8_mid', 'trap_utf8_rev', 'trap_utf8_view_mid']) {{
            let trapped = false;
            try {{ instance.exports[fn](); }} catch (e) {{ trapped = true; }}
            if (!trapped) {{ console.error('no trap for', fn); process.exit(2); }}
        }}
        "#,
        serde_json_escape(&wasm.path.to_string_lossy())
    );
    let mjs_path = w_dir.join("check.mjs");
    std::fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = std::fs::remove_dir_all(&w_dir);
    assert!(
        node.status.success(),
        "wasm32 run failed: status={:?} stderr={}",
        node.status,
        String::from_utf8_lossy(&node.stderr)
    );
}

fn serde_json_escape(s: &str) -> String {
    format!("{s:?}")
}

#[test]
fn t06_negative_nll_and_mutability_diagnostics() {
    let cases = [
        (
            "map get view vs insert",
            r#"
struct R { s: String, n: i32 }
fn f(mut m: Map<String, R>) {
    let r = m.get("a")
    m.insert("b", R { s: String.from("b"), n: 2 })
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "map get_mut vs insert",
            r#"
fn f(mut m: Map<i32, i32>) {
    let r = m.get_mut(1)
    m.insert(2, 3)
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "map get_mut vs get",
            r#"
fn f(mut m: Map<i32, i32>) {
    let r = m.get_mut(1)
    let _r2 = m.get(2)
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "map entry vs insert",
            r#"
fn f(mut m: Map<i32, i32>) {
    let r = m.entry(1).or_insert(10)
    m.insert(2, 20)
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "vec get view vs push",
            r#"
struct R { s: String, n: i32 }
fn f(mut v: Vec<R>) {
    let r = v.get(0usize)
    v.push(R { s: String.from("x"), n: 1 })
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "vec first_mut vs clear",
            r#"
fn f(mut v: Vec<i32>) {
    let r = v.first_mut()
    v.clear()
    let _ = r
}
"#,
            "E0404",
        ),
        (
            "string range slice vs push_str",
            r#"
fn f(mut s: String) {
    let view = s[0usize..2usize]
    s.push_str("!")
    let _ = view
}
"#,
            "E0404",
        ),
        (
            "immutable map get_mut",
            r#"
fn f(m: Map<i32, i32>) {
    let _ = m.get_mut(1)
}
"#,
            "E0405",
        ),
        (
            "immutable map entry",
            r#"
fn f(m: Map<i32, i32>) {
    let _ = m.entry(1)
}
"#,
            "E0405",
        ),
        (
            "immutable vec swap",
            r#"
fn f(v: Vec<i32>) {
    v.swap(0usize, 1usize)
}
"#,
            "E0405",
        ),
        (
            "escaping map get_mut",
            r#"
fn f() -> Option<mut i32> {
    let mut m: Map<i32, i32> = Map.new()
    m.insert(1, 2)
    m.get_mut(1)
}
"#,
            "E0409",
        ),
        (
            "bound map entry used twice",
            r#"
fn f(mut m: Map<i32, i32>) {
    let e = m.entry(1)
    let _a = e.or_insert(10)
    let _b = e.or_insert(20)
}
"#,
            "E0407",
        ),
    ];
    for (name, src, expected) in cases {
        let codes = check_error_codes(src);
        assert!(
            codes.iter().any(|c| c == expected),
            "{name}: expected {expected}, got {codes:?}"
        );
    }
}
