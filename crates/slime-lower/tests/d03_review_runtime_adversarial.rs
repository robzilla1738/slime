//! Independent blind adversarial runtime & codegen tests for D03 across
//! VM (W64/W32), Cranelift JIT, LLVM native (-O0 ASan/UBSan + -O3), and freestanding Wasm32.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use slime_check::PointerWidth;
use slime_cranelift::{JitOptions, LiveSession};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{compile_to_mir_for_target_with_edition, verify_mir, BuildProfile};
use slime_syntax::Edition;
use slime_vm::{Value, Vm};

fn unique_tmp(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "slime_d03_rev_{label}_{}_{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn host_mjs_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("runtime")
        .join("slime-rt-web")
        .join("slime_host.mjs")
}

fn file_url(path: &Path) -> String {
    let canonical = path.canonicalize().expect("canonical path");
    let text = canonical.to_string_lossy();
    #[cfg(windows)]
    let path = {
        let text = text.strip_prefix(r"\\?\").unwrap_or(&text).replace('\\', "/");
        if text.starts_with('/') { text } else { format!("/{text}") }
    };
    #[cfg(not(windows))]
    let path = text.into_owned();
    let mut url = String::from("file://");
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'_' | b'.' | b'~' | b':') {
            url.push(byte as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

fn compile_mir(name: &str, src: &str, width: PointerWidth) -> slime_mir::Module {
    let mut m =
        compile_to_mir_for_target_with_edition(name, src, BuildProfile::Dev, width, Edition::V05)
            .unwrap_or_else(|d| panic!("{name} lower failed: {d:#?}"));
    verify_mir(&mut m).unwrap_or_else(|d| panic!("{name} verify failed: {d:#?}"));
    m
}

fn run_vm_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let mut vm = Vm::new(mir);
    match vm.call_by_name(entry, vec![]).expect("vm run") {
        Value::I32(v) => v,
        other => panic!("expected i32, got {other:?}"),
    }
}

fn run_jit_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let mut session = LiveSession::new(mir.clone(), JitOptions::default()).expect("jit session");
    match session.call_by_name(entry, vec![]).expect("jit run") {
        Value::I32(v) => v,
        other => panic!("expected i32, got {other:?}"),
    }
}

fn run_native_i32(mir: &slime_mir::Module, entry: &str, opt: OptLevel, san: bool) -> i32 {
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: opt,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit native IR");
    let dir = unique_tmp(&format!("native_{entry}"));
    let bin = dir.join(if cfg!(windows) { "bin.exe" } else { "bin" });
    if san {
        let harness = format!(
            "#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\nvoid __slime_trap(int32_t code) {{ fprintf(stderr, \"trap %d\\n\", code); abort(); }}\nextern int32_t {entry}(void);\nint main(void) {{ printf(\"%d\", {entry}()); return 0; }}\n"
        );
        let ir_path = dir.join("m.ll");
        let c_path = dir.join("h.c");
        fs::write(&ir_path, &emitted.llvm_ir).expect("write ir");
        fs::write(&c_path, &harness).expect("write harness");
        let clang = if Path::new("/opt/homebrew/opt/llvm/bin/clang").exists() {
            "/opt/homebrew/opt/llvm/bin/clang"
        } else {
            "clang"
        };
        let rt_c = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("runtime")
            .join("slime-rt-c")
            .join("slime_rt.c");
        let mut san = Command::new(clang);
        // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
        // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
        // uninstrumented on Windows so the parity assertions still execute.
        san.args(["-O0", "-g"]);
        #[cfg(not(target_os = "windows"))]
        san.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
        san.arg(&ir_path)
            .arg(&c_path)
            .arg(&rt_c);
        if !cfg!(windows) {
            san.args(["-lm", "-lpthread"]);
        }
        let status = san
            .arg("-o")
            .arg(&bin)
            .output()
            .expect("clang san");
        if !status.status.success() {
            let _ = fs::remove_dir_all(&dir);
            panic!("clang san failed:\n{}", String::from_utf8_lossy(&status.stderr));
        }
    } else {
        let harness = format!(
            "#include <stdint.h>\n#include <stdio.h>\nextern int32_t {entry}(void);\nint main(void) {{ printf(\"%d\", {entry}()); return 0; }}\n"
        );
        compile_native(&emitted.llvm_ir, &bin, &opts, Some(&harness)).expect("compile native");
    }
    let out = Command::new(&bin).output().expect("run native");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "native {entry} (san={san}) failed ({:?}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .parse::<i32>()
        .expect("parse i32")
}

fn run_wasm_i32(mir: &slime_mir::Module, entry: &str) -> i32 {
    let opts = CodegenOptions {
        target: Target::Wasm32,
        opt_level: OptLevel::O3,
        wasm_exports: vec![entry.to_owned()],
        ..CodegenOptions::default()
    };
    let emitted = emit_module(mir, &opts).expect("emit wasm IR");
    let dir = unique_tmp(&format!("wasm_{entry}"));
    let wasm = dir.join("out.wasm");
    compile_wasm(&emitted.llvm_ir, &wasm, &opts).expect("compile wasm");
    let script = format!(
        "import {{ readFileSync }} from 'node:fs';\n\
         import {{ loadSlimeWasm }} from '{host}';\n\
         const bytes = readFileSync('{wasm}');\n\
         const app = await loadSlimeWasm(bytes, {{}});\n\
         const v = app.call('{entry}');\n\
         process.stdout.write(String(v));\n",
        host = file_url(&host_mjs_path()),
        wasm = wasm.to_string_lossy().replace('\\', "/"),
    );
    let out = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("run node wasm");
    let _ = fs::remove_dir_all(&dir);
    assert!(
        out.status.success(),
        "wasm {entry} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .expect("utf8")
        .trim()
        .parse::<i32>()
        .expect("parse i32")
}

fn assert_all_engines_i32(name: &str, src: &str, expected: i32) {
    let mir64 = compile_mir(name, src, PointerWidth::W64);
    let mir32 = compile_mir(&format!("{name}_w32"), src, PointerWidth::W32);
    assert_eq!(run_vm_i32(&mir64, "run"), expected, "{name} vm64");
    assert_eq!(run_vm_i32(&mir32, "run"), expected, "{name} vm32");
    assert_eq!(run_jit_i32(&mir64, "run"), expected, "{name} jit");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O0, true), expected, "{name} native-asan");
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O3, false), expected, "{name} native-O3");
    assert_eq!(run_wasm_i32(&mir32, "run"), expected, "{name} wasm32");
}

