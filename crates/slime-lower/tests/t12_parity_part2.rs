//! Continuation of T12/T18 parity tests split from t11_t12_t13_t14_t20_t21_parity.rs for file size.

use std::fs;
use std::process::Command;

use slime_check::{check_module_with_options, Edition, PointerWidth};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_embed_root, BuildProfile};
use slime_syntax::parse_with_edition;
use slime_vm::{Value, Vm};

#[path = "support/t11_t12_parity.rs"]
mod support;
use support::*;


#[test]
fn verifier_225_regression_tests() {
    // Item 1: unrelated `@on_cancel` fn in module must NOT suppress E0423 on another fn.
    let global_on_cancel = r#"
@on_cancel
fn unused_cleanup() {}
@linear struct Handle { id: i32 }
pub fn f(h: Handle) {
    tasks {
        spawn { let _k = h }
    }
}
"#;
    let codes = diag_codes(&check_diags(global_on_cancel, Edition::V05, None, false));
    assert!(codes.iter().any(|c| c == "E0423"), "item 1 expected E0423, got {codes:?}");

    // Item 2: `tasks` capturing direct owned `Vec<T>` emits E0323 (pass a slice `xs[..]` instead).
    let raw_vec_cap = r#"
pub fn f() {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1i32)
    tasks {
        spawn { let _n = xs.len() }
    }
}
"#;
    let p2v = parse_with_edition(FileId(0), raw_vec_cap, Edition::V05);
    let h2v = lower_module(ModuleId(0), &p2v.module);
    let c2v = check_module_with_options(&h2v, PointerWidth::W64, Edition::V05, None, false);
    assert!(!c2v.diagnostics.has_errors(), "raw_vec_cap check: {:?}", c2v.diagnostics);
    let e2v = lower_to_mir_with_embed_root("raw_vec_cap", &h2v, &c2v, BuildProfile::Dev, None)
        .expect_err("direct Vec capture in tasks must emit E0323");
    assert!(e2v.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0323")), "got {e2v:?}");

    // Item 2 (par for): `par for` with multiple captures lowers onto `ParForReduce` cleanly.
    let par_multi = r#"
pub fn sum_multi(a: u64, b: u64) -> u64 {
    par for i in 0u64..10u64 {
        i + a + b
    }
}
"#;
    let pm = compile_mir_opts("par_multi", par_multi, PointerWidth::W64, Edition::V05, None, false);
    assert!(pm.functions.iter().any(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))));
    let mut vm_m = Vm::new(&pm);
    assert_eq!(as_u64(vm_m.call_by_name("sum_multi", vec![Value::U64(100), Value::U64(7)]).expect("vm")), 45 + 1000 + 70);
    assert_eq!(vm_m.alloc_count, vm_m.free_count, "par_multi env leak check");

    // Item 4: nested `Ptr`/`MutPtr` in Option/Vec/tuple/struct/enum/let rejected with E0221 when untrusted.
    let nested_ptrs = [
        "pub fn f(x: Option<MutPtr<u8>>) {}",
        "pub fn f(x: Vec<Ptr<u8>>) {}",
        "pub fn f(x: (i32, MutPtr<u8>)) {}",
        "struct Bad { p: Ptr<u8> }",
        "enum BadE { P(MutPtr<u8>), None }",
        "pub fn f() { let _x: Option<Ptr<u8>> = None }",
    ];
    for src in nested_ptrs {
        let codes = diag_codes(&check_diags(src, Edition::V05, None, false));
        assert!(codes.iter().any(|c| c == "E0221"), "item 4 expected E0221 for `{src}`, got {codes:?}");
    }

    // Item 5: `Lock.with` capturing outer locals works across all 4 backends (via Shared<Env>).
    let lock_cap = r#"
pub fn run_lock_cap() -> i32 {
    let delta = 17i64
    let scale = 3i64
    let lk = Lock.new(10i64)
    lk.with(|mut x| {
        x = x * scale + delta
        x
    }).to_i32()
}
"#;
    run_4_backends_i32("lock_cap", lock_cap, &[("run_lock_cap", 47)], true);

    // Item 6: `AtomicU64` returned from fn + reassigned inside fn must not double-drop or leak on VM.
    let conc_move_reassign = r#"
fn make_atomic(v: u64) -> AtomicU64 {
    let mut a = AtomicU64.new(0u64)
    a = AtomicU64.new(v)
    return a
}
pub fn check_conc_lifecycle() -> u64 {
    let a = make_atomic(77u64)
    a.load()
}
"#;
    let cm = compile_mir_opts("conc_life", conc_move_reassign, PointerWidth::W64, Edition::V05, None, false);
    let mut vm_c = Vm::new(&cm);
    assert_eq!(as_u64(vm_c.call_by_name("check_conc_lifecycle", vec![]).expect("vm")), 77);
    assert_eq!(vm_c.alloc_count, vm_c.free_count, "item 6 leak/double-free check");

    // Item 7: nested `spawn` inside `if` or inside another `spawn` is rejected with E0424.
    let nested_spawn_if = "pub fn f(cond: bool) { tasks { if cond { spawn { let _x = 1i32 } } } }";
    let codes7 = diag_codes(&check_diags(nested_spawn_if, Edition::V05, None, false));
    assert!(codes7.iter().any(|c| c == "E0424"), "item 7 if-spawn expected E0424, got {codes7:?}");
    let nested_spawn_in_spawn = "pub fn f() { tasks { spawn { spawn { let _x = 1i32 } } } }";
    let codes7b = diag_codes(&check_diags(nested_spawn_in_spawn, Edition::V05, None, false));
    assert!(codes7b.iter().any(|c| c == "E0424"), "item 7 spawn-in-spawn expected E0424, got {codes7b:?}");

    // Item 8: capability call inside FormatString is inferred on private helper and required on pub boundary.
    let fmt_cap = r#"
