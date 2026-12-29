//! Ticket T10 4-backend parity tests (VM, Cranelift `--jit-verify`, native LLVM `-O0` ASan/UBSan + `-O3`,
//! freestanding `wasm32`), fused iterator `<= 2%` codegen test, `#189` `NaN`/`Inf` float formatting,
//! `#130` struct update syntax, operator traits, `From` on `?`, target-typed `columns.with_capacity`,
//! and negative diagnostic tests (`Shared<T>` mutability, `@no_alloc`, `@gpu`, `Fn` mut capture, `FnOnce`, `Box.new`).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

use slime_check::{check_module_for_target, PointerWidth};
use slime_cranelift::{JitOptions, LiveSession, VerifyMode};
use slime_diagnostics::FileId;
use slime_hir::{lower_module, ModuleId};
use slime_llvm::{compile_native, compile_wasm, emit_module, CodegenOptions, OptLevel, Target};
use slime_lower::{lower_to_mir_with_profile, verify_mir, BuildProfile};
use slime_syntax::{format_source, parse};
use slime_vm::{Value, Vm};

/// Flagship 1: Plugin host (`< 200` lines) — borrowed `dyn Plugin` + owned `Vec<Box<dyn Plugin>>`.
const PLUGIN_HOST_SRC: &str = r#"
trait Plugin {
    fn score(self, x: i32) -> i32
    fn tag(self) -> i32
}

@copy
struct Adder {
    bias: i32,
}

impl Plugin for Adder {
    fn score(self, x: i32) -> i32 { x + self.bias }
    fn tag(self) -> i32 { 1i32 }
}

@copy
struct Scaler {
    factor: i32,
}

impl Plugin for Scaler {
    fn score(self, x: i32) -> i32 { x * self.factor }
    fn tag(self) -> i32 { 2i32 }
}

fn eval_borrowed(p: dyn Plugin, x: i32) -> i32 {
    p.score(x) + p.tag() * 10i32
}

pub fn run_plugin_host() -> i32 {
    let a = Adder { bias: 5i32 }
    let s = Scaler { factor: 3i32 }
    let borrowed = eval_borrowed(a, 7i32) + eval_borrowed(s, 4i32)

    let mut plugins: Vec<Box<dyn Plugin>> = Vec.new()
    let b1: Box<dyn Plugin> = Box.new(Adder { bias: 2i32 })
    let b2: Box<dyn Plugin> = Box.new(Scaler { factor: 4i32 })
    plugins.push(b1)
    plugins.push(b2)
    let mut repl: Box<dyn Plugin> = Box.new(Adder { bias: 99i32 })
    repl = Box.new(Scaler { factor: 5i32 })
    let repl_val = repl.score(2i32)
    let mut owned = 0i32
    let mut i = 0usize
    while i < plugins.len() {
        owned = owned + plugins[i].score(10i32) + plugins[i].tag()
        i += 1usize
    }
    borrowed + owned + repl_val
}
"#;

/// Flagship 2: UI event bus (`< 200` lines) — stored `Fn`, `FnMut`, `FnOnce`, struct fields & returned closures.
const EVENT_BUS_SRC: &str = r#"
struct Button {
    on_click: Fn(i32) -> i32,
}

fn make_adder(k: i32) -> Fn(i32) -> i32 {
    |x| x + k
}

fn make_counter(start: i32) -> FnMut(i32) -> i32 {
    let mut acc = start
    |delta| {
        acc = acc + delta
        acc
    }
}

fn run_once(take cb: FnOnce(i32) -> i32, v: i32) -> i32 {
    cb(v)
}

pub fn run_event_bus() -> i32 {
    let btn = Button { on_click: make_adder(10i32) }
    let r_btn = btn.on_click(7i32)

    let mut listeners: Vec<Fn(i32) -> i32> = Vec.new()
    listeners.push(make_adder(1i32))
    listeners.push(make_adder(5i32))
    let mut r_list = 0i32
    let mut i = 0usize
    while i < listeners.len() {
        r_list = r_list + listeners[i](20i32)
        i += 1usize
    }

    let mut ctr = make_counter(100i32)
    let c1 = ctr(3i32)
    let c2 = ctr(7i32)
    let c3 = ctr(-2i32)

    let base = 50i32
    let once_cb: FnOnce(i32) -> i32 = |x| x + base
    let r_once = run_once(once_cb, 9i32)

    r_btn + r_list + c1 + c2 + c3 + r_once
}
"#;