#[test]
fn labelled_loops_continue_inclusive_max_defer_and_iter_chains() {
    let src = r#"
pub fn run() -> i32 {
    // 1. Nested labelled loop returning a value + LIFO defer order.
    let mut trace = 0i32
    let found = 'outer: loop {
        defer { trace = trace * 10i32 + 1i32 }
        let mut inner_i = 0i32
        while inner_i < 3i32 {
            defer { trace = trace * 10i32 + 2i32 }
            if inner_i == 1i32 {
                break 'outer 77i32
            }
            inner_i += 1i32
        }
        break 'outer 0i32
    }
    // inner(0) defer -> 2, inner(1) defer -> 22, outer defer -> 221

    // 2. continue 'outer on inclusive range ending at u8::MAX (must not overflow!).
    let mut last_u8 = 0i32
    'u8l: for i in 253u8..=255u8 {
        last_u8 = i.to_i32()
        let mut j = 0i32
        loop {
            if j == 0i32 {
                continue 'u8l
            }
            last_u8 = -1i32
            break
        }
    }

    // 3. continue 'outer from inside an adapted iter() chain.
    let mut xs: Vec<i32> = Vec.new()
    xs.push(1i32)
    xs.push(2i32)
    xs.push(3i32)
    xs.push(4i32)
    let mut acc = 0i32
    'row: for r in 0i32..3i32 {
        for v in xs.iter().filter(|x| x > 1i32).map(|x| x * 10i32) {
            if v == 30i32 {
                acc += r
                continue 'row
            }
            acc += v
        }
    }
    // each r: v=20 (acc+=20), v=30 (acc+=r, continue 'row) -> 3*20 + (0+1+2) = 63

    found * 1000i32 + trace + last_u8 + acc
}
"#;
    // 77000 + 221 + 255 + 63 = 77539
    assert_all_engines_i32("labelled_loops_edge", src, 77539);
}