fn helper() -> String { "{Clock.delta_secs()}" }
pub fn exposed() -> String { helper() }
"#;
    let codes8 = diag_codes(&check_diags(fmt_cap, Edition::V05, None, false));
    assert!(codes8.iter().any(|c| c == "E0315"), "item 8 expected E0315, got {codes8:?}");

    // Item 9: unreadable asset at lowering time emits E0333 (never silently embeds empty `[]`).
    let root9 = std::env::temp_dir().join(format!("slime_t21_i9_{}", std::process::id()));
    let _ = fs::remove_dir_all(&root9);
    fs::create_dir_all(&root9).expect("mkdir");
    fs::write(root9.join("a.bin"), b"ok").expect("write");
    let src9 = r#"pub fn f() -> [u8] { embed("a.bin") }"#;
    let p9 = parse_with_edition(FileId(0), src9, Edition::V05);
    let h9 = lower_module(ModuleId(0), &p9.module);
    let c9 = check_module_with_options(&h9, PointerWidth::W64, Edition::V05, Some(root9.clone()), false);
    assert!(!c9.diagnostics.has_errors(), "item 9 check should pass before removal");
    fs::remove_file(root9.join("a.bin")).expect("remove asset");
    let e9 = lower_to_mir_with_embed_root("i9", &h9, &c9, BuildProfile::Dev, Some(root9.clone()))
        .expect_err("item 9 unreadable asset must fail lowering with E0333");
    let _ = fs::remove_dir_all(&root9);
    assert!(e9.iter().any(|d| d.code.as_ref().map(|c| c.as_str()) == Some("E0333")), "got {e9:?}");

    // Item 11: quoted string literal in SQL WHERE must NOT flag words inside quotes as unknown columns.
    let sql_quoted = r#"
struct User { id: i64, name: string }
pub fn q() -> str {
    sql_check.<User>("SELECT id FROM users WHERE name = 'hello bar world' AND id = :id")
}
"#;
    assert!(diag_codes(&check_diags(sql_quoted, Edition::V05, None, false)).is_empty(), "item 11 quoted WHERE failed");
}

#[test]
fn t12_multicapture_views_slice_parfor_and_self_assign() {
    // 1. Multi-capture `tasks { spawn }` borrowing outer `str` + `[i32]` + `Shared<Config>` + `AtomicU64` + `Chan<u64>`
    //    across all 4 backends (VM alloc==free, Cranelift --jit-verify, native -O0 ASan/UBSan + -O3, wasm32).
    let multi_src = r#"
@copy
struct Config { bias: u64, scale: u64 }

pub fn run_multicapture_tasks() -> i32 {
    let label: str = "hello"
    let nums_arr = [3i32, 4i32, 5i32]
    let nums: [i32] = nums_arr[..]
    let cfg = Shared.new(Config { bias: 10u64, scale: 2u64 })
    let total = AtomicU64.new(0u64)
    let ch: Chan<u64> = Chan.bounded(4usize)
    tasks {
        spawn {
            let c = cfg.get()
            let v = label.len().to_u64() * c.scale + c.bias
            let _p = total.fetch_add(v)
            let _s = ch.send(v)
        }
        spawn {
            let c = cfg.get()
            let arr_sum = (nums[0usize] + nums[1usize] + nums[2usize]).to_u64()
            let v = arr_sum + c.bias
            let _p = total.fetch_add(v)
            let _s = ch.send(v)
        }
    }
    let m1 = match ch.recv() { Some(x) => x, None => 0u64 }
    let m2 = match ch.recv() { Some(x) => x, None => 0u64 }
    ch.close()
    let got_total = total.load()
    if m1 + m2 != got_total { return -1i32 }
    got_total.to_i32()
}

pub fn run_self_assign() -> i32 {
    let mut a = AtomicU64.new(41u64)
    a = a
    let mut s = Shared.new(10i32)
    s = s
    a.load().to_i32() + s.get()
}

pub fn run_par_for_vec_i64() -> i32 {
    let mut xs: Vec<i64> = Vec.new()
    let mut i = 1i64
    while i <= 100i64 {
        xs.push(i)
        i += 1i64
    }
    let bias = 3i64
    let sum = par for x in xs {
        x + bias
    }
    sum.to_i32()
}

pub fn run_par_for_slice_f64() -> i32 {
    let arr = [1.0f64, 2.0f64, 4.0f64, 8.0f64, 16.0f64, 32.0f64, 64.0f64, 128.0f64]
    let sl: [f64] = arr[..]
    let scale = 2.0f64
    let sum = par for x in sl {
        x * scale
    }
    sum.to_i64().to_i32()
}
"#;
    let mir = compile_mir_opts("t12_multi", multi_src, PointerWidth::W64, Edition::V05, None, false);
    // Confirm slice & Vec `par for` emit `MirIntrinsic::ParForReduce` directly.
    let par_count = mir
        .functions
        .iter()
        .filter(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .count();
    assert_eq!(par_count, 2, "expected both Vec and slice `par for` to lower to ParForReduce");

    // Expected:
    // task1: 5*2 + 10 = 20; task2: (3+4+5) + 10 = 22 -> total = 42
    // self_assign: 41 + 10 = 51
    // par_for_vec_i64: sum_{1..100}(x+3) = 5050 + 300 = 5350
    // par_for_slice_f64: 2 * 255 = 510
    // First run the non-Vec functions with strict `alloc_count == free_count` leak check,
    // then run all 4 including `Vec::push` growth across all 4 backends (ASan/UBSan + `-O3` + JIT + wasm32).
    run_4_backends_i32(
        "t12_multi_strict",
        multi_src,
        &[
            ("run_multicapture_tasks", 42),
            ("run_self_assign", 51),
            ("run_par_for_slice_f64", 510),
        ],
        true,
    );
    run_4_backends_i32_opts(
        "t12_multi_vec",
        multi_src,
        &[("run_par_for_vec_i64", 5350)],
        true,
        false,
    );

    // 2. Verify bit-identical `f64` slice `par for` across threads = 1, 2, 4, 8, 16 on VM + native!
    let slice_f64_src = r#"
pub fn par_slice_f64_bits() -> u64 {
    let mut xs: Vec<f64> = Vec.new()
    let mut i = 1i32
    while i <= 256i32 {
        xs.push(1.0f64 / i.to_f64())
        i += 1i32
    }
    let scale = 1.5f64
    let sum = par for x in xs {
        x * scale
    }
    sum.to_bits()
}
"#;
    let smir = compile_mir_opts("t12_slice_t", slice_f64_src, PointerWidth::W64, Edition::V05, None, false);
    let mut vm = Vm::new(&smir);
    let vm_bits = as_u64(vm.call_by_name("par_slice_f64_bits", vec![]).expect("vm slice f64"));
    let par_fn = smir
        .functions
        .iter()
        .find(|f| matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. })))
        .expect("par fn");
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    for threads in [1u64, 2, 4, 8, 16] {
        let mut tm = smir.clone();
        for f in &mut tm.functions {
            if f.name == "par_slice_f64_bits" {
                for bb in &mut f.blocks {
                    if let slime_mir::Terminator::Call { callee: slime_mir::Operand::FuncRef(fid), args, .. } = &mut bb.terminator {
                        if *fid == par_fn.id {
                            args[0] = slime_mir::Operand::Const(slime_mir::ConstValue::U64(threads));
                        }
                    }
                }
            }
        }
        let ir = emit_module(&tm, &opts).expect("emit");
        let c_src = format!(
            "#include <stdint.h>\nextern uint64_t par_slice_f64_bits(void);\nint main(void) {{ return par_slice_f64_bits() == {vm_bits}ULL ? 0 : 1; }}\n"
        );
        let out_bin = std::env::temp_dir().join(format!("slime_pf_sl_t{threads}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&c_src)).expect("compile");
        let r = Command::new(&bin.path).output().expect("run");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "par_slice_f64_bits mismatch on threads={threads} vs VM {vm_bits}");
    }
}

