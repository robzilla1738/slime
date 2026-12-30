//! End-to-end exit-gate verification for Ticket 02:
//! 1. Const integer generic parameters (`const N: usize`) and `[T; N]` (incl. `@copy` & owned drops).
//! 2. Recursive heap-backed containers (`Vec<Rec<T>>`, `table<Rec<T>>`, `columns<Rec<T>>`, `Map<K, Rec<T>>`)
//!    with finite stride, direct value-recursion rejection, and zero-leak recursive RAII drop glue.
//! 3. Scoped mutable local captures in non-escaping closures (`retain_mut`, `for_each_pair_mut`,
//!    `sort_by`, and general HOF callbacks) with Law of Exclusivity `E0404` and escape `E0409`.

use std::fs;
use std::path::Path;
use std::process::Command;

use slime_check::{check_module, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target, TrapMode};
use slime_lower::{compile_to_interop, compile_to_mir, verify_mir};
use slime_syntax::parse;
use slime_vm::{Value, Vm};

fn tmp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("slime_t02_{tag}_{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).expect("mkdir temp");
    d
}

fn check_error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    let hir = lower_module(ModuleId(0), &parsed.module);
    let checked = check_module(&hir);
    hir.diagnostics
        .as_slice()
        .iter()
        .chain(checked.diagnostics.as_slice().iter())
        .filter_map(|d| d.code.map(|c| c.as_str().to_owned()))
        .collect()
}

fn run_wasm_i32(wasm_path: &Path, fn_name: &str) -> i32 {
    let script = format!(
        r#"
const fs = require("fs");
const bytes = fs.readFileSync({path:?});
(async () => {{
  const {{ instance }} = await WebAssembly.instantiate(bytes, {{}});
  console.log(instance.exports[{fn_name:?}]() | 0);
}})();
"#,
        path = wasm_path.to_str().expect("utf8 wasm path"),
    );
    let out = Command::new("node").arg("-e").arg(script).output().expect("node");
    assert!(
        out.status.success(),
        "node failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<i32>()
        .expect("wasm i32")
}

fn assert_five_backends_i32(src: &str, fn_name: &str, tag: &str) -> i32 {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));

    let mut vm = Vm::new(&m);
    let vm_val = match vm.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(x)) => x,
        other => panic!("{tag}: VM failed: {other:?}"),
    };

    let mut jit = LiveSession::new(m.clone(), JitOptions::default()).expect("jit compile");
    let jit_val = match jit.call_by_name(fn_name, vec![]) {
        Ok(Value::I32(x)) => x,
        other => panic!("{tag}: Cranelift failed: {other:?}"),
    };

    let dir = tmp_dir(tag);
    let harness = format!(
        "#include <stdio.h>\n#include <stdint.h>\nextern int32_t {fn_name}(void);\nint main(void) {{ printf(\"%d\\n\", {fn_name}()); return 0; }}\n"
    );
    let opts_o0 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O0,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_o3 = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let opts_wasm = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        wasm_exports: vec![fn_name.into()],
        ..Default::default()
    };

    let ir_nat = emit_module(&m, &opts_o3).expect("emit native IR");
    let run_nat = |opts: &CodegenOptions, name: &str| {
        let exe = dir.join(name);
        compile_native(&ir_nat.llvm_ir, &exe, opts, Some(&harness)).expect("compile_native");
        let out = Command::new(&exe).output().expect("run native");
        assert!(out.status.success(), "{tag} {name} exited {:?}", out.status);
        String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<i32>()
            .expect("native i32")
    };
    let n0 = run_nat(&opts_o0, "o0");
    let n3 = run_nat(&opts_o3, "o3");

    let ir_wasm = emit_module(&m, &opts_wasm).expect("emit wasm IR");
    let wasm_path = dir.join("mod.wasm");
    compile_wasm(&ir_wasm.llvm_ir, &wasm_path, &opts_wasm).expect("compile_wasm");
    let w = run_wasm_i32(&wasm_path, fn_name);
    let _ = fs::remove_dir_all(&dir);

    assert!(
        vm_val == jit_val && vm_val == n0 && vm_val == n3 && vm_val == w,
        "{tag}: backend mismatch VM={vm_val} Cranelift={jit_val} LLVM-O0={n0} LLVM-O3={n3} WASM32={w}"
    );
    vm_val
}