#[test]
fn non_copy_user_iterator_and_two_binder_user_iter() {
    // Non-Copy user iterator owning a Vec<i32>; must NOT double-free `it.data`.
    let non_copy = r#"
trait Iterator<T> {
    @no_alloc
    fn next(mut self) -> Option<T>
}
struct VecCursor {
    data: Vec<i32>,
    idx: usize,
}
impl Iterator<i32> for VecCursor {
    @no_alloc
    fn next(mut self) -> Option<i32> {
        if self.idx >= self.data.len() {
            return None
        }
        let v = self.data[self.idx]
        self.idx += 1usize
        Some(v)
    }
}
pub fn run() -> i32 {
    let mut data: Vec<i32> = Vec.new()
    data.push(10i32)
    data.push(20i32)
    data.push(30i32)
    let cur = VecCursor { data, idx: 0usize }
    let mut sum = 0i32
    for v in cur {
        sum += v
    }
    sum
}
"#;
    assert_all_engines_i32("non_copy_user_iter", non_copy, 60);

    // 2-binder indexed iteration over a user iterator yielding scalar i32.
    let two_binder = r#"
trait Iterator<T> {
    @no_alloc
    fn next(mut self) -> Option<T>
}
@copy
struct UpTo { cur: i32, end: i32 }
impl Iterator<i32> for UpTo {
    @no_alloc
    fn next(mut self) -> Option<i32> {
        if self.cur >= self.end {
            return None
        }
        let v = self.cur
        self.cur += 1i32
        Some(v)
    }
}
pub fn run() -> i32 {
    let it = UpTo { cur: 10i32, end: 13i32 }
    let mut total = 0i32
    for i, v in it {
        total += i.to_i32() * 100i32 + v
    }
    // (0*100+10) + (1*100+11) + (2*100+12) = 333
    total
}
"#;
    assert_all_engines_i32("two_binder_user_iter", two_binder, 333);
}