#[test]
fn t12_parallel_unit_bodies_execute_on_all_backends() {
    let src = r#"
pub fn count() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in 0usize..8usize { let _ = a.fetch_add(1u64) }
    a.load().to_i32()
}

pub fn many_leaves() -> i32 {
    let a = AtomicU64.new(0u64)
    let start = 5u64
    let factor = 2u64
    par for i in start..=133u64 { let _ = a.fetch_add(i * factor) }
    a.load().to_i32()
}

pub fn empty_bounds() -> i32 {
    let a = AtomicU64.new(3u64)
    par for i in 4usize..4usize { let _ = a.fetch_add(100u64) }
    par for i in 7i32..=2i32 { let _ = a.fetch_add(100u64) }
    par for i in a.fetch_add(1u64)..a.fetch_add(2u64) { let _ = a.fetch_add(i) }
    par for i in 10u64..a.load() { let _ = a.fetch_add(100u64) }
    a.load().to_i32()
}

pub fn signed_range() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in -2i32..=2i32 { let _ = a.fetch_add((i + 3i32).to_u64()) }
    a.load().to_i32()
}

fn upper(mut low: u64) -> u64 {
    low = 8u64
    5u64
}

pub fn capture_lower_first() -> i32 {
    let a = AtomicU64.new(0u64)
    let mut low = 2u64
    par for i in low..upper(mut low) { let _ = a.fetch_add(i) }
    a.load().to_i32() + low.to_i32()
}

pub fn unit_tail() -> i32 {
    let a = AtomicU64.new(0u64)
    par for i in 1u64..=1u64 { a.store(i) }
    a.load().to_i32()
}

pub fn sequences() -> i32 {
    let a = AtomicU64.new(0u64)
    let xs = [1u64, 3u64, 7u64]
    par for x in xs { let _ = a.fetch_add(x) }
    let sl: [u64] = xs[1usize..]
    par for x in sl { let _ = a.fetch_add(x * 2u64) }
    let mut ys: Vec<u64> = Vec.new()
    par for y in ys { let _ = a.fetch_add(100u64) }
    ys.push(5u64)
    par for y in ys { let _ = a.fetch_add(y * 3u64) }
    a.load().to_i32()
}
"#;
    let mir = compile_mir_opts("unit_par", src, PointerWidth::W64, Edition::V05, None, false);
    let dispatches = mir.functions.iter().filter(|f| {
        matches!(f.intrinsic, Some(slime_mir::MirIntrinsic::ParForReduce { .. }))
    }).count();
    assert_eq!(dispatches, 13);
    run_4_backends_i32("unit_par", src, &[
        ("count", 8),
        ("many_leaves", 129 * (5 + 133)),
        ("empty_bounds", 9),
        ("signed_range", 15),
        ("capture_lower_first", 17),
        ("unit_tail", 1),
        ("sequences", 46),
    ], true);
}

#[test]
fn t12_indexed_parallel_ranges_distinguish_offset_from_value() {
    let src = r#"
pub fn indexed() -> i32 {
    let a = AtomicU64.new(0u64)
    par for n, i in 3u64..6u64 { let _ = a.fetch_add(n.to_u64() * 10u64 + i) }
    a.load().to_i32()
}
pub fn reduced() -> i32 {
    let start = -1i32
    par for n, i in start..=1i32 { n.to_i32() * 10i32 + i }
}
"#;
    run_4_backends_i32("indexed_par", src, &[("indexed", 42), ("reduced", 30)], true);
}