fn assert_asan_zero_leaks(src: &str, fn_name: &str, expected: i32, tag: &str) {
    let mut m = compile_to_mir(tag, src).unwrap_or_else(|ds| panic!("lower {tag} failed:\n{ds:?}"));
    verify_mir(&mut m).unwrap_or_else(|ds| panic!("verify_mir {tag} failed:\n{ds:?}"));
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        trap_mode: TrapMode::TrapCode,
        ..Default::default()
    };
    let emitted = emit_module(&m, &opts).expect("emit IR");
    let instrumented = emitted
        .llvm_ir
        .replace("call ptr @malloc(", "call ptr @test_malloc(")
        .replace("call void @free(", "call void @test_free(")
        .replace(
            "declare ptr @malloc(i64)",
            "declare ptr @test_malloc(i64)\ndeclare ptr @malloc(i64)",
        )
        .replace(
            "declare void @free(ptr)",
            "declare void @test_free(ptr)\ndeclare void @free(ptr)",
        );

    let dir = tmp_dir(&format!("asan_{tag}"));
    let ll = dir.join("mod.ll");
    let main_c = dir.join("main.c");
    let bin = dir.join("bin");
    fs::write(&ll, instrumented).expect("write ll");
    let harness = format!(
        r#"#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
static int64_t g_allocs = 0;
static int64_t g_frees = 0;
void *test_malloc(size_t n) {{
    void *p = malloc(n);
    if (p) g_allocs++;
    return p;
}}
void test_free(void *p) {{
    if (p) g_frees++;
    free(p);
}}
void __slime_trap(uint32_t code) {{
    fprintf(stderr, "SLIME_TRAP=%u\n", code);
    exit(100 + (int)code);
}}
extern int32_t {fn_name}(void);
int main(void) {{
    int32_t r = {fn_name}();
    int64_t live = g_allocs - g_frees;
    printf("RES=%d ALLOCS=%lld FREES=%lld LIVE=%lld\n", r, (long long)g_allocs, (long long)g_frees, (long long)live);
    if (r != {expected}) return 2;
    if (live != 0) return 3;
    return 0;
}}
"#
    );
    fs::write(&main_c, harness).expect("write main.c");
    let mut build = Command::new("clang");
    // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
    // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same allocation-counting
    // harness uninstrumented on Windows so the non-ASan leak assertions execute.
    build.args(["-O1", "-g", "-Wno-override-module"]);
    #[cfg(not(target_os = "windows"))]
    build.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
    let status = build
        .arg(&ll)
        .arg(&main_c)
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("clang asan");
    assert!(status.success(), "{tag}: clang ASan build failed");
    let out = Command::new(&bin)
        .env("ASAN_OPTIONS", "halt_on_error=1:abort_on_error=1")
        .output()
        .expect("run asan bin");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "{tag}: ASan check failed ({:?}):\nstdout: {}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn dsp_ring_const_generics_five_backends_and_specialization_accounting() {
    let src = include_str!("../../../packages/dsp_ring/src/lib.slime");
    let res = assert_five_backends_i32(src, "run_dsp_kernel", "dsp_ring");
    // d4 = [0,0,0,0,1,2] -> 3, d8 = [0..0] -> 0, s4 = 10, s8 = 12,
    // y1 = 0.5*4 = 2.0, y2 = 0.5*2 + 0.25*4 + 0.25*2 = 2.5 => total = 29.5 * 100 = 2950.
    assert_eq!(res, 2950);

    let mut m = slime_lower::compile_to_mir_for_target(
        "dsp_ring",
        src,
        slime_lower::BuildProfile::Release,
        PointerWidth::W64,
    )
    .expect("lower dsp_ring");
    verify_mir(&mut m).expect("verify dsp_ring");
    slime_mir::check_no_alloc(&m).expect("dsp_ring must be @no_alloc clean");

    // Verify specialization cache records distinct concrete const arguments (`4` and `8`).
    let mut sum_args: Vec<Vec<String>> = m
        .specializations
        .values()
        .filter(|s| s.template == "sum_array")
        .map(|s| s.arguments.clone())
        .collect();
    sum_args.sort();
    assert_eq!(sum_args, vec![vec!["4".to_string()], vec!["8".to_string()]]);

    let mut ring_args: Vec<Vec<String>> = m
        .specializations
        .values()
        .filter(|s| s.template == "ring_new")
        .map(|s| s.arguments.clone())
        .collect();
    ring_args.sort();
    assert_eq!(
        ring_args,
        vec![
            vec!["f32".to_string(), "4".to_string()],
            vec!["f32".to_string(), "8".to_string()],
        ]
    );
}