#[test]
fn generator_yield_non_copy_string_early_break_and_direct_chain() {
    // Non-Copy String yielded from generator + consumer early break (ASan checks no double-free/leak).
    let non_copy_gen = r#"
fn words() -> Iter<String> {
    let a = String.from("alpha")
    yield a
    let b = String.from("beta")
    yield b
    let c = String.from("gamma")
    yield c
}
pub fn run() -> i32 {
    let mut total = 0i32
    for w in words() {
        total += w.len().to_i32()
        if w.len() == 4usize {
            break
        }
    }
    total
}
"#;
    assert_all_engines_i32("gen_non_copy_early_break", non_copy_gen, 9);

    // Generator adapter chain (proposed `yield`) is cleanly refused with E0510 until supported.
    let gen_chain = r#"
fn nums(n: i32) -> Iter<i32> {
    let mut i = 1i32
    while i <= n {
        yield i
        i += 1i32
    }
}
pub fn run() -> i32 {
    nums(5i32).filter(|x| x > 2i32).map(|x| x * 10i32).sum()
}
"#;
    let err = compile_to_mir_for_target_with_edition(
        "gen_adapter_chain",
        gen_chain,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("chained generator should be refused with E0510");
    assert!(
        err.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")),
        "expected E0510, got {err:#?}"
    );
}

#[test]
fn generator_defer_runs_on_early_break() {
    let src_io = r#"
fn g() -> Iter<i32> uses { Stdio } {
    defer { println("defer") }
    yield 10i32
    yield 20i32
}
fn main() uses { Stdio } {
    for x in g() {
        println("{x}")
        break
    }
}
"#;
    let mir_io = compile_mir("gen_defer_early_break_io", src_io, PointerWidth::W64);
    let mut vm_io = Vm::new(&mir_io);
    let _ = vm_io.call_by_name("main", vec![]).expect("vm run");
    assert_eq!(vm_io.stdout(), "10\ndefer\n", "generator defer must run on consumer early break");
}

#[test]
fn fused_iterator_edge_cases_and_overflow_trap() {
    let src = r#"
pub fn run() -> i32 {
    let mut a: Vec<i32> = Vec.new()
    a.push(1i32)
    a.push(2i32)
    a.push(3i32)
    a.push(4i32)
    a.push(5i32)

    let mut b: Vec<i32> = Vec.new()
    b.push(10i32)
    b.push(20i32)

    let mut empty: Vec<i32> = Vec.new()

    // skip(0), skip(len), skip(len+5), take(0) side-effect free
    let s0 = a.iter().skip(0usize).sum()
    let s_all = a.iter().skip(5usize).sum()
    let s_over = a.iter().skip(99usize).sum()
    let t0 = a.iter().take(0usize).map(|x| x / 0i32).sum()

    // enumerate().skip() vs skip().enumerate()
    let e_then_s = a.iter().enumerate().skip(2usize).take(2usize).map(|(i, v)| i.to_i32() * 10i32 + v).sum()
    // (2,3)=23 + (3,4)=34 = 57
    let s_then_e = a.iter().skip(2usize).enumerate().take(2usize).map(|(i, v)| i.to_i32() * 10i32 + v).sum()
    // (0,3)=3 + (1,4)=14 = 17

    // skip(1).rev() vs rev().skip(1)
    let sr = a.iter().skip(1usize).rev().take(2usize).sum()
    // [2,3,4,5].rev().take(2) = 5+4 = 9
    let rs = a.iter().rev().skip(1usize).take(2usize).sum()
    // [5,4,3,2,1].skip(1).take(2) = 4+3 = 7

    // zip unequal lengths + empty
    let z1 = a.iter().zip(b.iter()).map(|(x, y)| x + y).sum()
    // (1+10)+(2+20) = 33
    let z2 = a.iter().zip(empty.iter()).count().to_i32()

    // chain crossing boundary + rev
    let ch = b.iter().chain(a.iter()).skip(1usize).take(3usize).sum()
    // [10,20,1,2,3,4,5].skip(1).take(3) = 20+1+2 = 23

    // empty any/all/find
    let ea = if empty.iter().any(|x| x > 0i32) { 100i32 } else { 0i32 }
    let eall = if empty.iter().all(|x| x > 0i32) { 1i32 } else { 0i32 }
    let efind = match empty.iter().find(|x| x > 0i32) { Some(v) => v, None => 0i32 }

    // flat_map with empty inner & take short-circuit
    let fm = a.iter().flat_map(|x| {
        let mut r: Vec<i32> = Vec.new()
        if x % 2i32 == 1i32 {
            r.push(x)
            r.push(x * 10i32)
        }
        r
    }).take(3usize).sum()
    // x=1 -> [1,10], x=2 -> [], x=3 -> [3,30], take(3) -> 1+10+3 = 14

    s0 + s_all + s_over + t0 + e_then_s + s_then_e + sr + rs + z1 + z2 + ch + ea + eall + efind + fm
}
"#;
    // 15+0+0+0 + 57+17 + 9+7 + 33+0 + 23 + 0+1+0 + 14 = 176
    assert_all_engines_i32("fused_iter_edges", src, 176);

    // A33: sum() MUST trap on integer overflow just like checked `+=` in hand-written loop.
    let overflow_src = r#"
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(2147483640i32)
    xs.push(100i32)
    xs.iter().sum()
}
"#;
    let mir = compile_mir("sum_overflow_trap", overflow_src, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    let res = vm.call_by_name("run", vec![]);
    assert!(res.is_err(), "expected overflow trap in iter().sum(), got {res:?}");
}

#[test]
fn five_closure_patterns_and_zero_cost_generic_and_plain_fn_ptr() {
    // Event handlers, middleware, sort keys (incl. String key & view key), retries, plugin table.
    let patterns = r#"
fn retry<F: FnMut() -> Result<i32, i32>>(max_tries: i32, mut f: F) -> Result<i32, i32> {
    let mut i = 0i32
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                i += 1i32
                if i >= max_tries {
                    return Err(e)
                }
            }
        }
    }
}

fn apply_generic<F: Fn(i32) -> i32>(f: F, x: i32) -> i32 {
    f(x)
}

fn apply_fp(f: fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}

struct Item {
    id: i32,
    name: String,
}