#[test]
fn t12_parallel_column_views_preserve_projection_and_declaration_order() {
    let src = r#"
@copy
struct Sample { id: i32, tag: i32, weight: i32 }

fn selected(xs: columns<Sample, weight, id>, gain: i32) -> i32 {
    let total = AtomicU64.new(0u64)
    par for i, row in xs {
        let value = row.id * gain + row.weight + i.to_i32()
        let _ = total.fetch_add(value.to_u64())
    }
    total.load().to_i32()
}

fn score(x: Sample) -> i32 { x.weight * 100i32 + x.id * 10i32 + x.tag }

pub fn rows() -> i32 {
    let mut c = columns.<Sample>.with_capacity(4u32)
    let empty = selected(c.project(weight, id), 100i32)
    c.push(Sample { id: 1i32, tag: 2i32, weight: 3i32 })
    c.push(Sample { id: 4i32, tag: 5i32, weight: 6i32 })
    let partial = selected(c.project(weight, id), 100i32)
    let full = par for row in c.project(weight, id, tag) { score(row) }
    empty + partial + full
}
"#;
    run_4_backends_i32("par_columns", src, &[("rows", 510 + 312 + 645)], true);
    for (edit, reason) in [
        ("row.tag", "absent from the column projection"),
        ("score(row)", "partial column row"),
    ] {
        let wrong = src.replace("row.id * gain", edit);
        let parsed = parse_with_edition(FileId(0), &wrong, Edition::V05);
        let hir = lower_module(ModuleId(0), &parsed.module);
        let check = check_module_with_options(&hir, PointerWidth::W64, Edition::V05, None, false);
        assert!(!check.diagnostics.has_errors(), "{:?}", check.diagnostics);
        let errors = lower_to_mir_with_embed_root("bad_projection", &hir, &check, BuildProfile::Dev, None)
            .expect_err("a partial projection does not supply the missing fields");
        assert!(errors.iter().any(|e| e.message.contains(reason)), "{errors:?}");
    }
}

#[test]
fn t12_bound_spawns_join_before_buffer_reuse() {
    let src = r#"
pub fn finish_early() -> i32 {
    let trace = AtomicU64.new(0u64)
    let text = String.from("joined")
    let label = text.as_str()
    tasks {
        let _ = spawn {
            if label == "joined" { return }
            let _ = trace.fetch_add(99u64)
        }
        spawn { let _ = trace.fetch_add(7u64) }
    }
    trace.load().to_i32()
}
pub fn observe() -> i32 {
    let mut first = [9i32, 2i32]
    let mut second = [40i32, 50i32]
    let mut selected = first.as_slice()
    selected = second.as_slice()
    let total = AtomicU64.new(0u64)
    tasks {
        let result = spawn { let _ = total.fetch_add(selected[0].to_u64()) }
        first[0] = 7
        spawn { let _ = total.fetch_add(selected[1].to_u64()) }
        let _ = spawn { let _ = total.fetch_add(3u64) }
    }
    second[0] = 100
    total.load().to_i32() + first[0] + second[0]
}
pub fn borrow_text() -> i32 {
    let mut text = String.from("slime")
    let label = text.as_str()
    let total = AtomicU64.new(0u64)
    tasks {
        let _ = spawn { total.store(label.len().to_u64()) }
    }
    text.clear()
    total.load().to_i32()
}
"#;
    run_4_backends_i32(
        "t12_bound",
        src,
        &[("observe", 200), ("borrow_text", 5), ("finish_early", 7)],
        true,
    );
}

#[test]
fn t12_generic_channel_forwarding_keeps_the_concrete_payload() {
    let source = r#"
fn publish<T>(ch: Chan<T>, x: T) -> bool { ch.send(x) }
fn relay<U>(ch: Chan<U>, x: U) -> bool { publish(ch, x) }
pub fn round_trip() -> i32 {
    let ch: Chan<u64> = Chan.bounded(2usize)
    tasks {
        spawn { let _ = relay(ch, 1099511627776u64) }
        let _ = spawn { let _ = relay(ch, 42u64) }
    }
    let a = match ch.recv() { Some(v) => v, None => 0u64 }
    let b = match ch.recv() { Some(v) => v, None => 0u64 }
    if a + b == 1099511627818u64 { 42 } else { 0 }
}
"#;
    run_4_backends_i32("generic_transfer", source, &[("round_trip", 42)], true);
}