/// Flagship 3: Pratt expression evaluator (`< 200` lines) — acyclic `Shared<T>`, operator traits,
/// `From` conversion on `?`, struct update `..prev`, and target-typed `columns.with_capacity`.
const PRATT_SRC: &str = r#"
trait Add {
    fn add(self, rhs: Self) -> Self
}
trait Sub {
    fn sub(self, rhs: Self) -> Self
}
trait Mul {
    fn mul(self, rhs: Self) -> Self
}
trait Neg {
    fn neg(self) -> Self
}
trait Index {
    fn index(self, i: i32) -> i32
}
trait From {
    fn from(e: ParseErr) -> EvalErr
}

@copy
struct Val {
    n: i32,
}

impl Add for Val {
    fn add(self, rhs: Val) -> Val { Val { n: self.n + rhs.n } }
}
impl Sub for Val {
    fn sub(self, rhs: Val) -> Val { Val { n: self.n - rhs.n } }
}
impl Mul for Val {
    fn mul(self, rhs: Val) -> Val { Val { n: self.n * rhs.n } }
}
impl Neg for Val {
    fn neg(self) -> Val { Val { n: -self.n } }
}

@copy
struct TokBuf {
    a: i32,
    b: i32,
    c: i32,
}

impl Index for TokBuf {
    fn index(self, i: i32) -> i32 {
        if i == 0i32 { self.a } else if i == 1i32 { self.b } else { self.c }
    }
}

@copy
struct ParseErr {
    code: i32,
}

@copy
struct EvalErr {
    code: i32,
}

impl From for EvalErr {
    fn from(e: ParseErr) -> EvalErr { EvalErr { code: e.code + 100i32 } }
}

@copy
struct ExprNode {
    lhs: i32,
    op: i32,
    rhs: i32,
}

@copy
struct Particle {
    x: f32,
    y: f32,
}

fn read_tok(t: i32) -> Result<i32, ParseErr> {
    if t < 0i32 { Err(ParseErr { code: 7i32 }) } else { Ok(t) }
}

fn eval_tok(t: i32) -> Result<i32, EvalErr> {
    let v = read_tok(t)?
    Ok(v * 2i32)
}

pub fn run_pratt() -> i32 {
    let base = ExprNode { lhs: 3i32, op: 1i32, rhs: 4i32 }
    let patched = ExprNode { rhs: 9i32, ..base }
    let s1 = Shared.new(patched)
    let s2 = s1.clone()
    let rc_sum = s1.ref_count().to_i32() + s2.ref_count().to_i32()
    let got = s2.get()

    let v1 = Val { n: got.lhs }
    let v2 = Val { n: got.rhs }
    let arith = -((v1 + v2) * Val { n: 2i32 } - Val { n: 3i32 })

    let toks = TokBuf { a: 5i32, b: 8i32, c: 13i32 }
    let tok_sum = toks[0i32] + toks[2i32]

    let ok_r = match eval_tok(4i32) {
        Ok(x) => x,
        Err(e) => e.code,
    }
    let err_r = match eval_tok(-1i32) {
        Ok(x) => x,
        Err(e) => e.code,
    }

    let mut cols: columns<Particle> = columns.with_capacity(16usize)
    cols.push(Particle { x: 1.0f32, y: 2.0f32 })
    let clen = cols.len().to_i32()

    rc_sum + arith.n + tok_sum + ok_r + err_r + clen
}
"#;

/// Fused iterator chains + `#189` float `:.1` edge cases (`NaN`, `Inf`, `-Inf`, huge).
const ITER_AND_FMT_SRC: &str = r#"
pub fn iter_pipeline(xs: [i32; 16]) -> i32 {
    xs.iter().filter(|x| x > 0i32).map(|x| x * 3i32 + 1i32).sum()
}

pub fn manual_loop(xs: [i32; 16]) -> i32 {
    let mut acc = 0i32
    let mut i = 0usize
    while i < 16usize {
        let x = xs[i]
        if x > 0i32 {
            acc = acc + (x * 3i32 + 1i32)
        }
        i += 1usize
    }
    acc
}