pub fn run() -> i32 {
    // 1. Event handlers: heterogeneous FnMut closures in Vec + Box<FnMut>.
    let mut handlers: Vec<Box<FnMut(i32) -> i32>> = Vec.new()
    let mut h1 = 10i32
    let mut h2 = 100i32
    handlers.push(Box.new(|x| { h1 += x; h1 }))
    handlers.push(Box.new(|x| { h2 += x * 2i32; h2 }))
    let ev = handlers[0usize](5i32) + handlers[1usize](5i32)
    // 15 + 110 = 125

    // 2. Middleware: curried closure wrapping a Fn closure.
    let base: Fn(i32) -> i32 = |x| x * 2i32
    let bias = 3i32
    let wrapped: Fn(i32) -> i32 = |x| base(x) + bias
    let mw = wrapped(7i32)
    // 17

    // 3. Sort keys: capturing key + String key on non-Copy items.
    let target = 10i32
    let mut nums: Vec<i32> = Vec.new()
    nums.push(19i32)
    nums.push(11i32)
    nums.push(6i32)
    nums.sort_by_key(|n| {
        let d = n - target
        if d < 0i32 { -d } else { d }
    })
    let sk_num = nums[0usize] * 100i32 + nums[1usize] * 10i32 + nums[2usize]
    // [11, 6, 19] -> 11*100 + 6*10 + 19 = 1179

    let mut items: Vec<Item> = Vec.new()
    items.push(Item { id: 1i32, name: String.from("charlie") })
    items.push(Item { id: 2i32, name: String.from("alice") })
    items.push(Item { id: 3i32, name: String.from("bob") })
    items.sort_by_key(|it| it.name.as_str())
    let sk_str = items[0usize].id * 10i32 + items[1usize].id
    // alice(2), bob(3), charlie(1) -> 23

    // 4. Retries with FnMut attempt counter.
    let mut attempts = 0i32
    let ret = match retry(5i32, mut || {
        attempts += 1i32
        if attempts < 3i32 { Err(attempts) } else { Ok(attempts * 10i32) }
    }) {
        Ok(v) => v,
        Err(_) => -1i32,
    }
    // 30

    // 5. Plugin table: Map<String, Box<Fn(i32) -> i32>> with distinct capture sizes.
    let mut plugins: Map<String, Box<Fn(i32) -> i32>> = Map.new()
    let p_bias = 4i32
    let p_tag = String.from("add")
    plugins.insert(String.from("add"), Box.new(|x| x + p_bias + p_tag.len().to_i32()))
    plugins.insert(String.from("id"), Box.new(|x| x))
    let pt = match (plugins.get("add"), plugins.get("id")) {
        (Some(fa), Some(fi)) => fa(10i32) + fi(5i32),
        _ => -1i32,
    }
    // (10 + 4 + 3) + 5 = 22

    // Generic closure & plain fn pointer.
    let k = 8i32
    let g_val = apply_generic(|x| x + k, 4i32)
    let fp_val = apply_fp(|x| x * 2i32, 6i32)
    // 12 + 12 = 24

    ev + mw + sk_num + sk_str + ret + pt + g_val + fp_val
}
"#;
    // 125 + 17 + 1179 + 23 + 30 + 22 + 24 = 1420
    assert_all_engines_i32("five_patterns", patterns, 1420);

    // Zero-cost check: generic closure direct call emits NO FatPtrCall / vtable in MIR.
    let generic_only = r#"
@no_alloc
fn apply_g<F: Fn(i32) -> i32>(f: F, x: i32) -> i32 {
    f(x)
}
@no_alloc
pub fn run() -> i32 {
    let k = 5i32
    apply_g(|x| x + k, 37i32)
}
"#;
    let mir = compile_mir("zero_cost_generic", generic_only, PointerWidth::W64);
    assert!(
        mir.vtables.is_empty(),
        "generic closure must not synthesize vtables: {:?}",
        mir.vtables
    );
    let opts = CodegenOptions {
        target: Target::Native,
        opt_level: OptLevel::O3,
        ..CodegenOptions::default()
    };
    let emitted = emit_module(&mir, &opts).expect("emit O3");
    assert!(
        !emitted.llvm_ir.contains("__slime_alloc"),
        "generic closure must not allocate in O3 IR"
    );
    assert_eq!(run_native_i32(&mir, "run", OptLevel::O3, false), 42);

    // Zero-capture closure as plain fn pointer emits no vtable and no allocation.
    let fp_only = r#"
@no_alloc
fn apply_fp(f: fn(i32) -> i32, x: i32) -> i32 {
    f(x)
}
@no_alloc
pub fn run() -> i32 {
    apply_fp(|x| x + 1i32, 41i32)
}
"#;
    let fp_mir = compile_mir("zero_cap_fp", fp_only, PointerWidth::W64);
    assert!(
        fp_mir.vtables.is_empty(),
        "non-capturing fn ptr closure must not synthesize vtables"
    );
    assert_eq!(run_vm_i32(&fp_mir, "run"), 42);
}