#[test]
fn const_generic_enum_and_owned_array_drops_zero_leaks() {
    let src = r#"
enum FixedBuf<T, const N: usize> {
    Full([T; N]),
    Empty,
}

struct Holder<const N: usize> {
    items: [String; N],
}

fn count_buf<const N: usize>(b: FixedBuf<i32, N>) -> i32 {
    match b {
        .Full(xs) => {
            let mut s = 0
            for i in 0usize..N {
                s = s + xs[i]
            }
            s
        },
        .Empty => 0,
    }
}

pub fn run_owned_arrays() -> i32 {
    let a = [String.from("alpha"), String.from("beta"), String.from("gamma")]
    let mut h = Holder {
        items: [String.from("one"), String.from("two"), String.from("three")],
    }
    h.items[1usize] = String.from("replaced-longer-string")
    let f: FixedBuf<i32, 3> = FixedBuf.Full([10, 20, 30])
    let e: FixedBuf<i32, 2> = FixedBuf.Empty
    (a[0usize].len() + h.items[1usize].len() + h.items[2usize].len()).to_i32() + count_buf(f) + count_buf(e)
}
"#;
    let res = assert_five_backends_i32(src, "run_owned_arrays", "owned_arrays");
    assert_eq!(res, 5 + 22 + 5 + 60);
    assert_asan_zero_leaks(src, "run_owned_arrays", res, "owned_arrays");
}

#[test]
fn recursive_vec_node_and_enum_ast_five_backends_and_asan_zero_leaks() {
    let src = r#"
struct Node<T> {
    label: String,
    val: T,
    children: Vec<Node<T>>,
}

enum Expr {
    Lit(i32, String),
    Group(String, Vec<Expr>),
}

fn make_tree(depth: i32, seed: i32) -> Node<i32> {
    let mut kids: Vec<Node<i32>> = Vec.new()
    if depth > 0 {
        kids.push(make_tree(depth - 1, seed + 1))
        kids.push(make_tree(depth - 1, seed + 2))
    }
    Node {
        label: String.from("node-payload"),
        val: seed,
        children: kids,
    }
}

fn sum_and_drop_tree(take n: Node<i32>) -> i32 {
    let mut acc = n.val + n.label.len().to_i32()
    let mut kids = n.children
    while !kids.is_empty() {
        match kids.pop() {
            .Some(ch) => { acc = acc + sum_and_drop_tree(take ch) },
            .None => {},
        }
    }
    acc
}

fn eval_expr(take e: Expr) -> i32 {
    match e {
        .Lit(v, tag) => v + tag.len().to_i32(),
        .Group(name, mut parts) => {
            let mut acc = name.len().to_i32()
            while !parts.is_empty() {
                match parts.pop() {
                    .Some(p) => { acc = acc + eval_expr(take p) },
                    .None => {},
                }
            }
            acc
        },
    }
}

pub fn run_recursive_ast() -> i32 {
    // 1. Build a 5-level binary tree (63 nodes, each owning a String + Vec<Node<i32>>),
    //    drop half in-place via retain_mut while counting visits into an outer local.
    let mut root = make_tree(5, 1)
    let mut visited = 0u32
    let mut dropped_val = 0
    root.children.retain_mut(|mut ch| {
        visited += 1u32
        if ch.val == 2 {
            dropped_val = dropped_val + ch.val
            true
        } else {
            false
        }
    })
    let kept_sum = sum_and_drop_tree(take root)

    // 2. Build and drop a recursive enum AST without manually popping (scope-exit RAII).
    let mut inner: Vec<Expr> = Vec.new()
    inner.push(Expr.Lit(7, String.from("a")))
    inner.push(Expr.Lit(11, String.from("bb")))
    let mut top: Vec<Expr> = Vec.new()
    top.push(Expr.Group(String.from("grp"), inner))
    top.push(Expr.Lit(5, String.from("ccc")))
    let unconsumed = Expr.Group(String.from("root"), top)

    // 3. Also evaluate and consume a second recursive enum AST.
    let mut ev_parts: Vec<Expr> = Vec.new()
    ev_parts.push(Expr.Lit(10, String.from("x")))
    ev_parts.push(Expr.Lit(20, String.from("yy")))
    let ev = eval_expr(Expr.Group(String.from("sum"), ev_parts))

    // 4. table<Node<i32>>, columns<Node<i32>>, and Map<i32, Node<i32>> with overwrite/remove/drop.
    let mut tbl = table.<Node<i32>>.with_capacity(2u32)
    let h1 = tbl.insert(make_tree(2, 10))
    let _ = tbl.insert(make_tree(2, 20))
    let _ = tbl.remove(h1)

    let mut cols = columns.<Node<i32>>.with_capacity(2u32)
    cols.push(make_tree(2, 30))
    cols.push(make_tree(2, 40))
    cols.retain_mut(|mut n| n.val == 30)

    let mut mp: Map<i32, Node<i32>> = Map.new()
    mp.insert(1, make_tree(2, 5))
    mp.insert(2, make_tree(2, 6))
    mp.insert(1, make_tree(2, 9)) // overwrite drops previous tree!
    let _ = mp.remove(2)
    let _ = unconsumed

    kept_sum + ev + visited.to_i32() + dropped_val + tbl.len().to_i32() + cols.len().to_i32() + mp.len().to_i32()
}
"#;
    let res = assert_five_backends_i32(src, "run_recursive_ast", "recursive_ast");
    assert_asan_zero_leaks(src, "run_recursive_ast", res, "recursive_ast");
}