pub fn run_iter_all() -> i32 {
    let arr = [1i32, -2i32, 3i32, 0i32, 5i32, -4i32, 2i32, 6i32, -1i32, 4i32, 7i32, -3i32, 8i32, 0i32, 9i32, -5i32]
    let p = iter_pipeline(arr)
    let m = manual_loop(arr)
    let folded = arr.iter().filter(|x| x > 2i32).fold(10i32, |acc, x| acc + x)
    let cnt = arr.iter().filter(|x| x > 0i32).count().to_i32()
    let has_big = if arr.iter().any(|x| x == 9i32) { 1i32 } else { 0i32 }
    let all_lt = if arr.iter().all(|x| x < 20i32) { 1i32 } else { 0i32 }
    let doubled = arr.iter().filter(|x| x > 5i32).map(|x| x * 2i32).collect()
    let vec_sum = doubled.iter().filter(|x| x >= 14i32).map(|x| x + 1i32).sum()
    let mut dsum = 0i32
    let mut i = 0usize
    while i < doubled.len() {
        dsum = dsum + doubled[i]
        i += 1usize
    }
    if p != m { return -1i32 }
    p + folded + cnt + has_big + all_lt + dsum + vec_sum
}

pub fn run_fmt_special_floats() -> i32 {
    let nan = 0.0f64 / 0.0f64
    let pinf = 1.0f64 / 0.0f64
    let ninf = -1.0f64 / 0.0f64
    let huge = 1.0e20f64
    let s1 = "{nan:.1}"
    let s2 = "{pinf:.1}"
    let s3 = "{ninf:.1}"
    let s4 = "{huge:.1}"
    let ok1 = if s1 == "NaN" { 1i32 } else { 0i32 }
    let ok2 = if s2 == "Inf" { 2i32 } else { 0i32 }
    let ok3 = if s3 == "-Inf" { 4i32 } else { 0i32 }
    let ok4 = if s4 == "100000000000000000000.0" { 8i32 } else { 0i32 }
    ok1 + ok2 + ok3 + ok4
}
"#;

fn compile_mir_with_edition(name: &str, src: &str, pw: PointerWidth, ed: slime_syntax::Edition) -> slime_mir::Module {
    let parsed = slime_syntax::parse_with_edition(FileId(0), src, ed);
    assert!(!parsed.diagnostics.has_errors(), "{name} parse errors: {:?}", parsed.diagnostics);
    let hir = lower_module(ModuleId(0), &parsed.module);
    assert!(!hir.diagnostics.has_errors(), "{name} hir errors: {:?}", hir.diagnostics);
    let check = check_module_for_target(&hir, pw);
    assert!(!check.diagnostics.has_errors(), "{name} check errors: {:?}", check.diagnostics);
    let mut mir = lower_to_mir_with_profile(name, &hir, &check, BuildProfile::Dev)
        .unwrap_or_else(|e| panic!("{name} lower errors: {e:?}"));
    let v = verify_mir(&mut mir);
    assert!(v.is_ok(), "{name} MIR verify failed: {v:?}");
    mir
}

fn error_codes(src: &str) -> Vec<String> {
    let parsed = parse(FileId(0), src);
    if parsed.diagnostics.has_errors() {
        return parsed.diagnostics.as_slice().iter().filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned())).collect();
    }
    let hir = lower_module(ModuleId(0), &parsed.module);
    let check = check_module_for_target(&hir, PointerWidth::W64);
    check.diagnostics.as_slice().iter().filter_map(|d| d.code.as_ref().map(|c| c.as_str().to_owned())).collect()
}

fn as_i32(v: Value) -> i32 {
    match v {
        Value::I32(x) => x,
        other => panic!("expected I32, got {other:?}"),
    }
}