#[test]
fn generic_channel_sender_values_keep_the_concrete_task_payload() {
    let source = r#"
fn publish<T>(ch: Chan<T>, value: T) -> bool { ch.send(value) }
fn skip<T>(ch: Chan<T>, value: T) -> bool { false }
fn apply<T>(send: fn(Chan<T>, T) -> bool, ch: Chan<T>, value: T) -> bool { send(ch, value) }
fn relay<T>(ch: Chan<T>, value: T) {
    let send = publish
    let _ = apply(send, ch, value)
}
pub fn round_trip() -> i32 {
    let narrow: Chan<i32> = Chan.bounded(2usize)
    let wide: Chan<u64> = Chan.bounded(1usize)
    tasks {
        spawn {
            let mut send: fn(Chan<i32>, i32) -> bool = skip
            send = publish
            let _ = send(narrow, -7i32)
            let _ = apply(publish, wide, 1099511627776u64)
        }
        spawn { relay(narrow, 49i32) }
    }
    narrow.close()
    wide.close()
    let a = match narrow.recv() { Some(value) => value, None => 0i32 }
    let b = match narrow.recv() { Some(value) => value, None => 0i32 }
    let c = match wide.recv() { Some(value) => value, None => 0u64 }
    let narrow_ok = (a == -7i32 && b == 49i32) || (a == 49i32 && b == -7i32)
    if narrow_ok && c == 1099511627776u64 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("generic_sender_values", source, &[("round_trip", 42)], true);
}

#[test]
fn higher_order_function_aliases_specialize_at_the_call() {
    let source = r#"
fn identity<T>(value: T) -> T { value }
fn apply<T, U>(f: fn(T) -> U, value: T) -> U { f(value) }
fn relay<T>(value: T) -> T {
    let apply_value = apply
    let alias = apply_value
    alias(identity, value)
}
fn plus_five(value: i32) -> i32 { value + 5i32 }
fn run_callback(callback: fn(i32) -> i32, value: i32) -> i32 { callback(value) }
pub fn result() -> i32 {
    let apply_value: fn(fn(i32) -> i32, i32) -> i32 = apply
    let a = apply_value(identity, 10i32)
    let b = apply_value(plus_five, 10i32)
    let extra = 5i32
    let through_closure = |value: i32| apply_value(|x: i32| x + extra, value)
    let c = run_callback(through_closure, 12i32)
    if a == 10i32 && b == 15i32 && c == 17i32 &&
        relay(1099511627776u64) == 1099511627776u64 {
        a + b + c
    } else { 0i32 }
}
"#;
    run_4_backends_i32("higher_order_aliases", source, &[("result", 42)], false);
}

#[test]
fn runtime_selected_higher_order_helpers_preserve_selection_and_arguments() {
    let source = r#"
fn yes<T>(x: T) -> bool { true }
fn no<T>(x: T) -> bool { false }
fn invoke<T>(f: fn(T) -> bool, x: T) -> bool { f(x) }
fn invert<T>(f: fn(T) -> bool, x: T) -> bool { !f(x) }
fn choose(mut count: i32, flag: bool) -> bool {
    count += 1i32
    flag
}
fn run(flag: bool) -> bool {
    let mut count = 0i32
    let alias = invert
    let mut g = if choose(mut count, flag) { invoke } else { alias }
    let mut callback = yes
    let first = g(callback, {
        g = invert
        callback = no
        1099511627776u64
    })
    let next = g(callback, 7u64)
    let inline = (if flag { invert } else { invoke })(|x: i32| x == 3i32, 3i32)
    count == 1i32 && first == flag && next && inline != flag
}
pub fn result() -> i32 {
    if run(true) && run(false) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_helpers", source, &[("result", 42)], false);
}

#[test]
fn runtime_selected_callbacks_keep_their_value_and_argument_order() {
    let source = r#"
fn first<T>(a: T, b: T) -> T { a }
fn second<T>(a: T, b: T) -> T { b }
fn apply<T>(f: fn(T, T) -> T, a: T, b: T) -> T { f(a, b) }
fn relay<T>(f: fn(T, T) -> T, a: T, b: T) -> T {
    let alias = f
    apply(alias, a, b)
}
fn select(flag: bool) -> u64 {
    let f = if flag { first } else { second }
    relay(f, 1099511627776u64, 7u64)
}
fn snapshot(flag: bool) -> i32 {
    let mut f = |a: i32, b: i32| b
    if flag { f = first }
    let x = apply(f, { f = second
        11i32 }, 13i32)
    x + apply(f, 19i32, 17i32)
}
pub fn result() -> i32 {
    if select(true) == 1099511627776u64 && select(false) == 7u64 &&
        snapshot(true) == 28i32 && snapshot(false) == 30i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_callbacks", source, &[("result", 42)], false);
}

#[test]
fn higher_order_aliases_preserve_mutation_and_transfer() {
    let source = r#"
struct Counter { value: i32 }
fn bump(mut counter: Counter, amount: i32) -> i32 {
    counter.value += amount
    counter.value
}
fn change<T>(f: fn(mut T, i32) -> i32, mut item: T, amount: i32) -> i32 {
    f(mut item, amount)
}
fn consume(take shared: Shared<i32>) -> i32 {
    let owned = shared
    owned.get()
}
fn transfer<T, U>(f: fn(take T) -> U, take value: T) -> U {
    let owned = value
    f(take owned)
}
pub fn result() -> i32 {
    let mutate = change
    let mut counter = Counter { value: 10i32 }
    let from_callback = mutate(bump, mut counter, 7i32)
    let send = transfer
    let shared = Shared.new(15i32)
    let consumed = send(consume, take shared)
    if counter.value == 17i32 && from_callback == 17i32 && consumed == 15i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("higher_order_alias_modes", source, &[("result", 42)], false);
}

#[test]
fn mutable_array_callbacks_require_exclusive_writable_storage() {
    for (body, code) in [
        ("let xs = [1i32]; update(mut xs, mut ys)", "E0405"),
        ("update(mut ys, mut ys)", "E0404"),
        ("let xs = ys[..]; update(mut ys, mut zs); let after = xs[0usize]", "E0409"),
    ] {
        let source = format!(r#"
fn pair(mut a: [i32], mut b: [i32]) {{ a[0usize] += b[0usize] }}
fn bad(flag: bool) {{
    let update = if flag {{ pair }} else {{ pair }}
    let mut ys = [3i32]
    let mut zs = [4i32]
    {body}
}}
"#);
        let errors = check_diags(&source, Edition::V05, None, false);
        assert!(diag_codes(&errors).iter().any(|c| c == code), "{body}: {errors:?}");
    }
}

#[test]
fn mutable_array_callbacks_preserve_the_backing_storage() {
    let source = r#"
fn plus(mut data: [i32], n: i32) -> i32 uses { Clock } {
    if Clock.delta_secs() != 0.25f32 { return 0i32 }
    data[0usize] += n
    data[0usize]
}
fn minus(mut data: [i32], n: i32) -> i32 uses { Clock } {
    if Clock.delta_secs() != 0.25f32 { return 0i32 }
    data[0usize] -= n
    data[0usize]
}
fn run(flag: bool) -> i32 {
    let update = if flag { plus } else { minus }
    let mut data = [20i32, 3i32]
    let answer = with { Clock.Fixed(0.25f32) } { update(mut data, data[1usize]) }
    if answer == data[0usize] { answer } else { 0i32 }
}
pub fn result() -> i32 {
    let update: Fn(mut [i32], i32) -> i32 = |mut data, n| {
        data[2usize] += n
        data[2usize]
    }
    let mut values = [8i32, 9i32, 1i32]
    let answer = update(mut values, values[2usize])
    if answer == 2i32 && values[2usize] == 2i32 && run(true) == 23i32 && run(false) == 17i32 {
        42i32
    } else { 0i32 }
}
"#;
    run_4_backends_i32("mutable_array_callbacks", source, &[("result", 42)], false);
}

#[test]
fn private_clock_returns_preserve_selection_and_call_site_scope() {
    let source = r#"
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn select(mut count: i32, flag: bool) -> fn(u64) -> f32 uses { Clock } {
    count += 1i32
    if flag { return full }
    half
}
fn relay(mut count: i32, flag: bool, depth: i32) -> fn(u64) -> f32 uses { Clock } {
    if depth == 0i32 { select(mut count, flag) }
    else { relay(mut count, flag, depth - 1i32) }
}
fn check(flag: bool, expected: f32) -> bool {
    let mut count = 0i32
    let callback = relay(mut count, flag, 2i32)
    let x = 1099511627776u64
    let first = with { Clock.Fixed(0.5f32) } { callback(x) }
    let second = with { Clock.Fixed(0.25f32) } { callback(x) }
    count == 1i32 && first == expected && second * 2.0f32 == expected
}
pub fn result() -> i32 {
    if check(true, 0.5f32) && check(false, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("private_clock_returns", source, &[("result", 42)], false);
}

#[test]
fn private_clock_returns_follow_used_fields_and_keep_host_signatures() {
    let source = r#"
struct Ops {
    read: fn(i32) -> f32 uses { Clock },
    scale: fn(i32) -> f32 uses { Clock },
    host: fn(i32) -> u64 uses { Clock }
}
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
fn host(x: i32) -> u64 uses { Clock } { Clock.now_ns() }
fn build(flag: bool) -> Ops {
    if flag { Ops { read: full, scale: half, host: host } }
    else { Ops { read: half, scale: full, host: host } }
}
fn check(flag: bool, expected: f32) -> bool {
    let ops = build(flag)
    with { Clock.Fixed(0.5f32) } {
        (ops.read)(7i32) + (ops.scale)(7i32) * 2.0f32 == expected
    }
}
fn ordinary(flag: bool) -> Ops {
    let factory = if flag { build } else { build }
    factory(flag)
}
pub fn result() -> i32 {
    let unused = ordinary(true)
    if check(true, 1.0f32) && check(false, 1.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("private_clock_records", source, &[("result", 42)], false);

    let invalid = source.replace("(ops.read)(7i32) +", "let unused = (ops.host)(7i32)\n        (ops.read)(7i32) +");
    let errors = slime_lower::compile_to_mir("returned_host_clock", &invalid)
        .expect_err("selecting the returned host-only callback must fail under Fixed");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_cross_aggregate_arguments() {
    let source = r#"
struct Ops {
    first: fn(u64) -> f32 uses { Clock },
    second: fn(u64) -> f32 uses { Clock },
    stamp: fn(u64) -> u64 uses { Clock }
}
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn host<T>(x: T) -> u64 { Clock.now_ns() }
fn read(ops: Ops, x: u64) -> f32 uses { Clock } {
    (ops.first)(x) + (ops.second)(x) * 2.0f32
}
fn relay(ops: Ops, depth: i32) -> f32 {
    if depth > 0i32 { relay(ops, depth - 1i32) }
    else { with { Clock.Fixed(0.5f32) } { read(ops, 1u64) } }
}
fn from_pair(pair: (fn(u64) -> f32 uses { Clock }, fn(u64) -> f32 uses { Clock }), x: u64) -> f32 {
    with { Clock.Fixed(0.25f32) } { (pair.1)(x) }
}
fn choose(mut count: i32, index: usize) -> usize {
    count += 1i32
    index
}
fn check(index: usize, expected: f32, pair_expected: f32) -> bool {
    let mut count = 0i32
    let table = [
        Ops { first: full, second: half, stamp: host },
        Ops { first: half, second: full, stamp: host }
    ]
    let actual = relay(table[choose(mut count, index)], 2i32)
    let projected = from_pair((table[index].first, table[index].second), 1u64)
    count == 1i32 && actual == expected && projected == pair_expected
}
pub fn result() -> i32 {
    if check(0usize, 1.0f32, 0.125f32) && check(1usize, 1.25f32, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("aggregate_arguments", source, &[("result", 42)], false);

    let invalid = source.replace("(ops.first)(x) +", "let unused = (ops.stamp)(x)\n    (ops.first)(x) +");
    let errors = slime_lower::compile_to_mir("aggregate_arguments_host", &invalid)
        .expect_err("an unsupported callback crossing a helper must still be checked");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_follow_aggregate_projections() {
    let source = r#"
struct Ops {
    read: fn(u64) -> f32 uses { Clock },
    stamp: fn(u64) -> u64 uses { Clock }
}
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn host<T>(x: T) -> u64 { Clock.now_ns() }
fn invoke<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 { f(x) }
fn choose(mut count: i32, index: usize) -> usize {
    count += 1i32
    index
}
fn observe(index: usize, expected: f32) -> bool {
    let mut count = 0i32
    let mut table = [
        Ops { read: full, stamp: host },
        Ops { read: half, stamp: host }
    ]
    let old = table[choose(mut count, index)].read
    let pair = (table[0usize].read, table[1usize].read)
    let choices = [pair.0, pair.1]
    let x = 1099511627776u64
    with { Clock.Fixed(0.5f32) } {
        let before = (table[index].read)(x)
        table[index].read = half
        let updated = (table[index].read)(x)
        let inside = with { Clock.Fixed(0.25f32) } { invoke(choices[index], x) }
        let after = old(x)
        count == 1i32 && before == expected && updated == 0.25f32 &&
            inside * 2.0f32 == expected && after == expected
    }
}
pub fn result() -> i32 {
    if observe(0usize, 0.5f32) && observe(1usize, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("aggregate_clock", source, &[("result", 42)], false);

    let invalid = source.replace("let after = old(x)", "let after = old(x)\n        let unused = (table[index].stamp)(x)");
    let errors = slime_lower::compile_to_mir("aggregate_host_clock", &invalid)
        .expect_err("selecting the sibling must require its actual clock operation");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn runtime_clock_callbacks_use_the_delta_at_each_call() {
    let source = r#"
fn full<T>(x: T) -> f32 { Clock.delta_secs() }
fn half<T>(x: T) -> f32 { Clock.delta_secs() * 0.5f32 }
fn apply<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    let alias = f
    alias(x)
}
fn nested<T>(f: fn(T) -> f32 uses { Clock }, x: T, depth: i32) -> f32 {
    if depth > 0i32 { nested(f, x, depth - 1i32) }
    else { with { Clock.Fixed(0.25f32) } { apply(f, x) } }
}
fn choose(mut count: i32, flag: bool) -> bool {
    count += 1i32
    flag
}
fn run(flag: bool, expected: f32) -> bool {
    let mut count = 0i32
    let mut f = if choose(mut count, flag) { full } else { half }
    let x = 1099511627776u64
    let inner = nested(f, x, 2i32)
    with { Clock.Fixed(0.5f32) } {
        let before = f(x)
        let scoped = with { Clock.Fixed(0.125f32) } { apply(f, x) }
        let after = apply(f, x)
        f = half
        count == 1i32 && before == expected && after == expected &&
            inner * 2.0f32 == expected && scoped * 4.0f32 == expected && f(x) == 0.25f32
    }
}
pub fn result() -> i32 {
    if run(true, 0.5f32) && run(false, 0.25f32) { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("runtime_clock", source, &[("result", 42)], false);

    let errors = slime_lower::compile_to_mir("unsupported_dynamic_clock", r#"
fn first<T>(x: T) -> u64 { Clock.now_ns() }
fn second<T>(x: T) -> u64 { Clock.now_ns() + 1u64 }
pub fn result(flag: bool) -> u64 {
    let f = if flag { first } else { second }
    with { Clock.Fixed(0.5f32) } { f(7i32) }
}
"#).expect_err("dynamic calls must respect Fixed's supported operations");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn higher_order_aliases_thread_lexical_fixed_clock_values() {
    let source = r#"
fn timed<T>(x: T) -> f32 { Clock.delta_secs() }
fn apply<T>(f: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    let callback = f
    callback(x)
}
fn relay<T>(x: T) -> f32 {
    let g = apply
    let alias = g
    alias(timed, x)
}
fn with_nested<T>(callback: fn(T) -> f32 uses { Clock }, x: T) -> f32 {
    with { Clock.Fixed(0.125f32) } { callback(x) }
}
fn invoke(f: fn(i32) -> f32) -> f32 { f(7i32) }
fn delta_input(mut evaluations: i32, delta: f32) -> f32 {
    evaluations += 1i32
    delta
}
pub fn result() -> i32 {
    let mut evaluations = 0i32
    let mut delta = 0.5f32
    let already_bound = timed
    let observed = with { Clock.Fixed(dt: delta_input(mut evaluations, delta)) } {
        delta = 0.75f32
        let before = already_bound(7i32)
        let nested = with { Clock: Clock.Fixed(dt: 0.25f32) } { relay(7i32) }
        let after = relay(7i32)
        let through_closure = invoke(|x: i32| Clock.delta_secs())
        before == 0.5f32 && nested == 0.25f32 && after == 0.5f32 && through_closure == 0.5f32
    }
    let nested_callback = with_nested(timed, 7i32)
    if observed && evaluations == 1i32 && delta == 0.75f32 && nested_callback == 0.125f32 {
        42i32
    } else { 0i32 }
}
pub fn workers() -> i32 {
    let mailbox: Chan<f32> = Chan.bounded(1usize)
    with { Clock.Fixed(0.5f32) } {
        tasks { spawn { let _ = mailbox.send(relay(7i32)) } }
    }
    mailbox.close()
    let from_task = match mailbox.recv() { Some(value) => value, None => 0.0f32 }
    if from_task == 0.5f32 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32(
        "higher_order_fixed_clock",
        source,
        &[("result", 42), ("workers", 42)],
        true,
    );

    let errors = slime_lower::compile_to_mir(
        "unsupported_fixed_clock_operation",
        "pub fn monotonic() -> u64 { with { Clock.Fixed(0) } { Clock.now_ns() } }",
    )
    .expect_err("unsupported fixed-clock operation must not fall through to a host call");
    assert!(errors.iter().any(|error| error.message.contains("Clock.Fixed does not support Clock.now_ns")));
}

#[test]
fn late_inference_preserves_wide_numbers_across_backends() {
    use std::fmt::Write;

    const STEPS: u32 = 257;
    // Only the return types constrain these unsuffixed chains. The first
    // integer exceeds u32 and each half-step would round away in f32.
    let mut src = String::from("fn identity<T>(x: T) -> T { x }\n");
    for (ty, first, increment) in [("u64", "4294967296", "3"), ("f64", "16777216.0", "0.5")] {
        writeln!(src, "fn chain_{ty}() -> {ty} {{\nlet x0 = identity({first})").expect("start chain");
        for i in 0..STEPS {
            writeln!(src, "let x{} = identity(x{i} + {increment})", i + 1).expect("extend chain");
        }
        writeln!(src, "x{STEPS}\n}}").expect("finish chain");
    }
    let integer = (1u64 << 32) + u64::from(STEPS) * 3;
    let bits = (f64::from(1 << 24) + f64::from(STEPS) * 0.5).to_bits();
    writeln!(
        src,
        "pub fn check_integer() -> i32 {{ if chain_u64() == {integer}u64 {{ 1 }} else {{ 0 }} }}
         pub fn check_float() -> i32 {{ if chain_f64().to_bits() == {bits}u64 {{ 1 }} else {{ 0 }} }}"
    )
    .expect("append host expectations");
    run_4_backends_i32("late_inference", &src, &[("check_integer", 1), ("check_float", 1)], false);
}

#[test]
fn projected_reassignment_keeps_live_siblings_across_backends() {
    let source = r#"
view struct Pair { first: str, second: str }
view struct Packet { labels: Pair, count: i32 }
view struct Slices { first: [u8], second: [u8] }
view struct Batch { slices: Slices, count: i32 }

pub fn replace_first() -> i32 {
    let mut a = String.from("old")
    let mut b = String.from("peer")
    let c = String.from("tea")
    let mut p = Pair { first: a.as_str(), second: b.as_str() }
    let before = p.first == "old" && p.second == "peer"
    p.first = c.as_str()
    a.clear()
    a.push_str("new")
    let kept = p.second == "peer" && p.first == "tea"
    b.clear()
    b.push_str("edit")
    let after = p.first == "tea" && a.as_str() == "new" && b.as_str() == "edit"
    if before && kept && after { 42 } else { 0 }
}

fn choose(flag: bool) -> i32 {
    let mut a = String.from("zero")
    let b = String.from("one")
    let c = String.from("two")
    let mut p = Packet { labels: Pair { first: a.as_str(), second: b.as_str() }, count: 3 }
    if flag { p.labels.first = c.as_str() } else { p.labels.first = p.labels.second }
    a.clear()
    a.push_str("gone")
    p.count += 1
    if p.labels.second == "one" && p.count == 4 && a.as_str() == "gone" {
        if p.labels.first == "two" { 2 } else if p.labels.first == "one" { 1 } else { 0 }
    } else { 0 }
}
pub fn select_second() -> i32 { choose(false) }
pub fn select_third() -> i32 { choose(true) }

pub fn replace_slice() -> i32 {
    let mut original = [1u8, 2u8, 3u8, 4u8]
    let sibling = [5u8, 7u8, 11u8]
    let replacement = [13u8, 17u8, 19u8, 23u8, 29u8]
    let mut batch = Batch {
        slices: Slices { first: original.as_slice(), second: sibling.as_slice() },
        count: 3,
    }
    batch.slices.first = replacement[2..4]
    original[0] = 31u8
    let replaced = batch.slices.first.len() == 2 && batch.slices.first[0] == 19u8 && batch.slices.first[1] == 23u8
    let kept = batch.slices.second[2] == 11u8 && batch.count == 3
    batch.slices.second = original
    let coerced = batch.slices.second.len() == 4 && batch.slices.second[0] == 31u8
    if replaced && kept && coerced && batch.slices.first[1] == 23u8 {
        42
    } else { 0 }
}
"#;
    run_4_backends_i32(
        "projected_reassignment",
        source,
        &[
            ("replace_first", 42),
            ("select_second", 1),
            ("select_third", 2),
            ("replace_slice", 42),
        ],
        false,
    );
}

#[test]
fn fixed_clock_extended_factories_mut_views_swaps_loans_and_carriers() {
    let source = r#"
struct Ops {
    read: fn(i32) -> f32 uses { Clock },
    scale: fn(i32) -> f32 uses { Clock },
}
struct Carrier {
    tag: String,
    read: fn(i32) -> f32 uses { Clock },
}
fn full(x: i32) -> f32 uses { Clock } { Clock.delta_secs() }
fn half(x: i32) -> f32 uses { Clock } { Clock.delta_secs() * 0.5f32 }
pub fn pub_factory(flag: bool) -> Ops {
    if flag { Ops { read: full, scale: half } }
    else { Ops { read: half, scale: full } }
}
fn make_a(mut calls: i32) -> Ops {
    calls += 1i32
    Ops { read: full, scale: half }
}
fn make_b(mut calls: i32) -> Ops {
    calls += 1i32
    Ops { read: half, scale: full }
}
fn make_carrier(flag: bool) -> Carrier {
    Carrier {
        tag: String.from("ok"),
        read: if flag { full } else { half },
    }
}
fn mutate_ops(mut ops: Ops) {
    ops.read = half
}
fn swap_ops(mut a: Ops, mut b: Ops) {
    let tmp = a.read
    a.read = b.read
    b.read = tmp
}
pub fn result() -> i32 {
    let mut calls = 0i32
    let p_ops = pub_factory(true)
    let factory = make_a
    let mut i_ops = factory(mut calls)
    let carrier = make_carrier(true)
    let mut other = make_b(mut calls)
    swap_ops(mut i_ops, mut other)
    let a = with { Clock.Fixed(0.5f32) } {
        (p_ops.read)(1i32) + (i_ops.read)(1i32) + (carrier.read)(1i32)
    }
    let b = with { Clock.Fixed(0.25f32) } {
        (other.read)(1i32)
    }
    mutate_ops(mut other)
    let c = with { Clock.Fixed(1.0f32) } {
        (other.read)(1i32)
    }
    if calls != 2i32 { return 10i32 }
    if a != 1.25f32 { return 20i32 }
    if b != 0.25f32 { return 30i32 }
    if c != 0.5f32 { return 40i32 }
    if carrier.tag != "ok" { return 50i32 }
    42i32
}
"#;
    run_4_backends_i32("fixed_clock_extended", source, &[("result", 42)], false);
}

#[test]
fn r09_dual_bounds_admit_all_children_on_every_task_backend() {
    let source = r#"
pub fn total() -> i32 {
    let live = 2u8
    let running = 1i16
    let sum = AtomicU64.new(0u64)
    tasks(running: running, max: live) {
        spawn { let _ = sum.fetch_add(12u64) }
        spawn { let _ = sum.fetch_add(13u64) }
        spawn { let _ = sum.fetch_add(17u64) }
    }
    if sum.load() == 42u64 { 42i32 } else { 0i32 }
}
"#;
    run_4_backends_i32("dual_bounds", source, &[("total", 42)], true);
}