#[test]
fn scoped_mutable_local_captures_five_backends() {
    let src = r#"
@copy
struct Pair {
    a: i32,
    b: i32,
}

fn apply_twice(f: fn(i32) -> i32, x: i32) -> i32 {
    f(f(x))
}

pub fn run_mut_captures() -> i32 {
    // 1. table.retain_mut mutating outer scalar counter + accumulator.
    let mut tbl = table.<Pair>.with_capacity(4u32)
    let _ = tbl.insert(Pair { a: 1, b: 10 })
    let _ = tbl.insert(Pair { a: 2, b: 20 })
    let _ = tbl.insert(Pair { a: 3, b: 30 })
    let _ = tbl.insert(Pair { a: 4, b: 40 })
    let mut t_calls = 0u32
    let mut t_sum = 0
    tbl.retain_mut(|mut p| {
        t_calls += 1u32
        t_sum = t_sum + p.b
        p.a % 2 == 0
    })

    // 2. table.for_each_pair_mut mutating outer counter.
    let mut pair_calls = 0u32
    tbl.for_each_pair_mut(|mut x, mut y| {
        pair_calls += 1u32
        let s = x.a + y.a
        x.b = x.b + s
        y.b = y.b + s
    })

    // 3. columns.retain_mut mutating outer scalar + aggregate struct + Vec<i32>.
    let mut cols = columns.<Pair>.with_capacity(4u32)
    cols.push(Pair { a: 5, b: 1 })
    cols.push(Pair { a: 6, b: 2 })
    cols.push(Pair { a: 7, b: 3 })
    let mut c_calls = 0u32
    let mut stats = Pair { a: 0, b: 0 }
    let mut kept_ids: Vec<i32> = Vec.new()
    cols.retain_mut(|mut r| {
        c_calls += 1u32
        stats.a = stats.a + 1
        stats.b = stats.b + r.a
        if r.a >= 6 {
            kept_ids.push(r.a)
            true
        } else {
            false
        }
    })

    // 4. Vec<Copy>.retain_mut mutating outer counter.
    let mut v: Vec<i32> = Vec.new()
    v.push(4)
    v.push(1)
    v.push(3)
    v.push(2)
    let mut v_calls = 0u32
    v.retain_mut(|mut x| {
        v_calls += 1u32
        x >= 2
    })

    // 5. slice / array / Vec sort_by mutating outer comparison counter.
    let mut comps = 0u32
    v.sort_by(|a, b| {
        comps += 1u32
        a < b
    })
    let mut arr = [9, 3, 7, 1, 5]
    let mut arr_comps = 0u32
    arr.sort_by(|a, b| {
        arr_comps += 1u32
        a < b
    })

    // 6. General non-escaping higher-order function mutating outer scalar.
    let mut hof_calls = 0u32
    let hof_val = apply_twice(|z| {
        hof_calls += 1u32
        z + 10
    }, 5)

    let c_flag = if comps > 0u32 { 1 } else { 0 }
    let a_flag = if arr_comps > 0u32 { 1 } else { 0 }
    t_calls.to_i32() + t_sum + pair_calls.to_i32() + c_calls.to_i32() + stats.a + stats.b + kept_ids.len().to_i32() + v_calls.to_i32() + c_flag + a_flag + arr[0usize] * 10 + arr[4usize] + hof_calls.to_i32() + hof_val
}
"#;
    let res = assert_five_backends_i32(src, "run_mut_captures", "mut_captures");
    // t_calls=4, t_sum=100, pair_calls=1, c_calls=3, stats.a=3, stats.b=18, kept_ids=2,
    // v_calls=4, comps>0 (1), arr_comps>0 (1), arr[0]*10=10, arr[4]=9, hof_calls=2, hof_val=25
    assert_eq!(res, 4 + 100 + 1 + 3 + 3 + 18 + 2 + 4 + 1 + 1 + 10 + 9 + 2 + 25);
}