fn run_all_4_backends_ed(label: &str, src: &str, ed: slime_syntax::Edition, fns: &[(&str, i32)]) {
    let mir64 = compile_mir_with_edition(label, src, PointerWidth::W64, ed);
    let mir32 = compile_mir_with_edition(label, src, PointerWidth::W32, ed);

    // 1. VM (verifying `alloc_count == free_count` for T10 heap allocations!)
    let mut vm = Vm::new(&mir64);
    for &(fname, want) in fns {
        let got = as_i32(vm.call_by_name(fname, vec![]).unwrap_or_else(|e| panic!("{label}::{fname} vm: {e:?}")));
        assert_eq!(got, want, "{label}::{fname} VM mismatch");
    }
    assert_eq!(
        vm.alloc_count, vm.free_count,
        "{label} VM leak detected: allocs={} frees={}",
        vm.alloc_count, vm.free_count
    );

    // 2. Cranelift JIT (`--jit-verify`)
    let mut session = LiveSession::new(
        mir64.clone(),
        JitOptions { verify_mode: VerifyMode::Structural, verify_memory: true, ..Default::default() },
    )
    .unwrap_or_else(|e| panic!("{label} Cranelift compile failed: {e:?}"));
    for &(fname, want) in fns {
        let got = as_i32(session.call_by_name(fname, vec![]).unwrap_or_else(|e| panic!("{label}::{fname} jit: {e:?}")));
        assert_eq!(got, want, "{label}::{fname} Cranelift mismatch");
    }

    // 3. Native LLVM `-O0` ASan/UBSan + `-O3`
    let mut c_decls = String::new();
    let mut c_checks = String::new();
    for (idx, &(fname, want)) in fns.iter().enumerate() {
        c_decls.push_str(&format!("extern int32_t {fname}(void);\n"));
        c_checks.push_str(&format!("    if ({fname}() != {want}) return {};\n", idx + 1));
    }
    let harness = format!("#include <stdint.h>\n{c_decls}int main(void) {{\n{c_checks}    return 0;\n}}\n");
    let san_harness = format!(
        "{}\n{harness}", include_str!("sanitizer_trap.h")
    );
    for opt in [OptLevel::O0, OptLevel::O3] {
        let opts = CodegenOptions { target: Target::Native, opt_level: opt, ..Default::default() };
        let ir = emit_module(&mir64, &opts).unwrap_or_else(|e| panic!("{label} emit native {opt:?}: {e:?}"));
        if opt == OptLevel::O0 {
            let dir = std::env::temp_dir().join(format!("slime_t10_{label}_asan_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("mkdir");
            let ll = dir.join("mod.ll");
            let mc = dir.join("main.c");
            let bin = dir.join("bin");
            fs::write(&ll, &ir.llvm_ir).expect("write ll");
            fs::write(&mc, &san_harness).expect("write c");
            let mut b = Command::new("clang");
            // Windows MSVC CI's clang has no linkable/runnable ASan+UBSan runtime
            // (LNK1181 / STATUS_ENTRYPOINT_NOT_FOUND); run the same harness
            // uninstrumented on Windows so the parity assertions still execute.
            b.args(["-O1", "-g", "-Wno-override-module"]);
            #[cfg(not(target_os = "windows"))]
            b.args(["-fsanitize=address,undefined", "-fno-omit-frame-pointer"]);
            b.arg(&ll).arg(&mc);
            if !cfg!(windows) {
                b.arg("-lm");
            }
            let b = b.arg("-o").arg(&bin).output().expect("clang asan");
            assert!(b.status.success(), "{label} ASan build failed:\n{}", String::from_utf8_lossy(&b.stderr));
            let r = Command::new(&bin)
                .env("ASAN_OPTIONS", "halt_on_error=1:detect_leaks=0")
                .env("UBSAN_OPTIONS", "halt_on_error=1:print_stacktrace=1")
                .output()
                .expect("run asan");
            let _ = fs::remove_dir_all(&dir);
            assert!(r.status.success(), "{label} ASan run failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
        }
        let out_bin = std::env::temp_dir().join(format!("slime_t10_{label}_{opt:?}_{}", std::process::id()));
        let bin = compile_native(&ir.llvm_ir, &out_bin, &opts, Some(&harness))
            .unwrap_or_else(|e| panic!("{label} compile native {opt:?}: {e:?}"));
        let r = Command::new(&bin.path).output().expect("run native");
        let _ = fs::remove_file(&bin.path);
        assert!(r.status.success(), "{label} native {opt:?} failed: {:?} {}", r.status, String::from_utf8_lossy(&r.stderr));
    }

    // 4. Freestanding `wasm32` executed via Node.js
    let w_opts = CodegenOptions { target: Target::Wasm32, opt_level: OptLevel::O3, ..Default::default() };
    let w_ir = emit_module(&mir32, &w_opts).unwrap_or_else(|e| panic!("{label} emit wasm: {e:?}"));
    let w_dir = std::env::temp_dir().join(format!("slime_t10_{label}_wasm_{}", std::process::id()));
    let _ = fs::remove_dir_all(&w_dir);
    fs::create_dir_all(&w_dir).expect("mkdir wasm");
    let w_path = w_dir.join("mod.wasm");
    let wasm = compile_wasm(&w_ir.llvm_ir, &w_path, &w_opts)
        .unwrap_or_else(|e| panic!("{label} compile wasm: {e:?}"));
    let mut js_checks = String::new();
    for (idx, &(fname, want)) in fns.iter().enumerate() {
        js_checks.push_str(&format!(
            "if (instance.exports.{fname}() !== {want}) {{ console.error('{fname}', instance.exports.{fname}(), 'want', {want}); process.exit({}); }}\n",
            idx + 1
        ));
    }
    let mjs = format!(
        r#"
        import fs from 'node:fs';
        const bytes = fs.readFileSync({:?});
        const {{ instance }} = await WebAssembly.instantiate(bytes, {{
            env: {{ __slime_trap(code) {{ throw new Error('trap:' + code); }} }}
        }});
        {js_checks}
        "#,
        wasm.path.to_string_lossy()
    );
    let mjs_path = w_dir.join("check.mjs");
    fs::write(&mjs_path, mjs).expect("write mjs");
    let node = Command::new("node").arg(&mjs_path).output().expect("node");
    let _ = fs::remove_dir_all(&w_dir);
    assert!(node.status.success(), "{label} wasm failed: {:?} {}", node.status, String::from_utf8_lossy(&node.stderr));
}

fn run_all_4_backends(label: &str, src: &str, fns: &[(&str, i32)]) {
    run_all_4_backends_ed(label, src, slime_syntax::Edition::V04, fns);
}

#[test]
fn t10_flagship_programs_4_backend_parity() {
    assert!(PLUGIN_HOST_SRC.lines().count() < 200);
    assert!(EVENT_BUS_SRC.lines().count() < 200);
    assert!(PRATT_SRC.lines().count() < 200);

    // Plugin host:
    // eval_borrowed(Adder{5}, 7) = 12 + 10 = 22
    // eval_borrowed(Scaler{3}, 4) = 12 + 20 = 32
    // owned: Adder{2}.score(10)+1 = 13, Scaler{4}.score(10)+2 = 42 -> 55; repl = 10
    // total = 22 + 32 + 55 + 10 = 119
    run_all_4_backends("plugin_host", PLUGIN_HOST_SRC, &[("run_plugin_host", 119)]);

    // Event bus:
    // btn: 10+7 = 17
    // listeners: 21 + 25 = 46
    // counter: 103 + 110 + 108 = 321
    // once: 9 + 50 = 59
    // total = 17 + 46 + 321 + 59 = 443
    run_all_4_backends("event_bus", EVENT_BUS_SRC, &[("run_event_bus", 443)]);

    // Pratt evaluator:
    // rc_sum = 2 + 2 = 4
    // patched = {3, 1, 9}; arith = -((3+9)*2 - 3) = -21
    // tok_sum = 5 + 13 = 18
    // ok_r = 8, err_r = 107, clen = 1
    // total = 4 + (-21) + 18 + 8 + 107 + 1 = 117
    run_all_4_backends("pratt", PRATT_SRC, &[("run_pratt", 117)]);

    // Fused iterator chains + #189 NaN/Inf/-Inf/finite huge :.1 formatting:
    // positives: 1,3,5,2,4,6,7,8,9 (cnt=9)
    // mapped (3x+1): 4,10,16,7,13,19,22,25,28 -> sum = 144
    // folded (>2): 10+3+5+6+4+7+8+9 = 52
    // has_big = 1, all_lt = 1, doubled (>5: 6,7,8,9 -> 12,14,16,18 -> 60)
    // vec_sum (>=14: 14,16,18 -> 15,17,19 -> 51)
    // total = 144 + 52 + 9 + 1 + 1 + 60 + 51 = 318
    run_all_4_backends_ed(
        "iter_fmt",
        ITER_AND_FMT_SRC,
        slime_syntax::Edition::V05,
        &[("run_iter_all", 318), ("run_fmt_special_floats", 15)],
    );
}

#[test]
fn t10_fused_iterator_matches_manual_loop_within_2_percent() {
    let mir = compile_mir_with_edition("iter_codegen", ITER_AND_FMT_SRC, PointerWidth::W64, slime_syntax::Edition::V05);
    let opts = CodegenOptions { target: Target::Native, opt_level: OptLevel::O3, ..Default::default() };
    let ir = emit_module(&mir, &opts).expect("emit native O3");
    let dir = std::env::temp_dir().join(format!("slime_t10_iter_cg_{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("mkdir");
    let ll = dir.join("mod.ll");
    let obj = dir.join("mod.o");
    fs::write(&ll, &ir.llvm_ir).expect("write ll");
    let b = Command::new("clang")
        .args(["-O3", "-c", "-Wno-override-module"])
        .arg(&ll)
        .arg("-o")
        .arg(&obj)
        .output()
        .expect("clang -O3 -c");
    assert!(b.status.success(), "clang -O3 -c failed:\n{}", String::from_utf8_lossy(&b.stderr));

    // Use `llvm-nm` to get exact start addresses (works on both ELF and Mach-O where symbol 0 prints `<ltmp0>`).
    let nm = Command::new("llvm-nm")
        .args(["-n"])
        .arg(&obj)
        .output()
        .expect("llvm-nm");
    let nm_text = String::from_utf8_lossy(&nm.stdout);
    let mut syms: Vec<(u64, String)> = Vec::new();
    for line in nm_text.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(addr_s), Some(_kind), Some(name)) = (parts.next(), parts.next(), parts.next()) {
            let clean = name.trim_start_matches('_');
            if clean.starts_with("ltmp") {
                continue;
            }
            if let Ok(addr) = u64::from_str_radix(addr_s, 16) {
                syms.push((addr, clean.to_owned()));
            }
        }
    }
    let fn_range = |target: &str| -> (u64, u64) {
        let idx = syms.iter().position(|(_, n)| n == target).expect("symbol present");
        let start = syms[idx].0;
        let end = syms.get(idx + 1).map_or(u64::MAX, |(a, _)| *a);
        (start, end)
    };
    let (iter_s, iter_e) = fn_range("iter_pipeline");
    let (man_s, man_e) = fn_range("manual_loop");
    let dump = Command::new("llvm-objdump")
        .args(["-d"])
        .arg(&obj)
        .output()
        .expect("llvm-objdump");
    let _ = fs::remove_dir_all(&dir);
    assert!(dump.status.success(), "llvm-objdump failed");
    let text = String::from_utf8_lossy(&dump.stdout);
    let mut iter_insns = 0usize;
    let mut manual_insns = 0usize;
    for line in text.lines() {
        let t = line.trim();
        if let Some((hex, _)) = t.split_once(':') {
            if !hex.is_empty() && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                if let Ok(addr) = u64::from_str_radix(hex, 16) {
                    if addr >= iter_s && addr < iter_e {
                        iter_insns += 1;
                    } else if addr >= man_s && addr < man_e {
                        manual_insns += 1;
                    }
                }
            }
        }
    }
    assert!(iter_insns > 0 && manual_insns > 0, "failed to parse disassembly:\n{text}");
    let overhead = iter_insns.saturating_sub(manual_insns);
    let max_allowed = manual_insns * 2 / 100;
    assert!(
        overhead <= max_allowed,
        "fused iterator insn count {iter_insns} exceeds manual_loop {manual_insns} by {overhead} (> 2%, max={max_allowed})"
    );
}

#[test]
fn t10_negative_diagnostics_and_format_roundtrip() {
    let cases = [
        (
            "Shared<Lock>",
            "struct Lock { v: i32 }\nfn f() { let _ = Shared.new(Lock { v: 1i32 }) }",
            "E0330",
        ),
        (
            "Shared<AtomicU64>",
            "struct AtomicU64 { v: u64 }\nfn f() { let _ = Shared.new(AtomicU64 { v: 1u64 }) }",
            "E0330",
        ),
        (
            "Shared<FnMut>",
            "fn f() { let mut x = 0i32; let cb: FnMut(i32) -> i32 = |d| { x = x + d; x }; let _ = Shared.new(cb) }",
            "E0330",
        ),
        (
            "Shared<Box<dyn>>",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn f() { let b: Box<dyn T> = Box.new(S { v: 1i32 }); let _ = Shared.new(b) }",
            "E0330",
        ),
        (
            "@no_alloc Shared",
            "@no_alloc\nfn f(x: i32) -> Shared<i32> { Shared.new(x) }",
            "E0331",
        ),
        (
            "@no_alloc Box<dyn>",
            "trait T { fn g(self) -> i32 }\n@no_alloc\nfn f(b: Box<dyn T>) -> i32 { b.g() }",
            "E0331",
        ),
        (
            "@no_alloc Fn",
            "@no_alloc\nfn f(cb: Fn(i32) -> i32) -> i32 { cb(1i32) }",
            "E0331",
        ),
        (
            "@gpu Shared",
            "@gpu(compute)\npub fn k(x: Shared<i32>) {}",
            "E0510",
        ),
        (
            "@gpu Box<dyn>",
            "trait T { fn g(self) -> i32 }\n@gpu(compute)\npub fn k(b: Box<dyn T>) {}",
            "E0510",
        ),
        (
            "@gpu Fn",
            "@gpu(compute)\npub fn k(cb: Fn(i32) -> i32) {}",
            "E0510",
        ),
        (
            "Fn mut capture",
            "fn f() { let mut n = 0i32; let cb: Fn(i32) -> i32 = |x| { n = n + x; n }; let _ = cb(1i32) }",
            "E0405",
        ),
        (
            "Box.new missing trait impl",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nfn f() { let _: Box<dyn T> = Box.new(S { v: 1i32 }) }",
            "E0311",
        ),
        (
            "@no_alloc enum wrapping Box<T>",
            "enum Wrap { B(Box<i32>) }\n@no_alloc\nfn bad(w: Wrap) {}",
            "E0331",
        ),
        (
            "return local dyn Trait UAF",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn bad() -> dyn T { let s = S { v: 1i32 }; s }",
            "E0409",
        ),
        (
            "Vec<dyn Trait> non-Copy view",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn bad() { let mut v: Vec<dyn T> = Vec.new(); let s = S { v: 1i32 }; let d: dyn T = s; v.push(d) }",
            "E0401",
        ),
        (
            "Map<i32, dyn Trait> borrowed view",
            "trait T { fn g(self) -> i32 }\nfn bad() { let _m: Map<i32, dyn T> = Map.new() }",
            "E0401",
        ),
        (
            "Shared<dyn Trait>",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nfn bad() { let s = S { v: 1i32 }; let d: dyn T = s; let _ = Shared.new(d) }",
            "E0330",
        ),
        (
            "Shared<FnOnce>",
            "fn bad() { let cb: FnOnce(i32) -> i32 = |x| x + 1i32; let _ = Shared.new(cb) }",
            "E0330",
        ),
        (
            "return closure capturing local slice view UAF",
            "fn bad() -> Fn() -> usize { let arr = [1i32, 2i32, 3i32]; let s: [i32] = arr[0usize..3usize]; || s.len() }",
            "E0409",
        ),
        (
            "Shared.new moves non-Copy",
            "fn bad() { let s = String.from(\"hi\"); let _ = Shared.new(s); let _ = s.len() }",
            "E0407",
        ),
        (
            "Box.new moves non-Copy",
            "trait T { fn g(self) -> i32 }\nstruct S { label: String }\nimpl T for S { fn g(self) -> i32 { 1i32 } }\nfn bad() { let s = S { label: String.from(\"x\") }; let _: Box<dyn T> = Box.new(s); let _ = s }",
            "E0407",
        ),
        (
            "@no_alloc enum wrapping Shared",
            "enum Wrap { S(Shared<i32>) }\n@no_alloc\nfn bad(w: Wrap) {}",
            "E0331",
        ),
        (
            "@gpu enum wrapping Box<dyn>",
            "trait T { fn g(self) -> i32 }\nenum Wrap { B(Box<dyn T>) }\n@gpu(compute)\npub fn bad(w: Wrap) {}",
            "E0510",
        ),
        (
            "@no_alloc unannotated helper call returning Shared",
            "fn mk() -> Shared<i32> { Shared.new(1i32) }\n@no_alloc\nfn bad() { let _ = mk() }",
            "E0331",
        ),
        (
            "@no_alloc unannotated method returning Box<dyn>",
            "trait T { fn g(self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn g(self) -> i32 { self.v } }\nimpl S { fn mk(self) -> Box<dyn T> { Box.new(self) } }\n@no_alloc\nfn bad() { let s = S { v: 1i32 }; let _ = s.mk().g() }",
            "E0331",
        ),
        (
            "mut self trait method on immutable dyn Trait",
            "trait T { fn bump(mut self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn bump(mut self) -> i32 { self.v += 1i32; self.v } }\nfn bad(d: dyn T) -> i32 { d.bump() }",
            "E0405",
        ),
        (
            "mut self trait method on immutable Box<dyn Trait>",
            "trait T { fn bump(mut self) -> i32 }\nstruct S { v: i32 }\nimpl T for S { fn bump(mut self) -> i32 { self.v += 1i32; self.v } }\nfn bad(b: Box<dyn T>) -> i32 { b.bump() }",
            "E0405",
        ),
        (
            "non-inline closure on fused iterator filter",
            "fn bad(xs: [i32; 4]) -> i32 { let p = |x: i32| x > 0i32; xs.iter().filter(p).sum() }",
            "E0313",
        ),
    ];
    for (label, src, want) in cases {
        let codes = error_codes(src);
        assert!(
            codes.iter().any(|c| c == want),
            "{label}: expected {want}, got {codes:?}\nsrc:\n{src}"
        );
    }

    // FnOnce double-call must be rejected (move error).
    let once_dup = "fn f() { let cb: FnOnce(i32) -> i32 = |x| x + 1i32; let _ = cb(1i32); let _ = cb(2i32) }";
    let once_codes = error_codes(once_dup);
    assert!(
        once_codes.iter().any(|c| matches!(c.as_str(), "E0401" | "E0402" | "E0407")),
        "FnOnce double-call must fail move check, got {once_codes:?}"
    );

    // Format round-trip preserves `dyn Trait` and `Fn`/`FnMut`/`FnOnce`.
    let fmt_in = "fn f(p: dyn Plugin, a: Fn(i32) -> i32, b: FnMut(i32) -> i32, c: FnOnce(i32) -> i32) -> i32 { a(1i32) }\n";
    let out = format_source(fmt_in).expect("format_source");
    assert!(out.contains("dyn Plugin"), "formatted missing `dyn Plugin`: {out}");
    assert!(out.contains("Fn(i32) -> i32"), "formatted missing `Fn`: {out}");
    assert!(out.contains("FnMut(i32) -> i32"), "formatted missing `FnMut`: {out}");
    assert!(out.contains("FnOnce(i32) -> i32"), "formatted missing `FnOnce`: {out}");
    let out2 = format_source(&out).expect("format idempotent");
    assert_eq!(out, out2);

    // Verify order_policy.wasm stays 734 B raw if release binary exists.
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let slime_bin = std::env::var_os("SLIME_BIN").map(PathBuf::from)
        .unwrap_or_else(|| root.join("target/release").join(format!("slime{}", std::env::consts::EXE_SUFFIX)));
    if slime_bin.exists() {
        let dir = std::env::temp_dir().join(format!("slime_t10_op_{}", std::process::id()));
        let pkg = dir.join("order_policy");
        let out_dir = dir.join("out");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(pkg.join("src")).expect("mkdir");
        fs::copy(root.join("packages/order_policy/slime.toml"), pkg.join("slime.toml")).expect("cp toml");
        fs::copy(root.join("packages/order_policy/src/lib.slime"), pkg.join("src/lib.slime")).expect("cp lib");
        let b = Command::new(slime_bin)
            .args(["build"]).arg(&pkg).args(["--target", "web", "--lib", "--release", "--out"]).arg(&out_dir)
            .output().expect("build order_policy");
        assert!(b.status.success(), "order_policy failed: {}", String::from_utf8_lossy(&b.stderr));
        let wb = fs::read(out_dir.join("order_policy.wasm")).expect("read wasm");
        let _ = fs::remove_dir_all(&dir);
        assert_eq!(wb.len(), 734, "order_policy.wasm grew from 734 B");
    }
}