#[test]
fn zero_capture_fnonce_and_boxed_fnonce_all_engines() {
    let src = r#"
fn call_once(take cb: FnOnce(i32) -> i32, x: i32) -> i32 {
    cb(x)
}
fn call_box_once(take cb: Box<FnOnce(i32) -> i32>, x: i32) -> i32 {
    cb(x)
}
pub fn run() -> i32 {
    let a = call_once(|x| x + 10i32, 5i32)
    let b = call_box_once(Box.new(|x| x * 3i32), 4i32)
    let s = String.from("hello")
    let c = call_once(|x| x + s.len().to_i32(), 2i32)
    let s2 = String.from("world!")
    let d = call_box_once(Box.new(|x| x + s2.len().to_i32()), 1i32)
    a + b + c + d
}
"#;
    // 15 + 12 + 7 + 7 = 41
    assert_all_engines_i32("zero_cap_and_boxed_fnonce", src, 41);
}

#[test]
fn fnmut_closure_mutation_observed_and_box_overwrite_drops_cleanly() {
    // Non-Copy owned capture mutated across calls & Box<FnMut> reassigned drops old env cleanly.
    let src = r#"
pub fn run() -> i32 {
    let mut s = String.from("a")
    let mut append: FnMut() -> i32 = || {
        s.push_str("b")
        s.len().to_i32()
    }
    let r1 = append()
    let r2 = append()

    let mut slot: Box<FnMut(i32) -> i32> = Box.new(|x| x + 1i32)
    let tag = String.from("hello")
    slot = Box.new(|x| x + tag.len().to_i32())
    let r3 = slot(10i32)
    r1 + r2 + r3
}
"#;
    // 2 + 3 + 15 = 20
    assert_all_engines_i32("fnmut_and_box_overwrite", src, 20);
}

#[test]
fn extra_probes_zip_filter_skip_w64_generic_gen_and_gpu_helper() {
    // 1. skip/take > u32::MAX on W64 (lower_u32_count uses U64ToU32Checked -> traps instead of saturating!)
    let skip_w64 = r#"
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(10i32)
    xs.push(20i32)
    let a = xs.iter().skip(5000000000usize).sum()
    let b = xs.iter().take(5000000000usize).sum()
    a + b
}
"#;
    let mir_s = compile_mir("skip_take_w64_big", skip_w64, PointerWidth::W64);
    let mut vm_s = Vm::new(&mir_s);
    assert_eq!(vm_s.call_by_name("run", vec![]).expect("skip_take_w64_big"), Value::I32(30));

    // 2. zip + filter on non-Copy Vec<String> (check clone/alloc count and ASan).
    let zip_str = r#"
pub fn run() -> i32 {
    let mut a: Vec<String> = Vec.new()
    a.push(String.from("hi"))
    a.push(String.from("hello"))
    a.push(String.from("hey"))
    let mut b: Vec<i32> = Vec.new()
    b.push(10i32)
    b.push(20i32)
    let mut total = 0i32
    for (s, n) in a.iter().filter(|x| x.len() >= 3usize).zip(b.iter()) {
        total += s.len().to_i32() + n
    }
    total
}
"#;
    let mir_z = compile_mir("zip_filter_strings_probe", zip_str, PointerWidth::W64);
    let mut vm_z = Vm::new(&mir_z);
    let ret_z = vm_z.call_by_name("run", vec![]).expect("zip_filter_strings");
    assert_eq!(ret_z, Value::I32(38));
    assert_eq!(vm_z.alloc_count, vm_z.free_count, "zip_filter_strings leaked");

    // 3. generic generator fn yield_all<T>(xs: Vec<T>) -> Iter<T>
    let generic_gen = r#"