#[test]
fn ticket02_negative_diagnostics() {
    // 1. L04: valid const-generic arithmetic `1 + 2` is normalized and accepted;
    // invalid arithmetic (division by zero / negative / overflow) is still rejected (E0320).
    let ok_codes = check_error_codes(
        r#"
struct Ring<T, const N: usize> { buf: [T; N] }
fn ok(r: Ring<f32, 1 + 2>) {}
"#,
    );
    assert!(ok_codes.is_empty(), "expected valid const arithmetic accepted, got {ok_codes:?}");
    let codes = check_error_codes(
        r#"
struct Ring<T, const N: usize> { buf: [T; N] }
fn bad(r: Ring<f32, 1 / 0>) {}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0320"), "expected E0320, got {codes:?}");

    // 2. Non-usize const generic parameter rejected (E0320).
    let codes = check_error_codes(
        r#"
struct Ring<T, const N: i32> { x: T }
"#,
    );
    assert!(codes.iter().any(|c| c == "E0320"), "expected E0320, got {codes:?}");

    // 3. Direct value-recursion still rejected with E0408.
    let codes = check_error_codes(
        r#"
struct Bad { x: Bad }
"#,
    );
    assert!(codes.iter().any(|c| c == "E0408"), "expected E0408, got {codes:?}");

    // 4. Generic struct with const param cannot cross @export boundary (E0611).
    let errs = compile_to_interop(
        "bad_const_export",
        "struct Ring<T, const N: usize> { buf: [T; N] }\n@export(\"f\")\npub fn f(r: Ring<f32, 4>) {}",
    )
    .expect_err("generic const struct export");
    assert!(errs.iter().any(|d| d.code.is_some_and(|c| c.as_str() == "E0611")));

    // 5. Under T06, Vec.get and Map.get on non-Copy values return Option<view T> (no E0401),
    // and mutating while the returned view is live is rejected with E0404.
    let codes = check_error_codes(
        r#"
struct Node { s: String, kids: Vec<Node> }
fn bad_vec(mut v: Vec<Node>) {
    let r = v.get(0usize)
    v.push(Node { s: String.from("x"), kids: Vec.new() })
    let _ = r
}
fn bad_map(mut m: Map<i32, Node>) {
    let r = m.get(1)
    m.insert(2, Node { s: String.from("y"), kids: Vec.new() })
    let _ = r
}
"#,
    );
    assert!(
        codes.iter().filter(|c| *c == "E0404").count() >= 2,
        "expected >=2 E0404, got {codes:?}"
    );

    // 6. Conflicting mutable closure capture vs outer scalar read (E0404).
    let codes = check_error_codes(
        r#"
fn pair(x: u32, f: fn() -> u32) -> u32 { x + f() }
fn bad() -> u32 {
    let mut calls = 0u32
    pair(calls, || { calls += 1u32; calls })
}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0404"), "expected E0404, got {codes:?}");

    // 7. Two closures capturing the same mutable local in one call (E0404).
    let codes = check_error_codes(
        r#"
fn both(a: fn() -> u32, b: fn() -> u32) -> u32 { a() + b() }
fn bad() -> u32 {
    let mut calls = 0u32
    both(|| { calls += 1u32; calls }, || calls)
}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0404"), "expected E0404, got {codes:?}");

    // 8. Mutating immutable outer scalar inside closure rejected (E0405).
    let codes = check_error_codes(
        r#"
fn bad() {
    let mut t = table.<i32>.new()
    let calls = 0u32
    t.retain_mut(|mut x| { calls += 1u32; x > 0 })
}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0405"), "expected E0405, got {codes:?}");

    // 9. Escaping closure mutably capturing parameter or local rejected (E0409).
    let codes = check_error_codes(
        r#"
fn esc(mut x: i32) -> fn() -> i32 {
    || { x += 1; x }
}
"#,
    );
    assert!(codes.iter().any(|c| c == "E0409"), "expected E0409, got {codes:?}");

    // 10. `sort_by` on non-Copy array elements still rejected (E0401), while Vec<String>.sort_by is now supported in T06.
    let codes = check_error_codes(
        r#"
fn bad_arr() {
    let mut xs = [String.from("b"), String.from("a")]
    xs.sort_by(|a, b| a.len() < b.len())
}
fn ok_vec() {
    let mut v: Vec<String> = Vec.new()
    v.sort_by(|a, b| a.len() < b.len())
}
"#,
    );
    assert!(
        codes.iter().any(|c| *c == "E0401"),
        "expected E0401 for non-Copy array sort_by, got {codes:?}"
    );
    assert!(
        !codes.iter().any(|c| c != "E0401"),
        "expected Vec<String>.sort_by to succeed under T06, got {codes:?}"
    );

    // 11. Escaping closures through branches, match, wrappers, and locals rejected (E0409).
    let esc_cases = [
        r#"
fn esc_if(c: bool, mut x: i32) -> fn() -> i32 {
    if c { || { x += 1; x } } else { || 0 }
}
"#,
        r#"
fn esc_match(k: i32, mut x: i32) -> fn() -> i32 {
    match k {
        0 => || { x += 1; x },
        _ => || 0,
    }
}
"#,
        r#"
fn esc_some(mut x: i32) -> Option<fn() -> i32> {
    Some(|| { x += 1; x })
}
"#,
        r#"
fn esc_tuple(mut x: i32) -> (fn() -> i32, i32) {
    (|| { x += 1; x }, 0)
}
"#,
        r#"
struct Wrap { f: fn() -> i32 }
fn esc_struct(mut x: i32) -> Wrap {
    Wrap { f: || { x += 1; x } }
}
"#,
        r#"
fn esc_local(mut x: i32) -> fn() -> i32 {
    let f = || { x += 1; x }
    f
}
"#,
        r#"
fn esc_return_local() -> fn() -> i32 {
    let mut x = 0
    let f = || { x += 1; x }
    return f
}
"#,
    ];
    for (idx, case) in esc_cases.iter().enumerate() {
        let codes = check_error_codes(case);
        assert!(
            codes.iter().any(|c| c == "E0409"),
            "case {idx}: expected E0409, got {codes:?}\n{case}"
        );
    }

    // 12. Non-escaping local closure and scalar projection from tuple containing closure stay allowed.
    let ok_codes = check_error_codes(
        r#"
fn ok_local() -> i32 {
    let mut x = 0
    let f = || { x += 1; x }
    f()
}
fn ok_tuple_scalar() -> i32 {
    let mut x = 0
    let t = (|| { x += 1; x }, 42)
    t.1
}
"#,
    );
    assert!(ok_codes.is_empty(), "expected no errors, got {ok_codes:?}");
}

#[test]
fn matching_a_borrowed_generic_enum_cannot_consume_its_payload() {
    let src = r#"
enum Data<T> { Ready(T) }
fn extract<T>(data: Data<T>) -> T {
    match data {
        .Ready(x) => x,
    }
}
pub fn run() -> String {
    let data: Data<String> = Data.Ready(String.from("text"))
    extract(data)
}
"#;
    let mut mir = compile_to_mir("borrowed_payload", src).expect("lower match");
    let errors = verify_mir(&mut mir).expect_err("cannot move a borrowed string");
    assert!(
        errors
            .iter()
            .any(|d| d.code.map(|c| c.as_str()) == Some("E_MOVE_OUT_OF_BORROW")),
        "{errors:?}"
    );
}