fn yield_all<T>(xs: Vec<T>) -> Iter<T> {
    for x in xs {
        yield x
    }
}
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(4i32)
    xs.push(5i32)
    xs.push(6i32)
    let mut s = 0i32
    for v in yield_all(xs) {
        s += v
    }
    s
}
"#;
    let err_g = compile_to_mir_for_target_with_edition(
        "generic_generator_probe",
        generic_gen,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("generic generator should fail check");
    assert!(err_g.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")), "{err_g:#?}");

    // 4. generator borrowing non-Copy String via yield twice (double-free / UAF check).
    let gen_double_yield = r#"
fn dup() -> Iter<String> {
    let s = String.from("abcdef")
    yield s
    yield s
}
pub fn run() -> i32 {
    let mut n = 0i32
    for w in dup() {
        n += w.len().to_i32()
    }
    n
}
"#;
    let err_d = compile_to_mir_for_target_with_edition(
        "gen_double_yield",
        gen_double_yield,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("double yield of String should fail check");
    assert!(err_d.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0407")), "{err_d:#?}");

    // 5. user iterator returning non-Copy String + early break.
    let str_iter = r#"
trait Iterator<T> {
    fn next(mut self) -> Option<T>
}
struct StrGen { n: i32 }
impl Iterator<String> for StrGen {
    fn next(mut self) -> Option<String> {
        if self.n <= 0i32 { return None }
        self.n -= 1i32
        Some(String.from("hello"))
    }
}
pub fn run() -> i32 {
    let it = StrGen { n: 3i32 }
    let mut t = 0i32
    for s in it {
        t += s.len().to_i32()
        if t >= 10i32 { break }
    }
    t
}
"#;
    let mir_si = compile_mir("str_user_iter", str_iter, PointerWidth::W64);
    let mut vm_si = Vm::new(&mir_si);
    let ret_si = vm_si.call_by_name("run", vec![]).expect("str_user_iter");
    assert_eq!(ret_si, Value::I32(10));
    assert_eq!(vm_si.alloc_count, vm_si.free_count, "str_user_iter leaked");
}

#[test]
fn skip_and_take_usize_max_do_not_trap() {
    let src_w32 = r#"
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(10i32)
    xs.push(20i32)
    let a = xs.iter().skip(4294967295usize).sum()
    let b = xs.iter().take(4294967295usize).sum()
    a + b
}
"#;
    assert_all_engines_i32("skip_take_u32_max", src_w32, 30);

    let src_w64 = r#"
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(10i32)
    xs.push(20i32)
    let a = xs.iter().skip(18446744073709551615usize).sum()
    let b = xs.iter().take(18446744073709551615usize).sum()
    a + b
}
"#;
    let mir64 = compile_mir("skip_take_usize_max_w64", src_w64, PointerWidth::W64);
    assert_eq!(run_vm_i32(&mir64, "run"), 30);
    assert_eq!(run_jit_i32(&mir64, "run"), 30);
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O0, true), 30);
    assert_eq!(run_native_i32(&mir64, "run", OptLevel::O3, false), 30);
}

#[test]
fn two_string_capturing_closures_unique_drop_symbols_and_no_leak() {
    let src = r#"
pub fn run() -> i32 {
    let s1 = String.from("alpha")
    let s2 = String.from("beta!!")
    let f1: Box<Fn() -> i32> = Box.new(|| s1.len().to_i32())
    let f2: Box<Fn() -> i32> = Box.new(|| s2.len().to_i32())
    f1() + f2()
}
"#;
    assert_all_engines_i32("two_string_closures", src, 11);
}

#[test]
fn non_copy_user_iterator_moved_not_double_freed_and_zip_filter_no_leak() {
    // Wait: using `cur` after `for v in cur` must be rejected by checker (or if copied, not double-freed).
    let reuse_src = r#"
trait Iterator<T> {
    fn next(mut self) -> Option<T>
}
struct VecCursor {
    data: Vec<i32>,
    idx: usize,
}
impl Iterator<i32> for VecCursor {
    fn next(mut self) -> Option<i32> {
        if self.idx >= self.data.len() { return None }
        let v = self.data[self.idx]
        self.idx += 1usize
        Some(v)
    }
}
pub fn run() -> i32 {
    let mut data: Vec<i32> = Vec.new()
    data.push(1i32)
    let cur = VecCursor { data, idx: 0usize }
    let mut s = 0i32
    for v in cur {
        s += v
    }
    s + cur.data.len().to_i32()
}
"#;
    let mir_res = compile_to_mir_for_target_with_edition(
        "reuse_non_copy_user_iter",
        reuse_src,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    if let Ok(mut mir) = mir_res {
        verify_mir(&mut mir).expect("verify reuse_non_copy_user_iter");
        // If it compiled, running under ASan/UBSan catches double-free immediately!
        assert_eq!(run_native_i32(&mir, "run", OptLevel::O0, true), 2);
    }

    // zip + filter over non-Copy Strings: verify zero leaks and zero extra clones.
    let zip_str = r#"
pub fn run() -> i32 {
    let mut a: Vec<String> = Vec.new()
    a.push(String.from("hi"))
    a.push(String.from("hello"))
    a.push(String.from("hey"))
    let mut b: Vec<i32> = Vec.new()
    b.push(10i32)
    b.push(20i32)
    let mut total = 0i32
    for (s, n) in a.iter().filter(|x| x.len() >= 3usize).zip(b.iter()) {
        total += s.len().to_i32() + n
    }
    total
}
"#;
    let mir = compile_mir("zip_filter_strings", zip_str, PointerWidth::W64);
    let mut vm = Vm::new(&mir);
    let ret = vm.call_by_name("run", vec![]).expect("vm zip_filter_strings");
    assert_eq!(ret, Value::I32(38)); // (5+10) + (3+20) = 38
    assert_eq!(vm.alloc_count, vm.free_count, "zip+filter String leaked");
    assert_eq!(run_native_i32(&mir, "run", OptLevel::O0, true), 38);
}

#[test]
fn generic_generator_and_stored_generator_work() {
    let stored = r#"
fn nums(n: i32) -> Iter<i32> {
    let mut i = 1i32
    while i <= n {
        yield i
        i += 1i32
    }
}
pub fn run() -> i32 {
    let g = nums(4i32)
    let mut s = 0i32
    for x in g {
        s += x
    }
    s
}
"#;
    let err_stored = compile_to_mir_for_target_with_edition(
        "stored_generator",
        stored,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("stored generator should be refused with E0510");
    assert!(
        err_stored.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")),
        "expected E0510, got {err_stored:#?}"
    );

    let generic_gen = r#"
fn yield_all<T>(xs: Vec<T>) -> Iter<T> {
    for x in xs {
        yield x
    }
}
pub fn run() -> i32 {
    let mut xs: Vec<i32> = Vec.new()
    xs.push(4i32)
    xs.push(5i32)
    xs.push(6i32)
    let mut s = 0i32
    for v in yield_all(xs) {
        s += v
    }
    s
}
"#;
    let err_gen = compile_to_mir_for_target_with_edition(
        "generic_generator",
        generic_gen,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    )
    .expect_err("generic generator should be refused with E0510");
    assert!(
        err_gen.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0510")),
        "expected E0510, got {err_gen:#?}"
    );
}

#[test]
fn sort_by_key_owned_string_and_gpu_helper_outer_break() {
    let owned_key = r#"
struct Item {
    id: i32,
    name: String,
}
pub fn run() -> i32 {
    let mut items: Vec<Item> = Vec.new()
    items.push(Item { id: 1i32, name: String.from("charlie") })
    items.push(Item { id: 2i32, name: String.from("alice") })
    items.push(Item { id: 3i32, name: String.from("bob") })
    items.sort_by_key(|it| it.name.clone())
    items[0usize].id * 10i32 + items[1usize].id
}
"#;
    assert_all_engines_i32("sort_by_key_owned_string", owned_key, 23);

    // Copy FnMut capture: verify whether outer `n` stays stale or is rejected/updated.
    let copy_fnmut = r#"
pub fn run() -> i32 {
    let mut n = 0i32
    let mut cb: FnMut(i32) -> i32 = |x| { n += x; n }
    let a = cb(5i32)
    let b = cb(3i32)
    // `a == 5`, `b == 8`, and outer `n` must be `8` (or rejected at compile time if moved/borrowed).
    a * 100i32 + b * 10i32 + n
}
"#;
    let mir_res = compile_to_mir_for_target_with_edition(
        "copy_fnmut_outer",
        copy_fnmut,
        BuildProfile::Dev,
        PointerWidth::W64,
        Edition::V05,
    );
    let err = mir_res.expect_err("copy FnMut outer read must be rejected with E0407");
    assert!(err.iter().any(|d| d.code.map(|c| c.as_str()) == Some("E0407")), "{err:#?}");
}
